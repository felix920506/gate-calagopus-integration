//! Cloudflare v4 DNS client covering what the integration needs: zone lookup,
//! record listing (by comment prefix / name), create/patch/delete and the
//! batch endpoint used for atomic A/AAAA → CNAME conversion.

use gate_routing_core::dns::{DnsRecord, NewRecord};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;

pub const DEFAULT_API_BASE: &str = "https://api.cloudflare.com/client/v4";

#[derive(Debug, Error)]
pub enum CfError {
    #[error("transport: {0}")]
    Transport(#[from] reqwest::Error),
    #[error("cloudflare API error (HTTP {status}): {messages}")]
    Api { status: u16, messages: String },
    #[error("unexpected response (HTTP {status}): {body}")]
    Unexpected { status: u16, body: String },
}

#[derive(Debug, Deserialize)]
struct Envelope<T> {
    success: bool,
    #[serde(default)]
    errors: Vec<CfMessage>,
    result: Option<T>,
    #[serde(default)]
    result_info: Option<ResultInfo>,
}

#[derive(Debug, Deserialize)]
struct CfMessage {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
}

#[derive(Debug, Deserialize)]
struct ResultInfo {
    #[serde(default)]
    page: u32,
    #[serde(default)]
    total_pages: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ZoneInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Batch {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deletes: Vec<IdOnly>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<PatchItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub posts: Vec<NewRecord>,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.deletes.is_empty() && self.patches.is_empty() && self.posts.is_empty()
    }
    pub fn len(&self) -> usize {
        self.deletes.len() + self.patches.len() + self.posts.len()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct IdOnly {
    pub id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PatchItem {
    pub id: String,
    #[serde(flatten)]
    pub record: NewRecord,
}

#[derive(Debug, Clone)]
pub struct CloudflareClient {
    base: String,
    token: String,
    http: reqwest::Client,
}

impl CloudflareClient {
    /// Fails only if the HTTP client cannot be built (e.g. no TLS roots).
    pub fn new(base: &str, token: String) -> Result<Self, CfError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()?;
        Ok(Self { base: base.trim_end_matches('/').to_string(), token, http })
    }

    async fn send<T: DeserializeOwned>(&self, rb: reqwest::RequestBuilder) -> Result<(T, Option<ResultInfo>), CfError> {
        let resp = rb.bearer_auth(&self.token).send().await?;
        let status = resp.status().as_u16();
        let body = resp.text().await?;
        let env: Envelope<T> = serde_json::from_str(&body).map_err(|_| CfError::Unexpected { status, body: body.clone() })?;
        if !env.success || !(200..300).contains(&status) {
            let messages = env
                .errors
                .iter()
                .map(|e| format!("[{}] {}", e.code, e.message))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(CfError::Api { status, messages });
        }
        match env.result {
            Some(r) => Ok((r, env.result_info)),
            None => Err(CfError::Unexpected { status, body }),
        }
    }

    pub async fn verify_token(&self) -> Result<serde_json::Value, CfError> {
        Ok(self.send(self.http.get(format!("{}/user/tokens/verify", self.base))).await?.0)
    }

    pub async fn find_zone(&self, name: &str) -> Result<Option<ZoneInfo>, CfError> {
        let (zones, _): (Vec<ZoneInfo>, _) = self
            .send(self.http.get(format!("{}/zones", self.base)).query(&[("name", name)]))
            .await?;
        Ok(zones.into_iter().next())
    }

    async fn list(&self, zone: &str, query: &[(&str, &str)]) -> Result<Vec<DnsRecord>, CfError> {
        let mut out = Vec::new();
        let mut page = 1u32;
        loop {
            let p = page.to_string();
            let mut q: Vec<(&str, &str)> = query.to_vec();
            q.push(("page", &p));
            q.push(("per_page", "500"));
            let (mut recs, info): (Vec<DnsRecord>, _) = self
                .send(self.http.get(format!("{}/zones/{zone}/dns_records", self.base)).query(&q))
                .await?;
            out.append(&mut recs);
            match info {
                Some(i) if i.page < i.total_pages => page += 1,
                _ => break,
            }
        }
        Ok(out)
    }

    pub async fn list_by_comment_prefix(&self, zone: &str, prefix: &str) -> Result<Vec<DnsRecord>, CfError> {
        self.list(zone, &[("comment.startswith", prefix)]).await
    }

    pub async fn list_by_name(&self, zone: &str, name: &str) -> Result<Vec<DnsRecord>, CfError> {
        self.list(zone, &[("name", name)]).await
    }

    pub async fn create(&self, zone: &str, rec: &NewRecord) -> Result<DnsRecord, CfError> {
        Ok(self.send(self.http.post(format!("{}/zones/{zone}/dns_records", self.base)).json(rec)).await?.0)
    }

    pub async fn patch(&self, zone: &str, id: &str, rec: &NewRecord) -> Result<DnsRecord, CfError> {
        Ok(self
            .send(self.http.patch(format!("{}/zones/{zone}/dns_records/{id}", self.base)).json(rec))
            .await?
            .0)
    }

    pub async fn delete(&self, zone: &str, id: &str) -> Result<(), CfError> {
        let _: (serde_json::Value, _) = self
            .send(self.http.delete(format!("{}/zones/{zone}/dns_records/{id}", self.base)))
            .await?;
        Ok(())
    }

    /// Cloudflare applies a batch atomically in the order deletes → patches →
    /// puts → posts.
    pub async fn batch(&self, zone: &str, batch: &Batch) -> Result<serde_json::Value, CfError> {
        Ok(self
            .send(self.http.post(format!("{}/zones/{zone}/dns_records/batch", self.base)).json(batch))
            .await?
            .0)
    }
}
