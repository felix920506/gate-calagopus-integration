//! One reconcile pass, run by the Calagopus extension:
//! probe every gateway, render, apply inner gateways first (ready-hop
//! gating), then bring Cloudflare DNS in line for the hostnames that are live.
//!
//! The caller owns persistence: it passes in what it remembered about each
//! gateway (`Memory`) and stores the updated memory afterwards.

use cloudflare_dns::{Batch, CloudflareClient, IdOnly};
use gate_client::{ConfigSnapshot, GateClient, GateError, Status};
use gate_routing_core::dns::{owner_prefix, parse_ownership, plan_zone, DesiredRecord, DnsOp, ZoneState};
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
    /// The route it carried for each of them, so a later pass can tell
    /// whether that route still serves the hostname while the gateway is
    /// unreachable (absent in memory written by older versions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routes: Option<BTreeMap<String, LiteRoute>>,
}

/// Per gateway: the hostnames it carries with a route that serves the
/// current plan, and that route.
pub type Carried = BTreeMap<String, BTreeMap<String, LiteRoute>>;

/// Whether `live` (a gateway's route for a hostname) serves what `want`
/// (the route the plan renders for it there) asks for: the same options and
/// fallback, and backends that are among the wanted ones. A hop route may
/// list fewer next hops than wanted (some not ready yet); a route left from
/// before an allocation or suspension change does not count.
pub fn route_serves(live: &LiteRoute, want: &LiteRoute) -> bool {
    let (mut l, mut w) = (live.normalized(), want.normalized());
    let backends_ok = !l.backend.is_empty()
        && l.backend.iter().all(|b| w.backend.iter().any(|x| x.trim().eq_ignore_ascii_case(b.trim())));
    for r in [&mut l, &mut w] {
        r.host.clear();
        r.backend.clear();
        r.strategy = None;
    }
    backends_ok && l == w
}

/// The hostnames in `routes` whose route serves the rendered one.
fn serving(routes: &[LiteRoute], rendered: &BTreeMap<String, LiteRoute>) -> BTreeMap<String, LiteRoute> {
    let mut out = BTreeMap::new();
    for r in routes.iter().filter(|r| !r.is_catch_all()) {
        for h in r.host.iter().map(|h| h.trim().to_ascii_lowercase()) {
            if rendered.get(&h).is_some_and(|w| route_serves(r, w)) {
                out.entry(h).or_insert_with(|| r.clone());
            }
        }
    }
    out
}

pub type Memory = BTreeMap<String, GatewayMemory>;

/// What a gateway looks like right now.
#[derive(Debug, Clone, Serialize)]
pub struct Live {
    pub gate_version: String,
    pub config_version: String,
    pub routes: Vec<LiteRoute>,
    pub connections: i64,
    /// Problems the gateway reported (see `ConfigSnapshot::warnings`).
    pub warnings: Vec<String>,
}

pub type LiveMap = BTreeMap<String, Result<Live, String>>;

