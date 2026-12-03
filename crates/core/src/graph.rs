//! Gateway graph: validation (D12/D14 rules, DAG, trust coverage) and
//! next-hop computation.

use crate::model::{Gateway, InboundMode, Node, Topology};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const MAX_DEPTH: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Issue {
    pub severity: Severity,
    /// Gateway / target / hostname the issue is about.
    pub subject: String,
    pub message: String,
}

impl Issue {
    fn error(subject: impl Into<String>, message: impl Into<String>) -> Self {
        Self { severity: Severity::Error, subject: subject.into(), message: message.into() }
    }
    fn warn(subject: impl Into<String>, message: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, subject: subject.into(), message: message.into() }
    }
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{s}: {}: {}", self.subject, self.message)
    }
}

pub fn has_errors(issues: &[Issue]) -> bool {
    issues.iter().any(|i| i.severity == Severity::Error)
}

/// Validates the gateway graph. Hostname-level checks live in `render`.
pub fn validate(topo: &Topology) -> Vec<Issue> {
    let mut out = Vec::new();
    let names: BTreeSet<&str> = topo.gateways.iter().map(|g| g.name.as_str()).collect();

    // duplicates
    let mut seen_names = BTreeSet::new();
    let mut seen_upstreams = BTreeMap::new();
    for g in &topo.gateways {
        if !seen_names.insert(g.name.as_str()) {
            out.push(Issue::error(&g.name, "duplicate gateway name"));
        }
        if let Some(other) = seen_upstreams.insert(g.upstream_address.to_ascii_lowercase(), &g.name) {
            out.push(Issue::error(&g.name, format!("upstream_address is also used by {other}")));
        }
        match &g.detected {
            None => out.push(Issue::error(&g.name, "not probed yet: inbound mode unknown")),
            Some(d) if !d.lite_enabled => out.push(Issue::error(&g.name, "Gate is not running in Lite mode")),
            Some(d) => {
                if let Some(v) = d.gate_version.as_deref().and_then(parse_version) {
                    if v < TESTED_GATE_VERSION {
                        out.push(Issue::warn(
                            &g.name,
                            format!(
                                "Gate {} is older than v{}.{}.{}, the version this integration was tested with",
                                d.gate_version.as_deref().unwrap_or_default(),
                                TESTED_GATE_VERSION.0,
                                TESTED_GATE_VERSION.1,
                                TESTED_GATE_VERSION.2
                            ),
                        ));
                    }
                }
            }
        }
    }

    // links
    let mut seen_links = BTreeSet::new();
    for l in &topo.links {
        let subj = format!("link {} -> {}", l.from, l.to);
        if !names.contains(l.from.as_str()) || !names.contains(l.to.as_str()) {
            out.push(Issue::error(&subj, "references an unknown gateway"));
            continue;
        }
        if l.from == l.to {
            out.push(Issue::error(&subj, "a gateway cannot link to itself"));
            continue;
        }
        if !seen_links.insert((&l.from, &l.to)) {
            out.push(Issue::error(&subj, "duplicate link"));
        }
        let (from, to) = (topo.gateway(&l.from).unwrap(), topo.gateway(&l.to).unwrap());
        if let Some(d) = &to.detected {
            match d.inbound_mode {
                InboundMode::Direct => out.push(Issue::error(
                    &subj,
                    format!(
                        "{} accepts direct connections; forwarding to it would hide every player's IP behind {} (D14). Switch {} to proxyProtocol: true",
                        to.name, from.name, to.name
                    ),
                )),
                InboundMode::Proxy => {
                    if from.egress_ips.is_empty() {
                        out.push(Issue::error(&subj, format!("{} has no egress_ips; cannot verify that {} trusts it", from.name, to.name)));
                    }
                    for ip in &from.egress_ips {
                        if !d.trusted_proxies.iter().any(|n| n.contains(ip)) {
                            out.push(Issue::error(
                                &subj,
                                format!("{} does not trust {}'s egress IP {ip} in proxyProtocolTrustedProxies; its PROXY headers would be rejected", to.name, from.name),
                            ));
                        }
                    }
                }
            }
        }
    }

    // cycles
    if let Some(cycle) = find_cycle(topo) {
        out.push(Issue::error("links", format!("cycle: {}", cycle.join(" -> "))));
    }

    // targets
    let mut seen_targets = BTreeSet::new();
    for t in &topo.targets {
        if !seen_targets.insert(t.name.to_ascii_lowercase()) {
            out.push(Issue::error(&t.name, "duplicate edge target"));
        }
        if t.gateways.is_empty() {
            out.push(Issue::error(&t.name, "edge target has no gateways"));
        }
        for gname in &t.gateways {
            match topo.gateway(gname) {
                None => out.push(Issue::error(&t.name, format!("unknown gateway {gname}"))),
                Some(g) => {
                    if let Some(d) = &g.detected {
                        if d.inbound_mode == InboundMode::Proxy {
                            out.push(Issue::error(
                                &t.name,
                                format!("{gname} only accepts PROXY-protocol connections and cannot receive players directly"),
                            ));
                        }
                    }
                }
            }
        }
    }
    for z in &topo.zones {
        if topo.target(&z.default_target).is_none() {
            out.push(Issue::error(format!("zone {}", z.name), format!("unknown default target {}", z.default_target)));
        }
    }

    // warnings
    for g in &topo.gateways {
        let ingress = topo.is_ingress(&g.name);
        let incoming = topo.links_to(&g.name).count();
        let outgoing = topo.links_from(&g.name).count();
        if let Some(d) = &g.detected {
            if d.inbound_mode == InboundMode::Direct && !ingress {
                out.push(Issue::warn(&g.name, "direct gateway is not in any edge target; no traffic can reach it"));
            }
            if d.inbound_mode == InboundMode::Proxy && incoming == 0 {
                out.push(Issue::warn(&g.name, "proxy gateway has no incoming links; no traffic can reach it"));
            }
        }
        if outgoing == 0 && g.reach == crate::model::Reach::None {
            out.push(Issue::warn(&g.name, "gateway has no links and reaches no nodes"));
        }
    }

    out.sort();
    out.dedup();
    out
}

