//! Admin API under `/api/admin/gate-routing`. These endpoints serve the
//! extension's own admin page, so they are registered without OpenAPI docs.

use crate::{db, hostnames, kinds, lan, reconciler, settings};
use axum::{
    extract::{Path, Query},
    routing::{get, post, put},
};
use gate_routing_core::import::{classify, GatewayRoutes};
use gate_routing_core::kind::Routing;
use gate_routing_core::model::RouteOverrides;
use gate_routing_core::route::LiteRoute;
use serde::Deserialize;
use serde_json::json;
use shared::{
    models::{admin_activity::GetAdminActivityLogger, user::GetPermissionManager},
    response::{ApiResponse, ApiResponseResult},
    GetState, State,
};
use std::collections::{BTreeMap, BTreeSet};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

const READ: &str = "gate-routing.read";
const MANAGE: &str = "gate-routing.manage";
const INFRA: &str = "gate-routing.infrastructure";

fn bad(msg: impl Into<String>) -> ApiResponse {
    ApiResponse::error(msg.into())
}

pub fn router(state: &State) -> OpenApiRouter<State> {
    OpenApiRouter::new()
        .route("/status", get(status))
        .route("/sync", post(sync))
        .route("/plan", get(plan))
        .route("/settings", get(get_settings).put(put_settings))
        .route("/gateways", get(list_gateways).post(create_gateway))
        .route("/gateways/{id}", axum::routing::patch(update_gateway).delete(delete_gateway))
        .route("/gateways/{id}/probe", post(probe_gateway))
        .route("/gateways/{id}/diff", get(diff_gateway))
        .route("/gateways/{id}/mode", post(set_gateway_mode))
        .route("/gateways/{id}/static-routes/{position}", axum::routing::delete(delete_static_route))
        .route("/gateways/{id}/catch-all", axum::routing::delete(delete_catch_all))
        .route("/links", get(list_links).put(put_links))
        .route("/targets", get(list_targets).post(create_target))
        .route("/targets/{id}", put(update_target).delete(delete_target))
        .route("/zones", get(list_zones).post(create_zone))
        .route("/zones/{name}", axum::routing::delete(delete_zone))
        .route("/nodes", get(list_nodes))
        .route("/nodes/{id}", put(update_node))
        .route("/servers", get(list_servers))
        .route("/servers/{id}/limit", put(set_limit))
        .route("/servers/{id}/routing", put(set_server_routing))
        .route("/eggs", get(list_eggs))
        .route("/lan", get(lan_status))
        .route("/lan/next", post(lan_create_next).delete(lan_drop_next))
        .route("/lan/promote", post(lan_promote))
        .route("/lan/fetch", post(lan_fetch))
        .route("/eggs/{id}/routing", put(set_egg_routing))
        .route("/hostnames", get(list_hostnames).post(create_hostname))
        .route("/hostnames/{id}", axum::routing::patch(update_hostname).delete(delete_hostname))
        .route("/pending", get(list_pending))
        .route("/pending/{server}/generate", post(generate_pending))
        .route("/setup/scratch", post(setup_scratch))
        .route("/import/scan", post(import_scan))
        .route("/import/commit", post(import_commit))
        .with_state(state.clone())
}

// ---- status & sync -------------------------------------------------------

async fn status(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let db = state.database.read();
    let (token, general) = settings::load(&state).await?;
    let excluded: Vec<Uuid> = kinds::excluded(&mut *db.acquire().await?).await?.into_iter().collect();
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM gate_hostnames), \
         (SELECT count(*) FROM gate_pending_hostnames WHERE server_uuid <> ALL($1)), \
         (SELECT count(*) FROM gate_hostnames WHERE dns_state IN ('conflict','error'))",
    )
    .bind(&excluded)
    .fetch_one(db)
    .await?;
    ApiResponse::new_serialized(json!({
        "setup_state": general.setup_state,
        "cloudflare_configured": !token.is_empty(),
        "gateways": db::gateways(db).await?,
        "hostnames": counts.0,
        "pending": counts.1,
        "dns_problems": counts.2,
        "removal_limit": general.removal_limit,
        "last_pass": reconciler::last_pass(),
    }))
    .ok()
}

#[derive(Deserialize, Default)]
struct SyncPayload {
    /// Carry out removals the removal limit held back.
    #[serde(default)]
    allow_removals: bool,
}

async fn sync(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    body: Option<shared::Payload<SyncPayload>>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let allow_removals = body.map(|b| b.0.allow_removals).unwrap_or(false);
    let report = reconciler::run_pass(&state, reconciler::Mode { dry_run: false, allow_removals }).await?;
    if allow_removals {
        activity.log("gate-routing:sync.allow-removals", json!({ "held_before": report.held })).await;
    }
    ApiResponse::new_serialized(report).ok()
}

async fn plan(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let report = reconciler::run_pass(&state, reconciler::Mode { dry_run: true, allow_removals: false }).await?;
    ApiResponse::new_serialized(report).ok()
}

// ---- settings ------------------------------------------------------------

async fn get_settings(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let (token, general) = settings::load(&state).await?;
    let instance_id = db::instance_id(state.database.read()).await?;
    ApiResponse::new_serialized(json!({ "has_cloudflare_api_token": !token.is_empty(), "general": general, "instance_id": instance_id }))
        .ok()
}

#[derive(Deserialize)]
struct SettingsPayload {
    /// `None` keeps the stored token, `""` clears it.
    cloudflare_api_token: Option<String>,
    general: Option<settings::GeneralSettings>,
}