/// Probes every gateway that has a client, filling `detected` on the topology
/// (from memory when the gateway's API is unreachable).
/// Gateways are probed concurrently, so unreachable ones cost one timeout
/// per pass rather than one each.
pub async fn probe(topo: &mut Topology, clients: &BTreeMap<String, GateClient>, memory: &Memory) -> LiveMap {
    let mut set = tokio::task::JoinSet::new();
    for g in &topo.gateways {
        if let Some(client) = clients.get(&g.name) {
            let (client, name) = (client.clone(), g.name.clone());
            set.spawn(async move {
                let r = async {
                    let st = client.get_status().await?;
                    let snap = client.get_config().await?;
                    Ok::<(Status, ConfigSnapshot), GateError>((st, snap))
                }
                .await;
                (name, r.map_err(|e| e.to_string()))
            });
        }
    }
    let mut results = HashMap::new();
    while let Some(joined) = set.join_next().await {
        if let Ok((name, r)) = joined {
            results.insert(name, r);
        }
    }

    let mut out = BTreeMap::new();
    for g in topo.gateways.iter_mut() {
        let Some(r) = results.remove(&g.name) else {
            g.detected = memory.get(&g.name).and_then(|m| m.detected.clone());
            let why = if clients.contains_key(&g.name) { "probe task failed" } else { "no API client configured" };
            out.insert(g.name.clone(), Err(why.to_string()));
            continue;
        };
        match r {
            Ok((st, snap)) => match parse_gate_config(&snap.payload, (!st.version.is_empty()).then(|| st.version.clone())) {
                Ok(mut parsed) => {
                    parsed.detected.api = st.api.map(|k| k.as_str().to_string());
                    g.detected = Some(parsed.detected);
                    out.insert(
                        g.name.clone(),
                        Ok(Live {
                            gate_version: st.version,
                            config_version: snap.version,
                            routes: parsed.routes,
                            connections: st.lite.map(|l| l.connections).unwrap_or(0),
                            warnings: snap.warnings,
                        }),
                    );
                }
                Err(e) => {
                    out.insert(g.name.clone(), Err(format!("cannot parse config: {e}")));
                }
            },
            Err(e) => {
                g.detected = memory.get(&g.name).and_then(|m| m.detected.clone());
                out.insert(g.name.clone(), Err(e));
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
    /// Hostnames kept on the gateway because removing them all at once would
    /// exceed the removal limit (see `SyncInput::removal_limit`).
    pub held: Vec<String>,
    /// Invalid hostnames whose existing routes are kept until they are fixed
    /// or deleted (a settings or target change must not silently unroute them).
    pub kept_invalid: Vec<String>,
    pub warnings: Vec<String>,
    /// The routes the gateway should have after this pass (after gating).
    #[serde(skip)]
    pub desired: Vec<LiteRoute>,
}

pub fn hosts(routes: &[LiteRoute]) -> BTreeSet<String> {
    routes
        .iter()
        .filter(|r| !r.is_catch_all() && !r.is_placeholder())
        .flat_map(|r| r.host.iter().map(|h| h.to_ascii_lowercase()))
        .collect()
}

/// Inserts `r` before the first catch-all route (Gate matches in order).
fn insert_before_catch_all(routes: &mut Vec<LiteRoute>, r: LiteRoute) {
    let at = routes.iter().position(|x| x.is_catch_all()).unwrap_or(routes.len());
    routes.insert(at, r);
}

/// Applies rendered routes to every managed gateway, inner gateways first.
///
/// A hop route only lists next hops that already carry the hostname: a hop
/// without it would close the connection (or answer with a kept catch-all),
/// and Gate does not fail over on that. A hostname no next hop carries yet is
/// deferred (an existing route is kept as is). Returns the hosts each gateway carries afterwards.
///
/// With `removal_limit`, a managed gateway that would lose more hostnames
/// than that in one pass keeps them all (`held`) until a pass without a limit.
#[allow(clippy::too_many_arguments)]
pub async fn apply_gateways(
    topo: &Topology,
    plan: &Plan,
    live: &LiveMap,
    memory: &Memory,
    clients: &BTreeMap<String, GateClient>,
    persist: bool,
    dry_run: bool,
    removal_limit: Option<usize>,
) -> (Carried, BTreeMap<String, GatewayOutcome>) {
    let mut applied: Carried = BTreeMap::new();
    let mut outcomes = BTreeMap::new();
    let order: Vec<String> = topo_order(topo).into_iter().rev().collect();
    let invalid: BTreeSet<String> = plan
        .rendered
        .hostnames
        .iter()
        .filter(|h| matches!(h.state, HostnameState::Invalid(_)))
        .map(|h| h.hostname.trim().trim_end_matches('.').to_ascii_lowercase())
        .collect();

    for name in order {
        let Some(g) = topo.gateway(&name) else { continue };
        let mut out = GatewayOutcome::default();
        let rendered = plan.rendered.routes.get(&name).cloned().unwrap_or_default();
        let wanted: BTreeMap<String, LiteRoute> = rendered
            .iter()
            .filter(|r| !r.is_catch_all())
            .flat_map(|r| r.host.iter().map(move |h| (h.trim().to_ascii_lowercase(), r.clone())))
            .collect();
        let Some(Ok(lv)) = live.get(&name) else {
            out.error = true;
            out.action = format!(
                "unreachable, using last known routes: {}",
                live.get(&name).and_then(|r| r.as_ref().err()).cloned().unwrap_or_default()
            );
            // what it last carried, if that still serves the plan; memory
            // from older versions has names only and is taken as it is
            let carried = match memory.get(&name) {
                Some(GatewayMemory { routes: Some(routes), .. }) => {
                    serving(&routes.values().cloned().collect::<Vec<_>>(), &wanted)
                }
                Some(m) => m.hosts.iter().filter_map(|h| wanted.get(h).map(|r| (h.clone(), r.clone()))).collect(),
                None => BTreeMap::new(),
            };
            applied.insert(name.clone(), carried);
            outcomes.insert(name, out);
            continue;
        };
        out.warnings = lv.warnings.clone();
        let live_hosts = hosts(&lv.routes);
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
                .filter(|n| applied.get(*n).map(|s| s.contains_key(&h)).unwrap_or(false))
                .collect();
            if ready.is_empty() {
                out.deferred.push(h.clone());
                if let Some(old) = lv.routes.iter().find(|x| x.host.iter().any(|y| y.eq_ignore_ascii_case(&h))) {
                    if !desired.contains(old) {
                        desired.push(old.clone());
                    }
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
        if !invalid.is_empty() {
            let have = hosts(&desired);
            for old in lv.routes.iter().filter(|x| !x.is_catch_all()) {
                let names: Vec<String> = old.host.iter().map(|h| h.to_ascii_lowercase()).collect();
                if names.iter().any(|h| invalid.contains(h) && !have.contains(h)) && !desired.contains(old) {
                    out.kept_invalid.extend(names.into_iter().filter(|h| invalid.contains(h)));
                    insert_before_catch_all(&mut desired, old.clone());
                }
            }
        }
        if let Some(limit) = removal_limit.filter(|_| g.mode == GatewayMode::Managed) {
            let keep = hosts(&desired);
            let removed: Vec<String> = live_hosts.difference(&keep).cloned().collect();
            if removed.len() > limit {
                for h in &removed {
                    if let Some(old) = lv.routes.iter().find(|x| !x.is_catch_all() && x.host.iter().any(|y| y.eq_ignore_ascii_case(h))) {
                        if !desired.contains(old) {
                            insert_before_catch_all(&mut desired, old.clone());
                        }
                    }
                }
                out.held = removed;
            }
        }
        // Gate refuses an empty list (every host deferred, nothing kept)
        if desired.is_empty() {
            desired.push(gate_routing_core::render::placeholder_route());
        }
        // the placeholder only fills an otherwise empty list
        if desired.len() > 1 {
            desired.retain(|r| !r.is_placeholder());
        }
        out.desired = desired.clone();

        if g.mode == GatewayMode::Observe {
            out.action = if routes_equivalent(&lv.routes, &desired) {
                "observe: in sync".into()
            } else {
                "observe: differs (not applied)".into()
            };
            applied.insert(name.clone(), serving(&lv.routes, &wanted));
            outcomes.insert(name, out);
            continue;
        }
        // a deferred hostname keeps its old route, which is not known to work
        let carried_desired = |d: &[LiteRoute], out: &GatewayOutcome| {
            let mut c = serving(d, &wanted);
            for h in &out.deferred {
                c.remove(h);
            }
            c
        };
        if routes_equivalent(&lv.routes, &desired) {
            out.action = "unchanged".into();
            applied.insert(name.clone(), carried_desired(&desired, &out));
            outcomes.insert(name, out);
            continue;
        }
        if dry_run {
            out.action = "would apply".into();
            applied.insert(name.clone(), carried_desired(&desired, &out));
            outcomes.insert(name, out);
            continue;
        }
        let Some(client) = clients.get(&name) else { continue };
        // The routes were planned against `lv`. If the gateway's config
        // changed since (someone edited it), nothing is applied: retrying the
        // same list on the new version could drop routes added meanwhile
        // without the removal limit seeing them. The next pass re-plans.
        let result = client.apply_routes(&desired, &lv.config_version, persist).await;
        match result {
            Err(GateError::StaleVersion) => {
                out.error = true;
                out.action = "not applied: the gateway's config changed during the pass; the next pass re-plans".into();
                applied.insert(name.clone(), serving(&lv.routes, &wanted));
            }
            Ok(res) => {
                out.action = format!("applied ({} routes)", desired.len());
                out.warnings.extend(res.warnings);
                applied.insert(name.clone(), carried_desired(&desired, &out));
            }
            Err(e) => {
                out.error = true;
                out.action = format!("error: {e}");
                applied.insert(name.clone(), serving(&lv.routes, &wanted));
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
pub fn live_hostnames(topo: &Topology, plan: &Plan, applied: &Carried) -> BTreeSet<String> {
    plan.rendered
        .hostnames
        .iter()
        .filter(|h| h.state == HostnameState::Routable && !h.ingress.is_empty())
        .filter(|h| {
            h.ingress.iter().all(|c| {
                topo.gateway(c).map(|g| g.mode == GatewayMode::Managed).unwrap_or(false)
                    && applied.get(c).map(|s| s.contains_key(&h.hostname)).unwrap_or(false)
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
    /// Deletions skipped because a zone would lose more records than the
    /// removal limit allows in one pass.
    pub held: Vec<String>,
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

/// How a DNS pass runs.
#[derive(Debug, Clone, Copy)]
pub struct DnsOptions<'a> {
    /// This installation's instance id (see `dns::owner_prefix`).
    pub instance: &'a str,
    pub removal_limit: Option<usize>,
    pub dry_run: bool,
}

/// Plans (and unless `dry_run`, executes) DNS for every zone. Creation,
/// adoption, conversion and retargeting only happen for live hostnames;
/// existing records of hostnames that are temporarily not live are kept.
///
/// Cloudflare calls per pass: one listing of this installation's records
/// per zone, plus one lookup by name for each live hostname that has no
/// record yet (new, or in conflict).
pub async fn dns_phase(
    cf: &CloudflareClient,
    topo: &Topology,
    plan: &Plan,
    live: &BTreeSet<String>,
    opts: DnsOptions<'_>,
) -> DnsOutcome {
    let mut outcome = DnsOutcome::default();
    let prefix = owner_prefix(opts.instance);
    let dry_run = opts.dry_run;

    // group by CF zone id (several configured zone names may share one)
    let mut by_zone: BTreeMap<String, Vec<DesiredRecord>> = BTreeMap::new();
    let mut live_ids = BTreeSet::new();
    for z in &topo.zones {
        by_zone.entry(z.cf_zone_id.clone()).or_default();
    }
    // Invalid hostnames stay in `desired` (never live), so their existing
    // records are kept rather than deleted as orphans.
    for h in &plan.rendered.hostnames {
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
        let managed = match cf.list_by_comment_prefix(&zone_id, &prefix).await {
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
        let mut lookup_failed = BTreeSet::new();
        for d in &desired {
            // Only live hostnames get records created, and one that already
            // owns its record needs no lookup (a CNAME excludes other records).
            let owns = managed.iter().any(|m| {
                parse_ownership(m.comment.as_deref(), &prefix).flatten() == Some(d.hostname_id)
                    && m.name.trim_end_matches('.').eq_ignore_ascii_case(&d.name)
            });
            if owns || !live_ids.contains(&d.hostname_id) {
                continue;
            }
            match cf.list_by_name(&zone_id, &d.name).await {
                Ok(recs) => {
                    at_names.insert(d.name.clone(), recs);
                }
                Err(e) => {
                    // without knowing what is at the name, plan nothing for it
                    lookup_failed.insert(d.hostname_id);
                    outcome.errors.push((Some(d.hostname_id), format!("{}: {e}", d.name)))
                }
            }
        }
        let mut target_addrs = HashMap::new();
        let has_address_records = |name: &str| {
            at_names.get(name).map(|v| v.iter().any(|r| r.rtype == "A" || r.rtype == "AAAA")).unwrap_or(false)
        };
        for d in desired.iter().filter(|d| d.adoptable && has_address_records(&d.name)) {
            if !target_addrs.contains_key(&d.target) {
                target_addrs.insert(d.target.clone(), resolve_target(cf, topo, &d.target).await);
            }
        }
        let state = ZoneState { managed, at_names };
        let ops = plan_zone(&desired, &state, &target_addrs, &prefix);
        let deletes = ops.iter().filter(|o| matches!(o, DnsOp::Delete { .. })).count();
        let hold_deletes = opts.removal_limit.is_some_and(|l| deletes > l);
        if hold_deletes {
            outcome.held.push(format!("zone {zone_id}: {deletes} record deletions"));
        }
        for op in ops {
            let gated = match &op {
                DnsOp::Delete { .. } => hold_deletes,
                DnsOp::Conflict { .. } => false,
                other => op_hostname(other).map(|id| !live_ids.contains(&id) || lookup_failed.contains(&id)).unwrap_or(false),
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
pub fn remember(memory: &mut Memory, topo: &Topology, live: &LiveMap, applied: &Carried) {
    for g in &topo.gateways {
        if let Some(Ok(_)) = live.get(&g.name) {
            let e = memory.entry(g.name.clone()).or_default();
            e.detected = g.detected.clone();
            let carried = applied.get(&g.name).cloned().unwrap_or_default();
            e.hosts = carried.keys().cloned().collect();
            e.routes = Some(carried);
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
    /// Removals held back by the removal limit; a pass with
    /// `removal_limit: None` (an admin's confirmation) carries them out.
    pub held: Vec<String>,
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
    /// Tags this installation's DNS records (see `dns::owner_prefix`).
    pub instance: &'a str,
    /// Most hostnames a gateway, or records a zone, may lose in one pass
    /// before the pass holds those removals for confirmation. `None` = no limit.
    pub removal_limit: Option<usize>,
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
    let (applied, outcomes) =
        apply_gateways(topo, &p, &live, memory, input.clients, input.persist, input.dry_run, input.removal_limit).await;
    if !input.dry_run {
        remember(memory, topo, &live, &applied);
    }
    for (name, o) in &outcomes {
        if !o.held.is_empty() {
            report.held.push(format!("{name}: {} hostname routes", o.held.len()));
        }
    }
    report.gateways = outcomes;
    report.live_hostnames = live_hostnames(topo, &p, &applied);
    if let Some(cf) = input.cloudflare {
        let opts = DnsOptions { instance: input.instance, removal_limit: input.removal_limit, dry_run: input.dry_run };
        report.dns = dns_phase(cf, topo, &p, &report.live_hostnames, opts).await;
        report.held.extend(report.dns.held.iter().cloned());
    }
    (report, live)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(host: &str, backend: &[&str]) -> LiteRoute {
        serde_json::from_value(serde_json::json!({"host": [host], "backend": backend})).unwrap()
    }

    #[test]
    fn a_route_serves_only_the_current_destination() {
        let want = r("a.example.com", &["10.0.0.1:25565"]);
        assert!(route_serves(&r("A.example.com", &["10.0.0.1:25565"]), &want));
        // allocation changed since: the old backend does not serve
        assert!(!route_serves(&r("a.example.com", &["10.0.0.9:25565"]), &want));
        // suspended (fallback MOTD) vs not
        let mut susp = want.clone();
        susp.fallback = Some(gate_routing_core::route::Fallback { motd: Some("suspended".into()), ..Default::default() });
        assert!(!route_serves(&want, &susp));
        // options matter
        let mut pp = want.clone();
        pp.proxy_protocol = true;
        assert!(!route_serves(&want, &pp));
        // a hop route with some of the wanted next hops serves
        let hops = r("a.example.com", &["10.20.0.21:25565", "10.20.0.22:25565"]);
        assert!(route_serves(&r("a.example.com", &["10.20.0.22:25565"]), &hops));
        assert!(!route_serves(&r("a.example.com", &[]), &hops));
    }

    #[test]
    fn serving_picks_matching_hosts() {
        let wanted = BTreeMap::from([
            ("a.example.com".to_string(), r("a.example.com", &["10.0.0.1:1"])),
            ("b.example.com".to_string(), r("b.example.com", &["10.0.0.2:1"])),
        ]);
        let live = vec![r("a.example.com", &["10.0.0.1:1"]), r("b.example.com", &["10.0.0.3:1"]), r("*", &["127.0.0.1:1"])];
        let s = serving(&live, &wanted);
        assert_eq!(s.keys().cloned().collect::<Vec<_>>(), vec!["a.example.com".to_string()]);
    }

    #[test]
    fn memory_from_older_versions_still_loads() {
        let m: GatewayMemory = serde_json::from_str(r#"{"detected":null,"hosts":["a.example.com"]}"#).unwrap();
        assert!(m.routes.is_none());
    }
}
