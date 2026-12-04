//! Extension settings: the Cloudflare token (encrypted) plus one JSON blob
//! for everything else.

use gate_routing_core::render::RenderSettings;
use serde::{Deserialize, Serialize};
use shared::extensions::settings::{
    ExtensionSettings, SettingsDeserializeExt, SettingsDeserializer, SettingsSerializeExt, SettingsSerializer,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralSettings {
    /// Base URL of the Cloudflare v4 API (overridable for testing).
    pub cloudflare_api_base: String,
    /// Minutes a new server waits for an admin before a hostname is
    /// generated from its short id. 0 = wait for an admin forever.
    pub hostname_grace_minutes: i64,
    /// Seconds between background reconcile passes.
    pub sync_interval_secs: u64,
    /// Ask Gate to write applied routes back to its config file.
    pub persist: bool,
    /// Most hostnames a gateway, or DNS records a zone, may lose in one
    /// background pass; larger removals wait for an admin's confirmation.
    pub removal_limit: usize,
    /// `unconfigured` until an admin chooses "start from scratch" or commits an import.
    pub setup_state: String,
    /// MOTDs, ping cache TTLs and reserved names used when rendering routes.
    pub render: RenderSettings,
    /// Which kinds of fallback channel the panel may use (D18).
    pub fallbacks: FallbackPolicy,
}

/// Panel-wide switches per fallback kind (D18). A switched-off kind is never
/// used, and a gateway cannot be given a new fallback of that kind; stored
/// configurations are kept, so switching it back on restores them.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FallbackPolicy {
    /// A fallback with a Cloudflare Access service token: a Cloudflare Tunnel.
    pub cloudflare_tunnel: bool,
    /// A fallback without one: a public HTTPS port on the gateway.
    pub public_https: bool,
}

impl Default for FallbackPolicy {
    fn default() -> Self {
        Self { cloudflare_tunnel: true, public_https: true }
    }
}

impl FallbackPolicy {
    pub fn allows(&self, kind: &str) -> bool {
        match kind {
            crate::db::CLOUDFLARE_TUNNEL => self.cloudflare_tunnel,
            _ => self.public_https,
        }
    }

    /// Why a gateway's configured fallback is not used, if it is not.
    pub fn off_reason(&self, g: &crate::db::GatewayRow) -> Option<String> {
        let kind = g.fallback_kind.as_deref()?;
        if !g.fallback_enabled {
            Some("turned off for this gateway".into())
        } else if !self.allows(kind) {
            Some(format!("{} fallbacks are turned off in Settings", crate::db::kind_label(kind)))
        } else {
            None
        }
    }
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            cloudflare_api_base: cloudflare_dns::DEFAULT_API_BASE.to_string(),
            hostname_grace_minutes: 15,
            sync_interval_secs: 30,
            persist: true,
            removal_limit: 10,
            setup_state: "unconfigured".into(),
            render: RenderSettings::default(),
            fallbacks: FallbackPolicy::default(),
        }
    }
}

pub struct ExtensionSettingsData {
    pub cloudflare_api_token: String,
    pub general: GeneralSettings,
}

#[async_trait::async_trait]
impl SettingsSerializeExt for ExtensionSettingsData {
    async fn serialize(&self, serializer: SettingsSerializer) -> Result<SettingsSerializer, anyhow::Error> {
        Ok(serializer
            .write_raw_encrypted_setting("cloudflare_api_token", self.cloudflare_api_token.as_str())
            .await?
            .write_serde_setting("general", &self.general)?)
    }
}

pub struct ExtensionSettingsDataDeserializer;

#[async_trait::async_trait]
impl SettingsDeserializeExt for ExtensionSettingsDataDeserializer {
    async fn deserialize_boxed(&self, deserializer: SettingsDeserializer<'_>) -> Result<ExtensionSettings, anyhow::Error> {
        // Never fail: a failing deserializer marks the extension as failed to start.
        let cloudflare_api_token = deserializer
            .read_raw_encrypted_setting("cloudflare_api_token")
            .await
            .ok()
            .flatten()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let general = deserializer
            .read_serde_setting::<Option<GeneralSettings>>("general")
            .ok()
            .flatten()
            .unwrap_or_default();
        Ok(Box::new(ExtensionSettingsData { cloudflare_api_token, general }))
    }
}

/// Snapshot of the current settings.
pub async fn load(state: &shared::State) -> Result<(String, GeneralSettings), anyhow::Error> {
    let settings = state.settings.get().await?;
    let ext: &ExtensionSettingsData = settings.find_extension_settings()?;
    Ok((ext.cloudflare_api_token.clone(), ext.general.clone()))
}
