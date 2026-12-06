//! Scenario tests across graph validation, rendering and import, using a
//! topology shaped like the lab (two direct ingress gateways chained to two
//! proxy-mode inner gateways, plus a third ingress that reaches its node
//! directly).

use crate::graph::{has_errors, topo_order, validate, Severity};
use crate::import::{classify, GatewayRoutes, SkipKind};
use crate::model::*;
use crate::render::{render, HostnameState, RenderSettings};
use crate::route::LiteRoute;
use std::collections::HashMap;
use uuid::Uuid;

const LOC_FRA: Uuid = Uuid::from_u128(0x10);
const LOC_AMS: Uuid = Uuid::from_u128(0x11);
const NODE_FRA: Uuid = Uuid::from_u128(0x20);
const NODE_AMS: Uuid = Uuid::from_u128(0x21);
const NODE_ZERO: Uuid = Uuid::from_u128(0x22);
const A_SURV: Uuid = Uuid::from_u128(0x30);
const A_CREA: Uuid = Uuid::from_u128(0x31);
const A_SKY: Uuid = Uuid::from_u128(0x32);
const A_ZERO: Uuid = Uuid::from_u128(0x33);
const S_SURV: Uuid = Uuid::from_u128(0x40);
const S_CREA: Uuid = Uuid::from_u128(0x41);
const S_SKY: Uuid = Uuid::from_u128(0x42);
const S_ZERO: Uuid = Uuid::from_u128(0x43);

fn detected(mode: InboundMode, trusted: &[&str]) -> Option<Detected> {
    Some(Detected {
        gate_version: Some("v0.83.4".into()),
        api: None,
        lite_enabled: true,
        inbound_mode: mode,
        trusted_proxies: trusted.iter().map(|s| s.parse().unwrap()).collect(),
    })
}

fn gw(name: &str, upstream: &str, egress: &str, reach: Reach, mode: InboundMode, trusted: &[&str]) -> Gateway {
    Gateway {
        name: name.into(),
        upstream_address: upstream.into(),
        egress_ips: vec![egress.parse().unwrap()],
        reach,
        mode: GatewayMode::Managed,
        detected: detected(mode, trusted),
    }
}

fn panel() -> PanelSnapshot {
    let mut p = PanelSnapshot::default();
    for (u, n, l) in [(NODE_FRA, "fra-1", LOC_FRA), (NODE_AMS, "ams-1", LOC_AMS), (NODE_ZERO, "zero-1", LOC_AMS)] {
        p.nodes.insert(u, Node { uuid: u, name: n.into(), location: l, gate_backend_host: None });
    }
    for (u, n, ip, port) in [
        (A_SURV, NODE_FRA, "10.30.0.101", 25565),
        (A_CREA, NODE_FRA, "10.30.0.101", 25566),
        (A_SKY, NODE_AMS, "10.40.0.101", 25565),
        (A_ZERO, NODE_ZERO, "0.0.0.0", 25570),
    ] {
        p.allocations.insert(u, Allocation { uuid: u, node: n, ip: ip.parse().unwrap(), ip_alias: None, port });
    }
    for (u, short, name, node, alloc) in [
        (S_SURV, "0000aa01", "survival", NODE_FRA, A_SURV),
        (S_CREA, "0000aa02", "creative", NODE_FRA, A_CREA),
        (S_SKY, "0000aa03", "skyblock", NODE_AMS, A_SKY),
        (S_ZERO, "0000aa04", "broken", NODE_ZERO, A_ZERO),
    ] {
        p.servers.insert(
            u,
            Server {
                uuid: u,
                uuid_short: short.into(),
                name: name.into(),
                node,
                primary_allocation: Some(alloc),
                allocations: vec![alloc],
                suspended: false,
                status: None,
                routing_excluded: None,
            },
        );
    }
    p
}

fn hostname(h: &str, server: Uuid, target: &str) -> Hostname {
    Hostname { id: hostname_id(h), server, hostname: h.into(), target: target.into(), allocation: None, overrides: Default::default(), adopt_dns: false }
}