fn find_cycle(topo: &Topology) -> Option<Vec<String>> {
    #[derive(Clone, Copy, PartialEq)]
    enum C {
        White,
        Grey,
        Black,
    }
    let mut color: HashMap<&str, C> = topo.gateways.iter().map(|g| (g.name.as_str(), C::White)).collect();
    fn dfs<'a>(
        n: &'a str,
        topo: &'a Topology,
        color: &mut HashMap<&'a str, C>,
        stack: &mut Vec<&'a str>,
    ) -> Option<Vec<String>> {
        color.insert(n, C::Grey);
        stack.push(n);
        for l in topo.links_from(n) {
            match color.get(l.to.as_str()).copied() {
                Some(C::Grey) => {
                    let start = stack.iter().position(|s| *s == l.to).unwrap_or(0);
                    let mut c: Vec<String> = stack[start..].iter().map(|s| s.to_string()).collect();
                    c.push(l.to.clone());
                    return Some(c);
                }
                Some(C::White) => {
                    if let Some(c) = dfs(&l.to, topo, color, stack) {
                        return Some(c);
                    }
                }
                _ => {}
            }
        }
        stack.pop();
        color.insert(n, C::Black);
        None
    }
    let mut names: Vec<&str> = topo.gateways.iter().map(|g| g.name.as_str()).collect();
    names.sort();
    for n in names {
        if color[n] == C::White {
            let mut stack = Vec::new();
            if let Some(c) = dfs(n, topo, &mut color, &mut stack) {
                return Some(c);
            }
        }
    }
    None
}

/// Topological order of gateways along links (`from` before `to`).
/// Callers apply in *reverse* so inner gateways are updated first.
pub fn topo_order(topo: &Topology) -> Vec<String> {
    let mut indeg: BTreeMap<&str, usize> = topo.gateways.iter().map(|g| (g.name.as_str(), 0)).collect();
    for l in &topo.links {
        if let Some(d) = indeg.get_mut(l.to.as_str()) {
            *d += 1;
        }
    }
    let mut ready: BTreeSet<&str> = indeg.iter().filter(|(_, d)| **d == 0).map(|(n, _)| *n).collect();
    let mut out = Vec::new();
    while let Some(n) = ready.pop_first() {
        out.push(n.to_string());
        for l in topo.links_from(n) {
            if let Some(d) = indeg.get_mut(l.to.as_str()) {
                *d -= 1;
                if *d == 0 {
                    ready.insert(l.to.as_str());
                }
            }
        }
    }
    // anything left is in a cycle; append deterministically
    for g in &topo.gateways {
        if !out.contains(&g.name) {
            out.push(g.name.clone());
        }
    }
    out
}

