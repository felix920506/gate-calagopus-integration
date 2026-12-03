//! gatectl: prototype controller for the Gate × Calagopus integration.

mod config;
mod panel;
mod reconcile;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use config::HostnameConfig;
use gate_routing_core::gateconfig::parse_gate_config;
use gate_routing_core::hostname::hostname_in_zone;
use gate_routing_core::import::{classify, GatewayRoutes};
use gate_routing_core::route::LiteRoute;
use reconcile::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Parser)]
#[command(about = "Reconciles Gate Lite gateways and Cloudflare DNS from Calagopus data (prototype)")]
struct Cli {
    #[arg(short, long, env = "GATECTL_CONFIG", default_value = "gatectl.yaml")]
    config: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show each gateway's status, inbound mode and trusted proxies.
    Probe,
    /// Validate the graph and hostnames, show route and DNS diffs (no writes).
    Plan {
        #[arg(long)]
        json: bool,
    },
    /// Apply routes (inner gateways first), then DNS.
    Apply {
        /// Keep reconciling every N seconds.
        #[arg(long)]
        watch: Option<u64>,
        /// Carry out removals beyond `settings.removal_limit`.
        #[arg(long)]
        allow_removals: bool,
    },
    /// Print the desired lite.routes for one gateway as YAML.
    Render { gateway: String },
    /// Classify live gateway routes into hostnames / static routes.
    Import {
        /// Use these config.yml files instead of the live API: gateway=path
        #[arg(long = "from-file")]
        from_file: Vec<String>,
        /// Write a YAML fragment (hostnames, static_routes, catch_all) here.
        #[arg(long)]
        write: Option<PathBuf>,
        /// Write even with blocked rows. Blocked routes are then DROPPED from
        /// the gateways once they are managed (the panel owns the whole list).
        #[arg(long)]
        force: bool,
    },
    /// Servers without a hostname, with the name generation would give them.
    Pending,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli).await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn load_all(cli: &Cli) -> Result<(config::Config, gate_routing_core::model::PanelSnapshot, gate_routing_core::model::Topology)> {
    let cfg = config::load(&cli.config)?;
    let (snapshot, locations) = panel::load(&cfg.panel).await?;
    let topo = cfg.topology(&snapshot, &locations)?;
    Ok((cfg, snapshot, topo))
}

fn state_path(cli: &Cli, cfg: &config::Config) -> PathBuf {
    match &cfg.state_file {
        Some(p) => PathBuf::from(p),
        None => cli.config.with_file_name("gatectl-state.json"),
    }
}

fn print_issues(issues: &[gate_routing_core::graph::Issue]) {
    if issues.is_empty() {
        println!("validation: ok");
    }
    for i in issues {
        println!("  {i}");
    }
}

fn route_summary(r: &LiteRoute) -> String {
    let mut s = format!("{} -> {}", r.host.join(","), r.backend.join(","));
    if r.proxy_protocol {
        s.push_str(" [proxy]");
    }
    if let Some(st) = &r.strategy {
        s.push_str(&format!(" [{st}]"));
    }
    s
}

fn diff_routes(live: &[LiteRoute], desired: &[LiteRoute]) -> Vec<String> {
    let key = |r: &LiteRoute| r.host.join(",").to_ascii_lowercase();
    let l: BTreeMap<String, &LiteRoute> = live.iter().map(|r| (key(r), r)).collect();
    let d: BTreeMap<String, &LiteRoute> = desired.iter().map(|r| (key(r), r)).collect();
    let mut out = Vec::new();
    for (k, r) in &d {
        match l.get(k) {
            None => out.push(format!("+ {}", route_summary(r))),
            Some(x) if x.normalized() != r.normalized() => {
                out.push(format!("~ {}  (was {})", route_summary(r), route_summary(x)))
            }
            _ => {}
        }
    }
    for (k, r) in &l {
        if !d.contains_key(k) {
            out.push(format!("- {}", route_summary(r)));
        }
    }
    let lk: Vec<String> = live.iter().map(key).collect();
    let dk: Vec<String> = desired.iter().map(key).collect();
    if out.is_empty() && lk != dk {
        out.push("~ order changes".into());
    }
    out
}