fn topo() -> Topology {
    let ingress_trust = ["10.20.0.11/32", "10.20.0.12/32"];
    Topology {
        gateways: vec![
            gw("gw-in-1", "10.20.0.11:25565", "10.20.0.11", Reach::None, InboundMode::Direct, &[]),
            gw("gw-in-2", "10.20.0.12:25565", "10.20.0.12", Reach::None, InboundMode::Direct, &[]),
            gw("gw-in-3", "10.40.0.13:25565", "10.40.0.13", Reach::Some { nodes: vec![], locations: vec![LOC_AMS] }, InboundMode::Direct, &[]),
            gw("gw-fra-a", "10.20.0.21:25565", "10.30.0.21", Reach::Some { nodes: vec![], locations: vec![LOC_FRA] }, InboundMode::Proxy, &ingress_trust),
            gw("gw-fra-b", "10.20.0.22:25565", "10.30.0.22", Reach::Some { nodes: vec![], locations: vec![LOC_FRA] }, InboundMode::Proxy, &ingress_trust),
        ],
        links: vec![
            Link { from: "gw-in-1".into(), to: "gw-fra-a".into(), priority: 0 },
            Link { from: "gw-in-1".into(), to: "gw-fra-b".into(), priority: 1 },
            Link { from: "gw-in-2".into(), to: "gw-fra-a".into(), priority: 1 },
            Link { from: "gw-in-2".into(), to: "gw-fra-b".into(), priority: 0 },
        ],
        targets: vec![
            EdgeTarget { name: "edge-eu.play.example.com".into(), gateways: vec!["gw-in-1".into(), "gw-in-2".into()] },
            EdgeTarget { name: "edge-ams.play.example.com".into(), gateways: vec!["gw-in-3".into()] },
        ],
        zones: vec![Zone { name: "play.example.com".into(), cf_zone_id: "zone1".into(), default_target: "edge-eu.play.example.com".into() }],
        hostnames: vec![
            hostname("survival.play.example.com", S_SURV, "edge-eu.play.example.com"),
            hostname("creative.play.example.com", S_CREA, "edge-eu.play.example.com"),
            hostname("skyblock.play.example.com", S_SKY, "edge-ams.play.example.com"),
        ],
        static_routes: Default::default(),
        catch_all: Default::default(),
    }
}

#[test]
fn lab_topology_is_valid() {
    let issues = validate(&topo());
    assert!(!has_errors(&issues), "{issues:#?}");
}

#[test]
fn rejects_link_into_direct_gateway() {
    let mut t = topo();
    t.links.push(Link { from: "gw-in-1".into(), to: "gw-in-3".into(), priority: 5 });
    let issues = validate(&t);
    assert!(issues.iter().any(|i| i.severity == Severity::Error && i.message.contains("D14")), "{issues:#?}");
}

#[test]
fn rejects_untrusted_egress_and_proxy_ingress_and_cycles() {
    let mut t = topo();
    t.gateways[3].detected = detected(InboundMode::Proxy, &["10.20.0.11/32"]); // gw-fra-a forgets gw-in-2
    t.targets[1].gateways.push("gw-fra-b".into()); // proxy gateway as ingress
    t.links.push(Link { from: "gw-fra-a".into(), to: "gw-fra-b".into(), priority: 0 });
    t.links.push(Link { from: "gw-fra-b".into(), to: "gw-fra-a".into(), priority: 0 });
    let issues = validate(&t);
    let errs: Vec<String> = issues.iter().filter(|i| i.severity == Severity::Error).map(|i| i.to_string()).collect();
    assert!(errs.iter().any(|e| e.contains("does not trust gw-in-2")), "{errs:#?}");
    assert!(errs.iter().any(|e| e.contains("cannot receive players directly")), "{errs:#?}");
    assert!(errs.iter().any(|e| e.contains("cycle")), "{errs:#?}");
}

#[test]
fn renders_chained_and_direct_routes() {
    let t = topo();
    let r = render(&t, &panel(), &RenderSettings::default());
    assert!(!has_errors(&r.issues), "{:#?}", r.issues);

    // ingress 1 prefers fra-a, ingress 2 prefers fra-b (priorities)
    let in1 = &r.routes["gw-in-1"];
    let surv = in1.iter().find(|x| x.host == ["survival.play.example.com"]).unwrap();
    assert_eq!(surv.backend, vec!["10.20.0.21:25565", "10.20.0.22:25565"]);
    assert_eq!(surv.strategy.as_deref(), Some("sequential"));
    assert!(surv.proxy_protocol);
    assert!(!surv.modify_virtual_host);
    // hop routes must not cache pings (Gate's cache key ignores the host)
    assert_eq!(surv.cache_ping_ttl.as_deref(), Some("-1s"));
    let in2 = &r.routes["gw-in-2"];
    let surv2 = in2.iter().find(|x| x.host == ["survival.play.example.com"]).unwrap();
    assert_eq!(surv2.backend, vec!["10.20.0.22:25565", "10.20.0.21:25565"]);

    // inner gateways point at the allocation
    let fa = &r.routes["gw-fra-a"];
    let s = fa.iter().find(|x| x.host == ["survival.play.example.com"]).unwrap();
    assert_eq!(s.backend, vec!["10.30.0.101:25565"]);
    assert!(!s.proxy_protocol);

    // skyblock only on gw-in-3, direct
    assert!(r.routes["gw-in-3"].iter().any(|x| x.host == ["skyblock.play.example.com"] && x.backend == ["10.40.0.101:25565"]));
    assert!(!r.routes["gw-in-1"].iter().any(|x| x.host == ["skyblock.play.example.com"]));

    // no catch-all: Gate drops unknown hosts without answering
    for list in r.routes.values() {
        assert!(!list.is_empty());
        assert!(!list.iter().any(|x| x.is_catch_all() || x.has_glob()));
    }
    assert_eq!(in1[0].host, vec!["creative.play.example.com"]);

    let plan = r.plan("survival.play.example.com").unwrap();
    assert_eq!(plan.carriers.len(), 4);
    assert_eq!(plan.state, HostnameState::Routable);
}

