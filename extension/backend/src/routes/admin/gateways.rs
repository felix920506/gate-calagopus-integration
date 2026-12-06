//! Gateways: create, edit, probe, diff, mode, kept routes.

use crate::{db, hostnames, reconciler, settings};
use axum::extract::Path;
use gate_routing_core::route::LiteRoute;
use serde::Deserialize;
use serde_json::json;
use shared::models::admin_activity::GetAdminActivityLogger;
use shared::models::user::GetPermissionManager;
use shared::response::{ApiResponse, ApiResponseResult};
use shared::{GetState, State};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use super::{bad, map_unique, INFRA, READ};

pub(super) async fn list_gateways(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    // routes the panel keeps verbatim (imported), which only the panel can remove
    let mut statics: BTreeMap<Uuid, Vec<serde_json::Value>> = BTreeMap::new();
    let rows: Vec<(Uuid, i32, serde_json::Value, String)> =
        sqlx::query_as("SELECT gateway_uuid, position, route, source FROM gate_static_routes ORDER BY gateway_uuid, position")
            .fetch_all(state.database.read())
            .await?;
    for (gw, position, route, source) in rows {
        statics.entry(gw).or_default().push(json!({ "position": position, "route": route, "source": source }));
    }
    let catch_alls: BTreeMap<Uuid, serde_json::Value> =
        sqlx::query_as::<_, (Uuid, serde_json::Value)>("SELECT gateway_uuid, route FROM gate_catch_alls")
            .fetch_all(state.database.read())
            .await?
            .into_iter()
            .collect();
    let out: Vec<_> = db::gateways(state.database.read())
        .await?
        .into_iter()
        .map(|g| {
            let mut v = serde_json::to_value(&g).unwrap_or_default();
            v["static_routes"] = json!(statics.get(&g.uuid).cloned().unwrap_or_default());
            v["catch_all"] = json!(catch_alls.get(&g.uuid));
            v
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

#[derive(Deserialize)]
pub(super) struct GatewayPayload {
    name: Option<String>,
    api_url: Option<String>,
    /// `None` keeps the stored token, `""` clears it.
    api_token: Option<String>,
    /// LAN TLS (D17): PEM certificate(s) to accept from the API URL.
    /// `None` keeps them, `""` clears them (back to tailnet trust).
    lan_certs: Option<String>,
    upstream_address: Option<String>,
    egress_ips: Option<Vec<String>>,
    reach_mode: Option<String>,
    reach_nodes: Option<Vec<Uuid>>,
    reach_locations: Option<Vec<Uuid>>,
}

fn check_gateway_fields(p: &GatewayPayload) -> Result<(), ApiResponse> {
    if let Some(n) = &p.name {
        if n.is_empty() || n.len() > 64 || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(bad("name: 1-64 characters of letters, digits, '-' and '_'"));
        }
    }
    if let Some(u) = &p.api_url {
        gate_client::check_api_url(u).map_err(|e| bad(format!("api_url: {e}")))?;
    }
    if let Some(c) = p.lan_certs.as_deref().filter(|c| !c.trim().is_empty()) {
        if c.len() > 64 * 1024 {
            return Err(bad("lan_certs: at most 64 KiB"));
        }
        gate_client::tls::parse_pem_bundle(c).map_err(|e| bad(format!("lan_certs: {e}")))?;
    }
    if let Some(a) = &p.upstream_address {
        let ok = a.rsplit_once(':').map(|(h, port)| !h.is_empty() && port.parse::<u16>().is_ok()).unwrap_or(false);
        if !ok {
            return Err(bad("upstream_address must be host:port"));
        }
    }
    if let Some(ips) = &p.egress_ips {
        if let Some(bad_ip) = ips.iter().find(|i| i.parse::<std::net::IpAddr>().is_err()) {
            return Err(bad(format!("egress_ips: {bad_ip} is not an IP address")));
        }
    }
    if let Some(m) = &p.reach_mode {
        if !["none", "all", "some"].contains(&m.as_str()) {
            return Err(bad("reach_mode must be none, all or some"));
        }
    }
    Ok(())
}

async fn write_reach(tx: &mut sqlx::PgConnection, id: Uuid, p: &GatewayPayload) -> Result<(), sqlx::Error> {
    if p.reach_nodes.is_none() && p.reach_locations.is_none() {
        return Ok(());
    }
    sqlx::query("DELETE FROM gate_gateway_reach WHERE gateway_uuid = $1").bind(id).execute(&mut *tx).await?;
    for n in p.reach_nodes.iter().flatten() {
        sqlx::query("INSERT INTO gate_gateway_reach (gateway_uuid, node_uuid) VALUES ($1, $2)")
            .bind(id)
            .bind(n)
            .execute(&mut *tx)
            .await?;
    }
    for l in p.reach_locations.iter().flatten() {
        sqlx::query("INSERT INTO gate_gateway_reach (gateway_uuid, location_uuid) VALUES ($1, $2)")
            .bind(id)
            .bind(l)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

async fn encrypt_token(state: &State, token: &Option<String>) -> Result<Option<Option<String>>, anyhow::Error> {
    Ok(match token.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(t) => Some(Some(state.database.encrypt_base64(t.to_string()).await?.to_string())),
    })
}

/// `None` keeps, `Some(None)` clears, `Some(Some(pem))` sets (normalized).
fn lan_bundle(v: &Option<String>) -> Result<Option<Option<String>>, ApiResponse> {
    Ok(match v.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(c) => Some(Some(gate_client::tls::normalize_bundle(c).map_err(|e| bad(format!("lan_certs: {e}")))?)),
    })
}


/// Probes one gateway and stores what it reports (inbound mode, trusted proxies).
async fn probe_and_store(state: &State, id: Uuid) -> Result<serde_json::Value, anyhow::Error> {
    let db = state.database.write();
    let rows = db::gateways(db).await?;
    let row = rows.into_iter().find(|g| g.uuid == id).ok_or_else(|| hostnames::bad("gateway not found"))?;
    let client = reconciler::gate_clients(state, std::slice::from_ref(&row))
        .await
        .remove(&row.name)
        .ok_or_else(|| hostnames::bad("cannot create an API client for this gateway; see the panel log"))?;
    let result = async {
        let st = client.get_status().await?;
        let snap = client.get_config().await?;
        Ok::<_, gate_client::GateError>((st, snap))
    }
    .await;
    match result {
        Ok((st, snap)) => {
            let version = (!st.version.is_empty()).then(|| st.version.clone());
            let mut parsed = gate_routing_core::gateconfig::parse_gate_config(&snap.payload, version)?;
            parsed.detected.api = st.api.map(|k| k.as_str().to_string());
            sqlx::query("UPDATE gate_gateways SET detected = $2, last_error = NULL WHERE uuid = $1")
                .bind(id)
                .bind(serde_json::to_value(&parsed.detected)?)
                .execute(db)
                .await?;
            Ok(json!({
                "ok": true,
                "gate_version": st.version, "mode": st.mode, "api": st.api, "detected": parsed.detected,
                "routes": parsed.routes, "warnings": snap.warnings
            }))
        }
        Err(e) => {
            let msg = e.to_string();
            sqlx::query("UPDATE gate_gateways SET last_error = $2 WHERE uuid = $1")
                .bind(id)
                .bind(&msg)
                .execute(db)
                .await?;
            Ok(json!({ "ok": false, "error": msg }))
        }
    }
}

pub(super) async fn create_gateway(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(p): shared::Payload<GatewayPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    check_gateway_fields(&p)?;
    let (Some(name), Some(api_url), Some(upstream)) = (&p.name, &p.api_url, &p.upstream_address) else {
        return Err(bad("name, api_url and upstream_address are required"));
    };
    let token = encrypt_token(&state, &p.api_token).await?.flatten();
    let lan_certs = lan_bundle(&p.lan_certs)?.flatten();
    if lan_certs.is_some() && !api_url.starts_with("https://") {
        return Err(bad("a gateway certificate (LAN TLS) needs an https:// API URL"));
    }
    let mut tx = state.database.write().begin().await?;
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO gate_gateways (name, api_url, api_token, upstream_address, egress_ips, reach_mode, lan_certs) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING uuid",
    )
    .bind(name)
    .bind(api_url)
    .bind(token)
    .bind(upstream)
    .bind(p.egress_ips.clone().unwrap_or_default())
    .bind(p.reach_mode.clone().unwrap_or_else(|| "none".into()))
    .bind(&lan_certs)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_unique)?;
    write_reach(&mut tx, id, &p).await?;
    tx.commit().await?;
    activity
        .log("gate-routing:gateway.create", json!({ "uuid": id, "name": name, "api_url": api_url }))
        .await;
    let probe = probe_and_store(&state, id).await?;
    ApiResponse::new_serialized(json!({ "uuid": id, "probe": probe })).ok()
}

