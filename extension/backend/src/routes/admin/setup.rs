//! Setup: start from scratch, import scan and commit.

use crate::{db, hostnames, reconciler, settings};
use gate_routing_core::import::{classify, GatewayRoutes};
use gate_routing_core::route::LiteRoute;
use serde::Deserialize;
use serde_json::json;
use shared::models::admin_activity::GetAdminActivityLogger;
use shared::models::user::GetPermissionManager;
use shared::response::{ApiResponse, ApiResponseResult};
use shared::{GetState, State};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use super::{bad, INFRA};

async fn set_setup_state(state: &State, value: &str) -> Result<(), anyhow::Error> {
    let mut s = state.settings.get_mut().await?;
    let ext: &mut settings::ExtensionSettingsData = s.find_mut_extension_settings()?;
    ext.general.setup_state = value.to_string();
    s.save().await?;
    Ok(())
}

/// D10: start from scratch; existing servers wait for an admin.
pub(super) async fn setup_scratch(state: GetState, permissions: GetPermissionManager, activity: GetAdminActivityLogger) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let queued = hostnames::queue_unassigned(state.database.write()).await?;
    set_setup_state(&state, "done").await?;
    activity.log("gate-routing:setup.scratch", json!({ "queued": queued })).await;
    ApiResponse::new_serialized(json!({ "queued": queued })).ok()
}

/// Classifies the live routes of every gateway (D10 import).
pub(super) async fn scan(state: &State) -> Result<(gate_routing_core::import::ImportPlan, Vec<String>, BTreeMap<String, Uuid>), anyhow::Error> {
    let db = state.database.read();
    let panel = db::panel_snapshot(db).await?;
    let mut loaded = db::topology(db).await?;
    let clients = reconciler::gate_clients(state, &loaded.gateways).await;
    let live = gate_sync::probe(&mut loaded.topo, &clients, &loaded.memory).await;
    let mut warnings = Vec::new();
    let mut routes: BTreeMap<String, Vec<LiteRoute>> = BTreeMap::new();
    for g in &loaded.topo.gateways {
        match live.get(&g.name) {
            Some(Ok(l)) => {
                routes.insert(g.name.clone(), l.routes.clone());
            }
            Some(Err(e)) => warnings.push(format!("{} unreachable, skipped: {e}", g.name)),
            None => {}
        }
    }
    // backends given as DNS names are resolved with the panel's resolver
    let mut cache: BTreeMap<String, Vec<std::net::IpAddr>> = BTreeMap::new();
    for r in routes.values().flatten() {
        for b in &r.backend {
            if let Some((h, _)) = b.rsplit_once(':') {
                let h = h.trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
                if h.parse::<std::net::IpAddr>().is_err() && !cache.contains_key(&h) {
                    let ips = tokio::net::lookup_host((h.as_str(), 0)).await.map(|i| i.map(|a| a.ip()).collect()).unwrap_or_default();
                    cache.insert(h, ips);
                }
            }
        }
    }
    let resolver = |h: &str| cache.get(&h.to_ascii_lowercase()).cloned().unwrap_or_default();
    let gr: Vec<GatewayRoutes> = routes.iter().map(|(g, r)| GatewayRoutes { gateway: g, routes: r }).collect();
    let plan = classify(&loaded.topo, &panel, &gr, &resolver);
    let gateway_ids = loaded.gateways.iter().map(|g| (g.name.clone(), g.uuid)).collect();
    Ok((plan, warnings, gateway_ids))
}

pub(super) async fn import_scan(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let (plan, warnings, _) = scan(&state).await?;
    let seen: BTreeSet<Uuid> = plan.hostnames.iter().map(|h| h.server).collect();
    let unmatched: Vec<(String,)> = sqlx::query_as("SELECT name FROM servers WHERE NOT (uuid = ANY($1)) ORDER BY name")
        .bind(seen.into_iter().collect::<Vec<_>>())
        .fetch_all(state.database.read())
        .await?;
    ApiResponse::new_serialized(json!({
        "committable": plan.is_committable(),
        "plan": plan,
        "warnings": warnings,
        "servers_without_hostname": unmatched.into_iter().map(|x| x.0).collect::<Vec<_>>(),
    }))
    .ok()
}

