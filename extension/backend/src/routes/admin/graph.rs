//! Links, edge targets and zones.

use crate::{db, reconciler, settings};
use axum::extract::Path;
use serde::Deserialize;
use serde_json::json;
use shared::models::admin_activity::GetAdminActivityLogger;
use shared::models::user::GetPermissionManager;
use shared::response::{ApiResponse, ApiResponseResult};
use shared::GetState;
use std::collections::BTreeMap;
use uuid::Uuid;

use super::{bad, map_unique, INFRA, READ};

/// Graph errors of a topology (using the last stored probe results).
fn graph_errors(topo: &gate_routing_core::model::Topology) -> Vec<String> {
    gate_routing_core::graph::validate(topo)
        .into_iter()
        .filter(|i| i.severity == gate_routing_core::graph::Severity::Error)
        // gateways that were never probed are reported on the status page
        .filter(|i| !i.to_string().contains("not probed yet"))
        .map(|i| i.to_string())
        .collect()
}

pub(super) async fn list_links(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    ApiResponse::new_serialized(db::links(state.database.read()).await?).ok()
}

#[derive(Deserialize)]
pub(super) struct LinkPayload {
    from_gateway: Uuid,
    to_gateway: Uuid,
    #[serde(default)]
    priority: i32,
}

/// Replaces every link. Refused when the result breaks a graph rule (cycles,
/// D14 links into direct-mode gateways, untrusted upstream egress IPs).
pub(super) async fn put_links(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(links): shared::Payload<Vec<LinkPayload>>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let db = state.database.write();
    // validate the candidate graph before writing anything
    let mut loaded = db::topology(db).await?;
    let name_of: BTreeMap<Uuid, String> = loaded.gateways.iter().map(|g| (g.uuid, g.name.clone())).collect();
    let mut candidate = Vec::with_capacity(links.len());
    for l in &links {
        let (Some(from), Some(to)) = (name_of.get(&l.from_gateway), name_of.get(&l.to_gateway)) else {
            return Err(bad("unknown gateway"));
        };
        candidate.push(gate_routing_core::model::Link { from: from.clone(), to: to.clone(), priority: l.priority });
    }
    loaded.topo.links = candidate;
    let errors = graph_errors(&loaded.topo);
    if !errors.is_empty() {
        return Err(ApiResponse::errors(errors));
    }
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM gate_links").execute(&mut *tx).await?;
    for l in &links {
        sqlx::query("INSERT INTO gate_links (from_gateway, to_gateway, priority) VALUES ($1, $2, $3)")
            .bind(l.from_gateway)
            .bind(l.to_gateway)
            .bind(l.priority)
            .execute(&mut *tx)
            .await
            .map_err(|e| match &e {
                sqlx::Error::Database(d) if d.is_unique_violation() => bad("duplicate link"),
                sqlx::Error::Database(d) if d.is_check_violation() => bad("a gateway cannot link to itself"),
                sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("unknown gateway"),
                _ => e.into(),
            })?;
    }
    tx.commit().await?;
    activity.log("gate-routing:links.update", json!({ "count": links.len() })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

pub(super) async fn list_targets(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    ApiResponse::new_serialized(db::targets(state.database.read()).await?).ok()
}

#[derive(Deserialize)]
pub(super) struct TargetPayload {
    name: String,
    gateways: Vec<Uuid>,
}

async fn write_target_gateways(tx: &mut sqlx::PgConnection, id: Uuid, gateways: &[Uuid]) -> Result<(), ApiResponse> {
    sqlx::query("DELETE FROM gate_edge_target_gateways WHERE target_uuid = $1").bind(id).execute(&mut *tx).await?;
    for g in gateways {
        sqlx::query("INSERT INTO gate_edge_target_gateways (target_uuid, gateway_uuid) VALUES ($1, $2)")
            .bind(id)
            .bind(g)
            .execute(&mut *tx)
            .await
            .map_err(|e| match &e {
                sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("unknown gateway"),
                _ => e.into(),
            })?;
    }
    Ok(())
}

fn normalize_target(name: &str) -> Result<String, ApiResponse> {
    gate_routing_core::hostname::normalize_hostname(name, &[]).map_err(|e| bad(format!("name: {e}")))
}

pub(super) async fn create_target(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(p): shared::Payload<TargetPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let name = normalize_target(&p.name)?;
    let mut tx = state.database.write().begin().await?;
    let (id,): (Uuid,) = sqlx::query_as("INSERT INTO gate_edge_targets (name) VALUES ($1) RETURNING uuid")
        .bind(&name)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_unique)?;
    write_target_gateways(&mut tx, id, &p.gateways).await?;
    tx.commit().await?;
    activity.log("gate-routing:target.create", json!({ "uuid": id, "name": name })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({ "uuid": id })).ok()
}

pub(super) async fn update_target(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<TargetPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let name = normalize_target(&p.name)?;
    let mut tx = state.database.write().begin().await?;
    sqlx::query("UPDATE gate_edge_targets SET name = $2 WHERE uuid = $1")
        .bind(id)
        .bind(&name)
        .execute(&mut *tx)
        .await
        .map_err(map_unique)?;
    write_target_gateways(&mut tx, id, &p.gateways).await?;
    tx.commit().await?;
    activity.log("gate-routing:target.update", json!({ "uuid": id, "name": name })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

pub(super) async fn delete_target(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    sqlx::query("DELETE FROM gate_edge_targets WHERE uuid = $1")
        .bind(id)
        .execute(state.database.write())
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("target is still used by a zone or hostname"),
            _ => e.into(),
        })?;
    activity.log("gate-routing:target.delete", json!({ "uuid": id })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

pub(super) async fn list_zones(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    ApiResponse::new_serialized(db::zones(state.database.read()).await?).ok()
}

#[derive(Deserialize)]
pub(super) struct ZonePayload {
    name: String,
    /// Looked up from the name's apex through the Cloudflare API when empty.
    #[serde(default)]
    cf_zone_id: String,
    default_target_uuid: Uuid,
    #[serde(default)]
    is_default: bool,
}

pub(super) async fn create_zone(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(p): shared::Payload<ZonePayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let name = normalize_target(&p.name)?;
    let mut zone_id = p.cf_zone_id.trim().to_string();
    if zone_id.is_empty() {
        let (token, general) = settings::load(&state).await?;
        let cf = reconciler::cloudflare(&token, &general).ok_or_else(|| bad("set the Cloudflare API token first, or enter the zone id"))?;
        // try the name itself, then each parent, until Cloudflare knows the zone
        let labels: Vec<&str> = name.split('.').collect();
        for i in 0..labels.len().saturating_sub(1) {
            let candidate = labels[i..].join(".");
            if let Ok(Some(z)) = cf.find_zone(&candidate).await {
                zone_id = z.id;
                break;
            }
        }
        if zone_id.is_empty() {
            return Err(bad(format!("Cloudflare has no zone containing {name}")));
        }
    }
    let mut tx = state.database.write().begin().await?;
    if p.is_default {
        sqlx::query("UPDATE gate_zones SET is_default = false").execute(&mut *tx).await?;
    }
    sqlx::query("INSERT INTO gate_zones (name, cf_zone_id, default_target_uuid, is_default) VALUES ($1, $2, $3, $4)")
        .bind(&name)
        .bind(&zone_id)
        .bind(p.default_target_uuid)
        .bind(p.is_default)
        .execute(&mut *tx)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_unique_violation() => bad("zone already exists"),
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("unknown edge target"),
            _ => e.into(),
        })?;
    tx.commit().await?;
    activity.log("gate-routing:zone.create", json!({ "name": name, "cf_zone_id": zone_id })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({ "name": name, "cf_zone_id": zone_id })).ok()
}

pub(super) async fn delete_zone(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(name): Path<String>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    sqlx::query("DELETE FROM gate_zones WHERE name = $1").bind(&name).execute(state.database.write()).await?;
    activity.log("gate-routing:zone.delete", json!({ "name": name })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}
