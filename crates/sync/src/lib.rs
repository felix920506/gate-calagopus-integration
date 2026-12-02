//! One reconcile pass, shared by `gatectl` and the Calagopus extension:
//! probe every gateway, render, apply inner gateways first (ready-hop
//! gating), then bring Cloudflare DNS in line for the hostnames that are live.
//!
//! The caller owns persistence: it passes in what it remembered about each
//! gateway (`Memory`) and stores the updated memory afterwards.

use cloudflare_dns::{Batch, CloudflareClient, IdOnly};
use gate_client::{GateClient, GateError};
use gate_routing_core::dns::{plan_zone, DesiredRecord, DnsOp, ZoneState, COMMENT_PREFIX};
use gate_routing_core::gateconfig::parse_gate_config;
use gate_routing_core::graph::{has_errors, topo_order, validate, Issue, Severity};
use gate_routing_core::model::{Detected, GatewayMode, PanelSnapshot, Topology};
use gate_routing_core::render::{render, HostnameState, RenderSettings, Rendered};
use gate_routing_core::route::{routes_equivalent, LiteRoute};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::IpAddr;
use uuid::Uuid;

/// Last known facts about one gateway, used while its API is unreachable so
/// that one gateway being down does not block the rest of the network.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GatewayMemory {
    pub detected: Option<Detected>,
    /// Hostnames the gateway was last known to carry.
    pub hosts: BTreeSet<String>,
}

pub type Memory = BTreeMap<String, GatewayMemory>;

/// What a gateway looks like right now.
#[derive(Debug, Clone, Serialize)]
pub struct Live {
    pub gate_version: String,
    pub config_version: String,
    pub routes: Vec<LiteRoute>,
    pub connections: i64,
}

pub type LiveMap = BTreeMap<String, Result<Live, String>>;