#[test]
fn unroutable_and_invalid_hostnames() {
    let mut t = topo();
    // ams server behind the EU target: EU ingress cannot reach ams-1
    t.hostnames.push(hostname("wrong.play.example.com", S_SKY, "edge-eu.play.example.com"));
    // 0.0.0.0 allocation
    t.hostnames.push(hostname("broken.play.example.com", S_ZERO, "edge-ams.play.example.com"));
    // duplicate + reserved (edge target name)
    t.hostnames.push(hostname("survival.play.example.com", S_CREA, "edge-eu.play.example.com"));
    t.hostnames.push(hostname("edge-eu.play.example.com", S_CREA, "edge-eu.play.example.com"));
    let r = render(&t, &panel(), &RenderSettings::default());
    assert!(matches!(&r.plan("wrong.play.example.com").unwrap().state, HostnameState::Unroutable(m) if m.contains("cannot reach")));
    assert!(matches!(&r.plan("broken.play.example.com").unwrap().state, HostnameState::Unroutable(m) if m.contains("gate_backend_host")));
    assert!(r.hostnames.iter().any(|h| matches!(&h.state, HostnameState::Invalid(m) if m.contains("duplicate"))));
    assert!(r.hostnames.iter().any(|h| matches!(&h.state, HostnameState::Invalid(m) if m.contains("edge target name"))));
    // the invalid edge-target hostname keeps its zone, so DNS keeps (not deletes) its record
    assert!(r.plan("edge-eu.play.example.com").is_none_or(|p| p.zone.is_some()));
    assert!(r.hostnames.iter().filter(|h| matches!(h.state, HostnameState::Invalid(_))).all(|h| h.zone.is_some()));
    assert!(!r.routes["gw-in-1"].iter().any(|x| x.host == ["wrong.play.example.com"]));

    // names below an edge target are ordinary hostnames
    let mut t = topo();
    t.hostnames.push(hostname("mc.edge-eu.play.example.com", S_CREA, "edge-eu.play.example.com"));
    let r = render(&t, &panel(), &RenderSettings::default());
    assert!(!matches!(r.plan("mc.edge-eu.play.example.com").unwrap().state, HostnameState::Invalid(_)));
}

#[test]
fn suspended_server_answers_pings_only_on_last_hop() {
    let t = topo();
    let mut p = panel();
    p.servers.get_mut(&S_SURV).unwrap().suspended = true;
    let r = render(&t, &p, &RenderSettings::default());
    let last = r.routes["gw-fra-a"].iter().find(|x| x.host == ["survival.play.example.com"]).unwrap();
    assert_eq!(last.backend, vec!["127.0.0.1:1"]);
    assert!(last.fallback.as_ref().unwrap().motd.as_ref().unwrap().contains("suspended"));
    let hop = r.routes["gw-in-1"].iter().find(|x| x.host == ["survival.play.example.com"]).unwrap();
    assert_eq!(hop.backend.len(), 2);
}

#[test]
fn static_glob_overlap_is_rejected() {
    let mut t = topo();
    t.static_routes.insert("gw-fra-a".into(), vec![LiteRoute::new("*.play.example.com", "10.9.9.9:25565")]);
    let r = render(&t, &panel(), &RenderSettings::default());
    assert!(matches!(&r.plan("survival.play.example.com").unwrap().state, HostnameState::Invalid(m) if m.contains("overlaps")));
}

#[test]
fn apply_order_is_inner_first() {
    let order: Vec<String> = topo_order(&topo()).into_iter().rev().collect();
    let pos = |n: &str| order.iter().position(|x| x == n).unwrap();
    assert!(pos("gw-fra-a") < pos("gw-in-1"));
    assert!(pos("gw-fra-b") < pos("gw-in-2"));
}