async fn put_settings(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(data): shared::Payload<SettingsPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    // validate against the current settings before touching them
    let (cur_token, cur_general) = settings::load(&state).await?;
    if let Some(g) = &data.general {
        // never send the stored token to an API base it was not entered for
        let base_changed = g.cloudflare_api_base.trim_end_matches('/') != cur_general.cloudflare_api_base.trim_end_matches('/');
        if base_changed && !cur_token.is_empty() && data.cloudflare_api_token.is_none() {
            return Err(bad("re-enter the Cloudflare API token (or clear it) when changing the API base"));
        }
        if !g.cloudflare_api_base.starts_with("https://") && !g.cloudflare_api_base.starts_with("http://") {
            return Err(bad("the Cloudflare API base must be an http(s) URL"));
        }
    }
    // before the settings lock: a running pass reads the settings while
    // holding the pass lock, so the other order could deadlock
    let hold = reconciler::hold_passes(&state).await?;
    let mut s = state.settings.get_mut().await?;
    let ext: &mut settings::ExtensionSettingsData = s.find_mut_extension_settings()?;
    if let Some(t) = &data.cloudflare_api_token {
        ext.cloudflare_api_token = t.trim().to_string();
    }
    if let Some(mut g) = data.general {
        g.setup_state = ext.general.setup_state.clone(); // changed only by setup/import
        g.sync_interval_secs = g.sync_interval_secs.clamp(5, 3600);
        ext.general = g;
    }
    s.save().await?; // releases the settings lock
    drop(hold);
    activity
        .log("settings:extensions:update", json!({ "extension": crate::model::PACKAGE, "token_changed": data.cloudflare_api_token.is_some() }))
        .await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

// ---- gateways ------------------------------------------------------------

async fn list_gateways(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let policy = settings::load(&state).await?.1.fallbacks;
    // routes the panel keeps verbatim (imported), which only the panel can remove
    let mut statics: BTreeMap<Uuid, Vec<serde_json::Value>> = BTreeMap::new();
    let rows: Vec<(Uuid, i32, serde_json::Value, String)> =
        sqlx::query_as("SELECT gateway_uuid, position, route, source FROM gate_static_routes ORDER BY gateway_uuid, position")
            .fetch_all(state.database.read())
            .await?;
    for (gw, position, route, source) in rows {
        statics.entry(gw).or_default().push(json!({ "position": position, "route": route, "source": source }));
    }
    let catch_alls: BTreeMap<Uuid, serde_json::Value> =
        sqlx::query_as::<_, (Uuid, serde_json::Value)>("SELECT gateway_uuid, route FROM gate_catch_alls")
            .fetch_all(state.database.read())
            .await?
            .into_iter()
            .collect();
    let out: Vec<_> = db::gateways(state.database.read())
        .await?
        .into_iter()
        .map(|g| {
            let off = policy.off_reason(&g);
            let mut v = serde_json::to_value(&g).unwrap_or_default();
            v["fallback_active"] = json!(g.fallback_kind.is_some() && off.is_none());
            v["fallback_off_reason"] = json!(off);
            v["static_routes"] = json!(statics.get(&g.uuid).cloned().unwrap_or_default());
            v["catch_all"] = json!(catch_alls.get(&g.uuid));
            v
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

/// Refuses saving a fallback whose kind is switched off in Settings (D18),
/// when the payload sets or changes the fallback. Runs inside the write
/// transaction, on the row as it will be stored.
async fn check_fallback_policy(state: &State, tx: &mut sqlx::PgConnection, id: Uuid, p: &GatewayPayload) -> Result<(), ApiResponse> {
    if p.api_fallback_url.is_none() && p.access_client_id.is_none() && p.fallback_enabled != Some(true) {
        return Ok(());
    }
    let (url, access_id, enabled): (Option<String>, Option<String>, bool) =
        sqlx::query_as("SELECT api_fallback_url, access_client_id, fallback_enabled FROM gate_gateways WHERE uuid = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    let policy = settings::load(state).await?.1.fallbacks;
    match db::fallback_kind(url.as_deref(), access_id.as_deref()) {
        Some(kind) if enabled && !policy.allows(kind) => Err(bad(format!(
            "{} fallbacks are turned off in Settings; turn them on there, or turn this gateway's fallback off",
            db::kind_label(kind)
        ))),
        _ => Ok(()),
    }
}

#[derive(Deserialize)]
struct GatewayPayload {
    name: Option<String>,
    api_url: Option<String>,
    /// `None` keeps the stored token, `""` clears it.
    api_token: Option<String>,
    /// HTTPS fallback (D15). `None` keeps it, `""` clears it.
    api_fallback_url: Option<String>,
    /// Cloudflare Access service token for the fallback. `None` keeps, `""` clears.
    access_client_id: Option<String>,
    access_client_secret: Option<String>,
    /// LAN TLS (D17): PEM certificate(s) to accept from the primary URL.
    /// `None` keeps them, `""` clears them (back to tailnet/public trust).
    lan_certs: Option<String>,
    /// Use the fallback (D18). `None` keeps the current switch.
    fallback_enabled: Option<bool>,
    upstream_address: Option<String>,
    egress_ips: Option<Vec<String>>,
    reach_mode: Option<String>,
    reach_nodes: Option<Vec<Uuid>>,
    reach_locations: Option<Vec<Uuid>>,
}

fn check_gateway_fields(p: &GatewayPayload) -> Result<(), ApiResponse> {
    if let Some(n) = &p.name {
        if n.is_empty() || n.len() > 64 || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(bad("name: 1-64 characters of letters, digits, '-' and '_'"));
        }
    }
    if let Some(u) = &p.api_url {
        gate_client::check_api_url(u).map_err(|e| bad(format!("api_url: {e}")))?;
    }
    if let Some(u) = p.api_fallback_url.as_deref().filter(|u| !u.is_empty()) {
        gate_client::check_api_url(u).map_err(|e| bad(format!("api_fallback_url: {e}")))?;
        if p.api_url.as_deref().is_some_and(|a| a.trim_end_matches('/') == u.trim_end_matches('/')) {
            return Err(bad("api_fallback_url must differ from api_url"));
        }
    }
    if let Some(c) = p.lan_certs.as_deref().filter(|c| !c.trim().is_empty()) {
        if c.len() > 64 * 1024 {
            return Err(bad("lan_certs: at most 64 KiB"));
        }
        gate_client::tls::parse_pem_bundle(c).map_err(|e| bad(format!("lan_certs: {e}")))?;
    }
    if p.access_client_id.as_deref().is_some_and(|i| i.len() > 255) {
        return Err(bad("access_client_id: at most 255 characters"));
    }
    if let Some(a) = &p.upstream_address {
        let ok = a.rsplit_once(':').map(|(h, port)| !h.is_empty() && port.parse::<u16>().is_ok()).unwrap_or(false);
        if !ok {
            return Err(bad("upstream_address must be host:port"));
        }
    }
    if let Some(ips) = &p.egress_ips {
        if let Some(bad_ip) = ips.iter().find(|i| i.parse::<std::net::IpAddr>().is_err()) {
            return Err(bad(format!("egress_ips: {bad_ip} is not an IP address")));
        }
    }
    if let Some(m) = &p.reach_mode {
        if !["none", "all", "some"].contains(&m.as_str()) {
            return Err(bad("reach_mode must be none, all or some"));
        }
    }
    Ok(())
}

async fn write_reach(tx: &mut sqlx::PgConnection, id: Uuid, p: &GatewayPayload) -> Result<(), sqlx::Error> {
    if p.reach_nodes.is_none() && p.reach_locations.is_none() {
        return Ok(());
    }
    sqlx::query("DELETE FROM gate_gateway_reach WHERE gateway_uuid = $1").bind(id).execute(&mut *tx).await?;
    for n in p.reach_nodes.iter().flatten() {
        sqlx::query("INSERT INTO gate_gateway_reach (gateway_uuid, node_uuid) VALUES ($1, $2)")
            .bind(id)
            .bind(n)
            .execute(&mut *tx)
            .await?;
    }
    for l in p.reach_locations.iter().flatten() {
        sqlx::query("INSERT INTO gate_gateway_reach (gateway_uuid, location_uuid) VALUES ($1, $2)")
            .bind(id)
            .bind(l)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

async fn encrypt_token(state: &State, token: &Option<String>) -> Result<Option<Option<String>>, anyhow::Error> {
    Ok(match token.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(t) => Some(Some(state.database.encrypt_base64(t.to_string()).await?.to_string())),
    })
}

/// `None` keeps, `Some(None)` clears, `Some(Some(pem))` sets (normalized).
fn lan_bundle(v: &Option<String>) -> Result<Option<Option<String>>, ApiResponse> {
    Ok(match v.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(c) => Some(Some(gate_client::tls::normalize_bundle(c).map_err(|e| bad(format!("lan_certs: {e}")))?)),
    })
}

// ---- LAN TLS (D17) ---------------------------------------------------------

async fn lan_status(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    ApiResponse::new_serialized(lan::status(&state).await?).ok()
}

async fn lan_create_next(state: GetState, permissions: GetPermissionManager, activity: GetAdminActivityLogger) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    lan::create_next(&state).await?;
    activity.log("gate-routing:lan.client.next", json!({})).await;
    ApiResponse::new_serialized(lan::status(&state).await?).ok()
}

async fn lan_drop_next(state: GetState, permissions: GetPermissionManager, activity: GetAdminActivityLogger) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    lan::drop_next(&state).await?;
    activity.log("gate-routing:lan.client.drop-next", json!({})).await;
    ApiResponse::new_serialized(lan::status(&state).await?).ok()
}

async fn lan_promote(state: GetState, permissions: GetPermissionManager, activity: GetAdminActivityLogger) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    if !lan::promote(&state).await? {
        return Err(bad("there is no next client certificate to switch to"));
    }
    activity.log("gate-routing:lan.client.promote", json!({})).await;
    reconciler::kick();
    ApiResponse::new_serialized(lan::status(&state).await?).ok()
}

#[derive(Deserialize)]
struct FetchPayload {
    url: String,
}

/// Fetches the certificate a gateway presents, for an admin to compare with
/// what `lan-tls.sh` printed on the gateway. Nothing is stored.
async fn lan_fetch(_state: GetState, permissions: GetPermissionManager, shared::Payload(p): shared::Payload<FetchPayload>) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    gate_client::check_api_url(&p.url).map_err(|e| bad(format!("url: {e}")))?;
    let pem = gate_client::fetch_certificate(&p.url).await.map_err(|e| bad(format!("cannot fetch the certificate: {e}")))?;
    let fingerprint = gate_client::tls::fingerprints(&pem).ok().and_then(|f| f.into_iter().next());
    ApiResponse::new_serialized(json!({ "pem": pem, "fingerprint": fingerprint })).ok()
}

