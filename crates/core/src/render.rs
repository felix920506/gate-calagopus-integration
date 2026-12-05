//! Renders the desired `lite.routes` list of every gateway.

use crate::graph::{Issue, Paths, Severity};
use crate::hostname::{glob_match, normalize_hostname, resolve_zone};
use crate::model::{PanelSnapshot, Topology};
use crate::route::{Fallback, FallbackVersion, LiteRoute};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RenderSettings {
    /// `{server}` and `{hostname}` are substituted.
    pub offline_motd: String,
    pub suspended_motd: String,
    pub installing_motd: String,
    /// Backend used when a hostname must answer pings but not accept joins.
    pub unreachable_backend: String,
    pub direct_cache_ping_ttl: String,
    /// TTL on gateway → gateway hops. Must stay negative (disabled): Gate
    /// keys its Lite ping cache by (backend address, protocol) without the
    /// virtual host, so every hostname forwarded to the same next hops would
    /// share one cached MOTD. Caching happens on the last hop instead, where
    /// the backend address is unique per server.
    pub chain_cache_ping_ttl: String,
    pub reserved_names: Vec<String>,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            offline_motd: "§7{server} §8- §coffline".into(),
            suspended_motd: "§7{server} §8- §csuspended".into(),
            installing_motd: "§7{server} §8- §einstalling".into(),
            unreachable_backend: "127.0.0.1:1".into(),
            direct_cache_ping_ttl: "10s".into(),
            chain_cache_ping_ttl: "-1s".into(),
            reserved_names: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "reason", rename_all = "lowercase")]
