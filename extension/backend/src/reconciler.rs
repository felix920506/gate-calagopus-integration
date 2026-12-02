//! The background reconcile loop: one `gate_sync::sync` pass, then results
//! are written back to the gateway and hostname rows.

use crate::{db, hostnames, settings};
use cloudflare_dns::CloudflareClient;
use gate_client::GateClient;
use gate_routing_core::dns::DnsOp;
use gate_routing_core::hostname::resolve_zone;
use gate_sync::{SyncInput, SyncReport};
use serde::Serialize;
use shared::State;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{LazyLock, RwLock};
use std::time::Duration;
use tokio::sync::{Mutex, Notify};
use uuid::Uuid;

static KICK: LazyLock<Notify> = LazyLock::new(Notify::new);
static PASS: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static LAST: LazyLock<RwLock<Option<LastPass>>> = LazyLock::new(|| RwLock::new(None));

#[derive(Clone, Serialize)]
pub struct LastPass {
    pub finished_at: chrono::DateTime<chrono::Utc>,
    pub duration_ms: u128,
    pub error: Option<String>,
    pub report: Option<SyncReport>,
}

/// Ask the background task to run a pass soon (debounced).
pub fn kick() {
    KICK.notify_one();
}

pub fn last_pass() -> Option<LastPass> {
    LAST.read().ok().and_then(|l| l.clone())
}

pub async fn gate_clients(state: &State, rows: &[db::GatewayRow]) -> BTreeMap<String, GateClient> {
    let mut out = BTreeMap::new();
    for g in rows {
        let token = match &g.api_token_enc {
            Some(enc) if !enc.is_empty() => state.database.decrypt_base64(enc).await.ok().map(|t| t.to_string()),
            _ => None,
        };
        out.insert(g.name.clone(), GateClient::new(&g.api_url, token));
    }
    out
}

pub fn cloudflare(token: &str, general: &settings::GeneralSettings) -> Option<CloudflareClient> {
    (!token.is_empty()).then(|| CloudflareClient::new(&general.cloudflare_api_base, token.to_string()))
}

/// Runs one pass. With `dry_run`, nothing is written to gateways, DNS or the
/// database (pending hostnames are not generated either).
pub async fn run_pass(state: &State, dry_run: bool) -> Result<SyncReport, anyhow::Error> {
    let _guard = PASS.lock().await;
    let started = std::time::Instant::now();
    let result = pass(state, dry_run).await;
    if !dry_run {
        let entry = LastPass {
            finished_at: chrono::Utc::now(),
            duration_ms: started.elapsed().as_millis(),
            error: result.as_ref().err().map(|e| format!("{e:#}")),
            report: result.as_ref().ok().cloned(),
        };
        if let Ok(mut l) = LAST.write() {
            *l = Some(entry);
        }
    }
    result
}

async fn pass(state: &State, dry_run: bool) -> Result<SyncReport, anyhow::Error> {
    let (cf_token, general) = settings::load(state).await?;
    let db = state.database.write();
    if !dry_run {
        for e in hostnames::expire_pending(db, &general.render.reserved_names).await? {
            tracing::warn!("gate routing: {e}");
        }
    }
    let panel = db::panel_snapshot(db).await?;
    let mut loaded = db::topology(db).await?;
    let clients = gate_clients(state, &loaded.gateways).await;
    let cf = cloudflare(&cf_token, &general);
    let input = SyncInput {
        panel: &panel,
        settings: &general.render,
        clients: &clients,
        cloudflare: cf.as_ref(),
        persist: general.persist,
        dry_run,
    };
    let (report, live) = gate_sync::sync(&mut loaded.topo, &mut loaded.memory, input).await;
    if dry_run {
        return Ok(report);
    }

    // gateways: last probe, hosts carried, last error
    for g in &loaded.gateways {
        let detected = loaded.topo.gateway(&g.name).and_then(|x| x.detected.clone());
        let hosts: Vec<String> =
            loaded.memory.get(&g.name).map(|m| m.hosts.iter().cloned().collect()).unwrap_or_default();
        let error = match (live.get(&g.name), report.gateways.get(&g.name)) {
            (Some(Err(e)), _) => Some(e.clone()),
            (_, Some(o)) if o.error => Some(o.action.clone()),
            _ if !report.blocked.is_empty() => Some(format!("not applied: {}", report.blocked.join("; "))),
            _ => None,
        };
        sqlx::query(
            "UPDATE gate_gateways SET detected = COALESCE($2, detected), known_hosts = $3, last_sync_at = now(), last_error = $4 \
             WHERE uuid = $1",
        )
        .bind(g.uuid)
        .bind(detected.map(|d| serde_json::to_value(d).unwrap_or_default()))
        .bind(&hosts)
        .bind(error)
        .execute(db)
        .await?;
    }

    // hostnames: DNS state
    if !report.blocked.is_empty() {
        return Ok(report);
    }
    let mut conflict: HashMap<Uuid, String> = HashMap::new();
    let mut failed: HashMap<Uuid, String> = HashMap::new();
    for (_, op) in &report.dns.ops {
        if let DnsOp::Conflict { hostname_id, reason, .. } = op {
            conflict.insert(*hostname_id, reason.clone());
        }
    }
    for (id, e) in &report.dns.errors {
        if let Some(id) = id {
            failed.insert(*id, e.clone());
        }
    }
    let live_names: &BTreeSet<String> = &report.live_hostnames;
    for h in &loaded.topo.hostnames {
        let (st, err) = if resolve_zone(&h.hostname, &loaded.topo.zones).is_none() {
            ("external", None)
        } else if cf.is_none() {
            ("pending", Some("no Cloudflare API token configured".to_string()))
        } else if let Some(e) = failed.get(&h.id) {
            ("error", Some(e.clone()))
        } else if let Some(r) = conflict.get(&h.id) {
            ("conflict", Some(r.clone()))
        } else if live_names.contains(&h.hostname) {
            ("synced", None)
        } else {
            let why = report
                .hostnames
                .iter()
                .find(|p| p.id == h.id)
                .map(|p| match &p.state {
                    gate_routing_core::render::HostnameState::Routable => "waiting for every ingress gateway to carry it".to_string(),
                    gate_routing_core::render::HostnameState::Unroutable(r) => format!("unroutable: {r}"),
                    gate_routing_core::render::HostnameState::Invalid(r) => format!("invalid: {r}"),
                })
                .unwrap_or_default();
            ("pending", Some(why))
        };
        sqlx::query("UPDATE gate_hostnames SET dns_state = $2, dns_error = $3 WHERE uuid = $1")
            .bind(h.id)
            .bind(st)
            .bind(err)
            .execute(db)
            .await?;
    }
    Ok(report)
}

/// Background task body: wait for a kick or the interval, then run a pass.
pub async fn tick(state: State) -> Result<(), anyhow::Error> {
    let interval = settings::load(&state).await.map(|(_, g)| g.sync_interval_secs).unwrap_or(30).max(5);
    let _ = tokio::time::timeout(Duration::from_secs(interval), KICK.notified()).await;
    // let the transaction that kicked us commit, and coalesce bursts
    tokio::time::sleep(Duration::from_millis(750)).await;
    if let Err(e) = run_pass(&state, false).await {
        tracing::warn!("gate routing pass failed: {e:#}");
    }
    Ok(())
}
