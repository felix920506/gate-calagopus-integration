//! The panel's TLS client certificate for LAN control channels (STUDY D17).
//!
//! Created on first use and kept in `gate_meta`, the key encrypted with the
//! panel key. Gateways trust it with `deploy/gate/lan-tls.sh trust-panel`.
//! Rotation: create a next certificate, add it on every gateway, then promote
//! it (the old one can be removed from the gateways afterwards).

use gate_client::tls::{self, ClientIdentity};
use serde::Serialize;
use shared::State;

#[derive(Serialize)]
pub struct PublicCert {
    pub pem: String,
    pub fingerprint: String,
}

fn public(pem: &str) -> Option<PublicCert> {
    let fingerprint = tls::fingerprints(pem).ok()?.into_iter().next()?;
    Some(PublicCert { pem: pem.to_string(), fingerprint })
}

async fn common_name(state: &State) -> String {
    let instance = crate::db::instance_id(state.database.read()).await.unwrap_or_default();
    format!("gate-routing panel {instance}")
}

async fn generate(state: &State) -> Result<(String, String), anyhow::Error> {
    let id = tls::generate_client_identity(&common_name(state).await).map_err(anyhow::Error::msg)?;
    let key = state.database.encrypt_base64(id.key_pem).await?.to_string();
    Ok((id.cert_pem, key))
}

async fn decrypt(state: &State, cert: String, key: String) -> Result<ClientIdentity, anyhow::Error> {
    Ok(ClientIdentity { cert_pem: cert, key_pem: state.database.decrypt_base64(&key).await?.to_string() })
}

/// The current client identity, created if there is none yet.
pub async fn identity(state: &State) -> Result<ClientIdentity, anyhow::Error> {
    let db = state.database.write();
    let row: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT lan_client_cert, lan_client_key FROM gate_meta").fetch_one(db).await?;
    if let (Some(c), Some(k)) = row {
        return decrypt(state, c, k).await;
    }
    let (cert, key) = generate(state).await?;
    // a concurrent first use may have won; keep whichever was written first
    sqlx::query("UPDATE gate_meta SET lan_client_cert = $1, lan_client_key = $2 WHERE lan_client_cert IS NULL")
        .bind(&cert)
        .bind(&key)
        .execute(db)
        .await?;
    let (c, k): (String, String) = sqlx::query_as("SELECT lan_client_cert, lan_client_key FROM gate_meta").fetch_one(db).await?;
    decrypt(state, c, k).await
}

/// Current and next client certificates (public parts only).
pub async fn status(state: &State) -> Result<serde_json::Value, anyhow::Error> {
    let current = identity(state).await?;
    let next: (Option<String>,) = sqlx::query_as("SELECT lan_client_next_cert FROM gate_meta").fetch_one(state.database.read()).await?;
    Ok(serde_json::json!({
        "current": public(&current.cert_pem),
        "next": next.0.as_deref().and_then(public),
    }))
}

/// Starts a rotation: a next certificate for the gateways to trust.
pub async fn create_next(state: &State) -> Result<(), anyhow::Error> {
    identity(state).await?;
    let (cert, key) = generate(state).await?;
    sqlx::query("UPDATE gate_meta SET lan_client_next_cert = $1, lan_client_next_key = $2 WHERE lan_client_next_cert IS NULL")
        .bind(cert)
        .bind(key)
        .execute(state.database.write())
        .await?;
    Ok(())
}

/// Finishes a rotation: the next certificate becomes the one presented.
pub async fn promote(state: &State) -> Result<bool, anyhow::Error> {
    let r = sqlx::query(
        "UPDATE gate_meta SET lan_client_cert = lan_client_next_cert, lan_client_key = lan_client_next_key, \
         lan_client_next_cert = NULL, lan_client_next_key = NULL WHERE lan_client_next_cert IS NOT NULL",
    )
    .execute(state.database.write())
    .await?;
    Ok(r.rows_affected() > 0)
}

pub async fn drop_next(state: &State) -> Result<(), anyhow::Error> {
    sqlx::query("UPDATE gate_meta SET lan_client_next_cert = NULL, lan_client_next_key = NULL")
        .execute(state.database.write())
        .await?;
    Ok(())
}
