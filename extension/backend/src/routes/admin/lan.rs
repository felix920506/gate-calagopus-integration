//! The panel's LAN client certificate (D17).

use crate::{lan, reconciler};
use serde::Deserialize;
use serde_json::json;
use shared::models::admin_activity::GetAdminActivityLogger;
use shared::models::user::GetPermissionManager;
use shared::response::{ApiResponse, ApiResponseResult};
use shared::GetState;

use super::{bad, INFRA};

pub(super) async fn lan_status(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    ApiResponse::new_serialized(lan::status(&state).await?).ok()
}

pub(super) async fn lan_create_next(state: GetState, permissions: GetPermissionManager, activity: GetAdminActivityLogger) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    lan::create_next(&state).await?;
    activity.log("gate-routing:lan.client.next", json!({})).await;
    ApiResponse::new_serialized(lan::status(&state).await?).ok()
}

pub(super) async fn lan_drop_next(state: GetState, permissions: GetPermissionManager, activity: GetAdminActivityLogger) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    lan::drop_next(&state).await?;
    activity.log("gate-routing:lan.client.drop-next", json!({})).await;
    ApiResponse::new_serialized(lan::status(&state).await?).ok()
}

pub(super) async fn lan_promote(state: GetState, permissions: GetPermissionManager, activity: GetAdminActivityLogger) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    if !lan::promote(&state).await? {
        return Err(bad("there is no next client certificate to switch to"));
    }
    activity.log("gate-routing:lan.client.promote", json!({})).await;
    reconciler::kick();
    ApiResponse::new_serialized(lan::status(&state).await?).ok()
}

#[derive(Deserialize)]
pub(super) struct FetchPayload {
    url: String,
}

/// Fetches the certificate a gateway presents, for an admin to compare with
/// what `lan-tls.sh` printed on the gateway. Nothing is stored.
pub(super) async fn lan_fetch(_state: GetState, permissions: GetPermissionManager, shared::Payload(p): shared::Payload<FetchPayload>) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    gate_client::check_api_url(&p.url).map_err(|e| bad(format!("url: {e}")))?;
    let pem = gate_client::fetch_certificate(&p.url).await.map_err(|e| bad(format!("cannot fetch the certificate: {e}")))?;
    let fingerprint = gate_client::tls::fingerprints(&pem).ok().and_then(|f| f.into_iter().next());
    ApiResponse::new_serialized(json!({ "pem": pem, "fingerprint": fingerprint })).ok()
}
