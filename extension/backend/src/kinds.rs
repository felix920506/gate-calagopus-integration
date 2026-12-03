//! Which servers get hostnames (STUDY D16). Gate routes Minecraft Java only;
//! eggs are classified by `gate_routing_core::kind::detect`, and an admin can
//! override that per egg (`gate_egg_routing`) and per server
//! (`gate_server_routing`).
//!
//! An excluded server is not queued for a hostname, never gets a generated
//! one, and an admin cannot assign one. Hostnames it already has keep
//! routing (they were set by an admin or an import) and are flagged.

use gate_routing_core::kind::{decide, detect, Decision, Detected, EggInfo, Routing};
use serde::Serialize;
use sqlx::{PgConnection, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct EggKind {
    pub uuid: Uuid,
    pub name: String,
    pub nest: String,
    pub detected: Detected,
    /// The admin's override, if any.
    #[serde(rename = "override")]
    pub override_: Option<Routing>,
    pub routing: Routing,
}

pub fn parse(s: &str) -> Option<Routing> {
    match s {
        "route" => Some(Routing::Route),
        "exclude" => Some(Routing::Exclude),
        _ => None,
    }
}

fn json_strings(v: &serde_json::Value) -> Vec<String> {
    match v {
        serde_json::Value::String(s) => vec![s.clone()],
        serde_json::Value::Array(a) => a.iter().flat_map(json_strings).collect(),
        serde_json::Value::Object(o) => o.values().flat_map(json_strings).collect(),
        _ => vec![],
    }
}

/// Eggs (all, or the given ones) with detection and override.
pub async fn eggs(conn: &mut PgConnection, only: Option<&[Uuid]>) -> Result<Vec<EggKind>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT e.uuid, e.name, n.name AS nest, e.features, e.docker_images::jsonb AS images, \
         e.config_startup -> 'done' AS done, e.startup_commands::jsonb AS startup, r.routing \
         FROM nest_eggs e JOIN nests n ON n.uuid = e.nest_uuid LEFT JOIN gate_egg_routing r ON r.egg_uuid = e.uuid \
         WHERE $1::uuid[] IS NULL OR e.uuid = ANY($1) ORDER BY n.name, e.name",
    )
    .bind(only)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            let info = EggInfo {
                name: r.try_get("name")?,
                nest: r.try_get("nest")?,
                features: r.try_get("features")?,
                images: json_strings(&r.try_get::<serde_json::Value, _>("images")?),
                done: r.try_get::<Option<serde_json::Value>, _>("done")?.as_ref().map(json_strings).unwrap_or_default(),
                startup: json_strings(&r.try_get::<serde_json::Value, _>("startup")?),
            };
            let detected = detect(&info);
            let override_ = r.try_get::<Option<String>, _>("routing")?.as_deref().and_then(parse);
            Ok(EggKind {
                uuid: r.try_get("uuid")?,
                name: info.name,
                nest: info.nest,
                routing: override_.unwrap_or(detected.routing),
                detected,
                override_,
            })
        })
        .collect()
}

/// The decision for each server (all, or the given ones). `egg_of` replaces a
/// server's stored egg (used while an egg change is being written).
pub async fn decisions(
    conn: &mut PgConnection,
    only: Option<&[Uuid]>,
    egg_of: Option<(Uuid, Uuid)>,
) -> Result<HashMap<Uuid, Decision>, sqlx::Error> {
    let servers: Vec<(Uuid, Uuid, Option<String>)> = sqlx::query_as(
        "SELECT s.uuid, s.egg_uuid, r.routing FROM servers s LEFT JOIN gate_server_routing r ON r.server_uuid = s.uuid \
         WHERE $1::uuid[] IS NULL OR s.uuid = ANY($1)",
    )
    .bind(only)
    .fetch_all(&mut *conn)
    .await?;
    let egg_for = |s: Uuid, e: Uuid| match egg_of {
        Some((server, egg)) if server == s => egg,
        _ => e,
    };
    let wanted: Vec<Uuid> = servers.iter().map(|(s, e, _)| egg_for(*s, *e)).collect::<HashSet<_>>().into_iter().collect();
    let eggs: HashMap<Uuid, EggKind> = eggs(conn, Some(&wanted)).await?.into_iter().map(|e| (e.uuid, e)).collect();
    Ok(servers
        .into_iter()
        .filter_map(|(s, e, r)| {
            let egg = eggs.get(&egg_for(s, e))?;
            Some((s, decide(r.as_deref().and_then(parse), egg.override_, &egg.detected)))
        })
        .collect())
}

pub async fn decision(conn: &mut PgConnection, server: Uuid) -> Result<Option<Decision>, sqlx::Error> {
    Ok(decisions(conn, Some(&[server]), None).await?.remove(&server))
}

/// Servers that are currently excluded.
pub async fn excluded(conn: &mut PgConnection) -> Result<HashSet<Uuid>, sqlx::Error> {
    Ok(decisions(conn, None, None)
        .await?
        .into_iter()
        .filter(|(_, d)| d.routing == Routing::Exclude)
        .map(|(s, _)| s)
        .collect())
}

/// Error for assigning or generating a hostname on an excluded server.
pub fn refusal(d: &Decision) -> String {
    format!(
        "this server is excluded from hostname routing ({}); Gate routes Minecraft Java servers only. \
         Set its routing to \"route\" first if it is one.",
        d.reason
    )
}

/// After an admin's change: servers that became excluded leave the pending
/// queue; servers that became routed and have no hostname join it, waiting
/// for an admin (no deadline, so nothing is generated behind their back).
/// Returns (queued, dequeued).
pub async fn requeue(
    conn: &mut PgConnection,
    before: &HashMap<Uuid, Decision>,
    after: &HashMap<Uuid, Decision>,
) -> Result<(u64, u64), sqlx::Error> {
    let mut route = vec![];
    let mut exclude = vec![];
    for (s, a) in after {
        if before.get(s).map(|b| b.routing) != Some(a.routing) {
            match a.routing {
                Routing::Route => route.push(*s),
                Routing::Exclude => exclude.push(*s),
            }
        }
    }
    let dequeued = sqlx::query("DELETE FROM gate_pending_hostnames WHERE server_uuid = ANY($1)")
        .bind(&exclude)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    let queued = sqlx::query(
        "INSERT INTO gate_pending_hostnames (server_uuid, deadline, note) \
         SELECT s.uuid, NULL, 'now routed' FROM servers s WHERE s.uuid = ANY($1) \
         AND NOT EXISTS (SELECT 1 FROM gate_hostnames h WHERE h.server_uuid = s.uuid) \
         ON CONFLICT (server_uuid) DO NOTHING",
    )
    .bind(&route)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok((queued, dequeued))
}