fn map_unique(e: sqlx::Error) -> ApiResponse {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => bad("name or upstream address already in use"),
        sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("still referenced (edge target or zone)"),
        _ => e.into(),
    }
}

/// Probes one gateway and stores what it reports (inbound mode, trusted proxies).
async fn probe_and_store(state: &State, id: Uuid) -> Result<serde_json::Value, anyhow::Error> {
    let db = state.database.write();
    let rows = db::gateways(db).await?;
    let row = rows.into_iter().find(|g| g.uuid == id).ok_or_else(|| hostnames::bad("gateway not found"))?;
    let client = reconciler::gate_clients(state, std::slice::from_ref(&row))
        .await
        .remove(&row.name)
        .ok_or_else(|| hostnames::bad("cannot create an API client for this gateway; see the panel log"))?;
    let result = async {
        let st = client.get_status().await?;
        let snap = client.get_config().await?;
        Ok::<_, gate_client::GateError>((st, snap))
    }
    .await;
    let channel = reconciler::channel_of(&client);
    let primary_error = client.primary_error();
    match result {
        Ok((st, snap)) => {
            let parsed = gate_routing_core::gateconfig::parse_gate_config(&snap.payload, Some(st.version.clone()))?;
            sqlx::query("UPDATE gate_gateways SET detected = $2, last_error = NULL, api_channel = $3 WHERE uuid = $1")
                .bind(id)
                .bind(serde_json::to_value(&parsed.detected)?)
                .bind(channel)
                .execute(db)
                .await?;
            Ok(json!({
                "ok": true, "channel": channel, "primary_error": primary_error,
                "gate_version": st.version, "mode": st.mode, "detected": parsed.detected, "routes": parsed.routes
            }))
        }
        Err(e) => {
            let msg = client.describe(&e);
            sqlx::query("UPDATE gate_gateways SET last_error = $2, api_channel = NULL WHERE uuid = $1")
                .bind(id)
                .bind(&msg)
                .execute(db)
                .await?;
            Ok(json!({ "ok": false, "error": msg }))
        }
    }
}

async fn create_gateway(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(p): shared::Payload<GatewayPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    check_gateway_fields(&p)?;
    let (Some(name), Some(api_url), Some(upstream)) = (&p.name, &p.api_url, &p.upstream_address) else {
        return Err(bad("name, api_url and upstream_address are required"));
    };
    let token = encrypt_token(&state, &p.api_token).await?.flatten();
    let access_secret = encrypt_token(&state, &p.access_client_secret).await?.flatten();
    let lan_certs = lan_bundle(&p.lan_certs)?.flatten();
    if lan_certs.is_some() && !api_url.starts_with("https://") {
        return Err(bad("a gateway certificate (LAN TLS) needs an https:// API URL"));
    }
    let mut tx = state.database.write().begin().await?;
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO gate_gateways (name, api_url, api_token, upstream_address, egress_ips, reach_mode, \
         api_fallback_url, access_client_id, access_client_secret, lan_certs, fallback_enabled) \
         VALUES ($1, $2, $3, $4, $5, $6, NULLIF($7, ''), NULLIF($8, ''), $9, $10, $11) RETURNING uuid",
    )
    .bind(name)
    .bind(api_url)
    .bind(token)
    .bind(upstream)
    .bind(p.egress_ips.clone().unwrap_or_default())
    .bind(p.reach_mode.clone().unwrap_or_else(|| "none".into()))
    .bind(p.api_fallback_url.as_deref().map(str::trim))
    .bind(p.access_client_id.as_deref().map(str::trim))
    .bind(access_secret)
    .bind(&lan_certs)
    .bind(p.fallback_enabled.unwrap_or(true))
    .fetch_one(&mut *tx)
    .await
    .map_err(map_unique)?;
    check_fallback_policy(&state, &mut tx, id, &p).await?;
    write_reach(&mut tx, id, &p).await?;
    tx.commit().await?;
    activity
        .log("gate-routing:gateway.create", json!({ "uuid": id, "name": name, "api_url": api_url, "api_fallback_url": p.api_fallback_url }))
        .await;
    let probe = probe_and_store(&state, id).await?;
    ApiResponse::new_serialized(json!({ "uuid": id, "probe": probe })).ok()
}

