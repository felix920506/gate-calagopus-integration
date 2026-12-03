//! Talks to Gate's API using the Connect protocol's JSON encoding
//! (`POST /minekube.gate.v1.GateService/<Rpc>`, `application/json`).
//! No protobuf toolchain is needed.

use gate_routing_core::route::LiteRoute;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;

const SERVICE: &str = "minekube.gate.v1.GateService";

#[derive(Debug, Error)]
pub enum GateError {
    #[error("transport: {0}")]
    Transport(#[from] reqwest::Error),
    /// The API front (e.g. Caddy) refuses a wrong token and a disallowed
    /// source address alike.
    #[error("unauthorized (HTTP {0}); check the gateway API token, and that the API front allows the panel's IP")]
    Unauthorized(u16),
    /// A reverse proxy in front of the API answered, but Gate behind it did not.
    #[error("the API front answered HTTP {0} but Gate behind it is not responding; is Gate running on the gateway host?")]
    GateDown(u16),
    /// `if_match` did not match the current version (someone else wrote).
    #[error("config version changed concurrently")]
    StaleVersion,
    /// The patch touched something other than `lite.routes`, or Lite is off.
    #[error("Gate refused a restart-required change: {0}")]
    RestartRequired(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("{code}: {message}")]
    Rpc { code: String, message: String },
    #[error("unexpected response (HTTP {status}): {body}")]
    Unexpected { status: u16, body: String },
}

#[derive(Debug, Deserialize)]
struct ConnectError {
    code: String,
    #[serde(default)]
    message: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub lite: Option<LiteStats>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteStats {
    #[serde(default)]
    pub connections: i64,
    #[serde(default)]
    pub routes: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConfigSnapshot {
    /// Full effective config as YAML.
    pub payload: String,
    /// sha256 of the effective config; pass back as `if_match`.
    pub version: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ApplyResult {
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub version: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ApplyRequest<'a> {
    merge_patch: String,
    if_match: &'a str,
    persist: bool,
}

#[derive(Debug, Clone)]
pub struct GateClient {
    base: String,
    token: Option<String>,
    http: reqwest::Client,
}

impl GateClient {
    /// Fails only if the HTTP client cannot be built (e.g. no TLS roots).
    pub fn new(base_url: &str, token: Option<String>) -> Result<Self, GateError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self { base: base_url.trim_end_matches('/').to_string(), token, http })
    }

    async fn call<Req: Serialize, Resp: DeserializeOwned>(&self, rpc: &str, req: &Req) -> Result<Resp, GateError> {
        let mut rb = self
            .http
            .post(format!("{}/{SERVICE}/{rpc}", self.base))
            .header("Content-Type", "application/json")
            .header("Connect-Protocol-Version", "1")
            .json(req);
        if let Some(t) = &self.token {
            rb = rb.bearer_auth(t);
        }
        let resp = rb.send().await?;
        let status = resp.status().as_u16();
        let body = resp.text().await?;
        if (200..300).contains(&status) {
            return serde_json::from_str(&body).map_err(|_| GateError::Unexpected { status, body });
        }
        if status == 401 || status == 403 {
            if serde_json::from_str::<ConnectError>(&body).is_err() {
                return Err(GateError::Unauthorized(status));
            }
        }
        match serde_json::from_str::<ConnectError>(&body) {
            Ok(e) => Err(match e.code.as_str() {
                "failed_precondition" if e.message.contains("version does not match") => GateError::StaleVersion,
                "failed_precondition" => GateError::RestartRequired(e.message),
                "invalid_argument" => GateError::InvalidArgument(e.message),
                "unauthenticated" | "permission_denied" => GateError::Unauthorized(status),
                _ => GateError::Rpc { code: e.code, message: e.message },
            }),
            Err(_) if matches!(status, 502..=504) => Err(GateError::GateDown(status)),
            Err(_) => Err(GateError::Unexpected { status, body }),
        }
    }

    pub async fn get_status(&self) -> Result<Status, GateError> {
        self.call("GetStatus", &serde_json::json!({})).await
    }

    pub async fn get_config(&self) -> Result<ConfigSnapshot, GateError> {
        self.call("GetConfig", &serde_json::json!({})).await
    }

    /// Replaces `config.lite.routes` (RFC 7396: arrays are replaced whole).
    pub async fn apply_routes(&self, routes: &[LiteRoute], if_match: &str, persist: bool) -> Result<ApplyResult, GateError> {
        let patch = serde_json::json!({ "config": { "lite": { "routes": routes } } });
        let req = ApplyRequest { merge_patch: patch.to_string(), if_match, persist };
        self.call("ApplyConfig", &req).await
    }
}