async fn run(cli: Cli) -> Result<()> {
    match &cli.cmd {
        Cmd::Probe => {
            let (cfg, _snap, mut topo) = load_all(&cli).await?;
            let state = State::load(&state_path(&cli, &cfg));
            let live = probe(&mut topo, &gate_clients(&cfg), &state.gateways).await;
            for g in &topo.gateways {
                match (&g.detected, live.get(&g.name)) {
                    (Some(d), Some(Ok(l))) => println!(
                        "{:<12} {:<8} gate {:<8} inbound={:<6} routes={:<3} conns={:<3} trusted=[{}]",
                        g.name,
                        format!("{:?}", g.mode).to_lowercase(),
                        l.gate_version,
                        format!("{:?}", d.inbound_mode).to_lowercase(),
                        l.routes.len(),
                        l.connections,
                        d.trusted_proxies.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ")
                    ),
                    (_, Some(Err(e))) => println!("{:<12} UNREACHABLE: {e}", g.name),
                    _ => println!("{:<12} unknown", g.name),
                }
            }
        }
        Cmd::Plan { json } => {
            let (cfg, snap, mut topo) = load_all(&cli).await?;
            let state = State::load(&state_path(&cli, &cfg));
            let clients = gate_clients(&cfg);
            let live = probe(&mut topo, &clients, &state.gateways).await;
            let p = plan(&topo, &snap, &cfg.settings.render);
            if *json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                    "issues": p.issues, "routes": p.rendered.routes, "hostnames": p.rendered.hostnames,
                }))?);
                return Ok(());
            }
            print_issues(&p.issues);
            println!("\nhostnames:");
            for h in &p.rendered.hostnames {
                let state = match &h.state {
                    gate_routing_core::render::HostnameState::Routable => "routable".to_string(),
                    gate_routing_core::render::HostnameState::Unroutable(r) => format!("UNROUTABLE ({r})"),
                    gate_routing_core::render::HostnameState::Invalid(r) => format!("INVALID ({r})"),
                };
                println!(
                    "  {:<34} -> {:<20} via {:<28} carriers=[{}] {state}",
                    h.hostname,
                    h.backend.clone().unwrap_or_default(),
                    h.target,
                    h.carriers.iter().cloned().collect::<Vec<_>>().join(",")
                );
            }
            println!("\ngateways:");
            let (applied, outcomes) = apply_gateways(&topo, &p, &live, &state.gateways, &clients, cfg.persist(), true, None).await;
            for g in &topo.gateways {
                let o = &outcomes[&g.name];
                println!("  {} [{}]", g.name, o.action);
                if let Some(Ok(l)) = live.get(&g.name) {
                    for line in diff_routes(&l.routes, p.rendered.routes.get(&g.name).map(|v| v.as_slice()).unwrap_or(&[])) {
                        println!("      {line}");
                    }
                }
                if !o.deferred.is_empty() {
                    println!("      deferred until a next hop carries it: {}", o.deferred.join(", "));
                }
                if !o.partial.is_empty() {
                    println!("      forwarded to ready hops only: {}", o.partial.join(", "));
                }
            }
            let live_hosts = live_hostnames(&topo, &p, &applied);
            let dns = match cloudflare(&cfg) {
                Some(cf) => {
                    let opts = DnsOptions { instance: instance(&cfg), removal_limit: None, dry_run: true };
                    dns_phase(&cf, &topo, &p, &live_hosts, opts).await
                }
                None => DnsOutcome::default(),
            };
            println!("\ndns (after the routes above are applied):");
            if dns.ops.is_empty() && dns.errors.is_empty() {
                println!("  in sync");
            }
            for (_z, op) in &dns.ops {
                println!("  {}", serde_json::to_string(op)?);
            }
            for (_, e) in &dns.errors {
                println!("  ERROR {e}");
            }
        }
        Cmd::Apply { watch, allow_removals } => loop {
            let (cfg, snap, mut topo) = load_all(&cli).await?;
            let spath = state_path(&cli, &cfg);
            let mut state = State::load(&spath);
            let clients = gate_clients(&cfg);
            let cf = cloudflare(&cfg);
            let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
            let input = SyncInput {
                panel: &snap,
                settings: &cfg.settings.render,
                clients: &clients,
                cloudflare: cf.as_ref(),
                persist: cfg.persist(),
                dry_run: false,
                instance: instance(&cfg),
                removal_limit: if *allow_removals { None } else { Some(cfg.settings.removal_limit.unwrap_or(10)) },
            };
            let (report, _live) = sync(&mut topo, &mut state.gateways, input).await;
            if !report.blocked.is_empty() {
                println!("[{ts}] refusing to apply; fix these first:\n  {}", report.blocked.join("\n  "));
            } else {
                for i in report.issues.iter() {
                    println!("[{ts}] {i}");
                }
                state.save(&spath)?;
                for (g, o) in &report.gateways {
                    if o.action != "unchanged" || !o.deferred.is_empty() || !o.partial.is_empty() {
                        let mut extra = String::new();
                        if !o.deferred.is_empty() {
                            extra.push_str(&format!(" (deferred: {})", o.deferred.join(", ")));
                        }
                        if !o.partial.is_empty() {
                            extra.push_str(&format!(" (ready hops only: {})", o.partial.join(", ")));
                        }
                        println!("[{ts}] {g}: {}{extra}", o.action);
                    }
                    for w in &o.warnings {
                        println!("[{ts}] {g}: warning: {w}");
                    }
                }
                for (z, op) in &report.dns.ops {
                    println!("[{ts}] dns {z}: {}", serde_json::to_string(op)?);
                }
                for (_, e) in &report.dns.errors {
                    println!("[{ts}] dns ERROR {e}");
                }
                if watch.is_none() {
                    println!("[{ts}] done: {} hostname(s) live", report.live_hostnames.len());
                }
            }
            match watch {
                Some(secs) => tokio::time::sleep(Duration::from_secs(*secs)).await,
                None => break,
            }
        },
        Cmd::Render { gateway } => {
            let (cfg, snap, mut topo) = load_all(&cli).await?;
            let state = State::load(&state_path(&cli, &cfg));
            let _ = probe(&mut topo, &gate_clients(&cfg), &state.gateways).await;
            let p = plan(&topo, &snap, &cfg.settings.render);
            let routes = p.rendered.routes.get(gateway).context("unknown gateway")?;
            print!("{}", serde_yaml::to_string(&serde_json::json!({"config": {"lite": {"routes": routes}}}))?);
        }
        Cmd::Import { from_file, write, force } => {
            let (cfg, snap, mut topo) = load_all(&cli).await?;
            let state = State::load(&state_path(&cli, &cfg));
            let live = probe(&mut topo, &gate_clients(&cfg), &state.gateways).await;
            let mut routes: BTreeMap<String, Vec<LiteRoute>> = BTreeMap::new();
            let files: BTreeMap<&str, &str> = from_file.iter().filter_map(|s| s.split_once('=')).collect();
            for g in &topo.gateways {
                if let Some(path) = files.get(g.name.as_str()) {
                    let raw = std::fs::read_to_string(path)?;
                    routes.insert(g.name.clone(), parse_gate_config(&raw, None)?.routes);
                } else if let Some(Ok(l)) = live.get(&g.name) {
                    routes.insert(g.name.clone(), l.routes.clone());
                } else {
                    println!("warning: {} unreachable and no --from-file given; skipped", g.name);
                }
            }
            let gr: Vec<GatewayRoutes> = routes.iter().map(|(g, r)| GatewayRoutes { gateway: g, routes: r }).collect();
            // DNS names in backends resolve via system DNS.
            let mut cache: BTreeMap<String, Vec<std::net::IpAddr>> = BTreeMap::new();
            for r in routes.values().flatten() {
                for b in &r.backend {
                    if let Some((h, _)) = b.rsplit_once(':') {
                        if h.parse::<std::net::IpAddr>().is_err() && !cache.contains_key(h) {
                            let ips = tokio::net::lookup_host((h, 0)).await.map(|i| i.map(|a| a.ip()).collect()).unwrap_or_default();
                            cache.insert(h.to_ascii_lowercase(), ips);
                        }
                    }
                }
            }
            let resolver = |h: &str| cache.get(&h.to_ascii_lowercase()).cloned().unwrap_or_default();
            let plan = classify(&topo, &snap, &gr, &resolver);

            println!("hostnames ({}):", plan.hostnames.len());
            for h in &plan.hostnames {
                println!("  {:<34} -> {} ({}) target={} path=[{}]", h.hostname, h.server_name, h.server, h.target, h.live_path.iter().cloned().collect::<Vec<_>>().join(","));
                for n in &h.notes {
                    println!("      note: {n}");
                }
            }
            println!("static routes:");
            for (g, rows) in &plan.statics {
                for r in rows {
                    println!("  {g}: {} ({})", route_summary(&r.route), r.reason);
                }
            }
            println!("catch-alls: {}", plan.catch_alls.keys().cloned().collect::<Vec<_>>().join(", "));
            println!("needs attention:");
            for s in &plan.skipped {
                println!("  [{:?}] {} on {}: {}", s.kind, s.host, s.gateway, s.reason);
            }
            if plan.skipped.is_empty() {
                println!("  nothing");
            }
            let seen: BTreeSet<_> = plan.hostnames.iter().map(|h| h.server).collect();
            let unmatched: Vec<String> = snap.servers.values().filter(|s| !seen.contains(&s.uuid)).map(|s| s.name.clone()).collect();
            println!("servers with no imported hostname (stay pending for an admin): {}", unmatched.join(", "));
            println!("committable: {}", plan.is_committable());

            if let Some(path) = write {
                if !plan.is_committable() && !*force {
                    anyhow::bail!(
                        "not writing {}: blocked rows would be dropped from the gateways once managed; fix the live setup or pass --force",
                        path.display()
                    );
                }
                let hostnames: Vec<HostnameConfig> = plan
                    .hostnames
                    .iter()
                    .map(|h| HostnameConfig {
                        hostname: h.hostname.clone(),
                        server: h.server.to_string(),
                        target: Some(h.target.clone()),
                        allocation: h.allocation,
                        overrides: h.overrides.clone(),
                        adopt_dns: true,
                    })
                    .collect();
                let statics: BTreeMap<String, Vec<LiteRoute>> =
                    plan.statics.iter().map(|(g, rows)| (g.clone(), rows.iter().map(|r| r.route.clone()).collect())).collect();
                let doc = serde_json::json!({"hostnames": hostnames, "static_routes": statics, "catch_all": plan.catch_alls});
                std::fs::write(path, serde_yaml::to_string(&doc)?)?;
                println!("wrote {}", path.display());
            }
        }
        Cmd::Pending => {
            let (cfg, snap, topo) = load_all(&cli).await?;
            let have: BTreeSet<_> = topo.hostnames.iter().map(|h| h.server).collect();
            let zone = cfg.zones.first().map(|z| z.name.clone());
            let mut servers: Vec<_> = snap.servers.values().filter(|s| !have.contains(&s.uuid)).collect();
            servers.sort_by(|a, b| a.name.cmp(&b.name));
            for s in servers {
                println!(
                    "  {:<20} {}  would generate: {}",
                    s.name,
                    s.uuid,
                    zone.as_ref().map(|z| hostname_in_zone(&s.uuid_short, z)).unwrap_or_else(|| "(no zone)".into())
                );
            }
        }
    }
    Ok(())
}