#[derive(Deserialize)]
pub(super) struct CommitPayload {
    /// Commit even with blocked rows; those routes are dropped from the
    /// gateways once they are switched to managed.
    #[serde(default)]
    force: bool,
}

pub(super) async fn import_commit(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(p): shared::Payload<CommitPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    // re-scan instead of trusting a table the browser sends back
    let (plan, _, gateway_ids) = scan(&state).await?;
    if !plan.is_committable() && !p.force {
        return Err(bad("blocked rows would be dropped from the gateways once managed; fix the live setup or commit with force"));
    }
    let db = state.database.write();
    let target_ids: BTreeMap<String, Uuid> = db::targets(db).await?.into_iter().map(|t| (t.name, t.uuid)).collect();
    let mut tx = db.begin().await?;
    let mut imported = 0;
    for h in &plan.hostnames {
        let Some(target) = target_ids.get(&h.target) else { continue };
        let Ok(hostname) = gate_routing_core::hostname::normalize_hostname(&h.hostname, &[]) else { continue };
        let r = sqlx::query(
            "INSERT INTO gate_hostnames (server_uuid, hostname, source, target_uuid, allocation_uuid, route_overrides, adopt_dns) \
             VALUES ($1, $2, 'imported', $3, $4, $5, true) ON CONFLICT (hostname) DO NOTHING",
        )
        .bind(h.server)
        .bind(&hostname)
        .bind(target)
        .bind(h.allocation)
        .bind(serde_json::to_value(&h.overrides)?)
        .execute(&mut *tx)
        .await?;
        imported += r.rows_affected();
    }
    // servers that got a hostname from the import no longer wait for one
    sqlx::query("DELETE FROM gate_pending_hostnames p WHERE EXISTS (SELECT 1 FROM gate_hostnames h WHERE h.server_uuid = p.server_uuid)")
        .execute(&mut *tx)
        .await?;
    // an imported setup may give a server more hostnames than the default limit
    sqlx::query(
        "UPDATE servers s SET gate_hostname_limit = c.n FROM \
         (SELECT server_uuid, count(*)::int AS n FROM gate_hostnames GROUP BY server_uuid) c \
         WHERE c.server_uuid = s.uuid AND s.gate_hostname_limit < c.n",
    )
    .execute(&mut *tx)
    .await?;
    for (gw, rows) in &plan.statics {
        let Some(id) = gateway_ids.get(gw) else { continue };
        sqlx::query("DELETE FROM gate_static_routes WHERE gateway_uuid = $1").bind(id).execute(&mut *tx).await?;
        for (i, r) in rows.iter().enumerate() {
            sqlx::query("INSERT INTO gate_static_routes (gateway_uuid, position, route, source) VALUES ($1, $2, $3, 'imported')")
                .bind(id)
                .bind(i as i32)
                .bind(serde_json::to_value(&r.route)?)
                .execute(&mut *tx)
                .await?;
        }
    }
    for (gw, route) in &plan.catch_alls {
        let Some(id) = gateway_ids.get(gw) else { continue };
        sqlx::query("INSERT INTO gate_catch_alls (gateway_uuid, route) VALUES ($1, $2) ON CONFLICT (gateway_uuid) DO UPDATE SET route = $2")
            .bind(id)
            .bind(serde_json::to_value(route)?)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    // servers the import did not match wait for an admin (D10)
    let queued = hostnames::queue_unassigned(db).await?;
    set_setup_state(&state, "done").await?;
    activity
        .log("gate-routing:setup.import", json!({ "hostnames": imported, "forced": p.force, "queued": queued }))
        .await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({ "hostnames": imported, "queued": queued })).ok()
}
