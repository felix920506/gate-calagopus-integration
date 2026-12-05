//! Data model: the routing topology (owned by the integration) and the panel
//! snapshot (read from Calagopus).

use crate::route::{Fallback, LiteRoute};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use uuid::Uuid;

pub type GatewayName = String;

/// Inbound mode of a gateway (design decision D12): a Gate instance either
/// accepts only direct player connections or only PROXY-protocol connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InboundMode {
    Direct,
    Proxy,
}

/// Whether the integration may write to the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GatewayMode {
    /// Read-only: diffs are computed but never applied.
    #[default]
    Observe,
    /// The integration owns the gateway's entire `lite.routes` list.
    Managed,
}

/// The set of nodes a gateway can dial directly.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reach {
    #[default]
    None,
    All,
    Some {
        #[serde(default)]
        nodes: Vec<Uuid>,
        #[serde(default)]
        locations: Vec<Uuid>,
    },
}

impl Reach {
    pub fn contains(&self, node: &Node) -> bool {
        match self {
            Reach::None => false,
            Reach::All => true,
            Reach::Some { nodes, locations } => {
                nodes.contains(&node.uuid) || locations.contains(&node.location)
            }
        }
    }
}

/// Facts read from the gateway's live config (restart-required settings that
/// the operator owns; the integration only validates them).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Detected {
    pub gate_version: Option<String>,
    pub lite_enabled: bool,
    pub inbound_mode: InboundMode,
    pub trusted_proxies: Vec<IpNet>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Gateway {
    pub name: GatewayName,
    /// `host:port` other gateways dial to reach this one.
    pub upstream_address: String,
    /// Source addresses of this gateway's outbound connections.
    #[serde(default)]
    pub egress_ips: Vec<IpAddr>,
    #[serde(default)]
    pub reach: Reach,
    #[serde(default)]
    pub mode: GatewayMode,
    /// Filled from `GetConfig`; `None` until the gateway has been probed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected: Option<Detected>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub from: GatewayName,
    pub to: GatewayName,
    /// Lower is preferred among next hops at the same distance.
    #[serde(default)]
    pub priority: i32,
}

/// Operator-managed DNS name whose A/AAAA records point at ingress gateways.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeTarget {
    pub name: String,
    pub gateways: Vec<GatewayName>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Zone {
    /// Name below which hostnames are managed (may be below the CF zone apex).
    pub name: String,
    pub cf_zone_id: String,
    pub default_target: String,
}

/// Per-hostname options applied on the last hop (gateway → Minecraft server).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Fallback>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_ping_ttl: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tcp_shield_real_ip: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub proxy_protocol: bool,
}

impl RouteOverrides {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hostname {
    pub id: Uuid,
    pub server: Uuid,
    pub hostname: String,
    pub target: String,
    /// `None` = follow the server's primary allocation.
    #[serde(default)]
    pub allocation: Option<Uuid>,
    #[serde(default)]
    pub overrides: RouteOverrides,
    /// Set by import: an existing unmanaged record at this name may be
    /// adopted (CNAME) or converted (A/AAAA → CNAME).
    #[serde(default)]
    pub adopt_dns: bool,
}

/// Everything the integration owns.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Topology {
    pub gateways: Vec<Gateway>,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub targets: Vec<EdgeTarget>,
    #[serde(default)]
    pub zones: Vec<Zone>,
    #[serde(default)]
    pub hostnames: Vec<Hostname>,
    /// Verbatim routes kept per gateway (e.g. imported globs), rendered after
    /// managed hostnames and before any kept catch-all.
    #[serde(default)]
    pub static_routes: BTreeMap<GatewayName, Vec<LiteRoute>>,
    /// A catch-all kept from an import (D19); the panel writes none itself.
    #[serde(default)]
    pub catch_all: BTreeMap<GatewayName, LiteRoute>,
}

impl Topology {
    pub fn gateway(&self, name: &str) -> Option<&Gateway> {
        self.gateways.iter().find(|g| g.name == name)
    }
    pub fn target(&self, name: &str) -> Option<&EdgeTarget> {
        self.targets.iter().find(|t| t.name == name)
    }
    pub fn links_from<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Link> + 'a {
        self.links.iter().filter(move |l| l.from == name)
    }
    pub fn links_to<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Link> + 'a {
        self.links.iter().filter(move |l| l.to == name)
    }
    /// Gateways that appear in at least one edge target.
    pub fn is_ingress(&self, name: &str) -> bool {
        self.targets.iter().any(|t| t.gateways.iter().any(|g| g == name))
    }
}

// ---- panel snapshot -------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Node {
    pub uuid: Uuid,
    pub name: String,
    pub location: Uuid,
    #[serde(default)]
    pub gate_backend_host: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Allocation {
    pub uuid: Uuid,
    pub node: Uuid,
    pub ip: IpAddr,
    #[serde(default)]
    pub ip_alias: Option<String>,
    pub port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ServerStatus {
    Installing,
    InstallFailed,
    RestoringBackup,
    BackupRestoreFailed,
    /// A status this build does not know. Every panel status means the
    /// server is not running normally (normal is no status), so it is
    /// treated like an install: not routed to.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Server {
    pub uuid: Uuid,
    /// 8 hex chars, as displayed by Calagopus.
    pub uuid_short: String,
    pub name: String,
    pub node: Uuid,
    pub primary_allocation: Option<Uuid>,
    #[serde(default)]
    pub allocations: Vec<Uuid>,
    #[serde(default)]
    pub suspended: bool,
    #[serde(default)]
    pub status: Option<ServerStatus>,
    /// Set when an admin excluded this server (or its egg) from hostname
    /// routing (D16): its hostnames are unroutable, with this reason.
    /// Exclusion by automatic detection alone does not set it.
    #[serde(default)]
    pub routing_excluded: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PanelSnapshot {
    pub nodes: HashMap<Uuid, Node>,
    pub allocations: HashMap<Uuid, Allocation>,
    pub servers: HashMap<Uuid, Server>,
}

impl PanelSnapshot {
    /// The allocation a hostname routes to: the pinned one if it still belongs
    /// to the server, otherwise the primary.
    pub fn effective_allocation(&self, server: &Server, pinned: Option<Uuid>) -> Option<&Allocation> {
        pinned
            .filter(|p| server.allocations.contains(p))
            .or(server.primary_allocation)
            .and_then(|a| self.allocations.get(&a))
    }

    /// Address a gateway dials for an allocation, or `None` if not routable.
    pub fn backend_address(&self, alloc: &Allocation) -> Option<String> {
        let node = self.nodes.get(&alloc.node)?;
        let host = node
            .gate_backend_host
            .clone()
            .filter(|h| !h.is_empty())
            .or_else(|| alloc.ip_alias.clone().filter(|h| !h.is_empty()))
            .or_else(|| {
                (!alloc.ip.is_unspecified() && !alloc.ip.is_loopback()).then(|| alloc.ip.to_string())
            })?;
        Some(join_host_port(&host, alloc.port))
    }

    pub fn find_server(&self, key: &str) -> Option<&Server> {
        let key_l = key.to_ascii_lowercase();
        if let Ok(u) = key.parse::<Uuid>() {
            if let Some(s) = self.servers.get(&u) {
                return Some(s);
            }
        }
        self.servers
            .values()
            .find(|s| s.uuid_short == key_l)
            .or_else(|| {
                let mut by_name = self.servers.values().filter(|s| s.name.eq_ignore_ascii_case(key));
                match (by_name.next(), by_name.next()) {
                    (Some(s), None) => Some(s),
                    _ => None,
                }
            })
    }
}

pub fn join_host_port(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}