async fn update_gateway(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<GatewayPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    check_gateway_fields(&p)?;
    let current: Option<(String, bool, Option<String>, bool, Option<String>)> = sqlx::query_as(
        "SELECT api_url, COALESCE(api_token, '') <> '', api_fallback_url, COALESCE(access_client_secret, '') <> '', lan_certs \
         FROM gate_gateways WHERE uuid = $1",
    )
    .bind(id)
    .fetch_optional(state.database.read())
    .await?;
    let Some((current_url, has_token, current_fallback, has_access_secret, current_lan)) = current else {
        return Err(bad("gateway not found").with_status(axum::http::StatusCode::NOT_FOUND));
    };
    let norm = |u: &str| u.trim().trim_end_matches('/').to_string();
    let url_changed = p.api_url.as_deref().is_some_and(|u| norm(u) != norm(&current_url));
    let fallback_changed = p
        .api_fallback_url
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty() && norm(u) != norm(current_fallback.as_deref().unwrap_or("")));
    if let Some(u) = p.api_fallback_url.as_deref().filter(|u| !u.is_empty()) {
        if p.api_url.is_none() && norm(u) == norm(&current_url) {
            return Err(bad("api_fallback_url must differ from api_url"));
        }
    }
    let lan_certs = lan_bundle(&p.lan_certs)?;
    let effective_lan = lan_certs.clone().unwrap_or(current_lan.clone());
    if effective_lan.is_some() && !p.api_url.as_deref().unwrap_or(&current_url).starts_with("https://") {
        return Err(bad("a gateway certificate (LAN TLS) needs an https:// API URL"));
    }
    // trusting a certificate the panel did not trust before can redirect the
    // token as surely as a new URL can
    let old_fps: BTreeSet<String> =
        current_lan.as_deref().and_then(|c| gate_client::tls::fingerprints(c).ok()).unwrap_or_default().into_iter().collect();
    let new_cert = lan_certs.as_ref().and_then(|c| c.as_deref()).is_some_and(|c| {
        gate_client::tls::fingerprints(c).unwrap_or_default().iter().any(|f| !old_fps.contains(f))
    });
    // never send a stored secret to a URL it was not entered for (F22)
    if has_token && p.api_token.is_none() && (url_changed || fallback_changed) {
        return Err(bad("re-enter the API token (or clear it) when changing an API URL"));
    }
    if has_token && p.api_token.is_none() && new_cert {
        return Err(bad("re-enter the API token (or clear it) when trusting a new gateway certificate"));
    }
    if has_access_secret && p.access_client_secret.is_none() && fallback_changed {
        return Err(bad("re-enter the Access client secret (or clear it) when changing the fallback URL"));
    }
    let token = encrypt_token(&state, &p.api_token).await?;
    let access_secret = encrypt_token(&state, &p.access_client_secret).await?;
    let mut tx = state.database.write().begin().await?;
    let r = sqlx::query(
        "UPDATE gate_gateways SET name = COALESCE($2, name), api_url = COALESCE($3, api_url), \
         api_token = CASE WHEN $4 THEN $5 ELSE api_token END, upstream_address = COALESCE($6, upstream_address), \
         egress_ips = COALESCE($7, egress_ips), reach_mode = COALESCE($8, reach_mode), \
         api_fallback_url = CASE WHEN $9::text IS NULL THEN api_fallback_url ELSE NULLIF($9, '') END, \
         access_client_id = CASE WHEN $10::text IS NULL THEN access_client_id ELSE NULLIF($10, '') END, \
         access_client_secret = CASE WHEN $11 THEN $12 ELSE access_client_secret END, \
         api_channel = CASE WHEN $3::text IS NULL AND $9::text IS NULL THEN api_channel END, \
         lan_certs = CASE WHEN $13 THEN $14 ELSE lan_certs END, \
         fallback_enabled = COALESCE($15, fallback_enabled) \
         WHERE uuid = $1",
    )
    .bind(id)
    .bind(&p.name)
    .bind(&p.api_url)
    .bind(token.is_some())
    .bind(token.clone().flatten())
    .bind(&p.upstream_address)
    .bind(&p.egress_ips)
    .bind(&p.reach_mode)
    .bind(p.api_fallback_url.as_deref().map(str::trim))
    .bind(p.access_client_id.as_deref().map(str::trim))
    .bind(access_secret.is_some())
    .bind(access_secret.clone().flatten())
    .bind(lan_certs.is_some())
    .bind(lan_certs.clone().flatten())
    .bind(p.fallback_enabled)
    .execute(&mut *tx)
    .await
    .map_err(map_unique)?;
    if r.rows_affected() == 0 {
        return Err(bad("gateway not found").with_status(axum::http::StatusCode::NOT_FOUND));
    }
    check_fallback_policy(&state, &mut tx, id, &p).await?;
    write_reach(&mut tx, id, &p).await?;
    tx.commit().await?;
    activity
        .log(
            "gate-routing:gateway.update",
            json!({
                "uuid": id, "token_changed": token.is_some(), "api_url": p.api_url,
                "api_fallback_url": p.api_fallback_url, "access_secret_changed": access_secret.is_some(),
                "fallback_enabled": p.fallback_enabled,
                "lan_fingerprints": lan_certs.as_ref().map(|c| c.as_deref().and_then(|c| gate_client::tls::fingerprints(c).ok()))
            }),
        )
        .await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

