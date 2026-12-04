//! Reads servers, nodes and allocations from Calagopus (read-only).

use crate::config::{Locations, PanelSource};
use anyhow::{Context, Result};
use gate_routing_core::model::*;
use std::collections::BTreeMap;
use uuid::Uuid;

pub async fn load(src: &PanelSource) -> Result<(PanelSnapshot, Locations)> {
    match (&src.database_url, &src.fixture) {
        (None, Some(path)) => {
            let raw = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
            #[derive(serde::Deserialize)]
            struct Fixture {
                #[serde(flatten)]
                snapshot: PanelSnapshot,
                #[serde(default)]
                locations: BTreeMap<String, Uuid>,
            }
            let f: Fixture = serde_yaml::from_str(&raw)?;
            Ok((f.snapshot, Locations { by_name: f.locations }))
        }
        (Some(url), None) => from_db(url).await,
        _ => anyhow::bail!("panel: set exactly one of database_url or fixture"),
    }
}

async fn from_db(url: &str) -> Result<(PanelSnapshot, Locations)> {
    let (client, conn) = tokio_postgres::connect(url, tokio_postgres::NoTls)
        .await
        .context("connecting to the Calagopus database")?;
    tokio::spawn(async move {
        if let Err(e) = conn.await {
            eprintln!("postgres connection error: {e}");
        }
    });
    let mut snap = PanelSnapshot::default();
    let mut locations = Locations { by_name: BTreeMap::new() };

    for row in client.query("SELECT uuid, name FROM locations", &[]).await? {
        locations.by_name.insert(row.get(1), row.get(0));
    }
    // gate_backend_host is the extension's column; tolerate its absence.
    for row in client
        .query("SELECT n.uuid, n.name, n.location_uuid, to_jsonb(n.*)->>'gate_backend_host' FROM nodes n", &[])
        .await?
    {
        let uuid: Uuid = row.get(0);
        snap.nodes.insert(uuid, Node { uuid, name: row.get(1), location: row.get(2), gate_backend_host: row.get(3) });
    }
    for row in client
        .query("SELECT uuid, node_uuid, host(ip), ip_alias, port FROM node_allocations", &[])
        .await?
    {
        let uuid: Uuid = row.get(0);
        let ip: String = row.get(2);
        let port: i32 = row.get(4);
        snap.allocations.insert(
            uuid,
            Allocation { uuid, node: row.get(1), ip: ip.parse()?, ip_alias: row.get(3), port: port as u16 },
        );
    }
    for row in client
        .query(
            // servers.allocation_uuid references server_allocations.uuid;
            // resolve it to the node allocation.
            "SELECT s.uuid, lpad(to_hex(s.uuid_short), 8, '0'), s.name, s.node_uuid, sa.allocation_uuid, s.suspended, s.status::text \
             FROM servers s LEFT JOIN server_allocations sa ON sa.uuid = s.allocation_uuid",
            &[],
        )
        .await?
    {
        let uuid: Uuid = row.get(0);
        let status: Option<String> = row.get(6);
        let status = status.and_then(|s| serde_json::from_value(serde_json::Value::String(s)).ok());
        snap.servers.insert(
            uuid,
            Server {
                uuid,
                uuid_short: row.get(1),
                name: row.get(2),
                node: row.get(3),
                primary_allocation: row.get(4),
                allocations: vec![],
                suspended: row.get(5),
                status,
                routing_excluded: None,
            },
        );
    }
    for row in client.query("SELECT server_uuid, allocation_uuid FROM server_allocations", &[]).await? {
        let s: Uuid = row.get(0);
        if let Some(srv) = snap.servers.get_mut(&s) {
            srv.allocations.push(row.get(1));
        }
    }
    Ok((snap, locations))
}