#[test]
fn import_roundtrips_rendered_config() {
    let t = topo();
    let p = panel();
    let r = render(&t, &p, &RenderSettings::default());
    let live: Vec<GatewayRoutes> = r.routes.iter().map(|(g, routes)| GatewayRoutes { gateway: g, routes }).collect();
    let mut bare = t.clone();
    bare.hostnames.clear();
    let plan = classify(&bare, &p, &live, &|_| vec![]);
    assert!(plan.is_committable(), "{:#?}", plan.skipped);
    let names: Vec<&str> = plan.hostnames.iter().map(|h| h.hostname.as_str()).collect();
    assert_eq!(names, vec!["creative.play.example.com", "skyblock.play.example.com", "survival.play.example.com"]);
    let surv = &plan.hostnames[2];
    assert_eq!(surv.server, S_SURV);
    assert_eq!(surv.target, "edge-eu.play.example.com");
    assert!(surv.allocation.is_none());
}

#[test]
fn import_flags_shadowed_static_and_blocked_rows() {
    let t = topo();
    let p = panel();
    let mut hop_no_pp = LiteRoute::new("nopp.play.example.com", "10.20.0.21:25565");
    hop_no_pp.proxy_protocol = false;
    let in1 = vec![
        LiteRoute::new("*.legacy.example.com", "10.30.0.200:25565"),
        LiteRoute::new("x.legacy.example.com", "10.30.0.101:25565"),
        LiteRoute::new("lobby.play.example.com", "10.99.0.1:25565"),
        hop_no_pp,
        LiteRoute::new("*", "127.0.0.1:1"),
    ];
    let live = vec![GatewayRoutes { gateway: "gw-in-1", routes: &in1 }];
    let plan = classify(&t, &p, &live, &|_| vec![]);
    assert!(plan.skipped.iter().any(|s| s.host == "x.legacy.example.com" && matches!(s.kind, SkipKind::Shadowed)));
    assert!(plan.skipped.iter().any(|s| s.host == "nopp.play.example.com" && matches!(s.kind, SkipKind::Blocked)));
    let statics = &plan.statics["gw-in-1"];
    assert_eq!(statics.len(), 2); // glob + unknown backend
    assert!(plan.catch_alls.contains_key("gw-in-1"));
    assert!(!plan.is_committable());
}

#[test]
fn catch_all_only_when_the_operator_kept_one() {
    let mut t = topo();
    t.hostnames.clear();
    let r = render(&t, &panel(), &RenderSettings::default());
    // nothing to route: only the placeholder, which no player sends and which has no MOTD
    for list in r.routes.values() {
        assert_eq!(list.len(), 1);
        assert!(list[0].is_placeholder() && list[0].fallback.is_none());
    }
    let mut own = LiteRoute::new("*", "10.9.9.9:25565");
    own.fallback = Some(Default::default());
    t.catch_all.insert("gw-in-1".into(), own.clone());
    let r = render(&t, &panel(), &RenderSettings::default());
    assert_eq!(r.routes["gw-in-1"], vec![own]);

    // import keeps an operator's catch-all, drops the placeholder and the one the panel used to write
    let mut old = LiteRoute::new("*", "127.0.0.1:1");
    old.fallback = Some(crate::route::Fallback { motd: Some("§cUnknown server address".into()), ..Default::default() });
    let p = panel();
    let a = vec![LiteRoute::new("*", "10.9.9.9:25565")];
    let b = vec![crate::render::placeholder_route(), old];
    let live = vec![GatewayRoutes { gateway: "gw-in-1", routes: &a }, GatewayRoutes { gateway: "gw-in-2", routes: &b }];
    let plan = classify(&t, &p, &live, &|_| vec![]);
    assert!(plan.catch_alls.contains_key("gw-in-1"));
    assert!(!plan.catch_alls.contains_key("gw-in-2"));
    assert!(!plan.statics.contains_key("gw-in-2"));
    assert!(plan.skipped.iter().all(|s| s.gateway != "gw-in-2"));
}

#[test]
fn import_resolves_hostname_backends() {
    let mut t = topo();
    t.links.clear();
    t.targets = vec![EdgeTarget { name: "edge-ams.play.example.com".into(), gateways: vec!["gw-in-3".into()] }];
    let p = panel();
    let routes = vec![LiteRoute::new("sky.play.example.com", "ams-1.nodes.internal:25565")];
    let live = vec![GatewayRoutes { gateway: "gw-in-3", routes: &routes }];
    let resolver = |h: &str| {
        let mut m = HashMap::new();
        m.insert("ams-1.nodes.internal", vec!["10.40.0.101".parse().unwrap()]);
        m.get(h).cloned().unwrap_or_default()
    };
    let plan = classify(&t, &p, &live, &resolver);
    assert_eq!(plan.hostnames.len(), 1);
    assert_eq!(plan.hostnames[0].server, S_SKY);
}

