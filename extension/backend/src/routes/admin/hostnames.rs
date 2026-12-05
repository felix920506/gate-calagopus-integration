//! Hostnames and the pending queue.

use crate::{db, hostnames, kinds, reconciler, settings};
use axum::extract::{Path, Query};
use gate_routing_core::model::RouteOverrides;
use serde::Deserialize;
use serde_json::json;
use shared::models::admin_activity::GetAdminActivityLogger;
use shared::models::user::GetPermissionManager;
use shared::response::{ApiResponse, ApiResponseResult};
use shared::GetState;
use std::collections::BTreeSet;
use uuid::Uuid;

use super::{bad, SearchQuery, MANAGE, READ};

pub(super) async fn list_hostnames(state: GetState, permissions: GetPermissionManager, Query(q): Query<SearchQuery>) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let search = q.search.filter(|s| !s.is_empty());
    let rows = db::hostnames(state.database.read(), q.server, search.as_deref()).await?;
    let excluded = kinds::excluded(&mut *state.database.read().acquire().await?).await?;
    let live: BTreeSet<String> = reconciler::last_pass().and_then(|l| l.report).map(|r| r.live_hostnames).unwrap_or_default();
    let out: Vec<_> = rows
        .into_iter()
        .map(|h| {
            let is_live = live.contains(&h.hostname);
            let server_excluded = excluded.contains(&h.server_uuid);
            let mut v = serde_json::to_value(h).unwrap_or_default();
            v["live"] = json!(is_live);
            v["server_excluded"] = json!(server_excluded);
            v
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

#[derive(Deserialize)]
pub(super) struct HostnamePayload {
    server: Uuid,
    hostname: String,
    target_uuid: Option<Uuid>,
    allocation_uuid: Option<Uuid>,
    #[serde(default)]
    route_overrides: RouteOverrides,
}

pub(super) async fn create_hostname(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(p): shared::Payload<HostnamePayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let (_, general) = settings::load(&state).await?;
    let id = hostnames::create(
        state.database.write(),
        &general.render.reserved_names,
        hostnames::NewHostname {
            server: p.server,
            hostname: p.hostname.clone(),
            target: p.target_uuid,
            allocation: p.allocation_uuid,
            overrides: p.route_overrides,
            source: "admin",
            adopt_dns: false,
            only_if_pending: false,
        },
    )
    .await?;
    activity.log("server:hostname.create", json!({ "server": p.server, "uuid": id, "hostname": p.hostname })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({ "uuid": id })).ok()
}

#[derive(Deserialize)]
pub(super) struct HostnameUpdate {
    target_uuid: Option<Uuid>,
    /// Pin to an allocation; `follow_primary: true` unpins.
    allocation_uuid: Option<Uuid>,
    #[serde(default)]
    follow_primary: bool,
    route_overrides: Option<RouteOverrides>,
}

pub(super) async fn update_hostname(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<HostnameUpdate>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let db = state.database.write();
    let h = db::hostname(db, id).await?.ok_or_else(|| bad("hostname not found"))?;
    if let Some(a) = p.allocation_uuid {
        let owned: Option<(i64,)> =
            sqlx::query_as("SELECT 1::bigint FROM server_allocations WHERE server_uuid = $1 AND allocation_uuid = $2")
                .bind(h.server_uuid)
                .bind(a)
                .fetch_optional(db)
                .await?;
        if owned.is_none() {
            return Err(bad("allocation does not belong to this server"));
        }
    }
    let allocation = if p.follow_primary { None } else { p.allocation_uuid.or(h.allocation_uuid) };
    let overrides = match p.route_overrides {
        Some(o) => serde_json::to_value(o)?,
        None => h.route_overrides.clone(),
    };
    sqlx::query("UPDATE gate_hostnames SET target_uuid = $2, allocation_uuid = $3, route_overrides = $4 WHERE uuid = $1")
        .bind(id)
        .bind(p.target_uuid.unwrap_or(h.target_uuid))
        .bind(allocation)
        .bind(overrides)
        .execute(db)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("unknown edge target"),
            _ => e.into(),
        })?;
    activity.log("server:hostname.update", json!({ "server": h.server_uuid, "uuid": id, "hostname": h.hostname })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

pub(super) async fn delete_hostname(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let db = state.database.write();
    let h = db::hostname(db, id).await?.ok_or_else(|| bad("hostname not found"))?;
    sqlx::query("DELETE FROM gate_hostnames WHERE uuid = $1").bind(id).execute(db).await?;
    activity.log("server:hostname.delete", json!({ "server": h.server_uuid, "uuid": id, "hostname": h.hostname })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

pub(super) async fn list_pending(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let db = state.database.read();
    let zone = db::zones(db).await?.into_iter().find(|z| z.is_default).map(|z| z.name);
    let excluded = kinds::excluded(&mut *db.acquire().await?).await?;
    let out: Vec<_> = db::pending(db)
        .await?
        .into_iter()
        .filter(|p| !excluded.contains(&p.server_uuid))
        .map(|p| {
            let would = zone.as_ref().map(|z| gate_routing_core::hostname::hostname_in_zone(&p.uuid_short, z));
            let mut v = serde_json::to_value(p).unwrap_or_default();
            v["would_generate"] = json!(would);
            v
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

pub(super) async fn generate_pending(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(server): Path<Uuid>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let (_, general) = settings::load(&state).await?;
    let id = hostnames::generate(state.database.write(), &general.render.reserved_names, server).await?;
    activity.log("server:hostname.generate", json!({ "server": server, "uuid": id })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({ "uuid": id })).ok()
}
