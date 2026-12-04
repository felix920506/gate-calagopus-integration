//! Reads the extension's tables and the panel's servers/nodes/allocations into
//! the `gate-routing-core` model, and writes back reconcile results.

use gate_routing_core::model::*;
use gate_routing_core::route::LiteRoute;
use gate_sync::{GatewayMemory, Memory};
use serde::Serialize;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

pub const CLOUDFLARE_TUNNEL: &str = "cloudflare_tunnel";
pub const PUBLIC_HTTPS: &str = "public_https";

/// The kind of a configured fallback (D18): one with a Cloudflare Access
/// service token is a Cloudflare Tunnel, any other is a public HTTPS port.
pub fn fallback_kind(url: Option<&str>, access_client_id: Option<&str>) -> Option<&'static str> {
    url.filter(|u| !u.trim().is_empty())?;
    Some(if access_client_id.is_some_and(|i| !i.trim().is_empty()) { CLOUDFLARE_TUNNEL } else { PUBLIC_HTTPS })
}

pub fn kind_label(kind: &str) -> &'static str {
    if kind == CLOUDFLARE_TUNNEL { "Cloudflare Tunnel" } else { "public HTTPS" }
}

/// A gateway row plus how to reach its API.
#[derive(Debug, Clone, Serialize)]
pub struct GatewayRow {
    pub uuid: Uuid,
    pub name: String,
    pub api_url: String,
    #[serde(skip)]
    pub api_token_enc: Option<String>,
    pub has_token: bool,
    /// HTTPS fallback, used only when `api_url` cannot be reached (D15).
    pub api_fallback_url: Option<String>,
    /// Cloudflare Access service token id, sent only to the fallback.
    pub access_client_id: Option<String>,
    #[serde(skip)]
    pub access_client_secret_enc: Option<String>,
    pub has_access_secret: bool,
    /// The channel that answered in the last pass: `primary` or `fallback`.
    pub api_channel: Option<String>,
    /// The admin's per-gateway switch (D18); the URL and secrets are kept.
    pub fallback_enabled: bool,
    /// `cloudflare_tunnel` or `public_https` when a fallback URL is set.
    pub fallback_kind: Option<String>,
    /// LAN TLS (D17): the only certificate(s) accepted from the primary URL.
    pub lan_certs: Option<String>,
    pub lan_fingerprints: Vec<String>,
    pub upstream_address: String,
    pub egress_ips: Vec<String>,
    pub reach_mode: String,
    pub reach_nodes: Vec<Uuid>,
    pub reach_locations: Vec<Uuid>,
    pub mode: String,
    pub detected: Option<serde_json::Value>,
    pub known_hosts: Vec<String>,
    pub known_routes: Option<serde_json::Value>,
    pub last_sync_at: Option<chrono::DateTime<chrono::Utc>>,
    pub last_error: Option<String>,
}