/// Hop distances from gateways to a node, memoised per node.
pub struct Paths<'a> {
    topo: &'a Topology,
    memo: HashMap<(String, uuid::Uuid), Option<u32>>,
}

impl<'a> Paths<'a> {
    pub fn new(topo: &'a Topology) -> Self {
        Self { topo, memo: HashMap::new() }
    }

    /// 0 if `gw` reaches `node` directly, otherwise hops to a gateway that does.
    /// `None` if unreachable or farther than `MAX_DEPTH`.
    pub fn distance(&mut self, gw: &str, node: &Node) -> Option<u32> {
        let mut visiting = BTreeSet::new();
        self.raw_distance(gw, node, &mut visiting).filter(|d| *d <= MAX_DEPTH)
    }

    /// Unbounded shortest distance over the (acyclic) link graph. The
    /// `visiting` guard only matters for invalid graphs with cycles.
    fn raw_distance(&mut self, gw: &str, node: &Node, visiting: &mut BTreeSet<String>) -> Option<u32> {
        let key = (gw.to_string(), node.uuid);
        if let Some(v) = self.memo.get(&key) {
            return *v;
        }
        let g: &Gateway = self.topo.gateway(gw)?;
        if g.reach.contains(node) {
            self.memo.insert(key, Some(0));
            return Some(0);
        }
        if !visiting.insert(gw.to_string()) {
            return None;
        }
        let tos: Vec<String> = self.topo.links_from(gw).map(|l| l.to.clone()).collect();
        let result = tos
            .iter()
            .filter_map(|to| self.raw_distance(to, node, visiting))
            .min()
            .map(|d| d + 1);
        visiting.remove(gw);
        self.memo.insert(key, result);
        result
    }

    /// Next hops from `gw` towards `node`, ordered by (distance, priority, name).
    pub fn next_hops(&mut self, gw: &str, node: &Node) -> Vec<&'a Gateway> {
        let topo = self.topo;
        let mut hops: Vec<(u32, i32, &'a Gateway)> = topo
            .links_from(gw)
            .filter_map(|l| {
                let d = self.distance(&l.to, node)?;
                Some((d, l.priority, topo.gateway(&l.to)?))
            })
            .collect();
        hops.sort_by(|a, b| (a.0, a.1, &a.2.name).cmp(&(b.0, b.1, &b.2.name)));
        hops.into_iter().map(|(_, _, g)| g).collect()
    }

    /// All gateways that carry traffic from `gw` to `node` (including `gw`).
    pub fn carriers_from(&mut self, gw: &str, node: &Node, out: &mut BTreeSet<String>) {
        if !out.insert(gw.to_string()) {
            return;
        }
        if self.distance(gw, node) == Some(0) {
            return;
        }
        let hops: Vec<String> = self.next_hops(gw, node).iter().map(|g| g.name.clone()).collect();
        for h in hops {
            self.carriers_from(&h, node, out);
        }
    }
}

/// Oldest Gate release the integration was tested against (API semantics:
/// ApplyConfig merge patches, hop pings, PROXY-mode behaviour).
pub const TESTED_GATE_VERSION: (u32, u32, u32) = (0, 83, 4);

/// `v0.83.4`, `0.83.4-rc1` → (0, 83, 4). Unparseable versions (dev builds) are not judged.
pub fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let v = v.trim().trim_start_matches('v');
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u32>().ok());
    Some((it.next()??, it.next()??, it.next().flatten().unwrap_or(0)))
}

#[cfg(test)]
mod version_tests {
    use super::*;
    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.83.4"), Some((0, 83, 4)));
        assert_eq!(parse_version("0.90.0-rc1"), Some((0, 90, 0)));
        assert_eq!(parse_version("dev"), None);
        assert!(parse_version("v0.82.9").unwrap() < TESTED_GATE_VERSION);
    }
}
