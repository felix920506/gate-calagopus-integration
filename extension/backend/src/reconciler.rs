//! The background reconcile loop: one `gate_sync::sync` pass, then results
//! are written back to the gateway and hostname rows.

use crate::{db, hostnames, settings};
use cloudflare_dns::CloudflareClient;
use gate_client::{Endpoint, GateClient};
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

/// For hooks that run inside the panel's transaction: kick now and again a
/// few seconds later, in case the first pass ran before the commit.
pub fn kick_after_commit() {
    kick();
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_secs(4)).await;
        kick();
    });
}

#[derive(Debug, Clone, Copy)]
pub struct Mode {
    /// Nothing is written to gateways, DNS or the database.
    pub dry_run: bool,
    /// Carry out removals beyond `removal_limit` (an admin confirmed them).
    pub allow_removals: bool,
}

pub fn last_pass() -> Option<LastPass> {
    LAST.read().ok().and_then(|l| l.clone())
}

/// API clients for the gateways. A gateway whose client cannot be built (or
/// whose token cannot be decrypted) is left out and shows up as unreachable.
pub async fn gate_clients(state: &State, rows: &[db::GatewayRow]) -> BTreeMap<String, GateClient> {
    let mut out = BTreeMap::new();
    let policy = settings::load(state).await.map(|(_, g)| g.fallbacks).unwrap_or_default();
    // the panel's TLS client certificate, if any gateway uses LAN TLS (D17)
    let identity = if rows.iter().any(|g| g.lan_certs.is_some()) {
        match crate::lan::identity(state).await {
            Ok(i) => Some(i),
            Err(e) => {
                tracing::error!("gate routing: cannot load the panel's LAN client certificate: {e:#}");
                None
            }
        }
    } else {
        None
    };
    for g in rows {
        let Ok(token) = decrypt(state, &g.name, "API token", &g.api_token_enc).await else { continue };
        let Ok(access_secret) = decrypt(state, &g.name, "Access client secret", &g.access_client_secret_enc).await else {
            continue;
        };
        // a fallback switched off here or in Settings is not used at all (D18)
        let usable = policy.off_reason(g).is_none();
        let fallback = g.api_fallback_url.as_deref().filter(|u| usable && !u.is_empty()).map(|u| {
            let ep = Endpoint::new(u);
            match (g.access_client_id.as_deref().filter(|i| !i.is_empty()), &access_secret) {
                (Some(id), Some(secret)) => ep.cloudflare_access(id, secret),
                _ => ep,
            }
        });
        let primary = match g.lan_certs.as_deref() {
            Some(certs) => match Endpoint::new(&g.api_url).lan_tls(certs, identity.as_ref()) {
                Ok(ep) => ep,
                Err(e) => {
                    tracing::error!(gateway = %g.name, "gate routing: LAN TLS for the primary URL: {e}");
                    continue;
                }
            },
            None => Endpoint::new(&g.api_url),
        };
        match GateClient::with_endpoints(primary, fallback, token) {
            Ok(c) => {
                out.insert(g.name.clone(), c);
            }
            Err(e) => tracing::error!(gateway = %g.name, "gate routing: cannot create an API client: {e}"),
        }
    }
    out
}

async fn decrypt(state: &State, gateway: &str, what: &str, enc: &Option<String>) -> Result<Option<String>, ()> {
    match enc {
        Some(enc) if !enc.is_empty() => match state.database.decrypt_base64(enc).await {
            Ok(t) => Ok(Some(t.to_string())),
            Err(e) => {
                tracing::error!(gateway, "gate routing: cannot decrypt the {what}: {e:#}");
                Err(())
            }
        },
        _ => Ok(None),
    }
}

/// What a client used, for the gateway row and the log.
pub fn channel_of(c: &GateClient) -> Option<&'static str> {
    c.channel().map(|ch| match ch {
        gate_client::Channel::Primary => "primary",
        gate_client::Channel::Fallback => "fallback",
    })
}