pub enum HostnameState {
    Routable,
    /// Valid, but no path exists (or the allocation has no routable address).
    Unroutable(String),
    /// Rejected by validation.
    Invalid(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct HostnamePlan {
    pub id: Uuid,
    pub hostname: String,
    pub server: Uuid,
    pub target: String,
    pub zone: Option<String>,
    pub backend: Option<String>,
    pub ingress: Vec<String>,
    pub carriers: BTreeSet<String>,
    pub state: HostnameState,
}

#[derive(Debug, Clone, Serialize)]
pub struct Rendered {
    pub routes: BTreeMap<String, Vec<LiteRoute>>,
    pub hostnames: Vec<HostnamePlan>,
    pub issues: Vec<Issue>,
    /// (gateway, hostname) → gateways it forwards that hostname to.
    #[serde(skip)]
    pub next_hops: BTreeMap<(String, String), Vec<String>>,
}

impl Rendered {
    pub fn plan(&self, hostname: &str) -> Option<&HostnamePlan> {
        self.hostnames.iter().find(|h| h.hostname == hostname)
    }
}

fn motd(template: &str, server: &str, hostname: &str) -> String {
    template.replace("{server}", server).replace("{hostname}", hostname)
}

fn fallback(text: String, version: &str) -> Fallback {
    Fallback {
        motd: Some(text),
        version: Some(FallbackVersion { name: version.into(), protocol: -1 }),
        ..Default::default()
    }
}

/// Host of the placeholder route. Gate refuses an empty route list, so a
/// gateway with nothing else to route gets this one route; `.invalid` never
/// resolves (RFC 2606), so no player sends it.
pub const PLACEHOLDER_HOST: &str = "unrouted.invalid";

/// The panel renders no catch-all: Gate closes a connection for a host no
/// route matches without answering, so a scanner learns nothing, while a
/// `*` route with a MOTD would announce a Minecraft server to any address.
/// This route only keeps the list valid, and has no fallback either.
pub fn placeholder_route() -> LiteRoute {
    LiteRoute::new(PLACEHOLDER_HOST, "127.0.0.1:1")
}

/// A catch-all the panel or its bootstrap templates used to write. Import
/// drops it instead of keeping it as the operator's own (see
/// [`placeholder_route`] for why there is no catch-all any more).
pub fn is_former_default_catch_all(r: &LiteRoute) -> bool {
    r.is_catch_all()
        && r.backend == ["127.0.0.1:1"]
        && r.fallback.as_ref().and_then(|f| f.motd.as_deref()).is_some_and(|m| m.starts_with("§cUnknown server address"))
}

pub fn render(topo: &Topology, panel: &PanelSnapshot, settings: &RenderSettings) -> Rendered {
    let mut issues = Vec::new();
    let mut plans = Vec::new();
    let mut paths = Paths::new(topo);
    let mut managed: BTreeMap<String, Vec<LiteRoute>> = BTreeMap::new();
    let mut next_hops = BTreeMap::new();
    let mut seen = BTreeSet::new();

    // Edge target names themselves are operator-managed; names under them are fine.
    let target_names: BTreeSet<String> =
        topo.targets.iter().map(|t| t.name.trim_end_matches('.').to_ascii_lowercase()).collect();

    let mut hostnames = topo.hostnames.clone();
    hostnames.sort_by(|a, b| a.hostname.cmp(&b.hostname));

    for h in &hostnames {
        let mut plan = HostnamePlan {
            id: h.id,
            hostname: h.hostname.clone(),
            server: h.server,
            target: h.target.clone(),
            zone: None,
            backend: None,
            ingress: vec![],
            carriers: BTreeSet::new(),
            state: HostnameState::Routable,
        };
        let invalid = |plan: &mut HostnamePlan, issues: &mut Vec<Issue>, why: String| {
            issues.push(Issue { severity: Severity::Error, subject: plan.hostname.clone(), message: why.clone() });
            plan.state = HostnameState::Invalid(why);
        };

        let name = match normalize_hostname(&h.hostname, &settings.reserved_names) {
            Ok(n) if target_names.contains(&n) => Err(format!("`{n}` is an edge target name")),
            Ok(n) => Ok(n),
            Err(e) => Err(e.to_string()),
        };
        let name = match name {
            Ok(n) => n,
            Err(e) => {
                // keep the zone so the DNS phase keeps (not deletes) its record
                let loose = h.hostname.trim().trim_end_matches('.').to_ascii_lowercase();
                plan.zone = resolve_zone(&loose, &topo.zones).map(|z| z.name.clone());
                invalid(&mut plan, &mut issues, e);
                plans.push(plan);
                continue;
            }
        };
        plan.hostname = name.clone();
        plan.zone = resolve_zone(&name, &topo.zones).map(|z| z.name.clone());
        if !seen.insert(name.clone()) {
            invalid(&mut plan, &mut issues, "duplicate hostname".into());
            plans.push(plan);
            continue;
        }
        let Some(server) = panel.servers.get(&h.server) else {
            invalid(&mut plan, &mut issues, format!("server {} does not exist", h.server));
            plans.push(plan);
            continue;
        };
        let Some(target) = topo.target(&h.target) else {
            invalid(&mut plan, &mut issues, format!("unknown edge target {}", h.target));
            plans.push(plan);
            continue;
        };
        plan.ingress = target.gateways.clone();
        if let Some(why) = &server.routing_excluded {
            plan.state = HostnameState::Unroutable(why.clone());
            plans.push(plan);
            continue;
        }

        let Some(alloc) = panel.effective_allocation(server, h.allocation) else {
            plan.state = HostnameState::Unroutable("server has no allocation".into());
            plans.push(plan);
            continue;
        };
        let Some(node) = panel.nodes.get(&alloc.node) else {
            plan.state = HostnameState::Unroutable("allocation's node is missing".into());
            plans.push(plan);
            continue;
        };
        let Some(addr) = panel.backend_address(alloc) else {
            plan.state = HostnameState::Unroutable(format!(
                "allocation {}:{} has no routable address; set gate_backend_host on node {}",
                alloc.ip, alloc.port, node.name
            ));
            plans.push(plan);
            continue;
        };
        plan.backend = Some(addr.clone());

        // every ingress gateway must reach the node
        let unreachable: Vec<&String> = target
            .gateways
            .iter()
            .filter(|g| paths.distance(g, node).is_none())
            .collect();
        if !unreachable.is_empty() {
            let why = format!(
                "{} cannot reach node {}",
                unreachable.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "),
                node.name
            );
            issues.push(Issue { severity: Severity::Warning, subject: name.clone(), message: why.clone() });
            plan.state = HostnameState::Unroutable(why);
            plans.push(plan);
            continue;
        }
        for g in &target.gateways {
            paths.carriers_from(g, node, &mut plan.carriers);
        }

        // static routes on carriers must not collide with or overlap this hostname
        let mut clash = None;
        for c in &plan.carriers {
            for sr in topo.static_routes.get(c).into_iter().flatten() {
                if sr.is_catch_all() {
                    continue;
                }
                if sr.host.iter().any(|p| glob_match(p, &name)) {
                    clash = Some(format!("overlaps static route {:?} on {c}", sr.host));
                }
            }
        }
        if let Some(why) = clash {
            invalid(&mut plan, &mut issues, why);
            plans.push(plan);
            continue;
        }

        let fb = h.overrides.fallback.clone().unwrap_or_else(|| {
            fallback(motd(&settings.offline_motd, &server.name, &name), "Offline")
        });
        for c in plan.carriers.clone() {
            let dist = paths.distance(&c, node).unwrap_or(0);
            let route = if dist == 0 {
                let (backend, fb) = match (server.suspended, server.status) {
                    (true, _) => (
                        settings.unreachable_backend.clone(),
                        fallback(motd(&settings.suspended_motd, &server.name, &name), "Suspended"),
                    ),
                    (false, Some(_)) => (
                        settings.unreachable_backend.clone(),
                        fallback(motd(&settings.installing_motd, &server.name, &name), "Installing"),
                    ),
                    _ => (addr.clone(), fb.clone()),
                };
                let mut r = LiteRoute::new(name.clone(), backend);
                r.fallback = Some(fb);
                r.cache_ping_ttl = Some(
                    h.overrides.cache_ping_ttl.clone().unwrap_or_else(|| settings.direct_cache_ping_ttl.clone()),
                );
                r.proxy_protocol = h.overrides.proxy_protocol;
                r.tcp_shield_real_ip = h.overrides.tcp_shield_real_ip;
                r
            } else {
                let hops = paths.next_hops(&c, node);
                next_hops.insert(
                    (c.clone(), name.clone()),
                    hops.iter().map(|g| g.name.clone()).collect::<Vec<_>>(),
                );
                let mut r = LiteRoute::new(name.clone(), String::new());
                r.backend = hops.iter().map(|g| g.upstream_address.clone()).collect();
                if r.backend.len() > 1 {
                    r.strategy = Some("sequential".into());
                }
                // D14: every hop goes to a proxy-mode gateway.
                r.proxy_protocol = true;
                r.modify_virtual_host = false;
                r.cache_ping_ttl = Some(settings.chain_cache_ping_ttl.clone());
                r.fallback = Some(fb.clone());
                r
            };
            managed.entry(c).or_default().push(route);
        }
        plans.push(plan);
    }

    let mut routes = BTreeMap::new();
    for g in &topo.gateways {
        let mut list = managed.remove(&g.name).unwrap_or_default();
        list.sort_by(|a, b| a.host.cmp(&b.host));
        for sr in topo.static_routes.get(&g.name).into_iter().flatten() {
            if !sr.is_catch_all() {
                list.push(sr.clone());
            }
        }
        // only a catch-all the operator kept on import (D19)
        if let Some(c) = topo.catch_all.get(&g.name) {
            list.push(c.clone());
        }
        if list.is_empty() {
            list.push(placeholder_route());
        }
        routes.insert(g.name.clone(), list);
    }

    issues.sort();
    Rendered { routes, hostnames: plans, issues, next_hops }
}
