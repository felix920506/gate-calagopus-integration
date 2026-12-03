//! `gatectl.yaml`: the prototype's stand-in for the extension's tables.

use anyhow::{bail, Context, Result};
use gate_routing_core::hostname::resolve_zone;
use gate_routing_core::model::*;
use gate_routing_core::render::RenderSettings;
use gate_routing_core::route::LiteRoute;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub panel: PanelSource,
    /// Where last-known gateway facts are kept (default: next to the config).
    #[serde(default)]
    pub state_file: Option<String>,
    #[serde(default)]
    pub cloudflare: Option<CloudflareConfig>,
    #[serde(default)]
    pub settings: Settings,
    pub gateways: Vec<GatewayConfig>,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub targets: Vec<EdgeTarget>,
    #[serde(default)]
    pub zones: Vec<Zone>,
    #[serde(default)]
    pub hostnames: Vec<HostnameConfig>,
    #[serde(default)]
    pub static_routes: BTreeMap<String, Vec<LiteRoute>>,
    #[serde(default)]
    pub catch_all: BTreeMap<String, LiteRoute>,
}

/// Exactly one of the two must be set.
#[derive(Debug, Clone, Deserialize)]
pub struct PanelSource {
    /// Calagopus Postgres (read-only queries).
    #[serde(default)]
    pub database_url: Option<String>,
    /// YAML-serialised `PanelSnapshot` (plus `locations: {name: uuid}`).
    #[serde(default)]
    pub fixture: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CloudflareConfig {
    #[serde(default = "default_cf_base")]
    pub api_base: String,
    pub token_env: String,
    /// Tags this installation's records (`calagopus-gate:<instance>:<id>`);
    /// records with another instance's tag are never touched.
    #[serde(default = "default_instance")]
    pub instance: String,
}
fn default_instance() -> String {
    "gatectl".to_string()
}
fn default_cf_base() -> String {
    cloudflare_dns::DEFAULT_API_BASE.to_string()
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(flatten)]
    pub render: RenderSettings,
    /// Pass `persist: true` to ApplyConfig.
    pub persist: Option<bool>,
    /// Most hostnames a gateway, or records a zone, may lose in one `apply`
    /// before it holds them back (`--allow-removals` overrides). Default 10.
    pub removal_limit: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GatewayConfig {
    pub name: String,
    pub api_url: String,
    /// HTTPS fallback, used only when `api_url` cannot be reached.
    #[serde(default)]
    pub api_fallback_url: Option<String>,
    #[serde(default)]
    pub token_env: Option<String>,
    /// Cloudflare Access service token for the fallback, from these env vars.
    #[serde(default)]
    pub access_client_id_env: Option<String>,
    #[serde(default)]
    pub access_client_secret_env: Option<String>,
    pub upstream_address: String,
    #[serde(default)]
    pub egress_ips: Vec<IpAddr>,
    #[serde(default)]
    pub reach: ReachConfig,
    #[serde(default)]
    pub mode: GatewayMode,
}

/// `none`, `all`, or `{nodes: [...], locations: [...]}` with node/location
/// names or uuids (resolved against the panel).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ReachConfig {
    Keyword(String),
    Some {
        #[serde(default)]
        nodes: Vec<String>,
        #[serde(default)]
        locations: Vec<String>,
    },
}

impl Default for ReachConfig {
    fn default() -> Self {
        ReachConfig::Keyword("none".into())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostnameConfig {
    pub hostname: String,
    /// Server uuid, 8-char short id, or unique name.
    pub server: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocation: Option<Uuid>,
    #[serde(default, skip_serializing_if = "RouteOverrides::is_empty")]
    pub overrides: RouteOverrides,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adopt_dns: bool,
}

pub fn load(path: &Path) -> Result<Config> {
    let raw = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let cfg: Config = serde_yaml::from_str(&raw).with_context(|| format!("parsing {}", path.display()))?;
    if let Some(c) = &cfg.cloudflare {
        if !gate_routing_core::dns::valid_instance(&c.instance) {
            bail!("cloudflare.instance must be 1-32 characters of a-z, 0-9 and '-'");
        }
    }
    Ok(cfg)
}

pub struct Locations {
    pub by_name: BTreeMap<String, Uuid>,
}

impl Config {
    pub fn persist(&self) -> bool {
        self.settings.persist.unwrap_or(true)
    }

    /// Builds the core `Topology` (without `detected`, which comes from probing).
    pub fn topology(&self, panel: &PanelSnapshot, locations: &Locations) -> Result<Topology> {
        let mut gateways = Vec::new();
        for g in &self.gateways {
            let reach = match &g.reach {
                ReachConfig::Keyword(k) if k == "none" => Reach::None,
                ReachConfig::Keyword(k) if k == "all" => Reach::All,
                ReachConfig::Keyword(k) => bail!("gateway {}: reach must be none, all or a map, got {k}", g.name),
                ReachConfig::Some { nodes, locations: locs } => {
                    let mut n_ids = Vec::new();
                    for n in nodes {
                        let id = panel
                            .nodes
                            .values()
                            .find(|x| x.name == *n || x.uuid.to_string() == *n)
                            .map(|x| x.uuid)
                            .with_context(|| format!("gateway {}: unknown node {n}", g.name))?;
                        n_ids.push(id);
                    }
                    let mut l_ids = Vec::new();
                    for l in locs {
                        let id = locations
                            .by_name
                            .get(l)
                            .copied()
                            .or_else(|| l.parse().ok())
                            .with_context(|| format!("gateway {}: unknown location {l}", g.name))?;
                        l_ids.push(id);
                    }
                    Reach::Some { nodes: n_ids, locations: l_ids }
                }
            };
            gateways.push(Gateway {
                name: g.name.clone(),
                upstream_address: g.upstream_address.clone(),
                egress_ips: g.egress_ips.clone(),
                reach,
                mode: g.mode,
                detected: None,
            });
        }
        let mut hostnames = Vec::new();
        for h in &self.hostnames {
            let name = h.hostname.trim().trim_end_matches('.').to_ascii_lowercase();
            let server = panel.find_server(&h.server).map(|s| s.uuid).unwrap_or(Uuid::nil());
            let target = match &h.target {
                Some(t) => t.clone(),
                None => match resolve_zone(&name, &self.zones) {
                    Some(z) => z.default_target.clone(),
                    None => bail!("hostname {name}: no target given and not inside a configured zone"),
                },
            };
            hostnames.push(Hostname {
                id: hostname_id(&name),
                server,
                hostname: name,
                target,
                allocation: h.allocation,
                overrides: h.overrides.clone(),
                adopt_dns: h.adopt_dns,
            });
        }
        Ok(Topology {
            gateways,
            links: self.links.clone(),
            targets: self.targets.clone(),
            zones: self.zones.clone(),
            hostnames,
            static_routes: self.static_routes.clone(),
            catch_all: self.catch_all.clone(),
        })
    }
}

/// Deterministic hostname id (used as the DNS ownership tag) for hostnames
/// defined in a config file rather than a database.
pub fn hostname_id(hostname: &str) -> Uuid {
    const NS: Uuid = Uuid::from_u128(0x6a4f_0c7e_3b1d_4e7a_9c2f_5d8b_1e3a_7c90);
    Uuid::new_v5(&NS, hostname.to_ascii_lowercase().as_bytes())
}