async fn delete_gateway(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let hold = reconciler::hold_passes(&state).await?;
    sqlx::query("DELETE FROM gate_gateways WHERE uuid = $1").bind(id).execute(state.database.write()).await.map_err(map_unique)?;
    drop(hold);
    activity.log("gate-routing:gateway.delete", json!({ "uuid": id })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

/// Removes a route kept verbatim on a gateway (an imported glob, a route to
/// an unknown backend, ...). A managed gateway is the panel's to write, so
/// deleting the route from Gate's config.yml would only see it written back.
async fn delete_static_route(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path((id, position)): Path<(Uuid, i32)>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let hold = reconciler::hold_passes(&state).await?;
    let removed: Option<(serde_json::Value,)> =
        sqlx::query_as("DELETE FROM gate_static_routes WHERE gateway_uuid = $1 AND position = $2 RETURNING route")
            .bind(id)
            .bind(position)
            .fetch_optional(state.database.write())
            .await?;
    drop(hold);
    let Some((route,)) = removed else {
        return Err(bad("static route not found").with_status(axum::http::StatusCode::NOT_FOUND));
    };
    activity.log("gate-routing:static-route.delete", json!({ "gateway": id, "route": route })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

/// Removes the catch-all kept from a gateway's imported config. Without one,
/// Gate closes connections for unknown hostnames without answering (D19).
async fn delete_catch_all(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let hold = reconciler::hold_passes(&state).await?;
    let n = sqlx::query("DELETE FROM gate_catch_alls WHERE gateway_uuid = $1").bind(id).execute(state.database.write()).await?;
    drop(hold);
    if n.rows_affected() == 0 {
        return Err(bad("no catch-all kept on this gateway").with_status(axum::http::StatusCode::NOT_FOUND));
    }
    activity.log("gate-routing:catch-all.delete", json!({ "gateway": id })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

async fn probe_gateway(state: GetState, permissions: GetPermissionManager, Path(id): Path<Uuid>) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    ApiResponse::new_serialized(probe_and_store(&state, id).await?).ok()
}

/// Live routes next to what this gateway would get on the next pass.
/// What the next pass would do to one gateway, as if it were managed.
struct GatewayDiff {
    name: String,
    report: gate_sync::SyncReport,
    live: Option<Result<Vec<LiteRoute>, String>>,
    desired: Vec<LiteRoute>,
}

async fn gateway_diff(state: &State, id: Uuid) -> Result<GatewayDiff, anyhow::Error> {
    let db = state.database.read();
    let name: (String,) = sqlx::query_as("SELECT name FROM gate_gateways WHERE uuid = $1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| hostnames::bad("gateway not found"))?;
    let (_, general) = settings::load(state).await?;
    let panel = db::panel_snapshot(db).await?;
    let mut loaded = db::topology(db).await?;
    let clients = reconciler::gate_clients(state, &loaded.gateways).await;
    let input = gate_sync::SyncInput {
        panel: &panel,
        settings: &general.render,
        clients: &clients,
        cloudflare: None, // routes only
        persist: general.persist,
        dry_run: true,
        instance: &db::instance_id(db).await?,
        removal_limit: Some(general.removal_limit),
    };
    let (report, live) = gate_sync::sync(&mut loaded.topo, &mut loaded.memory, input).await;
    let desired = report.gateways.get(&name.0).map(|o| o.desired.clone()).unwrap_or_default();
    let live = live.get(&name.0).map(|r| r.as_ref().map(|l| l.routes.clone()).map_err(|e| e.clone()));
    Ok(GatewayDiff { name: name.0, report, live, desired })
}

async fn diff_gateway(state: GetState, permissions: GetPermissionManager, Path(id): Path<Uuid>) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let d = gateway_diff(&state, id).await?;
    let live_routes = match &d.live {
        Some(Ok(r)) => json!(r),
        Some(Err(e)) => json!({ "error": e }),
        None => json!(null),
    };
    ApiResponse::new_serialized(json!({
        "gateway": d.name,
        "outcome": d.report.gateways.get(&d.name),
        "blocked": d.report.blocked,
        "live": live_routes,
        "desired": d.desired,
    }))
    .ok()
}

#[derive(Deserialize)]
struct ModePayload {
    mode: String,
    /// Switching to managed drops the gateway's routes the panel does not
    /// know about; the admin confirms that list (see the 409 response).
    #[serde(default)]
    confirm_dropped: bool,
}

/// observe → managed takes over the gateway's whole `lite.routes` list.
async fn set_gateway_mode(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<ModePayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    if p.mode != "observe" && p.mode != "managed" {
        return Err(bad("mode must be observe or managed"));
    }
    if p.mode == "managed" {
        let current: Option<(String,)> = sqlx::query_as("SELECT mode FROM gate_gateways WHERE uuid = $1")
            .bind(id)
            .fetch_optional(state.database.read())
            .await?;
        if current.as_ref().is_some_and(|c| c.0 != "managed") {
            let d = gateway_diff(&state, id).await?;
            let live = match d.live {
                Some(Ok(r)) => r,
                Some(Err(e)) => {
                    return Err(bad(format!("the gateway must be reachable to switch it to managed (its routes are checked first): {e}")));
                }
                None => return Err(bad("the gateway has no API client")),
            };
            if !d.report.blocked.is_empty() {
                return Err(ApiResponse::errors(d.report.blocked));
            }
            let dropped: Vec<String> =
                gate_sync::hosts(&live).difference(&gate_sync::hosts(&d.desired)).cloned().collect();
            if !dropped.is_empty() && !p.confirm_dropped {
                return Err(ApiResponse::new_serialized(json!({
                    "errors": [format!(
                        "switching {} to managed removes its routes for: {}. Import them first, or confirm.",
                        d.name,
                        dropped.join(", ")
                    )],
                    "dropped": dropped,
                }))
                .with_status(axum::http::StatusCode::CONFLICT));
            }
        }
    }
    // once this returns, no pass that still sees the old mode is running
    let hold = reconciler::hold_passes(&state).await?;
    sqlx::query("UPDATE gate_gateways SET mode = $2 WHERE uuid = $1").bind(id).bind(&p.mode).execute(state.database.write()).await?;
    drop(hold);
    activity.log("gate-routing:gateway.mode", json!({ "uuid": id, "mode": p.mode })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

// ---- graph ---------------------------------------------------------------

/// Graph errors of a topology (using the last stored probe results).
fn graph_errors(topo: &gate_routing_core::model::Topology) -> Vec<String> {
    gate_routing_core::graph::validate(topo)
        .into_iter()
        .filter(|i| i.severity == gate_routing_core::graph::Severity::Error)
        // gateways that were never probed are reported on the status page
        .filter(|i| !i.to_string().contains("not probed yet"))
        .map(|i| i.to_string())
        .collect()
}

async fn list_links(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    ApiResponse::new_serialized(db::links(state.database.read()).await?).ok()
}

#[derive(Deserialize)]
struct LinkPayload {
    from_gateway: Uuid,
    to_gateway: Uuid,
    #[serde(default)]
    priority: i32,
}

/// Replaces every link. Refused when the result breaks a graph rule (cycles,
/// D14 links into direct-mode gateways, untrusted upstream egress IPs).
async fn put_links(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(links): shared::Payload<Vec<LinkPayload>>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let db = state.database.write();
    // validate the candidate graph before writing anything
    let mut loaded = db::topology(db).await?;
    let name_of: BTreeMap<Uuid, String> = loaded.gateways.iter().map(|g| (g.uuid, g.name.clone())).collect();
    let mut candidate = Vec::with_capacity(links.len());
    for l in &links {
        let (Some(from), Some(to)) = (name_of.get(&l.from_gateway), name_of.get(&l.to_gateway)) else {
            return Err(bad("unknown gateway"));
        };
        candidate.push(gate_routing_core::model::Link { from: from.clone(), to: to.clone(), priority: l.priority });
    }
    loaded.topo.links = candidate;
    let errors = graph_errors(&loaded.topo);
    if !errors.is_empty() {
        return Err(ApiResponse::errors(errors));
    }
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM gate_links").execute(&mut *tx).await?;
    for l in &links {
        sqlx::query("INSERT INTO gate_links (from_gateway, to_gateway, priority) VALUES ($1, $2, $3)")
            .bind(l.from_gateway)
            .bind(l.to_gateway)
            .bind(l.priority)
            .execute(&mut *tx)
            .await
            .map_err(|e| match &e {
                sqlx::Error::Database(d) if d.is_unique_violation() => bad("duplicate link"),
                sqlx::Error::Database(d) if d.is_check_violation() => bad("a gateway cannot link to itself"),
                sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("unknown gateway"),
                _ => e.into(),
            })?;
    }
    tx.commit().await?;
    activity.log("gate-routing:links.update", json!({ "count": links.len() })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

async fn list_targets(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    ApiResponse::new_serialized(db::targets(state.database.read()).await?).ok()
}

#[derive(Deserialize)]
struct TargetPayload {
    name: String,
    gateways: Vec<Uuid>,
}

async fn write_target_gateways(tx: &mut sqlx::PgConnection, id: Uuid, gateways: &[Uuid]) -> Result<(), ApiResponse> {
    sqlx::query("DELETE FROM gate_edge_target_gateways WHERE target_uuid = $1").bind(id).execute(&mut *tx).await?;
    for g in gateways {
        sqlx::query("INSERT INTO gate_edge_target_gateways (target_uuid, gateway_uuid) VALUES ($1, $2)")
            .bind(id)
            .bind(g)
            .execute(&mut *tx)
            .await
            .map_err(|e| match &e {
                sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("unknown gateway"),
                _ => e.into(),
            })?;
    }
    Ok(())
}

fn normalize_target(name: &str) -> Result<String, ApiResponse> {
    gate_routing_core::hostname::normalize_hostname(name, &[]).map_err(|e| bad(format!("name: {e}")))
}

async fn create_target(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(p): shared::Payload<TargetPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let name = normalize_target(&p.name)?;
    let mut tx = state.database.write().begin().await?;
    let (id,): (Uuid,) = sqlx::query_as("INSERT INTO gate_edge_targets (name) VALUES ($1) RETURNING uuid")
        .bind(&name)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_unique)?;
    write_target_gateways(&mut tx, id, &p.gateways).await?;
    tx.commit().await?;
    activity.log("gate-routing:target.create", json!({ "uuid": id, "name": name })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({ "uuid": id })).ok()
}

async fn update_target(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<TargetPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let name = normalize_target(&p.name)?;
    let mut tx = state.database.write().begin().await?;
    sqlx::query("UPDATE gate_edge_targets SET name = $2 WHERE uuid = $1")
        .bind(id)
        .bind(&name)
        .execute(&mut *tx)
        .await
        .map_err(map_unique)?;
    write_target_gateways(&mut tx, id, &p.gateways).await?;
    tx.commit().await?;
    activity.log("gate-routing:target.update", json!({ "uuid": id, "name": name })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

async fn delete_target(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    sqlx::query("DELETE FROM gate_edge_targets WHERE uuid = $1")
        .bind(id)
        .execute(state.database.write())
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("target is still used by a zone or hostname"),
            _ => e.into(),
        })?;
    activity.log("gate-routing:target.delete", json!({ "uuid": id })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

async fn list_zones(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    ApiResponse::new_serialized(db::zones(state.database.read()).await?).ok()
}

#[derive(Deserialize)]
struct ZonePayload {
    name: String,
    /// Looked up from the name's apex through the Cloudflare API when empty.
    #[serde(default)]
    cf_zone_id: String,
    default_target_uuid: Uuid,
    #[serde(default)]
    is_default: bool,
}

async fn create_zone(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(p): shared::Payload<ZonePayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let name = normalize_target(&p.name)?;
    let mut zone_id = p.cf_zone_id.trim().to_string();
    if zone_id.is_empty() {
        let (token, general) = settings::load(&state).await?;
        let cf = reconciler::cloudflare(&token, &general).ok_or_else(|| bad("set the Cloudflare API token first, or enter the zone id"))?;
        // try the name itself, then each parent, until Cloudflare knows the zone
        let labels: Vec<&str> = name.split('.').collect();
        for i in 0..labels.len().saturating_sub(1) {
            let candidate = labels[i..].join(".");
            if let Ok(Some(z)) = cf.find_zone(&candidate).await {
                zone_id = z.id;
                break;
            }
        }
        if zone_id.is_empty() {
            return Err(bad(format!("Cloudflare has no zone containing {name}")));
        }
    }
    let mut tx = state.database.write().begin().await?;
    if p.is_default {
        sqlx::query("UPDATE gate_zones SET is_default = false").execute(&mut *tx).await?;
    }
    sqlx::query("INSERT INTO gate_zones (name, cf_zone_id, default_target_uuid, is_default) VALUES ($1, $2, $3, $4)")
        .bind(&name)
        .bind(&zone_id)
        .bind(p.default_target_uuid)
        .bind(p.is_default)
        .execute(&mut *tx)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_unique_violation() => bad("zone already exists"),
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("unknown edge target"),
            _ => e.into(),
        })?;
    tx.commit().await?;
    activity.log("gate-routing:zone.create", json!({ "name": name, "cf_zone_id": zone_id })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({ "name": name, "cf_zone_id": zone_id })).ok()
}

async fn delete_zone(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(name): Path<String>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    sqlx::query("DELETE FROM gate_zones WHERE name = $1").bind(&name).execute(state.database.write()).await?;
    activity.log("gate-routing:zone.delete", json!({ "name": name })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

// ---- nodes & servers -----------------------------------------------------

async fn list_nodes(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let rows: Vec<(Uuid, String, Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT n.uuid, n.name, n.location_uuid, l.name, n.gate_backend_host FROM nodes n \
         JOIN locations l ON l.uuid = n.location_uuid ORDER BY n.name",
    )
    .fetch_all(state.database.read())
    .await?;
    let out: Vec<_> = rows
        .into_iter()
        .map(|(uuid, name, location_uuid, location, host)| {
            json!({ "uuid": uuid, "name": name, "location_uuid": location_uuid, "location": location, "gate_backend_host": host })
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

#[derive(Deserialize)]
struct NodePayload {
    gate_backend_host: Option<String>,
}

/// Address gateways dial for this node's allocations (when its allocation
/// IPs are not reachable from the gateways, e.g. 0.0.0.0 or a private LAN).
async fn update_node(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<NodePayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let host = p.gate_backend_host.map(|h| h.trim().to_string()).filter(|h| !h.is_empty());
    if let Some(h) = &host {
        if h.contains(char::is_whitespace) || h.contains('/') || h.len() > 255 {
            return Err(bad("gate_backend_host must be a hostname or IP address"));
        }
    }
    sqlx::query("UPDATE nodes SET gate_backend_host = $2 WHERE uuid = $1").bind(id).bind(&host).execute(state.database.write()).await?;
    activity.log("gate-routing:node.update", json!({ "uuid": id, "gate_backend_host": host })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

#[derive(Deserialize)]
struct SearchQuery {
    search: Option<String>,
    server: Option<Uuid>,
}

async fn list_servers(state: GetState, permissions: GetPermissionManager, Query(q): Query<SearchQuery>) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let search = q.search.filter(|s| !s.is_empty());
    let rows: Vec<(Uuid, String, String, i32, i64, bool)> = sqlx::query_as(
        "SELECT s.uuid, s.name, lpad(to_hex(s.uuid_short), 8, '0'), s.gate_hostname_limit, \
         (SELECT count(*) FROM gate_hostnames h WHERE h.server_uuid = s.uuid), \
         EXISTS (SELECT 1 FROM gate_pending_hostnames p WHERE p.server_uuid = s.uuid) \
         FROM servers s WHERE $1::text IS NULL OR s.name ILIKE '%' || $1 || '%' \
         OR lpad(to_hex(s.uuid_short), 8, '0') = lower($1) OR s.uuid::text = lower($1) ORDER BY s.name LIMIT 100",
    )
    .bind(search)
    .fetch_all(state.database.read())
    .await?;
    let allocs: Vec<(Uuid, Uuid, String, i32, bool)> = sqlx::query_as(
        "SELECT sa.server_uuid, na.uuid, host(na.ip), na.port, COALESCE(s.allocation_uuid = sa.uuid, false) FROM server_allocations sa \
         JOIN node_allocations na ON na.uuid = sa.allocation_uuid JOIN servers s ON s.uuid = sa.server_uuid \
         WHERE sa.server_uuid = ANY($1)",
    )
    .bind(rows.iter().map(|r| r.0).collect::<Vec<Uuid>>())
    .fetch_all(state.database.read())
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
    let decisions = kinds::decisions(&mut *state.database.read().acquire().await?, Some(&ids), None).await?;
    let out: Vec<_> = rows
        .into_iter()
        .map(|(uuid, name, short, limit, used, pending)| {
            let a: Vec<_> = allocs
                .iter()
                .filter(|x| x.0 == uuid)
                .map(|x| json!({ "uuid": x.1, "ip": x.2, "port": x.3, "primary": x.4 }))
                .collect();
            let routing = decisions.get(&uuid);
            let excluded = routing.is_some_and(|d| d.routing == Routing::Exclude);
            json!({ "uuid": uuid, "name": name, "uuid_short": short, "hostname_limit": limit, "hostnames": used,
                    "pending": pending && !excluded, "allocations": a, "routing": routing })
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

#[derive(Deserialize)]
struct LimitPayload {
    limit: i32,
}

async fn set_limit(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<LimitPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    if !(0..=64).contains(&p.limit) {
        return Err(bad("limit must be between 0 and 64"));
    }
    sqlx::query("UPDATE servers SET gate_hostname_limit = $2 WHERE uuid = $1").bind(id).bind(p.limit).execute(state.database.write()).await?;
    activity.log("server:hostname-limit.update", json!({ "server": id, "limit": p.limit })).await;
    ApiResponse::new_serialized(json!({})).ok()
}

// ---- server kinds (D16) ----------------------------------------------------

#[derive(Deserialize)]
struct RoutingPayload {
    /// `route`, `exclude`, or null to follow the egg (or detection).
    routing: Option<String>,
}

fn parse_routing(p: &RoutingPayload) -> Result<Option<&'static str>, ApiResponse> {
    match p.routing.as_deref() {
        None | Some("") | Some("auto") => Ok(None),
        Some("route") => Ok(Some("route")),
        Some("exclude") => Ok(Some("exclude")),
        Some(_) => Err(bad("routing must be route, exclude or null")),
    }
}

async fn list_eggs(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let db = state.database.read();
    let counts: Vec<(Uuid, i64, i64)> = sqlx::query_as(
        "SELECT s.egg_uuid, count(*), count(*) FILTER (WHERE EXISTS (SELECT 1 FROM gate_hostnames h WHERE h.server_uuid = s.uuid)) \
         FROM servers s GROUP BY s.egg_uuid",
    )
    .fetch_all(db)
    .await?;
    let out: Vec<_> = kinds::eggs(&mut *db.acquire().await?, None)
        .await?
        .into_iter()
        .map(|e| {
            let c = counts.iter().find(|c| c.0 == e.uuid);
            let mut v = serde_json::to_value(&e).unwrap_or_default();
            v["servers"] = json!(c.map_or(0, |c| c.1));
            v["servers_with_hostnames"] = json!(c.map_or(0, |c| c.2));
            v
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

async fn set_egg_routing(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<RoutingPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let routing = parse_routing(&p)?;
    let mut tx = state.database.write().begin().await?;
    let servers: Vec<(Uuid,)> = sqlx::query_as("SELECT uuid FROM servers WHERE egg_uuid = $1").bind(id).fetch_all(&mut *tx).await?;
    let servers: Vec<Uuid> = servers.into_iter().map(|s| s.0).collect();
    let before = kinds::decisions(&mut tx, Some(&servers), None).await?;
    match routing {
        None => sqlx::query("DELETE FROM gate_egg_routing WHERE egg_uuid = $1").bind(id).execute(&mut *tx).await?,
        Some(r) => sqlx::query(
            "INSERT INTO gate_egg_routing (egg_uuid, routing) VALUES ($1, $2) ON CONFLICT (egg_uuid) DO UPDATE SET routing = $2",
        )
        .bind(id)
        .bind(r)
        .execute(&mut *tx)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("egg not found"),
            _ => e.into(),
        })?,
    };
    let after = kinds::decisions(&mut tx, Some(&servers), None).await?;
    let (queued, dequeued) = kinds::requeue(&mut tx, &before, &after).await?;
    tx.commit().await?;
    activity
        .log("gate-routing:egg.routing", json!({ "egg": id, "routing": routing, "queued": queued, "dequeued": dequeued }))
        .await;
    ApiResponse::new_serialized(json!({ "queued": queued, "dequeued": dequeued })).ok()
}

async fn set_server_routing(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<RoutingPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let routing = parse_routing(&p)?;
    let mut tx = state.database.write().begin().await?;
    let before = kinds::decisions(&mut tx, Some(&[id]), None).await?;
    if before.is_empty() {
        return Err(bad("server not found"));
    }
    match routing {
        None => sqlx::query("DELETE FROM gate_server_routing WHERE server_uuid = $1").bind(id).execute(&mut *tx).await?,
        Some(r) => sqlx::query(
            "INSERT INTO gate_server_routing (server_uuid, routing) VALUES ($1, $2) \
             ON CONFLICT (server_uuid) DO UPDATE SET routing = $2",
        )
        .bind(id)
        .bind(r)
        .execute(&mut *tx)
        .await?,
    };
    let after = kinds::decisions(&mut tx, Some(&[id]), None).await?;
    let (queued, dequeued) = kinds::requeue(&mut tx, &before, &after).await?;
    tx.commit().await?;
    activity.log("server:hostname-routing.update", json!({ "server": id, "routing": routing })).await;
    ApiResponse::new_serialized(json!({ "routing": after.get(&id), "queued": queued, "dequeued": dequeued })).ok()
}

// ---- hostnames -----------------------------------------------------------

async fn list_hostnames(state: GetState, permissions: GetPermissionManager, Query(q): Query<SearchQuery>) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let search = q.search.filter(|s| !s.is_empty());
    let rows = db::hostnames(state.database.read(), q.server, search.as_deref()).await?;
    let excluded = kinds::excluded(&mut *state.database.read().acquire().await?).await?;
    let live: BTreeSet<String> = reconciler::last_pass().and_then(|l| l.report).map(|r| r.live_hostnames).unwrap_or_default();
    let out: Vec<_> = rows
        .into_iter()
        .map(|h| {
            let is_live = live.contains(&h.hostname);
            let server_excluded = excluded.contains(&h.server_uuid);
            let mut v = serde_json::to_value(h).unwrap_or_default();
            v["live"] = json!(is_live);
            v["server_excluded"] = json!(server_excluded);
            v
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

#[derive(Deserialize)]
struct HostnamePayload {
    server: Uuid,
    hostname: String,
    target_uuid: Option<Uuid>,
    allocation_uuid: Option<Uuid>,
    #[serde(default)]
    route_overrides: RouteOverrides,
}

async fn create_hostname(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(p): shared::Payload<HostnamePayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let (_, general) = settings::load(&state).await?;
    let id = hostnames::create(
        state.database.write(),
        &general.render.reserved_names,
        hostnames::NewHostname {
            server: p.server,
            hostname: p.hostname.clone(),
            target: p.target_uuid,
            allocation: p.allocation_uuid,
            overrides: p.route_overrides,
            source: "admin",
            adopt_dns: false,
            only_if_pending: false,
        },
    )
    .await?;
    activity.log("server:hostname.create", json!({ "server": p.server, "uuid": id, "hostname": p.hostname })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({ "uuid": id })).ok()
}

#[derive(Deserialize)]
struct HostnameUpdate {
    target_uuid: Option<Uuid>,
    /// Pin to an allocation; `follow_primary: true` unpins.
    allocation_uuid: Option<Uuid>,
    #[serde(default)]
    follow_primary: bool,
    route_overrides: Option<RouteOverrides>,
}

async fn update_hostname(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
    shared::Payload(p): shared::Payload<HostnameUpdate>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let db = state.database.write();
    let h = db::hostname(db, id).await?.ok_or_else(|| bad("hostname not found"))?;
    if let Some(a) = p.allocation_uuid {
        let owned: Option<(i64,)> =
            sqlx::query_as("SELECT 1::bigint FROM server_allocations WHERE server_uuid = $1 AND allocation_uuid = $2")
                .bind(h.server_uuid)
                .bind(a)
                .fetch_optional(db)
                .await?;
        if owned.is_none() {
            return Err(bad("allocation does not belong to this server"));
        }
    }
    let allocation = if p.follow_primary { None } else { p.allocation_uuid.or(h.allocation_uuid) };
    let overrides = match p.route_overrides {
        Some(o) => serde_json::to_value(o)?,
        None => h.route_overrides.clone(),
    };
    sqlx::query("UPDATE gate_hostnames SET target_uuid = $2, allocation_uuid = $3, route_overrides = $4 WHERE uuid = $1")
        .bind(id)
        .bind(p.target_uuid.unwrap_or(h.target_uuid))
        .bind(allocation)
        .bind(overrides)
        .execute(db)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("unknown edge target"),
            _ => e.into(),
        })?;
    activity.log("server:hostname.update", json!({ "server": h.server_uuid, "uuid": id, "hostname": h.hostname })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

async fn delete_hostname(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(id): Path<Uuid>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let db = state.database.write();
    let h = db::hostname(db, id).await?.ok_or_else(|| bad("hostname not found"))?;
    sqlx::query("DELETE FROM gate_hostnames WHERE uuid = $1").bind(id).execute(db).await?;
    activity.log("server:hostname.delete", json!({ "server": h.server_uuid, "uuid": id, "hostname": h.hostname })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({})).ok()
}

// ---- pending queue & setup ----------------------------------------------

async fn list_pending(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(READ)?;
    let db = state.database.read();
    let zone = db::zones(db).await?.into_iter().find(|z| z.is_default).map(|z| z.name);
    let excluded = kinds::excluded(&mut *db.acquire().await?).await?;
    let out: Vec<_> = db::pending(db)
        .await?
        .into_iter()
        .filter(|p| !excluded.contains(&p.server_uuid))
        .map(|p| {
            let would = zone.as_ref().map(|z| gate_routing_core::hostname::hostname_in_zone(&p.uuid_short, z));
            let mut v = serde_json::to_value(p).unwrap_or_default();
            v["would_generate"] = json!(would);
            v
        })
        .collect();
    ApiResponse::new_serialized(out).ok()
}

async fn generate_pending(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    Path(server): Path<Uuid>,
) -> ApiResponseResult {
    permissions.has_admin_permission(MANAGE)?;
    let (_, general) = settings::load(&state).await?;
    let id = hostnames::generate(state.database.write(), &general.render.reserved_names, server).await?;
    activity.log("server:hostname.generate", json!({ "server": server, "uuid": id })).await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({ "uuid": id })).ok()
}

async fn set_setup_state(state: &State, value: &str) -> Result<(), anyhow::Error> {
    let mut s = state.settings.get_mut().await?;
    let ext: &mut settings::ExtensionSettingsData = s.find_mut_extension_settings()?;
    ext.general.setup_state = value.to_string();
    s.save().await?;
    Ok(())
}

/// D10: start from scratch; existing servers wait for an admin.
async fn setup_scratch(state: GetState, permissions: GetPermissionManager, activity: GetAdminActivityLogger) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let queued = hostnames::queue_unassigned(state.database.write()).await?;
    set_setup_state(&state, "done").await?;
    activity.log("gate-routing:setup.scratch", json!({ "queued": queued })).await;
    ApiResponse::new_serialized(json!({ "queued": queued })).ok()
}

/// Classifies the live routes of every gateway (D10 import).
async fn scan(state: &State) -> Result<(gate_routing_core::import::ImportPlan, Vec<String>, BTreeMap<String, Uuid>), anyhow::Error> {
    let db = state.database.read();
    let panel = db::panel_snapshot(db).await?;
    let mut loaded = db::topology(db).await?;
    let clients = reconciler::gate_clients(state, &loaded.gateways).await;
    let live = gate_sync::probe(&mut loaded.topo, &clients, &loaded.memory).await;
    let mut warnings = Vec::new();
    let mut routes: BTreeMap<String, Vec<LiteRoute>> = BTreeMap::new();
    for g in &loaded.topo.gateways {
        match live.get(&g.name) {
            Some(Ok(l)) => {
                routes.insert(g.name.clone(), l.routes.clone());
            }
            Some(Err(e)) => warnings.push(format!("{} unreachable, skipped: {e}", g.name)),
            None => {}
        }
    }
    // backends given as DNS names are resolved with the panel's resolver
    let mut cache: BTreeMap<String, Vec<std::net::IpAddr>> = BTreeMap::new();
    for r in routes.values().flatten() {
        for b in &r.backend {
            if let Some((h, _)) = b.rsplit_once(':') {
                let h = h.trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
                if h.parse::<std::net::IpAddr>().is_err() && !cache.contains_key(&h) {
                    let ips = tokio::net::lookup_host((h.as_str(), 0)).await.map(|i| i.map(|a| a.ip()).collect()).unwrap_or_default();
                    cache.insert(h, ips);
                }
            }
        }
    }
    let resolver = |h: &str| cache.get(&h.to_ascii_lowercase()).cloned().unwrap_or_default();
    let gr: Vec<GatewayRoutes> = routes.iter().map(|(g, r)| GatewayRoutes { gateway: g, routes: r }).collect();
    let plan = classify(&loaded.topo, &panel, &gr, &resolver);
    let gateway_ids = loaded.gateways.iter().map(|g| (g.name.clone(), g.uuid)).collect();
    Ok((plan, warnings, gateway_ids))
}

async fn import_scan(state: GetState, permissions: GetPermissionManager) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    let (plan, warnings, _) = scan(&state).await?;
    let seen: BTreeSet<Uuid> = plan.hostnames.iter().map(|h| h.server).collect();
    let unmatched: Vec<(String,)> = sqlx::query_as("SELECT name FROM servers WHERE NOT (uuid = ANY($1)) ORDER BY name")
        .bind(seen.into_iter().collect::<Vec<_>>())
        .fetch_all(state.database.read())
        .await?;
    ApiResponse::new_serialized(json!({
        "committable": plan.is_committable(),
        "plan": plan,
        "warnings": warnings,
        "servers_without_hostname": unmatched.into_iter().map(|x| x.0).collect::<Vec<_>>(),
    }))
    .ok()
}

#[derive(Deserialize)]
struct CommitPayload {
    /// Commit even with blocked rows; those routes are dropped from the
    /// gateways once they are switched to managed.
    #[serde(default)]
    force: bool,
}

async fn import_commit(
    state: GetState,
    permissions: GetPermissionManager,
    activity: GetAdminActivityLogger,
    shared::Payload(p): shared::Payload<CommitPayload>,
) -> ApiResponseResult {
    permissions.has_admin_permission(INFRA)?;
    // re-scan instead of trusting a table the browser sends back
    let (plan, _, gateway_ids) = scan(&state).await?;
    if !plan.is_committable() && !p.force {
        return Err(bad("blocked rows would be dropped from the gateways once managed; fix the live setup or commit with force"));
    }
    let db = state.database.write();
    let target_ids: BTreeMap<String, Uuid> = db::targets(db).await?.into_iter().map(|t| (t.name, t.uuid)).collect();
    let mut tx = db.begin().await?;
    let mut imported = 0;
    for h in &plan.hostnames {
        let Some(target) = target_ids.get(&h.target) else { continue };
        let Ok(hostname) = gate_routing_core::hostname::normalize_hostname(&h.hostname, &[]) else { continue };
        let r = sqlx::query(
            "INSERT INTO gate_hostnames (server_uuid, hostname, source, target_uuid, allocation_uuid, route_overrides, adopt_dns) \
             VALUES ($1, $2, 'imported', $3, $4, $5, true) ON CONFLICT (hostname) DO NOTHING",
        )
        .bind(h.server)
        .bind(&hostname)
        .bind(target)
        .bind(h.allocation)
        .bind(serde_json::to_value(&h.overrides)?)
        .execute(&mut *tx)
        .await?;
        imported += r.rows_affected();
    }
    // servers that got a hostname from the import no longer wait for one
    sqlx::query("DELETE FROM gate_pending_hostnames p WHERE EXISTS (SELECT 1 FROM gate_hostnames h WHERE h.server_uuid = p.server_uuid)")
        .execute(&mut *tx)
        .await?;
    // an imported setup may give a server more hostnames than the default limit
    sqlx::query(
        "UPDATE servers s SET gate_hostname_limit = c.n FROM \
         (SELECT server_uuid, count(*)::int AS n FROM gate_hostnames GROUP BY server_uuid) c \
         WHERE c.server_uuid = s.uuid AND s.gate_hostname_limit < c.n",
    )
    .execute(&mut *tx)
    .await?;
    for (gw, rows) in &plan.statics {
        let Some(id) = gateway_ids.get(gw) else { continue };
        sqlx::query("DELETE FROM gate_static_routes WHERE gateway_uuid = $1").bind(id).execute(&mut *tx).await?;
        for (i, r) in rows.iter().enumerate() {
            sqlx::query("INSERT INTO gate_static_routes (gateway_uuid, position, route, source) VALUES ($1, $2, $3, 'imported')")
                .bind(id)
                .bind(i as i32)
                .bind(serde_json::to_value(&r.route)?)
                .execute(&mut *tx)
                .await?;
        }
    }
    for (gw, route) in &plan.catch_alls {
        let Some(id) = gateway_ids.get(gw) else { continue };
        sqlx::query("INSERT INTO gate_catch_alls (gateway_uuid, route) VALUES ($1, $2) ON CONFLICT (gateway_uuid) DO UPDATE SET route = $2")
            .bind(id)
            .bind(serde_json::to_value(route)?)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    // servers the import did not match wait for an admin (D10)
    let queued = hostnames::queue_unassigned(db).await?;
    set_setup_state(&state, "done").await?;
    activity
        .log("gate-routing:setup.import", json!({ "hostnames": imported, "forced": p.force, "queued": queued }))
        .await;
    reconciler::kick();
    ApiResponse::new_serialized(json!({ "hostnames": imported, "queued": queued })).ok()
}