/// Probes every gateway that has a client, filling `detected` on the topology
/// (from memory when the gateway's API is unreachable).
pub async fn probe(topo: &mut Topology, clients: &BTreeMap<String, GateClient>, memory: &Memory) -> LiveMap {
    let mut out = BTreeMap::new();
    for g in topo.gateways.iter_mut() {
        let Some(client) = clients.get(&g.name) else {
            g.detected = memory.get(&g.name).and_then(|m| m.detected.clone());
            out.insert(g.name.clone(), Err("no API client configured".to_string()));
            continue;
        };
        let r = async {
            let st = client.get_status().await?;
            let snap = client.get_config().await?;
            Ok::<_, GateError>((st, snap))
        }
        .await;
        match r {
            Ok((st, snap)) => match parse_gate_config(&snap.payload, Some(st.version.clone())) {
                Ok(parsed) => {
                    g.detected = Some(parsed.detected);
                    out.insert(
                        g.name.clone(),
                        Ok(Live {
                            gate_version: st.version,
                            config_version: snap.version,
                            routes: parsed.routes,
                            connections: st.lite.map(|l| l.connections).unwrap_or(0),
                        }),
                    );
                }
                Err(e) => {
                    out.insert(g.name.clone(), Err(format!("cannot parse config: {e}")));
                }
            },
            Err(e) => {
                g.detected = memory.get(&g.name).and_then(|m| m.detected.clone());
                out.insert(g.name.clone(), Err(e.to_string()));
            }
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    /// Graph-level problems: errors here block every apply.
    pub graph_issues: Vec<Issue>,
    /// Graph + hostname issues (invalid hostnames are only excluded).
    pub issues: Vec<Issue>,
    pub rendered: Rendered,
}

pub fn plan(topo: &Topology, panel: &PanelSnapshot, settings: &RenderSettings) -> Plan {
    let graph_issues = validate(topo);
    let rendered = render(topo, panel, settings);
    let mut issues = graph_issues.clone();
    issues.extend(rendered.issues.iter().cloned());
    issues.sort();
    issues.dedup();
    Plan { graph_issues, issues, rendered }
}

/// Graph errors that make applying unsafe; empty when the plan may be applied.
pub fn blocking_errors(plan: &Plan) -> Vec<String> {
    if !has_errors(&plan.graph_issues) {
        return vec![];
    }
    plan.graph_issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .map(|i| i.to_string())
        .collect()
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct GatewayOutcome {
    pub action: String,
    /// True when the API was unreachable or the apply failed.
    pub error: bool,
    /// New hostnames held back because no next hop carries them yet.
    pub deferred: Vec<String>,
    /// Hostnames forwarded to only some of their next hops.
    pub partial: Vec<String>,
    pub warnings: Vec<String>,
    /// The routes the gateway should have after this pass (after gating).
    #[serde(skip)]
    pub desired: Vec<LiteRoute>,
}

pub fn hosts(routes: &[LiteRoute]) -> BTreeSet<String> {
    routes
        .iter()
        .filter(|r| !r.is_catch_all())
        .flat_map(|r| r.host.iter().map(|h| h.to_ascii_lowercase()))
        .collect()
}

/// Applies rendered routes to every managed gateway, inner gateways first.
///
/// A hop route only lists next hops that already carry the hostname: a hop
/// without it would answer with its catch-all, and Gate does not fail over
/// on that. A hostname no next hop carries yet is deferred (an existing
/// route is kept as is). Returns the hosts each gateway carries afterwards.
pub async fn apply_gateways(
    topo: &Topology,
    plan: &Plan,
    live: &LiveMap,
    memory: &Memory,
    clients: &BTreeMap<String, GateClient>,
    persist: bool,
    dry_run: bool,
) -> (BTreeMap<String, BTreeSet<String>>, BTreeMap<String, GatewayOutcome>) {
    let mut applied: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut outcomes = BTreeMap::new();
    let order: Vec<String> = topo_order(topo).into_iter().rev().collect();

    for name in order {
        let Some(g) = topo.gateway(&name) else { continue };
        let mut out = GatewayOutcome::default();
        let Some(Ok(lv)) = live.get(&name) else {
            out.error = true;
            out.action = format!(
                "unreachable, using last known routes: {}",
                live.get(&name).and_then(|r| r.as_ref().err()).cloned().unwrap_or_default()
            );
            applied.insert(name.clone(), memory.get(&name).map(|s| s.hosts.clone()).unwrap_or_default());
            outcomes.insert(name, out);
            continue;
        };
        let live_hosts = hosts(&lv.routes);
        let rendered = plan.rendered.routes.get(&name).cloned().unwrap_or_default();
        let mut desired = Vec::with_capacity(rendered.len());
        for r in rendered {
            if r.is_catch_all() {
                desired.push(r);
                continue;
            }
            let h = r.host[0].to_ascii_lowercase();
            let Some(hops) = plan.rendered.next_hops.get(&(name.clone(), h.clone())) else {
                desired.push(r); // last hop
                continue;
            };
            let ready: Vec<&String> = hops
                .iter()
                .filter(|n| applied.get(*n).map(|s| s.contains(&h)).unwrap_or(false))
                .collect();
            if ready.is_empty() {
                out.deferred.push(h.clone());
                if let Some(old) = lv.routes.iter().find(|x| x.host.iter().any(|y| y.eq_ignore_ascii_case(&h))) {
                    desired.push(old.clone());
                }
                continue;
            }
            let mut r = r;
            if ready.len() < hops.len() {
                out.partial.push(format!("{h} ({}/{} hops)", ready.len(), hops.len()));
                r.backend = ready
                    .iter()
                    .filter_map(|n| topo.gateway(n).map(|g| g.upstream_address.clone()))
                    .collect();
                r.strategy = (r.backend.len() > 1).then(|| "sequential".to_string());
            }
            desired.push(r);
        }
        out.desired = desired.clone();

        if g.mode == GatewayMode::Observe {
            out.action = if routes_equivalent(&lv.routes, &desired) {
                "observe: in sync".into()
            } else {
                "observe: differs (not applied)".into()
            };
            applied.insert(name.clone(), live_hosts);
            outcomes.insert(name, out);
            continue;
        }
        if routes_equivalent(&lv.routes, &desired) {
            out.action = "unchanged".into();
            applied.insert(name.clone(), hosts(&desired));
            outcomes.insert(name, out);
            continue;
        }
        if dry_run {
            out.action = "would apply".into();
            applied.insert(name.clone(), hosts(&desired));
            outcomes.insert(name, out);
            continue;
        }
        let Some(client) = clients.get(&name) else { continue };
        let mut result = client.apply_routes(&desired, &lv.config_version, persist).await;
        if let Err(GateError::StaleVersion) = result {
            if let Ok(snap) = client.get_config().await {
                result = client.apply_routes(&desired, &snap.version, persist).await;
            }
        }
        match result {
            Ok(res) => {
                out.action = format!("applied ({} routes)", desired.len());
                out.warnings = res.warnings;
                applied.insert(name.clone(), hosts(&desired));
            }
            Err(e) => {
                out.error = true;
                out.action = format!("error: {e}");
                applied.insert(name.clone(), live_hosts);
            }
        }
        outcomes.insert(name, out);
    }
    (applied, outcomes)
}

/// Hostnames players can reach: every ingress gateway of the hostname's
/// edge target is managed and carries it. Because a hop route is only added
/// once at least one next hop carries the hostname (and so on down to the
/// last hop), an ingress gateway carrying it implies a working path.
pub fn live_hostnames(topo: &Topology, plan: &Plan, applied: &BTreeMap<String, BTreeSet<String>>) -> BTreeSet<String> {
    plan.rendered
        .hostnames
        .iter()
        .filter(|h| h.state == HostnameState::Routable && !h.ingress.is_empty())
        .filter(|h| {
            h.ingress.iter().all(|c| {
                topo.gateway(c).map(|g| g.mode == GatewayMode::Managed).unwrap_or(false)
                    && applied.get(c).map(|s| s.contains(&h.hostname)).unwrap_or(false)
            })
        })
        .map(|h| h.hostname.clone())
        .collect()
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DnsOutcome {
    /// (Cloudflare zone id, operation), executed unless this was a dry run.
    pub ops: Vec<(String, DnsOp)>,
    /// Failures, with the hostname they concern when known.
    pub errors: Vec<(Option<Uuid>, String)>,
}

pub async fn resolve_target(cf: &CloudflareClient, topo: &Topology, name: &str) -> Vec<IpAddr> {
    if let Some(z) = gate_routing_core::hostname::resolve_zone(name, &topo.zones) {
        if let Ok(recs) = cf.list_by_name(&z.cf_zone_id, name).await {
            let ips: Vec<IpAddr> = recs
                .iter()
                .filter(|r| r.rtype == "A" || r.rtype == "AAAA")
                .filter_map(|r| r.content.parse().ok())
                .collect();
            if !ips.is_empty() {
                return ips;
            }
        }
    }
    tokio::net::lookup_host((name, 0))
        .await
        .map(|it| it.map(|a| a.ip()).collect())
        .unwrap_or_default()
}

fn op_hostname(op: &DnsOp) -> Option<Uuid> {
    match op {
        DnsOp::Delete { .. } => None,
        DnsOp::Update { hostname_id, .. }
        | DnsOp::Adopt { hostname_id, .. }
        | DnsOp::Convert { hostname_id, .. }
        | DnsOp::Create { hostname_id, .. }
        | DnsOp::Conflict { hostname_id, .. } => Some(*hostname_id),
    }
}

/// Plans (and unless `dry_run`, executes) DNS for every zone. Creation,
/// adoption, conversion and retargeting only happen for live hostnames;
/// existing records of hostnames that are temporarily not live are kept.
pub async fn dns_phase(
    cf: &CloudflareClient,
    topo: &Topology,
    plan: &Plan,
    live: &BTreeSet<String>,
    dry_run: bool,
) -> DnsOutcome {
    let mut outcome = DnsOutcome::default();

    // group by CF zone id (several configured zone names may share one)
    let mut by_zone: BTreeMap<String, Vec<DesiredRecord>> = BTreeMap::new();
    let mut live_ids = BTreeSet::new();
    for z in &topo.zones {
        by_zone.entry(z.cf_zone_id.clone()).or_default();
    }
    for h in &plan.rendered.hostnames {
        if matches!(h.state, HostnameState::Invalid(_)) {
            continue;
        }
        let Some(zname) = &h.zone else { continue };
        let Some(zone) = topo.zones.iter().find(|z| &z.name == zname) else { continue };
        let adoptable = topo.hostnames.iter().any(|x| x.id == h.id && x.adopt_dns);
        if live.contains(&h.hostname) {
            live_ids.insert(h.id);
        }
        by_zone.entry(zone.cf_zone_id.clone()).or_default().push(DesiredRecord {
            hostname_id: h.id,
            name: h.hostname.clone(),
            target: h.target.clone(),
            adoptable,
        });
    }

    for (zone_id, desired) in by_zone {
        let managed = match cf.list_by_comment_prefix(&zone_id, COMMENT_PREFIX).await {
            Ok(m) => m,
            Err(e) => {
                for d in &desired {
                    outcome.errors.push((Some(d.hostname_id), format!("zone {zone_id}: {e}")));
                }
                if desired.is_empty() {
                    outcome.errors.push((None, format!("zone {zone_id}: {e}")));
                }
                continue;
            }
        };
        let mut at_names = HashMap::new();
        for d in &desired {
            if managed.iter().any(|m| m.name.eq_ignore_ascii_case(&d.name)) && !live_ids.contains(&d.hostname_id) {
                continue;
            }
            match cf.list_by_name(&zone_id, &d.name).await {
                Ok(recs) => {
                    at_names.insert(d.name.clone(), recs);
                }
                Err(e) => outcome.errors.push((Some(d.hostname_id), format!("{}: {e}", d.name))),
            }
        }
        let mut target_addrs = HashMap::new();
        for d in desired.iter().filter(|d| d.adoptable) {
            if !target_addrs.contains_key(&d.target) {
                target_addrs.insert(d.target.clone(), resolve_target(cf, topo, &d.target).await);
            }
        }
        let state = ZoneState { managed, at_names };
        for op in plan_zone(&desired, &state, &target_addrs) {
            let gated = match &op {
                DnsOp::Delete { .. } | DnsOp::Conflict { .. } => false,
                other => op_hostname(other).map(|id| !live_ids.contains(&id)).unwrap_or(false),
            };
            if gated {
                continue;
            }
            if !dry_run {
                let r = match &op {
                    DnsOp::Delete { record_id, .. } => cf.delete(&zone_id, record_id).await.map(|_| ()),
                    DnsOp::Update { record_id, record, .. } | DnsOp::Adopt { record_id, record, .. } => {
                        cf.patch(&zone_id, record_id, record).await.map(|_| ())
                    }
                    DnsOp::Create { record, .. } => cf.create(&zone_id, record).await.map(|_| ()),
                    DnsOp::Convert { delete_ids, record, .. } => {
                        let b = Batch {
                            deletes: delete_ids.iter().map(|id| IdOnly { id: id.clone() }).collect(),
                            patches: vec![],
                            posts: vec![record.clone()],
                        };
                        cf.batch(&zone_id, &b).await.map(|_| ())
                    }
                    DnsOp::Conflict { .. } => Ok(()),
                };
                if let Err(e) = r {
                    outcome.errors.push((op_hostname(&op), format!("{}: {e}", serde_json::to_string(&op).unwrap_or_default())));
                    continue;
                }
            }
            outcome.ops.push((zone_id.clone(), op));
        }
    }
    outcome
}

/// Updates memory with what was learned this pass (only for reachable gateways).
pub fn remember(memory: &mut Memory, topo: &Topology, live: &LiveMap, applied: &BTreeMap<String, BTreeSet<String>>) {
    for g in &topo.gateways {
        if let Some(Ok(_)) = live.get(&g.name) {
            let e = memory.entry(g.name.clone()).or_default();
            e.detected = g.detected.clone();
            e.hosts = applied.get(&g.name).cloned().unwrap_or_default();
        }
    }
    memory.retain(|name, _| topo.gateway(name).is_some());
}

/// Everything one pass did, for logs and the admin status page.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SyncReport {
    /// Non-empty when the graph is invalid; nothing was applied then.
    pub blocked: Vec<String>,
    pub issues: Vec<Issue>,
    pub gateways: BTreeMap<String, GatewayOutcome>,
    pub live_hostnames: BTreeSet<String>,
    pub dns: DnsOutcome,
    /// Per-hostname render state (routable/unroutable/invalid, carriers, …).
    pub hostnames: Vec<gate_routing_core::render::HostnamePlan>,
}

pub struct SyncInput<'a> {
    pub panel: &'a PanelSnapshot,
    pub settings: &'a RenderSettings,
    pub clients: &'a BTreeMap<String, GateClient>,
    pub cloudflare: Option<&'a CloudflareClient>,
    /// Ask Gate to write applied routes back to its config file.
    pub persist: bool,
    pub dry_run: bool,
}

/// One full pass. `topo.gateways[*].detected` is filled in place and
/// `memory` is updated (unless `dry_run`).
pub async fn sync(topo: &mut Topology, memory: &mut Memory, input: SyncInput<'_>) -> (SyncReport, LiveMap) {
    let live = probe(topo, input.clients, memory).await;
    let p = plan(topo, input.panel, input.settings);
    let mut report = SyncReport { issues: p.issues.clone(), hostnames: p.rendered.hostnames.clone(), ..Default::default() };
    report.blocked = blocking_errors(&p);
    if !report.blocked.is_empty() {
        return (report, live);
    }
    let (applied, outcomes) = apply_gateways(topo, &p, &live, memory, input.clients, input.persist, input.dry_run).await;
    if !input.dry_run {
        remember(memory, topo, &live, &applied);
    }
    report.gateways = outcomes;
    report.live_hostnames = live_hostnames(topo, &p, &applied);
    if let Some(cf) = input.cloudflare {
        report.dns = dns_phase(cf, topo, &p, &report.live_hostnames, input.dry_run).await;
    }
    (report, live)
}
