//! Hostname assignment rules shared by the admin API, the pending queue and
//! import: normalization, the per-server limit, zone/target resolution.

use crate::db;
use gate_routing_core::hostname::{hostname_in_zone, normalize_hostname, resolve_zone};
use gate_routing_core::model::{RouteOverrides, Zone};
use shared::response::DisplayError;
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub fn bad(msg: impl Into<String>) -> anyhow::Error {
    let msg: String = msg.into();
    DisplayError::new(msg).into()
}

pub struct NewHostname {
    pub server: Uuid,
    pub hostname: String,
    /// Edge target uuid; defaults to the zone's default target.
    pub target: Option<Uuid>,
    pub allocation: Option<Uuid>,
    pub overrides: RouteOverrides,
    pub source: &'static str,
    pub adopt_dns: bool,
}

async fn zones_model(db: &PgPool) -> Result<(Vec<db::ZoneRow>, Vec<Zone>), anyhow::Error> {
    let rows = db::zones(db).await?;
    let zones = rows
        .iter()
        .map(|z| Zone { name: z.name.clone(), cf_zone_id: z.cf_zone_id.clone(), default_target: z.default_target_uuid.to_string() })
        .collect();
    Ok((rows, zones))
}

pub async fn hostname_limit(db: &PgPool, server: Uuid) -> Result<(i32, i64), anyhow::Error> {
    let row = sqlx::query(
        "SELECT s.gate_hostname_limit, (SELECT count(*) FROM gate_hostnames h WHERE h.server_uuid = s.uuid) AS used \
         FROM servers s WHERE s.uuid = $1",
    )
    .bind(server)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| bad("server not found"))?;
    Ok((row.try_get(0)?, row.try_get(1)?))
}

/// Validates and inserts a hostname; clears the server's pending entry.
pub async fn create(db: &PgPool, reserved: &[String], new: NewHostname) -> Result<Uuid, anyhow::Error> {
    let hostname = normalize_hostname(&new.hostname, reserved).map_err(|e| bad(e.to_string()))?;
    let (limit, used) = hostname_limit(db, new.server).await?;
    if used >= limit as i64 {
        return Err(bad(format!("this server already has {used} of {limit} hostname(s); raise its hostname limit first")));
    }
    let (zone_rows, zones) = zones_model(db).await?;
    let target = match new.target {
        Some(t) => t,
        None => {
            let z = resolve_zone(&hostname, &zones)
                .ok_or_else(|| bad("hostname is outside every configured zone; choose an edge target explicitly"))?;
            zone_rows
                .iter()
                .find(|r| r.name == z.name)
                .map(|r| r.default_target_uuid)
                .ok_or_else(|| bad("zone has no default target"))?
        }
    };
    if let Some(a) = new.allocation {
        let owned: Option<(i64,)> =
            sqlx::query_as("SELECT 1::bigint FROM server_allocations WHERE server_uuid = $1 AND allocation_uuid = $2")
                .bind(new.server)
                .bind(a)
                .fetch_optional(db)
                .await?;
        if owned.is_none() {
            return Err(bad("allocation does not belong to this server"));
        }
    }
    let dns_state = if resolve_zone(&hostname, &zones).is_some() { "pending" } else { "external" };
    let mut tx = db.begin().await?;
    let id: (Uuid,) = sqlx::query_as(
        "INSERT INTO gate_hostnames (server_uuid, hostname, source, target_uuid, allocation_uuid, route_overrides, adopt_dns, dns_state) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING uuid",
    )
    .bind(new.server)
    .bind(&hostname)
    .bind(new.source)
    .bind(target)
    .bind(new.allocation)
    .bind(serde_json::to_value(&new.overrides)?)
    .bind(new.adopt_dns)
    .bind(dns_state)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => bad(format!("{hostname} is already assigned")),
        sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("unknown edge target"),
        _ => e.into(),
    })?;
    sqlx::query("DELETE FROM gate_pending_hostnames WHERE server_uuid = $1").bind(new.server).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(id.0)
}

/// `<uuid_short>.<default zone>` (D4), used after the grace period or on request.
pub async fn generate(db: &PgPool, reserved: &[String], server: Uuid) -> Result<Uuid, anyhow::Error> {
    let zone = db::zones(db)
        .await?
        .into_iter()
        .max_by_key(|z| z.is_default)
        .ok_or_else(|| bad("no zone configured to generate hostnames in"))?;
    let short: (String,) = sqlx::query_as("SELECT lpad(to_hex(uuid_short), 8, '0') FROM servers WHERE uuid = $1")
        .bind(server)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| bad("server not found"))?;
    create(
        db,
        reserved,
        NewHostname {
            server,
            hostname: hostname_in_zone(&short.0, &zone.name),
            target: Some(zone.default_target_uuid),
            allocation: None,
            overrides: RouteOverrides::default(),
            source: "generated",
            adopt_dns: false,
        },
    )
    .await
}

/// Generates hostnames for pending servers whose deadline passed.
pub async fn expire_pending(db: &PgPool, reserved: &[String]) -> Result<Vec<String>, anyhow::Error> {
    let due: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT server_uuid FROM gate_pending_hostnames WHERE deadline IS NOT NULL AND deadline <= now()",
    )
    .fetch_all(db)
    .await?;
    let mut errors = Vec::new();
    for (server,) in due {
        if let Err(e) = generate(db, reserved, server).await {
            // keep it pending, but stop retrying every pass
            sqlx::query("UPDATE gate_pending_hostnames SET deadline = NULL, note = $2 WHERE server_uuid = $1")
                .bind(server)
                .bind(format!("generation failed: {e}"))
                .execute(db)
                .await?;
            errors.push(format!("{server}: {e}"));
        }
    }
    Ok(errors)
}

/// D10 "start from scratch": every server without a hostname waits for an
/// admin (no deadline, so nothing is generated automatically).
pub async fn queue_unassigned(db: &PgPool) -> Result<u64, anyhow::Error> {
    let r = sqlx::query(
        "INSERT INTO gate_pending_hostnames (server_uuid, deadline, note) \
         SELECT s.uuid, NULL, 'existing server' FROM servers s \
         WHERE NOT EXISTS (SELECT 1 FROM gate_hostnames h WHERE h.server_uuid = s.uuid) \
         ON CONFLICT (server_uuid) DO NOTHING",
    )
    .execute(db)
    .await?;
    Ok(r.rows_affected())
}