pub async fn gateways(db: &PgPool) -> Result<Vec<GatewayRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT uuid, name, api_url, api_token, api_fallback_url, access_client_id, access_client_secret, api_channel, lan_certs, fallback_enabled, \
         upstream_address, egress_ips, reach_mode, mode, detected, known_hosts, known_routes, last_sync_at, last_error \
         FROM gate_gateways ORDER BY name",
    )
    .fetch_all(db)
    .await?;
    let reach = sqlx::query("SELECT gateway_uuid, node_uuid, location_uuid FROM gate_gateway_reach")
        .fetch_all(db)
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let uuid: Uuid = r.try_get("uuid")?;
        let token: Option<String> = r.try_get("api_token")?;
        let access_secret: Option<String> = r.try_get("access_client_secret")?;
        let lan_certs: Option<String> = r.try_get("lan_certs")?;
        let mut g = GatewayRow {
            uuid,
            name: r.try_get("name")?,
            api_url: r.try_get("api_url")?,
            has_token: token.as_deref().map(|t| !t.is_empty()).unwrap_or(false),
            api_token_enc: token,
            api_fallback_url: r.try_get("api_fallback_url")?,
            access_client_id: r.try_get("access_client_id")?,
            has_access_secret: access_secret.as_deref().is_some_and(|t| !t.is_empty()),
            access_client_secret_enc: access_secret,
            api_channel: r.try_get("api_channel")?,
            fallback_enabled: r.try_get("fallback_enabled")?,
            fallback_kind: fallback_kind(
                r.try_get::<Option<String>, _>("api_fallback_url")?.as_deref(),
                r.try_get::<Option<String>, _>("access_client_id")?.as_deref(),
            )
            .map(str::to_string),
            lan_fingerprints: lan_certs.as_deref().and_then(|p| gate_client::tls::fingerprints(p).ok()).unwrap_or_default(),
            lan_certs,
            upstream_address: r.try_get("upstream_address")?,
            egress_ips: r.try_get("egress_ips")?,
            reach_mode: r.try_get("reach_mode")?,
            reach_nodes: vec![],
            reach_locations: vec![],
            mode: r.try_get("mode")?,
            detected: r.try_get("detected")?,
            known_hosts: r.try_get("known_hosts")?,
            known_routes: r.try_get("known_routes")?,
            last_sync_at: r.try_get("last_sync_at")?,
            last_error: r.try_get("last_error")?,
        };
        for x in reach.iter().filter(|x| x.try_get::<Uuid, _>("gateway_uuid").ok() == Some(uuid)) {
            if let Some(n) = x.try_get::<Option<Uuid>, _>("node_uuid")? {
                g.reach_nodes.push(n);
            }
            if let Some(l) = x.try_get::<Option<Uuid>, _>("location_uuid")? {
                g.reach_locations.push(l);
            }
        }
        out.push(g);
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct TargetRow {
    pub uuid: Uuid,
    pub name: String,
    pub gateways: Vec<Uuid>,
}