pub(super) async fn update_gateway(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<GatewayPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    check_gateway_fields(&p)?;
    let current: Option<(String, bool, Option<String>)> = sqlx::query_as(
        "SELECT api_url, COALESCE(api_token, '') <> '', lan_certs FROM gate_gateways WHERE uuid = $1",
    )
    .bind(id)
    .fetch_optional(state.database.read())
    .await?;
    let Some((current_url, has_token, current_lan)) = current else {
        return Err(bad("gateway not found").with_status(axum::http::StatusCode::NOT_FOUND));
    };
    let norm = |u: &str| u.trim().trim_end_matches('/').to_string();
    let url_changed = p.api_url.as_deref().is_some_and(|u| norm(u) != norm(&current_url));
    let lan_certs = lan_bundle(&p.lan_certs)?;
    let effective_lan = lan_certs.clone().unwrap_or(current_lan.clone());
    if effective_lan.is_some() && !p.api_url.as_deref().unwrap_or(&current_url).starts_with("https://") {
        return Err(bad("a gateway certificate (LAN TLS) needs an https:// API URL"));
    }
    // trusting a certificate the panel did not trust before can redirect the
    // token as surely as a new URL can
    let old_fps: BTreeSet<String> =
        current_lan.as_deref().and_then(|c| gate_client::tls::fingerprints(c).ok()).unwrap_or_default().into_iter().collect();
    let new_cert = lan_certs.as_ref().and_then(|c| c.as_deref()).is_some_and(|c| {
        gate_client::tls::fingerprints(c).unwrap_or_default().iter().any(|f| !old_fps.contains(f))
    });
    // never send a stored secret to a URL it was not entered for (F22)
    if has_token && p.api_token.is_none() && url_changed {
        return Err(bad("re-enter the API token (or clear it) when changing the API URL"));
    }
    if has_token && p.api_token.is_none() && new_cert {
        return Err(bad("re-enter the API token (or clear it) when trusting a new gateway certificate"));
    }
    let token = encrypt_token(&state, &p.api_token).await?;
    let mut tx = state.database.write().begin().await?;
    let r = sqlx::query(
        "UPDATE gate_gateways SET name = COALESCE($2, name), api_url = COALESCE($3, api_url), \
         api_token = CASE WHEN $4 THEN $5 ELSE api_token END, upstream_address = COALESCE($6, upstream_address), \
         egress_ips = COALESCE($7, egress_ips), reach_mode = COALESCE($8, reach_mode), \
         lan_certs = CASE WHEN $9 THEN $10 ELSE lan_certs END \
         WHERE uuid = $1",
    )
    .bind(id)
    .bind(&p.name)
    .bind(&p.api_url)
    .bind(token.is_some())
    .bind(token.clone().flatten())
    .bind(&p.upstream_address)
    .bind(&p.egress_ips)
    .bind(&p.reach_mode)
    .bind(lan_certs.is_some())
    .bind(lan_certs.clone().flatten())
    .execute(&mut *tx)
    .await
    .map_err(map_unique)?;
    if r.rows_affected() == 0 {
        return Err(bad("gateway not found").with_status(axum::http::StatusCode::NOT_FOUND));
    }
    write_reach(&mut tx, id, &p).await?;
    tx.commit().await?;
    activity
        .log(
            "gate-routing:gateway.update",
            json!({
                "uuid": id, "token_changed": token.is_some(), "api_url": p.api_url,
                "lan_fingerprints": lan_certs.as_ref().map(|c| c.as_deref().and_then(|c| gate_client::tls::fingerprints(c).ok()))
            }),
        )
        .await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

pub(super) async fn delete_gateway(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let hold = reconciler::hold_passes(&state).await?;
    sqlx::query("DELETE FROM gate_gateways WHERE uuid = $1").bind(id).execute(state.database.write()).await.map_err(map_unique)?;
    drop(hold);
    activity.log("gate-routing:gateway.delete", json!({ "uuid": id })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

/// Removes a route kept verbatim on a gateway (an imported glob, a route to
/// an unknown backend, ...). A managed gateway is the panel's to write, so
/// deleting the route from Gate's config.yml would only see it written back.
pub(super) async fn delete_static_route(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path((id, position)): Path<(Uuid, i32)>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let hold = reconciler::hold_passes(&state).await?;
    let removed: Option<(serde_json::Value,)> =
        sqlx::query_as("DELETE FROM gate_static_routes WHERE gateway_uuid = $1 AND position = $2 RETURNING route")
            .bind(id)
            .bind(position)
            .fetch_optional(state.database.write())
            .await?;
    drop(hold);
    let Some((route,)) = removed else {
        return Err(bad("static route not found").with_status(axum::http::StatusCode::NOT_FOUND));
    };
    activity.log("gate-routing:static-route.delete", json!({ "gateway": id, "route": route })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

/// Removes the catch-all kept from a gateway's imported config. Without one,
/// Gate closes connections for unknown hostnames without answering (D19).
pub(super) async fn delete_catch_all(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let hold = reconciler::hold_passes(&state).await?;
    let n = sqlx::query("DELETE FROM gate_catch_alls WHERE gateway_uuid = $1").bind(id).execute(state.database.write()).await?;
    drop(hold);
    if n.rows_affected() == 0 {
        return Err(bad("no catch-all kept on this gateway").with_status(axum::http::StatusCode::NOT_FOUND));
    }
    activity.log("gate-routing:catch-all.delete", json!({ "gateway": id })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

pub(super) async fn probe_gateway(state: GetState, permissions: GetPermissionManager, Path(id): Path<Uuid>) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    ApiResponse::new_serialized(probe_and_store(&state, id).await?).ok()
}

/// What the next pass would do to one gateway, as if it were managed.
struct GatewayDiff {
    name: String,
    report: gate_sync::SyncReport,
    live: Option<Result<Vec<LiteRoute>, String>>,
    desired: Vec<LiteRoute>,
}

async fn gateway_diff(state: &State, id: Uuid) -> Result<GatewayDiff, anyhow::Error> {
    let db = state.database.read();
    let name: (String,) = sqlx::query_as("SELECT name FROM gate_gateways WHERE uuid = $1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| hostnames::bad("gateway not found"))?;
    let (_, general) = settings::load(state).await?;
    let panel = db::panel_snapshot(db).await?;
    let mut loaded = db::topology(db).await?;
    let clients = reconciler::gate_clients(state, &loaded.gateways).await;
    let input = gate_sync::SyncInput {
        panel: &panel,
        settings: &general.render,
        clients: &clients,
        cloudflare: None, // routes only
        persist: general.persist,
        dry_run: true,
        instance: &db::instance_id(db).await?,
        removal_limit: Some(general.removal_limit),
    };
    let (report, live) = gate_sync::sync(&mut loaded.topo, &mut loaded.memory, input).await;
    let desired = report.gateways.get(&name.0).map(|o| o.desired.clone()).unwrap_or_default();
    let live = live.get(&name.0).map(|r| r.as_ref().map(|l| l.routes.clone()).map_err(|e| e.clone()));
    Ok(GatewayDiff { name: name.0, report, live, desired })
}

/// Live routes next to what this gateway would get on the next pass.
pub(super) async fn diff_gateway(state: GetState, permissions: GetPermissionManager, Path(id): Path<Uuid>) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let d = gateway_diff(&state, id).await?;
    let live_routes = match &d.live {
        Some(Ok(r)) => json!(r),
        Some(Err(e)) => json!({ "error": e }),
        None => json!(null),
    };
    ApiResponse::new_serialized(json!({
        "gateway": d.name,
        "outcome": d.report.gateways.get(&d.name),
        "blocked": d.report.blocked,
        "live": live_routes,
        "desired": d.desired,
    }))
    .ok()
}

#[derive(Deserialize)]
pub(super) struct ModePayload {
    mode: String,
    /// Switching to managed drops the gateway's routes the panel does not
    /// know about; the admin confirms that list (see the 409 response).
    #[serde(default)]
    confirm_dropped: bool,
}

/// observe → managed takes over the gateway's whole `lite.routes` list.
pub(super) async fn set_gateway_mode(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<ModePayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    if p.mode != "observe" && p.mode != "managed" {
        return Err(bad("mode must be observe or managed"));
    }
    if p.mode == "managed" {
        let current: Option<(String,)> = sqlx::query_as("SELECT mode FROM gate_gateways WHERE uuid = $1")
            .bind(id)
            .fetch_optional(state.database.read())
            .await?;
        if current.as_ref().is_some_and(|c| c.0 != "managed") {
            let d = gateway_diff(&state, id).await?;
            let live = match d.live {
                Some(Ok(r)) => r,
                Some(Err(e)) => {
                    return Err(bad(format!("the gateway must be reachable to switch it to managed (its routes are checked first): {e}")));
                }
                None => return Err(bad("the gateway has no API client")),
            };
            if !d.report.blocked.is_empty() {
                return Err(ApiResponse::errors(d.report.blocked));
            }
            let dropped: Vec<String> =
                gate_sync::hosts(&live).difference(&gate_sync::hosts(&d.desired)).cloned().collect();
            if !dropped.is_empty() && !p.confirm_dropped {
                return Err(ApiResponse::new_serialized(json!({
                    "errors": [format!(
                        "switching {} to managed removes its routes for: {}. Import them first, or confirm.",
                        d.name,
                        dropped.join(", ")
                    )],
                    "dropped": dropped,
                }))
                .with_status(axum::http::StatusCode::CONFLICT));
            }
        }
    }
    // once this returns, no pass that still sees the old mode is running
    let hold = reconciler::hold_passes(&state).await?;
    sqlx::query("UPDATE gate_gateways SET mode = $2 WHERE uuid = $1").bind(id).bind(&p.mode).execute(state.database.write()).await?;
    drop(hold);
    activity.log("gate-routing:gateway.mode", json!({ "uuid": id, "mode": p.mode })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}
