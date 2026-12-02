//! Probing gateways, the inner-first apply with readiness gating, and the
//! Cloudflare DNS phase.

use crate::config::Config;
use anyhow::Result;
use cloudflare_dns::{Batch, CloudflareClient, IdOnly};
use gate_client::{GateClient, GateError};
use gate_routing_core::dns::{plan_zone, DesiredRecord, DnsOp, ZoneState, COMMENT_PREFIX};
use gate_routing_core::gateconfig::parse_gate_config;
use gate_routing_core::graph::{has_errors, topo_order, validate, Issue};
use gate_routing_core::model::{GatewayMode, Topology};
use gate_routing_core::render::{render, HostnameState, Rendered};
use gate_routing_core::route::{routes_equivalent, LiteRoute};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::IpAddr;

/// Last known facts per gateway, so an unreachable gateway API does not
/// block the rest of the network (the extension keeps this in its tables).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct State {
    pub gateways: BTreeMap<String, GatewayState>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct GatewayState {
    pub detected: Option<gate_routing_core::model::Detected>,
    /// Hostnames the gateway was last known to carry.
    pub hosts: BTreeSet<String>,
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

/// What a gateway looks like right now.
#[derive(Debug, Clone)]
pub struct Live {
    pub gate_version: String,
    pub config_version: String,
    pub routes: Vec<LiteRoute>,
    pub connections: i64,
}

pub fn gate_client(cfg: &Config, name: &str) -> Option<GateClient> {
    let g = cfg.gateway_cfg(name)?;
    let token = g.token_env.as_ref().and_then(|e| std::env::var(e).ok());
    Some(GateClient::new(&g.api_url, token))
}

/// Probes every gateway, filling `detected` on the topology (from the state
/// file when the gateway's API is unreachable).
pub async fn probe(cfg: &Config, topo: &mut Topology, state: &State) -> BTreeMap<String, Result<Live, String>> {
    let mut out = BTreeMap::new();
    for g in topo.gateways.iter_mut() {
        let client = gate_client(cfg, &g.name).unwrap();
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
                g.detected = state.gateways.get(&g.name).and_then(|s| s.detected.clone());
                out.insert(g.name.clone(), Err(e.to_string()));
            }
        }
    }
    out
}

pub struct Plan {
    /// Graph-level problems: these block every apply.
    pub graph_issues: Vec<Issue>,
    /// Graph + hostname issues (invalid hostnames are only excluded).
    pub issues: Vec<Issue>,
    pub rendered: Rendered,
}

pub fn plan(topo: &Topology, panel: &gate_routing_core::model::PanelSnapshot, cfg: &Config) -> Plan {
    let graph_issues = validate(topo);
    let rendered = render(topo, panel, &cfg.settings.render);
    let mut issues = graph_issues.clone();
    issues.extend(rendered.issues.iter().cloned());
    issues.sort();
    issues.dedup();
    Plan { graph_issues, issues, rendered }
}

#[derive(Debug, Default)]
pub struct GatewayOutcome {
    pub action: String,
    /// New hostnames held back because no next hop carries them yet.
    pub deferred: Vec<String>,
    /// Hostnames forwarded to only some of their next hops.
    pub partial: Vec<String>,
    pub warnings: Vec<String>,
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
    cfg: &Config,
    topo: &Topology,
    plan: &Plan,
    live: &BTreeMap<String, Result<Live, String>>,
    state: &State,
    dry_run: bool,
) -> (BTreeMap<String, BTreeSet<String>>, BTreeMap<String, GatewayOutcome>) {
    let mut applied: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut outcomes = BTreeMap::new();
    let order: Vec<String> = topo_order(topo).into_iter().rev().collect();

    for name in order {
        let g = topo.gateway(&name).unwrap();
        let mut out = GatewayOutcome::default();
        let Some(Ok(lv)) = live.get(&name) else {
            out.action = format!(
                "unreachable, using last known routes: {}",
                live.get(&name).and_then(|r| r.as_ref().err()).cloned().unwrap_or_default()
            );
            applied.insert(name.clone(), state.gateways.get(&name).map(|s| s.hosts.clone()).unwrap_or_default());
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

        if g.mode == GatewayMode::Observe {
            out.action = if routes_equivalent(&lv.routes, &desired) { "observe: in sync".into() } else { "observe: differs (not applied)".into() };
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
        let client = gate_client(cfg, &name).unwrap();
        let mut version = lv.config_version.clone();
        let mut result = client.apply_routes(&desired, &version, cfg.persist()).await;
        if let Err(GateError::StaleVersion) = result {
            if let Ok(snap) = client.get_config().await {
                version = snap.version;
                result = client.apply_routes(&desired, &version, cfg.persist()).await;
            }
        }
        match result {
            Ok(res) => {
                out.action = format!("applied ({} routes)", desired.len());
                out.warnings = res.warnings;
                applied.insert(name.clone(), hosts(&desired));
            }
            Err(e) => {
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

#[derive(Debug, Default)]
pub struct DnsOutcome {
    pub ops: Vec<(String, DnsOp)>,
    pub errors: Vec<String>,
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

/// Plans (and unless `dry_run`, executes) DNS for every zone. Creation,
/// adoption, conversion and retargeting only happen for live hostnames;
/// existing records of hostnames that are temporarily not live are kept.
pub async fn dns_phase(
    cfg: &Config,
    topo: &Topology,
    plan: &Plan,
    live: &BTreeSet<String>,
    dry_run: bool,
) -> Result<DnsOutcome> {
    let mut outcome = DnsOutcome::default();
    let Some(cfc) = &cfg.cloudflare else { return Ok(outcome) };
    let token = std::env::var(&cfc.token_env).unwrap_or_default();
    let cf = CloudflareClient::new(&cfc.api_base, token);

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
                outcome.errors.push(format!("zone {zone_id}: {e}"));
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
                Err(e) => outcome.errors.push(format!("{}: {e}", d.name)),
            }
        }
        let mut target_addrs = HashMap::new();
        for d in desired.iter().filter(|d| d.adoptable) {
            if !target_addrs.contains_key(&d.target) {
                target_addrs.insert(d.target.clone(), resolve_target(&cf, topo, &d.target).await);
            }
        }
        let state = ZoneState { managed, at_names };
        let ops = plan_zone(&desired, &state, &target_addrs);
        for op in ops {
            let gated = match &op {
                DnsOp::Delete { .. } => false,
                DnsOp::Update { hostname_id, .. }
                | DnsOp::Adopt { hostname_id, .. }
                | DnsOp::Convert { hostname_id, .. }
                | DnsOp::Create { hostname_id, .. } => !live_ids.contains(hostname_id),
                DnsOp::Conflict { .. } => false,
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
                    outcome.errors.push(format!("{op:?}: {e}"));
                    continue;
                }
            }
            outcome.ops.push((zone_id.clone(), op));
        }
    }
    Ok(outcome)
}

pub fn refuse_if_invalid(plan: &Plan) -> Result<()> {
    if has_errors(&plan.graph_issues) {
        let errs: Vec<String> = plan
            .graph_issues
            .iter()
            .filter(|i| i.severity == gate_routing_core::graph::Severity::Error)
            .map(|i| format!("  {i}"))
            .collect();
        anyhow::bail!("refusing to apply; fix these first:\n{}", errs.join("\n"));
    }
    Ok(())
}
