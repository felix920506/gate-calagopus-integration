//! Server kinds (D16): egg and server routing overrides.

use crate::{kinds};
use axum::extract::Path;
use serde::Deserialize;
use serde_json::json;
use shared::models::admin_activity::GetAdminActivityLogger;
use shared::models::user::GetPermissionManager;
use shared::response::{ApiResponse, ApiResponseResult};
use shared::GetState;
use uuid::Uuid;

use super::{bad, MANAGE, READ};

#[derive(Deserialize)]
pub(super) struct RoutingPayload {
    /// `route`, `exclude`, or null to follow the egg (or detection).
    routing: Option<String>,
}

fn parse_routing(p: &RoutingPayload) -> Result<Option<&'static str>, ApiResponse> {
    match p.routing.as_deref() {
        None | Some("") | Some("auto") => Ok(None),
        Some("route") => Ok(Some("route")),
        Some("exclude") => Ok(Some("exclude")),
        Some(_) => Err(bad("routing must be route, exclude or null")),
    }
}

pub(super) async fn list_eggs(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let db = state.database.read();
    let counts: Vec<(Uuid, i64, i64)> = sqlx::query_as(
        "SELECT s.egg_uuid, count(*), count(*) FILTER (WHERE EXISTS (SELECT 1 FROM gate_hostnames h WHERE h.server_uuid = s.uuid)) \
         FROM servers s GROUP BY s.egg_uuid",
    )
    .fetch_all(db)
    .await?;
    let out: Vec<_> = kinds::eggs(&mut *db.acquire().await?, None)
        .await?
        .into_iter()
        .map(|e| {
            let c = counts.iter().find(|c| c.0 == e.uuid);
            let mut v = serde_json::to_value(&e).unwrap_or_default();
            v["servers"] = json!(c.map_or(0, |c| c.1));
            v["servers_with_hostnames"] = json!(c.map_or(0, |c| c.2));
            v
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

pub(super) async fn set_egg_routing(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<RoutingPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let routing = parse_routing(&p)?;
    let mut tx = state.database.write().begin().await?;
    let servers: Vec<(Uuid,)> = sqlx::query_as("SELECT uuid FROM servers WHERE egg_uuid = $1").bind(id).fetch_all(&mut *tx).await?;
    let servers: Vec<Uuid> = servers.into_iter().map(|s| s.0).collect();
    let before = kinds::decisions(&mut tx, Some(&servers), None).await?;
    match routing {
        None => sqlx::query("DELETE FROM gate_egg_routing WHERE egg_uuid = $1").bind(id).execute(&mut *tx).await?,
        Some(r) => sqlx::query(
            "INSERT INTO gate_egg_routing (egg_uuid, routing) VALUES ($1, $2) ON CONFLICT (egg_uuid) DO UPDATE SET routing = $2",
        )
        .bind(id)
        .bind(r)
        .execute(&mut *tx)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("egg not found"),
            _ => e.into(),
        })?,
    };
    let after = kinds::decisions(&mut tx, Some(&servers), None).await?;
    let (queued, dequeued) = kinds::requeue(&mut tx, &before, &after).await?;
    tx.commit().await?;
    activity
        .log("gate-routing:egg.routing", json!({ "egg": id, "routing": routing, "queued": queued, "dequeued": dequeued }))
        .await;
    ApiResponse::new_serialized(json!({ "queued": queued, "dequeued": dequeued })).ok()
}

pub(super) async fn set_server_routing(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<RoutingPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let routing = parse_routing(&p)?;
    let mut tx = state.database.write().begin().await?;
    let before = kinds::decisions(&mut tx, Some(&[id]), None).await?;
    if before.is_empty() {
        return Err(bad("server not found"));
    }
    match routing {
        None => sqlx::query("DELETE FROM gate_server_routing WHERE server_uuid = $1").bind(id).execute(&mut *tx).await?,
        Some(r) => sqlx::query(
            "INSERT INTO gate_server_routing (server_uuid, routing) VALUES ($1, $2) \
             ON CONFLICT (server_uuid) DO UPDATE SET routing = $2",
        )
        .bind(id)
        .bind(r)
        .execute(&mut *tx)
        .await?,
    };
    let after = kinds::decisions(&mut tx, Some(&[id]), None).await?;
    let (queued, dequeued) = kinds::requeue(&mut tx, &before, &after).await?;
    tx.commit().await?;
    activity.log("server:hostname-routing.update", json!({ "server": id, "routing": routing })).await;
    ApiResponse::new_serialized(json!({ "routing": after.get(&id), "queued": queued, "dequeued": dequeued })).ok()
}
