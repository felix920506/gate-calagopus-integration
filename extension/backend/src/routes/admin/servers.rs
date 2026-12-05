//! Nodes, servers and hostname limits.

use crate::{kinds, reconciler};
use axum::extract::{Path, Query};
use gate_routing_core::kind::Routing;
use serde::Deserialize;
use serde_json::json;
use shared::models::admin_activity::GetAdminActivityLogger;
use shared::models::user::GetPermissionManager;
use shared::response::{ApiResponse, ApiResponseResult};
use shared::GetState;
use uuid::Uuid;

use super::{bad, SearchQuery, INFRA, MANAGE, READ};

pub(super) async fn list_nodes(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let rows: Vec<(Uuid, String, Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT n.uuid, n.name, n.location_uuid, l.name, n.gate_backend_host FROM nodes n \
         JOIN locations l ON l.uuid = n.location_uuid ORDER BY n.name",
    )
    .fetch_all(state.database.read())
    .await?;
    let out: Vec<_> = rows
        .into_iter()
        .map(|(uuid, name, location_uuid, location, host)| {
            json!({ "uuid": uuid, "name": name, "location_uuid": location_uuid, "location": location, "gate_backend_host": host })
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

#[derive(Deserialize)]
pub(super) struct NodePayload {
    gate_backend_host: Option<String>,
}

/// Address gateways dial for this node's allocations (when its allocation
/// IPs are not reachable from the gateways, e.g. 0.0.0.0 or a private LAN).
pub(super) async fn update_node(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<NodePayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let host = p.gate_backend_host.map(|h| h.trim().to_string()).filter(|h| !h.is_empty());
    if let Some(h) = &host {
        if h.contains(char::is_whitespace) || h.contains('/') || h.len() > 255 {
            return Err(bad("gate_backend_host must be a hostname or IP address"));
        }
    }
    sqlx::query("UPDATE nodes SET gate_backend_host = $2 WHERE uuid = $1").bind(id).bind(&host).execute(state.database.write()).await?;
    activity.log("gate-routing:node.update", json!({ "uuid": id, "gate_backend_host": host })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}


pub(super) async fn list_servers(state: GetState, permissions: GetPermissionManager, Query(q): Query<SearchQuery>) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let search = q.search.filter(|s| !s.is_empty());
    let rows: Vec<(Uuid, String, String, i32, i64, bool)> = sqlx::query_as(
        "SELECT s.uuid, s.name, lpad(to_hex(s.uuid_short), 8, '0'), s.gate_hostname_limit, \
         (SELECT count(*) FROM gate_hostnames h WHERE h.server_uuid = s.uuid), \
         EXISTS (SELECT 1 FROM gate_pending_hostnames p WHERE p.server_uuid = s.uuid) \
         FROM servers s WHERE $1::text IS NULL OR s.name ILIKE '%' || $1 || '%' \
         OR lpad(to_hex(s.uuid_short), 8, '0') = lower($1) OR s.uuid::text = lower($1) ORDER BY s.name LIMIT 100",
    )
    .bind(search)
    .fetch_all(state.database.read())
    .await?;
    let allocs: Vec<(Uuid, Uuid, String, i32, bool)> = sqlx::query_as(
        "SELECT sa.server_uuid, na.uuid, host(na.ip), na.port, COALESCE(s.allocation_uuid = sa.uuid, false) FROM server_allocations sa \
         JOIN node_allocations na ON na.uuid = sa.allocation_uuid JOIN servers s ON s.uuid = sa.server_uuid \
         WHERE sa.server_uuid = ANY($1)",
    )
    .bind(rows.iter().map(|r| r.0).collect::<Vec<Uuid>>())
    .fetch_all(state.database.read())
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
    let decisions = kinds::decisions(&mut *state.database.read().acquire().await?, Some(&ids), None).await?;
    let out: Vec<_> = rows
        .into_iter()
        .map(|(uuid, name, short, limit, used, pending)| {
            let a: Vec<_> = allocs
                .iter()
                .filter(|x| x.0 == uuid)
                .map(|x| json!({ "uuid": x.1, "ip": x.2, "port": x.3, "primary": x.4 }))
                .collect();
            let routing = decisions.get(&uuid);
            let excluded = routing.is_some_and(|d| d.routing == Routing::Exclude);
            json!({ "uuid": uuid, "name": name, "uuid_short": short, "hostname_limit": limit, "hostnames": used,
                    "pending": pending && !excluded, "allocations": a, "routing": routing })
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

#[derive(Deserialize)]
pub(super) struct LimitPayload {
    limit: i32,
}

pub(super) async fn set_limit(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<LimitPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    if !(0..=64).contains(&p.limit) {
        return Err(bad("limit must be between 0 and 64"));
    }
    sqlx::query("UPDATE servers SET gate_hostname_limit = $2 WHERE uuid = $1").bind(id).bind(p.limit).execute(state.database.write()).await?;
    activity.log("server:hostname-limit.update", json!({ "server": id, "limit": p.limit })).await;
    ApiResponse::new_serialized(json!({})).ok()
}
