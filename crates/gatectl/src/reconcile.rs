//! gatectl glue around `gate-sync`: API clients from the config file and the
//! JSON state file that stands in for the extension's gateway columns.

use crate::config::Config;
use anyhow::Result;
use cloudflare_dns::CloudflareClient;
use gate_client::GateClient;
pub use gate_sync::*;
use std::collections::BTreeMap;

/// Last known facts per gateway (the extension keeps these in its tables).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct State {
    pub gateways: Memory,
}

impl State {
    pub fn load(path: &std::path::Path) -> State {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    pub fn save(&self, path: &std::path::Path) -> Result<()> {
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}

pub fn gate_clients(cfg: &Config) -> BTreeMap<String, GateClient> {
    cfg.gateways
        .iter()
        .map(|g| {
            let token = g.token_env.as_ref().and_then(|e| std::env::var(e).ok());
            (g.name.clone(), GateClient::new(&g.api_url, token))
        })
        .collect()
}

pub fn cloudflare(cfg: &Config) -> Option<CloudflareClient> {
    let c = cfg.cloudflare.as_ref()?;
    Some(CloudflareClient::new(&c.api_base, std::env::var(&c.token_env).unwrap_or_default()))
}