pub fn cloudflare(token: &str, general: &settings::GeneralSettings) -> Option<CloudflareClient> {
    if token.is_empty() {
        return None;
    }
    CloudflareClient::new(&general.cloudflare_api_base, token.to_string())
        .inspect_err(|e| tracing::error!("gate routing: cannot create the Cloudflare client: {e}"))
        .ok()
}

/// Held while an admin change that must not race a pass is written (a
/// gateway switched to observe, deleted, settings such as the fallback
/// switches): waits for a running pass to finish and keeps the next one from
/// starting until it is dropped, so the change is never overtaken by a pass
/// that loaded the old state. Never run a pass while holding it.
pub struct PassHold {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    _tx: sqlx::Transaction<'static, sqlx::Postgres>,
}

pub async fn hold_passes(state: &State) -> Result<PassHold, anyhow::Error> {
    let guard = PASS.lock().await;
    let mut tx = state.database.write().begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('dev.felix920506.gaterouting:pass'))").execute(&mut *tx).await?;
    Ok(PassHold { _guard: guard, _tx: tx })
}

/// Runs one pass. With `dry_run`, nothing is written to gateways, DNS or the
/// database (pending hostnames are not generated either).
///
/// Passes are serialized within this process (mutex) and across panel
/// processes sharing the database (a transaction-scoped advisory lock, held
/// for the whole pass and released even if the pass is cancelled).
pub async fn run_pass(state: &State, mode: Mode) -> Result<SyncReport, anyhow::Error> {
    let dry_run = mode.dry_run;
    let _guard = PASS.lock().await;
    let mut lock_tx = state.database.write().begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('dev.felix920506.gaterouting:pass'))")
        .execute(&mut *lock_tx)
        .await?;
    let started = std::time::Instant::now();
    let result = pass(state, mode).await;
    let _ = lock_tx.commit().await;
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

async fn pass(state: &State, mode: Mode) -> Result<SyncReport, anyhow::Error> {
    let dry_run = mode.dry_run;
    let (cf_token, general) = settings::load(state).await?;
    let db = state.database.write();
    // Generation waits until setup is finished, so an import in preparation
    // does not race generated names (D10).
    if !dry_run && general.setup_state == "done" {
        for e in hostnames::expire_pending(db, &general.render.reserved_names).await? {
            tracing::warn!("gate routing: {e}");
        }
    }
    let instance = db::instance_id(db).await?;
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
        instance: &instance,
        removal_limit: (!mode.allow_removals).then_some(general.removal_limit),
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
        let routes = loaded.memory.get(&g.name).and_then(|m| m.routes.as_ref()).and_then(|r| serde_json::to_value(r).ok());
        let error = match (live.get(&g.name), report.gateways.get(&g.name)) {
            (Some(Err(e)), _) => Some(e.clone()),
            (_, Some(o)) if o.error => Some(o.action.clone()),
            (_, Some(o)) if !o.held.is_empty() => Some(format!(
                "{} hostname removals held back (more than the removal limit); confirm with \"Sync and allow removals\"",
                o.held.len()
            )),
            _ if !report.blocked.is_empty() => Some(format!("not applied: {}", report.blocked.join("; "))),
            _ => None,
        };
        let client = clients.get(&g.name);
        let channel = client.and_then(channel_of);
        if channel == Some("fallback") {
            tracing::warn!(
                gateway = %g.name,
                "gate routing: primary API unreachable ({}), used the fallback",
                client.and_then(|c| c.primary_error()).unwrap_or_default()
            );
        }
        sqlx::query(
            "UPDATE gate_gateways SET detected = COALESCE($2, detected), known_hosts = $3, last_sync_at = now(), last_error = $4, \
             api_channel = $5, known_routes = COALESCE($6, known_routes) WHERE uuid = $1",
        )
        .bind(g.uuid)
        .bind(detected.map(|d| serde_json::to_value(d).unwrap_or_default()))
        .bind(&hosts)
        .bind(error)
        .bind(channel)
        .bind(routes)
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
    if let Err(e) = run_pass(&state, Mode { dry_run: false, allow_removals: false }).await {
        tracing::warn!("gate routing pass failed: {e:#}");
    }
    Ok(())
}
