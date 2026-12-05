//! Import of an existing Gate Lite setup: classifies the live routes of every
//! registered gateway into managed hostnames, static routes, catch-alls and
//! rows that need operator attention.

use crate::graph::Paths;
use crate::hostname::{glob_match, normalize_hostname};
use crate::model::{InboundMode, PanelSnapshot, RouteOverrides, Topology};
use crate::route::LiteRoute;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct ImportedHostname {
    pub hostname: String,
    pub server: Uuid,
    pub server_name: String,
    /// `None` when the route pointed at the server's primary allocation.
    pub allocation: Option<Uuid>,
    pub target: String,
    pub overrides: RouteOverrides,
    /// Ingress gateways the hostname was found on.
    pub seen_on: Vec<String>,
    /// Every gateway the live config sends this hostname through.
    pub live_path: BTreeSet<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StaticRow {
    pub route: LiteRoute,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SkipKind {
    /// An earlier route on the same gateway already matches; the route is dead.
    Shadowed,
    /// Violates a design rule; the operator must fix the live setup first.
    Blocked,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkippedRow {
    pub gateway: String,
    pub host: String,
    pub kind: SkipKind,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportPlan {
    pub hostnames: Vec<ImportedHostname>,
    pub statics: BTreeMap<String, Vec<StaticRow>>,
    pub catch_alls: BTreeMap<String, LiteRoute>,
    pub skipped: Vec<SkippedRow>,
}

impl ImportPlan {
    pub fn is_committable(&self) -> bool {
        !self.skipped.iter().any(|s| matches!(s.kind, SkipKind::Blocked))
    }
}

#[derive(Debug, Clone)]
enum Class {
    Server { server: Uuid, allocation: Uuid, overrides: RouteOverrides },
    Hop { to: Vec<String> },
}

enum Backend {
    Alloc(Uuid /*server*/, Uuid /*alloc*/),
    Gateway(String),
    /// The address belongs to allocations of more than one server (two
    /// nodes with the same private address, say): never guessed.
    Ambiguous(String),
    Unknown,
}

fn split_host_port(s: &str) -> Option<(String, u16)> {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('[') {
        let (h, p) = rest.split_once("]:")?;
        return Some((h.to_string(), p.parse().ok()?));
    }
    let (h, p) = s.rsplit_once(':')?;
    Some((h.to_ascii_lowercase(), p.parse().ok()?))
}

/// Input for one gateway: its routes as read from `GetConfig` (or a file).
pub struct GatewayRoutes<'a> {
    pub gateway: &'a str,
    pub routes: &'a [LiteRoute],
}

pub fn classify(
    topo: &Topology,
    panel: &PanelSnapshot,
    live: &[GatewayRoutes<'_>],
    resolve: &dyn Fn(&str) -> Vec<IpAddr>,
) -> ImportPlan {
    let mut plan = ImportPlan::default();

    // allocation lookup: (host, port) -> every (server, allocation) there
    let mut alloc_index: BTreeMap<(String, u16), BTreeSet<(Uuid, Uuid)>> = BTreeMap::new();
    for s in panel.servers.values() {
        for a in &s.allocations {
            let Some(al) = panel.allocations.get(a) else { continue };
            let mut keys = vec![al.ip.to_string()];
            if let Some(alias) = &al.ip_alias {
                keys.push(alias.to_ascii_lowercase());
            }
            if let Some(n) = panel.nodes.get(&al.node) {
                if let Some(h) = &n.gate_backend_host {
                    keys.push(h.to_ascii_lowercase());
                }
            }
            for k in keys {
                alloc_index.entry((k, al.port)).or_default().insert((s.uuid, *a));
            }
        }
    }
    let upstreams: BTreeMap<String, String> = topo
        .gateways
        .iter()
        .map(|g| (g.upstream_address.to_ascii_lowercase(), g.name.clone()))
        .collect();

    let classify_backend = |b: &str| -> Backend {
        if let Some(g) = upstreams.get(&b.trim().to_ascii_lowercase()) {
            return Backend::Gateway(g.clone());
        }
        let Some((host, port)) = split_host_port(b) else { return Backend::Unknown };
        let mut found: BTreeSet<(Uuid, Uuid)> = alloc_index.get(&(host.clone(), port)).cloned().unwrap_or_default();
        if found.is_empty() && host.parse::<IpAddr>().is_err() {
            for ip in resolve(&host) {
                found.extend(alloc_index.get(&(ip.to_string(), port)).into_iter().flatten().copied());
            }
        }
        let servers: BTreeSet<Uuid> = found.iter().map(|(s, _)| *s).collect();
        match (found.len(), servers.len()) {
            (0, _) => Backend::Unknown,
            (1, _) => {
                let (s, a) = *found.iter().next().unwrap();
                Backend::Alloc(s, a)
            }
            (_, n) => Backend::Ambiguous(format!(
                "backend {b} matches allocations of {n} server(s) ({}); set the nodes' backend host to tell them apart",
                found.iter().map(|(s, _)| s.to_string()).collect::<Vec<_>>().join(", ")
            )),
        }
    };

    // pass 1: per-gateway classification
    let mut classes: BTreeMap<(String, String), Class> = BTreeMap::new();
    for gr in live {
        let gw = gr.gateway;
        let mut earlier: Vec<&LiteRoute> = Vec::new();
        for route in gr.routes {
            // panel-owned: the placeholder, and the catch-all older versions wrote
            if route.is_placeholder() || crate::render::is_former_default_catch_all(route) {
                continue;
            }
            if route.is_catch_all() {
                plan.catch_alls.insert(gw.to_string(), route.clone());
                earlier.push(route);
                continue;
            }
            let mut kept_static = false;
            let mut keep_static = |plan: &mut ImportPlan, reason: &str| {
                if !kept_static {
                    plan.statics.entry(gw.to_string()).or_default().push(StaticRow { route: route.clone(), reason: reason.into() });
                    kept_static = true;
                }
            };
            for host in &route.host {
                let lhost = host.to_ascii_lowercase();
                if let Some(prev) = earlier.iter().find(|r| r.host.iter().any(|p| glob_match(p, &lhost))) {
                    plan.skipped.push(SkippedRow {
                        gateway: gw.into(),
                        host: lhost.clone(),
                        kind: SkipKind::Shadowed,
                        reason: format!("already matched by earlier route {:?}", prev.host),
                    });
                    continue;
                }
                if lhost.contains(['*', '?']) {
                    keep_static(&mut plan, "wildcard host");
                    continue;
                }
                if normalize_hostname(&lhost, &[]).is_err() {
                    keep_static(&mut plan, "host is not a valid DNS name");
                    continue;
                }
                let backends: Vec<Backend> = route.backend.iter().map(|b| classify_backend(b)).collect();
                if let Some(why) = backends.iter().find_map(|b| match b { Backend::Ambiguous(w) => Some(w.clone()), _ => None }) {
                    plan.skipped.push(SkippedRow { gateway: gw.into(), host: lhost.clone(), kind: SkipKind::Blocked, reason: why });
                    continue;
                }
                let gws: Vec<String> = backends.iter().filter_map(|b| match b { Backend::Gateway(g) => Some(g.clone()), _ => None }).collect();
                if !gws.is_empty() && gws.len() == backends.len() {
                    let mut problems = Vec::new();
                    if route.modify_virtual_host {
                        problems.push("modifyVirtualHost would rewrite the hostname before the next gateway".to_string());
                    }
                    if !route.proxy_protocol {
                        problems.push("hop does not send PROXY protocol (player IPs would be lost, D14)".to_string());
                    }
                    for g in &gws {
                        if let Some(d) = topo.gateway(g).and_then(|g| g.detected.as_ref()) {
                            if d.inbound_mode == InboundMode::Direct {
                                problems.push(format!("forwards to direct-mode gateway {g} (D14)"));
                            }
                        }
                    }
                    if problems.is_empty() {
                        classes.insert((gw.to_string(), lhost.clone()), Class::Hop { to: gws });
                    } else {
                        plan.skipped.push(SkippedRow { gateway: gw.into(), host: lhost.clone(), kind: SkipKind::Blocked, reason: problems.join("; ") });
                    }
                    continue;
                }
                let allocs: BTreeSet<(Uuid, Uuid)> = backends
                    .iter()
                    .filter_map(|b| match b { Backend::Alloc(s, a) => Some((*s, *a)), _ => None })
                    .collect();
                if allocs.len() == 1 && backends.len() == 1 && !route.modify_virtual_host {
                    let (server, allocation) = *allocs.iter().next().unwrap();
                    let overrides = RouteOverrides {
                        fallback: route.fallback.clone(),
                        cache_ping_ttl: route.cache_ping_ttl.clone(),
                        tcp_shield_real_ip: route.tcp_shield_real_ip,
                        proxy_protocol: route.proxy_protocol,
                    };
                    classes.insert((gw.to_string(), lhost.clone()), Class::Server { server, allocation, overrides });
                    continue;
                }
                let reason = if !gws.is_empty() {
                    "mixes gateway and non-gateway backends"
                } else if allocs.len() > 1 || backends.len() > 1 {
                    "several backends"
                } else if route.modify_virtual_host {
                    "modifyVirtualHost"
                } else {
                    "backend is not a known allocation or gateway"
                };
                keep_static(&mut plan, reason);
            }
            earlier.push(route);
        }
    }

    // pass 2: resolve hostnames from ingress gateways through hops
    fn follow(
        classes: &BTreeMap<(String, String), Class>,
        gw: &str,
        host: &str,
        path: &mut BTreeSet<String>,
        depth: u32,
    ) -> Result<(Uuid, Uuid, RouteOverrides), String> {
        if depth > crate::graph::MAX_DEPTH {
            return Err("chain is deeper than the maximum".into());
        }
        path.insert(gw.to_string());
        match classes.get(&(gw.to_string(), host.to_string())) {
            None => Err(format!("{gw} has no route for it")),
            Some(Class::Server { server, allocation, overrides }) => Ok((*server, *allocation, overrides.clone())),
            Some(Class::Hop { to }) => {
                let mut result: Option<(Uuid, Uuid, RouteOverrides)> = None;
                for t in to {
                    let r = follow(classes, t, host, path, depth + 1)?;
                    if let Some(prev) = &result {
                        if (prev.0, prev.1) != (r.0, r.1) {
                            return Err(format!("next hops of {gw} lead to different servers"));
                        }
                    }
                    result = Some(r);
                }
                result.ok_or_else(|| "empty hop".into())
            }
        }
    }

    let mut hosts_on_ingress: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (gw, host) in classes.keys() {
        if topo.is_ingress(gw) {
            hosts_on_ingress.entry(host.clone()).or_default().push(gw.clone());
        }
    }
    let mut referenced: BTreeSet<(String, String)> = BTreeSet::new();
    let mut paths = Paths::new(topo);

    for (host, seen_on) in hosts_on_ingress {
        let mut outcome: Option<(Uuid, Uuid, RouteOverrides)> = None;
        let mut live_path = BTreeSet::new();
        let mut err = None;
        for g in &seen_on {
            let mut p = BTreeSet::new();
            match follow(&classes, g, &host, &mut p, 0) {
                Ok(r) => {
                    if let Some(prev) = &outcome {
                        if (prev.0, prev.1) != (r.0, r.1) {
                            err = Some("ingress gateways route it to different servers".to_string());
                        }
                    }
                    outcome.get_or_insert(r);
                }
                Err(e) => err = Some(format!("via {g}: {e}")),
            }
            live_path.extend(p);
        }
        for g in &live_path {
            referenced.insert((g.clone(), host.clone()));
        }
        let blocked = |plan: &mut ImportPlan, reason: String| {
            plan.skipped.push(SkippedRow { gateway: seen_on.join(","), host: host.clone(), kind: SkipKind::Blocked, reason });
        };
        if let Some(e) = err {
            blocked(&mut plan, e);
            continue;
        }
        let Some((server_id, alloc_id, overrides)) = outcome else { continue };
        if let Some(why) = panel.servers.get(&server_id).and_then(|s| s.routing_excluded.as_ref()) {
            blocked(&mut plan, format!("routes to {}: {why}", panel.servers[&server_id].name));
            continue;
        }

        // edge target: exact gateway-set match, else the smallest superset
        let seen_set: BTreeSet<&String> = seen_on.iter().collect();
        let target = topo
            .targets
            .iter()
            .filter(|t| seen_set.iter().all(|g| t.gateways.contains(g)))
            .min_by_key(|t| (t.gateways.len(), t.name.clone()));
        let Some(target) = target else {
            blocked(&mut plan, format!("no edge target contains all of {}", seen_on.join(", ")));
            continue;
        };
        let server = &panel.servers[&server_id];
        let mut notes = Vec::new();
        if target.gateways.len() > seen_on.len() {
            notes.push(format!(
                "will also be served by {} (members of target {})",
                target.gateways.iter().filter(|g| !seen_on.contains(g)).cloned().collect::<Vec<_>>().join(", "),
                target.name
            ));
        }
        // compare live path with the path the graph would compute
        if let Some(node) = panel.allocations.get(&alloc_id).and_then(|a| panel.nodes.get(&a.node)) {
            let mut computed = BTreeSet::new();
            for g in &seen_on {
                paths.carriers_from(g, node, &mut computed);
            }
            if computed != live_path {
                blocked(
                    &mut plan,
                    format!(
                        "live path {:?} differs from the path the link graph computes {:?}; fix links/reach first",
                        live_path, computed
                    ),
                );
                continue;
            }
        }
        plan.hostnames.push(ImportedHostname {
            hostname: host.clone(),
            server: server_id,
            server_name: server.name.clone(),
            allocation: (server.primary_allocation != Some(alloc_id)).then_some(alloc_id),
            target: target.name.clone(),
            overrides,
            seen_on,
            live_path,
            notes,
        });
    }

    // exact routes on inner gateways that no ingress chain uses: keep verbatim
    for gr in live {
        for route in gr.routes {
            if route.is_catch_all() || route.has_glob() || route.is_placeholder() {
                continue;
            }
            let unused = route.host.iter().any(|h| {
                let h = h.to_ascii_lowercase();
                classes.contains_key(&(gr.gateway.to_string(), h.clone()))
                    && !referenced.contains(&(gr.gateway.to_string(), h))
                    && !topo.is_ingress(gr.gateway)
            });
            if unused {
                plan.statics.entry(gr.gateway.to_string()).or_default().push(StaticRow {
                    route: route.clone(),
                    reason: "not reachable from any ingress gateway".into(),
                });
            }
        }
    }

    plan.hostnames.sort_by(|a, b| a.hostname.cmp(&b.hostname));
    plan
}
