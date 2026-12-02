//! `GET /api/client/servers/{server}/gate-routing`: the server's hostnames,
//! read-only for users (D5: renaming involves DNS, so only admins change them).

use crate::{db, reconciler};
use serde::Serialize;
use shared::{
    models::{server::GetServer, user::GetPermissionManager, BaseModel},
    response::{ApiResponse, ApiResponseResult},
    GetState, State,
};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

#[derive(ToSchema, Serialize)]
struct ApiHostname {
    hostname: String,
    /// Every ingress gateway carries the hostname (players can connect).
    live: bool,
    /// pending | synced | conflict | error | external
    dns_state: String,
}

#[derive(ToSchema, Serialize)]
struct Response {
    hostnames: Vec<ApiHostname>,
    /// Waiting for an admin to assign a hostname.
    pending: bool,
    limit: i32,
}

#[utoipa::path(get, path = "/", responses(
    (status = OK, body = inline(Response)),
), params(
    ("server" = uuid::Uuid, description = "The server ID", example = "123e4567-e89b-12d3-a456-426614174000"),
))]
pub async fn route(state: GetState, permissions: GetPermissionManager, server: GetServer) -> ApiResponseResult {
    permissions.has_server_permission("hostnames.read")?;

    let db = state.database.read();
    let live = reconciler::last_pass().and_then(|l| l.report).map(|r| r.live_hostnames).unwrap_or_default();
    let hostnames = db::hostnames(db, Some(server.uuid), None)
        .await?
        .into_iter()
        .map(|h| ApiHostname { live: live.contains(&h.hostname), hostname: h.hostname, dns_state: h.dns_state })
        .collect();
    let pending: Option<(i64,)> = sqlx::query_as("SELECT 1::bigint FROM gate_pending_hostnames WHERE server_uuid = $1")
        .bind(server.uuid)
        .fetch_optional(db)
        .await?;
    let limit = server
        .parse_model_extension::<crate::model::ServerExtension>()
        .map(|e| e.gate_hostname_limit)
        .unwrap_or(1);

    ApiResponse::new_serialized(Response { hostnames, pending: pending.is_some(), limit }).ok()
}

pub fn router(state: &State) -> OpenApiRouter<State> {
    OpenApiRouter::new().routes(routes!(route)).with_state(state.clone())
}
