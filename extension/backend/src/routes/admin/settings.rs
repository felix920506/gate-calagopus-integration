//! Extension settings.

use crate::{db, reconciler, settings};
use serde::Deserialize;
use serde_json::json;
use shared::models::admin_activity::GetAdminActivityLogger;
use shared::models::user::GetPermissionManager;
use shared::response::{ApiResponse, ApiResponseResult};
use shared::GetState;

use super::{bad, INFRA, READ};

pub(super) async fn get_settings(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let (token, general) = settings::load(&state).await?;
    let instance_id = db::instance_id(state.database.read()).await?;
    ApiResponse::new_serialized(json!({ "has_cloudflare_api_token": !token.is_empty(), "general": general, "instance_id": instance_id }))
        .ok()
}

#[derive(Deserialize)]
pub(super) struct SettingsPayload {
    /// `None` keeps the stored token, `""` clears it.
    cloudflare_api_token: Option<String>,
    general: Option<settings::GeneralSettings>,
}

pub(super) async fn put_settings(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(data): shared::Payload<SettingsPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    // validate against the current settings before touching them
    let (cur_token, cur_general) = settings::load(&state).await?;
    if let Some(g) = &data.general {
        // never send the stored token to an API base it was not entered for
        let base_changed = g.cloudflare_api_base.trim_end_matches('/') != cur_general.cloudflare_api_base.trim_end_matches('/');
        if base_changed && !cur_token.is_empty() && data.cloudflare_api_token.is_none() {
            return Err(bad("re-enter the Cloudflare API token (or clear it) when changing the API base"));
        }
        if !g.cloudflare_api_base.starts_with("https://") && !g.cloudflare_api_base.starts_with("http://") {
            return Err(bad("the Cloudflare API base must be an http(s) URL"));
        }
    }
    // before the settings lock: a running pass reads the settings while
    // holding the pass lock, so the other order could deadlock
    let hold = reconciler::hold_passes(&state).await?;
    let mut s = state.settings.get_mut().await?;
    let ext: &mut settings::ExtensionSettingsData = s.find_mut_extension_settings()?;
    if let Some(t) = &data.cloudflare_api_token {
        ext.cloudflare_api_token = t.trim().to_string();
    }
    if let Some(mut g) = data.general {
        g.setup_state = ext.general.setup_state.clone(); // changed only by setup/import
        g.sync_interval_secs = g.sync_interval_secs.clamp(5, 3600);
        ext.general = g;
    }
    s.save().await?; // releases the settings lock
    drop(hold);
    activity
        .log("settings:extensions:update", json!({ "extension": crate::model::PACKAGE, "token_changed": data.cloudflare_api_token.is_some() }))
        .await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}