fn hostname_id(hostname: &str) -> Uuid {
    Uuid::new_v5(&Uuid::from_u128(0x6a4f_0c7e_3b1d_4e7a_9c2f_5d8b_1e3a_7c90), hostname.as_bytes())
}

#[test]
fn admin_exclusion_makes_hostnames_unroutable() {
    let t = topo();
    let mut p = panel();
    p.servers.get_mut(&S_SURV).unwrap().routing_excluded = Some("excluded from hostname routing by an admin (set on this server)".into());
    let r = render(&t, &p, &RenderSettings::default());
    assert!(matches!(&r.plan("survival.play.example.com").unwrap().state, HostnameState::Unroutable(m) if m.contains("by an admin")));
    // no route anywhere, but the zone is kept (DNS keeps, does not delete, the record)
    assert!(r.routes.values().flatten().all(|x| x.host != ["survival.play.example.com"]));
    assert!(r.plan("survival.play.example.com").unwrap().zone.is_some());

    // import: a live route to an excluded server is blocked, not adopted
    let live_r = render(&t, &panel(), &RenderSettings::default());
    let live: Vec<GatewayRoutes> = live_r.routes.iter().map(|(g, routes)| GatewayRoutes { gateway: g, routes }).collect();
    let mut bare = t.clone();
    bare.hostnames.clear();
    let plan = classify(&bare, &p, &live, &|_| vec![]);
    assert!(plan.skipped.iter().any(|s| s.host == "survival.play.example.com" && matches!(s.kind, SkipKind::Blocked) && s.reason.contains("by an admin")), "{:#?}", plan.skipped);
    assert!(!plan.hostnames.iter().any(|h| h.hostname == "survival.play.example.com"));
}

#[test]
fn import_never_guesses_between_servers_sharing_an_address() {
    let t = topo();
    let mut p = panel();
    // a second node with the same private address and port as survival's
    let (node2, a2, s2) = (Uuid::from_u128(0x2f), Uuid::from_u128(0x3f), Uuid::from_u128(0x4f));
    p.nodes.insert(node2, Node { uuid: node2, name: "fra-2".into(), location: LOC_FRA, gate_backend_host: None });
    p.allocations.insert(a2, Allocation { uuid: a2, node: node2, ip: "10.30.0.101".parse().unwrap(), ip_alias: None, port: 25565 });
    p.servers.insert(s2, Server { uuid: s2, uuid_short: "0000aa4f".into(), name: "twin".into(), node: node2, primary_allocation: Some(a2), allocations: vec![a2], suspended: false, status: None, routing_excluded: None });
    let routes = vec![LiteRoute::new("x.play.example.com", "10.30.0.101:25565")];
    let live = vec![GatewayRoutes { gateway: "gw-fra-a", routes: &routes }];
    let plan = classify(&t, &p, &live, &|_| vec![]);
    assert!(plan.skipped.iter().any(|s| s.host == "x.play.example.com" && matches!(s.kind, SkipKind::Blocked) && s.reason.contains("2 server")), "{:#?}", plan.skipped);
}

#[test]
fn any_panel_status_stops_routing_to_the_server() {
    let t = topo();
    for st in [ServerStatus::Installing, ServerStatus::InstallFailed, ServerStatus::RestoringBackup, ServerStatus::BackupRestoreFailed, ServerStatus::Unknown] {
        let mut p = panel();
        p.servers.get_mut(&S_SURV).unwrap().status = Some(st);
        let r = render(&t, &p, &RenderSettings::default());
        let direct: Vec<_> = r.routes.values().flatten().filter(|x| x.host == ["survival.play.example.com"] && x.backend == [RenderSettings::default().unreachable_backend]).collect();
        assert!(!direct.is_empty(), "{st:?}: {:#?}", r.routes);
    }
    // a status this build does not know parses as Unknown, not as "no status"
    let s: ServerStatus = serde_json::from_value(serde_json::json!("REINSTALL_FAILED")).unwrap();
    assert_eq!(s, ServerStatus::Unknown);
    let s: ServerStatus = serde_json::from_value(serde_json::json!("BACKUP_RESTORE_FAILED")).unwrap();
    assert_eq!(s, ServerStatus::BackupRestoreFailed);
}
