//! gatectl glue around `gate-sync`: API clients from the config file and the
//! JSON state file that stands in for the extension's gateway columns.

use crate::config::Config;
use anyhow::Result;
use cloudflare_dns::CloudflareClient;
use gate_client::{Endpoint, GateClient};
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
    let mut out = BTreeMap::new();
    for g in &cfg.gateways {
        let token = g.token_env.as_ref().and_then(|e| std::env::var(e).ok());
        let env = |v: &Option<String>| v.as_ref().and_then(|e| std::env::var(e).ok());
        let fallback = g.api_fallback_url.as_deref().map(|u| {
            let ep = Endpoint::new(u);
            match (env(&g.access_client_id_env), env(&g.access_client_secret_env)) {
                (Some(id), Some(secret)) => ep.cloudflare_access(&id, &secret),
                _ => ep,
            }
        });
        match GateClient::with_endpoints(Endpoint::new(&g.api_url), fallback, token) {
            Ok(c) => {
                out.insert(g.name.clone(), c);
            }
            Err(e) => eprintln!("warning: {}: cannot create API client: {e}", g.name),
        }
    }
    out
}

pub fn cloudflare(cfg: &Config) -> Option<CloudflareClient> {
    let c = cfg.cloudflare.as_ref()?;
    match CloudflareClient::new(&c.api_base, std::env::var(&c.token_env).unwrap_or_default()) {
        Ok(cf) => Some(cf),
        Err(e) => {
            eprintln!("warning: cannot create Cloudflare client: {e}");
            None
        }
    }
}

pub fn instance(cfg: &Config) -> &str {
    cfg.cloudflare.as_ref().map(|c| c.instance.as_str()).unwrap_or("gatectl")
}
