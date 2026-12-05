//! Status, sync and the plan preview.

use crate::{db, kinds, reconciler, settings};
use serde::Deserialize;
use serde_json::json;
use shared::models::admin_activity::GetAdminActivityLogger;
use shared::models::user::GetPermissionManager;
use shared::response::{ApiResponse, ApiResponseResult};
use shared::GetState;
use uuid::Uuid;

use super::{MANAGE, READ};

pub(super) async fn status(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let db = state.database.read();
    let (token, general) = settings::load(&state).await?;
    let excluded: Vec<Uuid> = kinds::excluded(&mut *db.acquire().await?).await?.into_iter().collect();
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM gate_hostnames), \
         (SELECT count(*) FROM gate_pending_hostnames WHERE server_uuid <> ALL($1)), \
         (SELECT count(*) FROM gate_hostnames WHERE dns_state IN ('conflict','error'))",
    )
    .bind(&excluded)
    .fetch_one(db)
    .await?;
    ApiResponse::new_serialized(json!({
        "setup_state": general.setup_state,
        "cloudflare_configured": !token.is_empty(),
        "gateways": db::gateways(db).await?,
        "hostnames": counts.0,
        "pending": counts.1,
        "dns_problems": counts.2,
        "removal_limit": general.removal_limit,
        "last_pass": reconciler::last_pass(),
    }))
    .ok()
}

#[derive(Deserialize, Default)]
pub(super) struct SyncPayload {
    /// Carry out removals the removal limit held back.
    #[serde(default)]
    allow_removals: bool,
}

pub(super) async fn sync(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    body: Option<shared::Payload<SyncPayload>>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let allow_removals = body.map(|b| b.0.allow_removals).unwrap_or(false);
    let report = reconciler::run_pass(&state, reconciler::Mode { dry_run: false, allow_removals }).await?;
    if allow_removals {
        activity.log("gate-routing:sync.allow-removals", json!({ "held_before": report.held })).await;
    }
    ApiResponse::new_serialized(report).ok()
}

pub(super) async fn plan(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let report = reconciler::run_pass(&state, reconciler::Mode { dry_run: true, allow_removals: false }).await?;
    ApiResponse::new_serialized(report).ok()
}