pub async fn targets(db: &PgPool) -> Result<Vec<TargetRow>, sqlx::Error> {
    let rows = sqlx::query("SELECT uuid, name FROM gate_edge_targets ORDER BY name").fetch_all(db).await?;
    let members = sqlx::query("SELECT target_uuid, gateway_uuid FROM gate_edge_target_gateways")
        .fetch_all(db)
        .await?;
    let mut out = Vec::new();
    for r in rows {
        let uuid: Uuid = r.try_get("uuid")?;
        let gateways = members
            .iter()
            .filter(|m| m.try_get::<Uuid, _>("target_uuid").ok() == Some(uuid))
            .filter_map(|m| m.try_get::<Uuid, _>("gateway_uuid").ok())
            .collect();
        out.push(TargetRow { uuid, name: r.try_get("name")?, gateways });
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct LinkRow {
    pub from_gateway: Uuid,
    pub to_gateway: Uuid,
    pub priority: i32,
}

pub async fn links(db: &PgPool) -> Result<Vec<LinkRow>, sqlx::Error> {
    let rows = sqlx::query("SELECT from_gateway, to_gateway, priority FROM gate_links").fetch_all(db).await?;
    rows.iter()
        .map(|r| {
            Ok(LinkRow {
                from_gateway: r.try_get("from_gateway")?,
                to_gateway: r.try_get("to_gateway")?,
                priority: r.try_get("priority")?,
            })
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct ZoneRow {
    pub name: String,
    pub cf_zone_id: String,
    pub default_target_uuid: Uuid,
    pub is_default: bool,
}

pub async fn zones(db: &PgPool) -> Result<Vec<ZoneRow>, sqlx::Error> {
    let rows = sqlx::query("SELECT name, cf_zone_id, default_target_uuid, is_default FROM gate_zones ORDER BY name")
        .fetch_all(db)
        .await?;
    rows.iter()
        .map(|r| {
            Ok(ZoneRow {
                name: r.try_get("name")?,
                cf_zone_id: r.try_get("cf_zone_id")?,
                default_target_uuid: r.try_get("default_target_uuid")?,
                is_default: r.try_get("is_default")?,
            })
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct HostnameRow {
    pub uuid: Uuid,
    pub server_uuid: Uuid,
    pub server_name: String,
    pub hostname: String,
    pub source: String,
    pub target_uuid: Uuid,
    pub target: String,
    pub allocation_uuid: Option<Uuid>,
    pub route_overrides: serde_json::Value,
    pub adopt_dns: bool,
    pub dns_state: String,
    pub dns_error: Option<String>,
    pub created: chrono::DateTime<chrono::Utc>,
}

// A macro so the queries stay string literals (sqlx 0.9 rejects dynamic SQL).
macro_rules! hostname_select {
    () => {
        "SELECT h.uuid, h.server_uuid, s.name AS server_name, h.hostname, h.source, h.target_uuid, \
         t.name AS target, h.allocation_uuid, h.route_overrides, h.adopt_dns, h.dns_state, h.dns_error, h.created \
         FROM gate_hostnames h JOIN servers s ON s.uuid = h.server_uuid JOIN gate_edge_targets t ON t.uuid = h.target_uuid"
    };
}

fn hostname_row(r: &sqlx::postgres::PgRow) -> Result<HostnameRow, sqlx::Error> {
    Ok(HostnameRow {
        uuid: r.try_get("uuid")?,
        server_uuid: r.try_get("server_uuid")?,
        server_name: r.try_get("server_name")?,
        hostname: r.try_get("hostname")?,
        source: r.try_get("source")?,
        target_uuid: r.try_get("target_uuid")?,
        target: r.try_get("target")?,
        allocation_uuid: r.try_get("allocation_uuid")?,
        route_overrides: r.try_get("route_overrides")?,
        adopt_dns: r.try_get("adopt_dns")?,
        dns_state: r.try_get("dns_state")?,
        dns_error: r.try_get("dns_error")?,
        created: r.try_get("created")?,
    })
}

pub async fn hostnames(db: &PgPool, server: Option<Uuid>, search: Option<&str>) -> Result<Vec<HostnameRow>, sqlx::Error> {
    let q = concat!(
        hostname_select!(),
        " WHERE ($1::uuid IS NULL OR h.server_uuid = $1) \
         AND ($2::text IS NULL OR h.hostname ILIKE '%' || $2 || '%' OR s.name ILIKE '%' || $2 || '%') \
         ORDER BY h.hostname"
    );
    let rows = sqlx::query(q).bind(server).bind(search).fetch_all(db).await?;
    rows.iter().map(hostname_row).collect()
}

pub async fn hostname(db: &PgPool, id: Uuid) -> Result<Option<HostnameRow>, sqlx::Error> {
    let row = sqlx::query(concat!(hostname_select!(), " WHERE h.uuid = $1")).bind(id).fetch_optional(db).await?;
    row.as_ref().map(hostname_row).transpose()
}

#[derive(Debug, Clone, Serialize)]
pub struct PendingRow {
    pub server_uuid: Uuid,
    pub server_name: String,
    pub uuid_short: String,
    pub created: chrono::DateTime<chrono::Utc>,
    pub deadline: Option<chrono::DateTime<chrono::Utc>>,
    pub note: Option<String>,
}

pub async fn pending(db: &PgPool) -> Result<Vec<PendingRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT p.server_uuid, s.name, lpad(to_hex(s.uuid_short), 8, '0') AS uuid_short, p.created, p.deadline, p.note \
         FROM gate_pending_hostnames p JOIN servers s ON s.uuid = p.server_uuid ORDER BY p.created",
    )
    .fetch_all(db)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(PendingRow {
                server_uuid: r.try_get("server_uuid")?,
                server_name: r.try_get("name")?,
                uuid_short: r.try_get("uuid_short")?,
                created: r.try_get("created")?,
                deadline: r.try_get("deadline")?,
                note: r.try_get("note")?,
            })
        })
        .collect()
}

/// Servers, nodes and allocations, as the core model sees them.
pub async fn panel_snapshot(db: &PgPool) -> Result<PanelSnapshot, anyhow::Error> {
    let mut snap = PanelSnapshot::default();
    for r in sqlx::query("SELECT uuid, name, location_uuid, gate_backend_host FROM nodes").fetch_all(db).await? {
        let uuid: Uuid = r.try_get("uuid")?;
        snap.nodes.insert(
            uuid,
            Node {
                uuid,
                name: r.try_get("name")?,
                location: r.try_get("location_uuid")?,
                gate_backend_host: r.try_get("gate_backend_host")?,
            },
        );
    }
    for r in sqlx::query("SELECT uuid, node_uuid, host(ip) AS ip, ip_alias, port FROM node_allocations")
        .fetch_all(db)
        .await?
    {
        let uuid: Uuid = r.try_get("uuid")?;
        let ip: String = r.try_get("ip")?;
        let port: i32 = r.try_get("port")?;
        snap.allocations.insert(
            uuid,
            Allocation {
                uuid,
                node: r.try_get("node_uuid")?,
                ip: ip.parse()?,
                ip_alias: r.try_get("ip_alias")?,
                port: port as u16,
            },
        );
    }
    // servers.allocation_uuid references server_allocations.uuid; resolve it
    // to the node allocation.
    for r in sqlx::query(
        "SELECT s.uuid, lpad(to_hex(s.uuid_short), 8, '0') AS uuid_short, s.name, s.node_uuid, \
         sa.allocation_uuid AS primary_allocation, s.suspended, s.status::text AS status \
         FROM servers s LEFT JOIN server_allocations sa ON sa.uuid = s.allocation_uuid",
    )
    .fetch_all(db)
    .await?
    {
        let uuid: Uuid = r.try_get("uuid")?;
        let status: Option<String> = r.try_get("status")?;
        snap.servers.insert(
            uuid,
            Server {
                uuid,
                uuid_short: r.try_get("uuid_short")?,
                name: r.try_get("name")?,
                node: r.try_get("node_uuid")?,
                primary_allocation: r.try_get("primary_allocation")?,
                allocations: vec![],
                suspended: r.try_get("suspended")?,
                status: status.map(|s| {
                    let parsed = serde_json::from_value(serde_json::Value::String(s.clone())).unwrap_or(ServerStatus::Unknown);
                    if parsed == ServerStatus::Unknown {
                        tracing::warn!(server = %uuid, "gate routing: unknown server status {s:?}; not routing to it until it clears");
                    }
                    parsed
                }),
                routing_excluded: None,
            },
        );
    }
    for r in sqlx::query("SELECT server_uuid, allocation_uuid FROM server_allocations").fetch_all(db).await? {
        let s: Uuid = r.try_get("server_uuid")?;
        if let Some(srv) = snap.servers.get_mut(&s) {
            srv.allocations.push(r.try_get("allocation_uuid")?);
        }
    }
    // admin exclusions (D16) make a server's hostnames unroutable;
    // detection alone does not (it may be wrong about an egg)
    let mut conn = db.acquire().await?;
    for (s, d) in crate::kinds::decisions(&mut conn, None, None).await? {
        if d.routing == gate_routing_core::kind::Routing::Exclude && d.source != gate_routing_core::kind::Source::Detected {
            if let Some(srv) = snap.servers.get_mut(&s) {
                srv.routing_excluded = Some(format!("excluded from hostname routing by an admin ({})", d.reason));
            }
        }
    }
    Ok(snap)
}

/// Everything the integration owns, as the core model, plus what is needed
/// to talk to each gateway.
pub struct Loaded {
    pub topo: Topology,
    pub memory: Memory,
    pub gateways: Vec<GatewayRow>,
}

pub async fn topology(db: &PgPool) -> Result<Loaded, anyhow::Error> {
    let gws = gateways(db).await?;
    let name_of: BTreeMap<Uuid, String> = gws.iter().map(|g| (g.uuid, g.name.clone())).collect();
    let tgts = targets(db).await?;
    let target_name: BTreeMap<Uuid, String> = tgts.iter().map(|t| (t.uuid, t.name.clone())).collect();
    let mut topo = Topology::default();
    let mut memory = Memory::new();

    for g in &gws {
        let detected: Option<Detected> = g.detected.clone().and_then(|d| serde_json::from_value(d).ok());
        topo.gateways.push(Gateway {
            name: g.name.clone(),
            upstream_address: g.upstream_address.clone(),
            egress_ips: g.egress_ips.iter().filter_map(|s| s.parse().ok()).collect(),
            reach: match g.reach_mode.as_str() {
                "all" => Reach::All,
                "some" => Reach::Some { nodes: g.reach_nodes.clone(), locations: g.reach_locations.clone() },
                _ => Reach::None,
            },
            mode: if g.mode == "managed" { GatewayMode::Managed } else { GatewayMode::Observe },
            detected: detected.clone(),
        });
        let routes = g.known_routes.clone().and_then(|v| serde_json::from_value(v).ok());
        memory.insert(g.name.clone(), GatewayMemory { detected, hosts: g.known_hosts.iter().cloned().collect(), routes });
    }
    for l in links(db).await? {
        if let (Some(from), Some(to)) = (name_of.get(&l.from_gateway), name_of.get(&l.to_gateway)) {
            topo.links.push(Link { from: from.clone(), to: to.clone(), priority: l.priority });
        }
    }
    for t in &tgts {
        topo.targets.push(EdgeTarget {
            name: t.name.clone(),
            gateways: t.gateways.iter().filter_map(|g| name_of.get(g).cloned()).collect(),
        });
    }
    for z in zones(db).await? {
        topo.zones.push(Zone {
            name: z.name,
            cf_zone_id: z.cf_zone_id,
            default_target: target_name.get(&z.default_target_uuid).cloned().unwrap_or_default(),
        });
    }
    for h in hostnames(db, None, None).await? {
        topo.hostnames.push(Hostname {
            id: h.uuid,
            server: h.server_uuid,
            hostname: h.hostname,
            target: h.target,
            allocation: h.allocation_uuid,
            overrides: serde_json::from_value(h.route_overrides).unwrap_or_default(),
            adopt_dns: h.adopt_dns,
        });
    }
    for r in sqlx::query("SELECT gateway_uuid, route FROM gate_static_routes ORDER BY gateway_uuid, position")
        .fetch_all(db)
        .await?
    {
        let gw: Uuid = r.try_get("gateway_uuid")?;
        let route: serde_json::Value = r.try_get("route")?;
        if let (Some(name), Ok(route)) = (name_of.get(&gw), serde_json::from_value::<LiteRoute>(route)) {
            topo.static_routes.entry(name.clone()).or_default().push(route);
        }
    }
    for r in sqlx::query("SELECT gateway_uuid, route FROM gate_catch_alls").fetch_all(db).await? {
        let gw: Uuid = r.try_get("gateway_uuid")?;
        let route: serde_json::Value = r.try_get("route")?;
        if let (Some(name), Ok(route)) = (name_of.get(&gw), serde_json::from_value::<LiteRoute>(route)) {
            topo.catch_all.insert(name.clone(), route);
        }
    }
    Ok(Loaded { topo, memory, gateways: gws })
}

/// This installation's id, used to tag the DNS records it owns.
pub async fn instance_id(db: &PgPool) -> Result<String, sqlx::Error> {
    let r: (String,) = sqlx::query_as("SELECT instance_id FROM gate_meta").fetch_one(db).await?;
    Ok(r.0)
}
