//! Talks to a gateway in one of two ways, detected per gateway:
//!
//! - **gate-agent** (`deploy/gate/agent`): a small daemon next to Gate that
//!   edits `config.lite.routes` in Gate's config file in place; Gate's auto
//!   reload picks the change up. `GET /v1/status`, `GET /v1/config`,
//!   `PUT /v1/routes`.
//! - **Gate's API** behind an authenticating front (the earlier Caddy kit),
//!   using the Connect protocol's JSON encoding
//!   (`POST /minekube.gate.v1.GateService/<Rpc>`). No protobuf toolchain is
//!   needed.
//!
//! The client asks `GET /v1/status` first: the agent answers it, and Gate's
//! API answers 404, so a gateway moves from one to the other by swapping the
//! daemon behind the same URL and token.
//!
//! A gateway's API is reached over a tailnet (Tailscale or Headscale), or on
//! a private LAN with self-signed TLS (D17, see [`tls`]): the panel trusts
//! only the gateway's own certificate(s) and presents its client certificate.

pub mod tls;

use gate_routing_core::gateconfig::parse_gate_config;
use gate_routing_core::route::{routes_equivalent, LiteRoute};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use thiserror::Error;

const SERVICE: &str = "minekube.gate.v1.GateService";
/// What `GET /v1/status` names itself on a gate-agent.
const AGENT: &str = "gate-agent";
/// How long an apply through the agent waits for Gate to load the new routes.
const RELOAD_WAIT: Duration = Duration::from_secs(10);

/// How the panel changes a gateway's routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApiKind {
    /// gate-agent edits Gate's config file in place.
    Agent,
    /// Gate's own API (`ApplyConfig`), behind an authenticating front.
    GateApi,
}

impl ApiKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ApiKind::Agent => "agent",
            ApiKind::GateApi => "gate-api",
        }
    }
}

#[derive(Debug, Error)]
pub enum GateError {
    #[error("transport: {}", explain(.0))]
    Transport(#[from] reqwest::Error),
    /// The API front (e.g. Caddy) refuses a wrong token and a disallowed
    /// source address alike.
    #[error("unauthorized (HTTP {0}); check the gateway API token and that the API front allows the panel's IP")]
    Unauthorized(u16),
    /// The API URL answered with a redirect, e.g. Caddy sending `http://` on
    /// port 80 to HTTPS (308). The client never follows it (the token would
    /// go along).
    #[error("the API URL redirects (HTTP {status}) to {location}; set the API URL to the address that actually serves the API (often https:// and the channel's port, e.g. :8446)")]
    Redirected { status: u16, location: String },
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
    /// gate-agent cannot edit the config file safely (layout, YAML); nothing
    /// was written.
    #[error("gate-agent cannot edit Gate's config file: {0}")]
    ConfigFile(String),
    /// gate-agent wrote the file, but Gate is not running the new routes.
    #[error("gate-agent wrote the routes to Gate's config file, but Gate did not load them within {0} s; Gate may have rejected the file (`docker compose logs gate`, look for `config reload rejected`)")]
    NotLoaded(u64),
    #[error("{code}: {message}")]
    Rpc { code: String, message: String },
    #[error("unexpected response (HTTP {status}): {body}")]
    Unexpected { status: u16, body: String },
}

/// A redirect means the API URL points at the wrong address.
fn redirect_error(status: u16, location: Option<String>) -> GateError {
    let Some(location) = location else {
        return GateError::Redirected { status, location: "(no Location header)".into() };
    };
    // only where it points, not its query (which could carry anything)
    let shown = location.split(['?', '#']).next().unwrap_or_default().chars().take(200).collect();
    GateError::Redirected { status, location: shown }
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
    /// Gate's version; empty when gate-agent does not ask Gate (`GATE_API=`).
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub lite: Option<LiteStats>,
    /// Which way the gateway was reached.
    #[serde(skip)]
    pub api: Option<ApiKind>,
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
    /// The config Gate runs, as YAML. Through gate-agent without access to
    /// Gate's API, the config file instead.
    pub payload: String,
    /// Pass back as `if_match`: the sha256 of Gate's effective config, or
    /// through gate-agent, of the config file.
    pub version: String,
    /// Problems worth showing (e.g. the file and what Gate runs differ).
    #[serde(skip)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct AgentStatus {
    #[serde(default)]
    agent: String,
    #[serde(default)]
    gate: Option<Status>,
    #[serde(default)]
    gate_error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AgentConfig {
    payload: String,
    version: String,
    #[serde(default)]
    effective: Option<String>,
    #[serde(default)]
    gate_error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AgentPut {
    version: String,
    #[serde(default)]
    gate_api: bool,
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentPutRequest<'a> {
    routes: &'a [LiteRoute],
    if_match: &'a str,
}

/// The full error chain: reqwest's own message rarely says what failed.
fn chain(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        out.push_str(": ");
        out.push_str(&s.to_string());
        src = s.source();
    }
    out
}

/// The chain, plus a hint when it is a TLS failure we recognize.
fn explain(e: &dyn std::error::Error) -> String {
    let c = chain(e);
    match tls::hint(&c) {
        Some(h) => format!("{c} ({h})"),
        None => c,
    }
}

fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(5))
        // never follow a redirect off the endpoint (the token would go along)
        .redirect(reqwest::redirect::Policy::none())
}

/// How to reach a gateway's API.
#[derive(Debug, Clone)]
pub struct Endpoint {
    base: String,
    /// Its own HTTP client when it uses LAN TLS (pinned certificates and a
    /// client certificate); otherwise the shared one.
    http: Option<reqwest::Client>,
}

impl Endpoint {
    pub fn new(base_url: &str) -> Self {
        Self { base: base_url.trim_end_matches('/').to_string(), http: None }
    }

    /// LAN TLS (D17): trust only the certificates in `trusted_pem` (the
    /// gateway's self-signed certificate, or several during a rotation), with
    /// no public CA, and present `identity` as the TLS client certificate.
    /// The host in the URL must be among the certificate's names.
    pub fn lan_tls(mut self, trusted_pem: &str, identity: Option<&tls::ClientIdentity>) -> Result<Self, String> {
        if !self.base.starts_with("https://") {
            return Err("a pinned gateway certificate needs an https:// API URL".into());
        }
        let ders = tls::parse_pem_bundle(trusted_pem)?;
        let mut certs = vec![];
        for d in &ders {
            certs.push(reqwest::Certificate::from_der(d).map_err(|e| format!("gateway certificate: {}", chain(&e)))?);
        }
        let mut b = builder().tls_certs_only(certs);
        if let Some(id) = identity {
            b = b.identity(
                reqwest::Identity::from_pem(id.bundle().as_bytes()).map_err(|e| format!("panel client certificate: {}", chain(&e)))?,
            );
        }
        self.http = Some(b.build().map_err(|e| chain(&e))?);
        Ok(self)
    }

    pub fn url(&self) -> &str {
        &self.base
    }
}

/// Checks an API URL before it is stored. Plain `http://` is allowed only to
/// hosts that are not on the public internet: loopback, private and CGNAT
/// ranges (a tailnet's 100.64.0.0/10), IPv6 ULA (Tailscale's fd7a:115c:a1e0::/48),
/// `localhost`, single-label names and MagicDNS names (`*.ts.net`). On a
/// tailnet, WireGuard already encrypts and authenticates the peer.
pub fn check_api_url(url: &str) -> Result<(), String> {
    let u = reqwest::Url::parse(url).map_err(|e| format!("not a URL: {e}"))?;
    if !u.username().is_empty() || u.password().is_some() {
        return Err("must not contain credentials".into());
    }
    if u.query().is_some() || u.fragment().is_some() {
        return Err("must not have a query or fragment".into());
    }
    match u.scheme() {
        "https" => Ok(()),
        "http" => {
            let ok = match u.host() {
                Some(url::Host::Ipv4(ip)) => {
                    ip.is_loopback() || ip.is_private() || (ip.octets()[0] == 100 && (ip.octets()[1] & 0xc0) == 64)
                }
                Some(url::Host::Ipv6(ip)) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
                Some(url::Host::Domain(d)) => {
                    let d = d.trim_end_matches('.').to_ascii_lowercase();
                    d == "localhost" || !d.contains('.') || d.ends_with(".ts.net")
                }
                None => false,
            };
            if ok {
                Ok(())
            } else {
                Err("plain http:// is only allowed to a tailnet, private or loopback address; use https://".into())
            }
        }
        _ => Err("must start with http:// or https://".into()),
    }
}

#[derive(Debug, Clone)]
pub struct GateClient {
    endpoint: Endpoint,
    token: Option<String>,
    http: reqwest::Client,
    /// Detected on the first call; shared by clones.
    kind: Arc<OnceLock<ApiKind>>,
}

/// A raw HTTP answer.
struct Answer {
    status: u16,
    location: Option<String>,
    body: String,
}

impl GateClient {
    /// Fails only if the HTTP client cannot be built (e.g. no TLS roots).
    pub fn new(base_url: &str, token: Option<String>) -> Result<Self, GateError> {
        Self::with_endpoint(Endpoint::new(base_url), token)
    }

    pub fn with_endpoint(endpoint: Endpoint, token: Option<String>) -> Result<Self, GateError> {
        let http = builder().build()?;
        Ok(Self { endpoint, token, http, kind: Arc::default() })
    }

    /// Which way this gateway is reached, once a call has found out.
    pub fn api_kind(&self) -> Option<ApiKind> {
        self.kind.get().copied()
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Option<String>) -> Result<Answer, GateError> {
        let ep = &self.endpoint;
        let mut rb = ep.http.as_ref().unwrap_or(&self.http).request(method, format!("{}{path}", ep.base));
        if let Some(b) = body {
            rb = rb.header("Content-Type", "application/json").header("Connect-Protocol-Version", "1").body(b);
        }
        if let Some(t) = &self.token {
            rb = rb.bearer_auth(t);
        }
        let resp = rb.send().await?;
        let status = resp.status().as_u16();
        let location = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_owned);
        Ok(Answer { status, location, body: resp.text().await? })
    }

    /// A successful answer's JSON, or the error it stands for.
    fn decode<T: DeserializeOwned>(a: Answer) -> Result<T, GateError> {
        let Answer { status, location, body } = a;
        if (200..300).contains(&status) {
            return serde_json::from_str(&body).map_err(|_| GateError::Unexpected { status, body });
        }
        if (300..400).contains(&status) {
            return Err(redirect_error(status, location));
        }
        if (status == 401 || status == 403) && serde_json::from_str::<ConnectError>(&body).is_err() {
            return Err(GateError::Unauthorized(status));
        }
        match serde_json::from_str::<ConnectError>(&body) {
            Ok(e) => Err(match e.code.as_str() {
                "aborted" => GateError::StaleVersion,
                "config_file" => GateError::ConfigFile(e.message),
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

    async fn call<Req: Serialize, Resp: DeserializeOwned>(&self, rpc: &str, req: &Req) -> Result<Resp, GateError> {
        let body = serde_json::to_string(req).map_err(|e| GateError::InvalidArgument(e.to_string()))?;
        Self::decode(self.send(reqwest::Method::POST, &format!("/{SERVICE}/{rpc}"), Some(body)).await?)
    }

    /// The agent's status, or `None` when the URL serves Gate's API (which
    /// has no such path). Remembers the answer.
    async fn agent_status(&self) -> Result<Option<AgentStatus>, GateError> {
        if self.kind.get() == Some(&ApiKind::GateApi) {
            return Ok(None);
        }
        let a = self.send(reqwest::Method::GET, "/v1/status", None).await?;
        if a.status == 404 {
            let _ = self.kind.set(ApiKind::GateApi);
            return Ok(None);
        }
        let st: AgentStatus = Self::decode(a)?;
        if st.agent != AGENT {
            let _ = self.kind.set(ApiKind::GateApi);
            return Ok(None);
        }
        let _ = self.kind.set(ApiKind::Agent);
        Ok(Some(st))
    }

    async fn kind(&self) -> Result<ApiKind, GateError> {
        match self.kind.get() {
            Some(k) => Ok(*k),
            None => self.agent_status().await.map(|s| if s.is_some() { ApiKind::Agent } else { ApiKind::GateApi }),
        }
    }

    /// Gate's status. Through the agent, an error if Gate's API does not
    /// answer the agent (Gate is probably down): the gateway then counts as
    /// unreachable, as it would behind the API front.
    pub async fn get_status(&self) -> Result<Status, GateError> {
        match self.agent_status().await? {
            Some(st) => {
                if let Some(e) = st.gate_error {
                    return Err(GateError::Rpc { code: "gate_unavailable".into(), message: format!("gate-agent: {e}") });
                }
                let mut s = st.gate.unwrap_or(Status { version: String::new(), mode: String::new(), lite: None, api: None });
                s.api = Some(ApiKind::Agent);
                Ok(s)
            }
            None => {
                let mut s: Status = self.call("GetStatus", &serde_json::json!({})).await?;
                s.api = Some(ApiKind::GateApi);
                Ok(s)
            }
        }
    }

    async fn agent_config(&self) -> Result<AgentConfig, GateError> {
        let c: AgentConfig = Self::decode(self.send(reqwest::Method::GET, "/v1/config", None).await?)?;
        if let Some(e) = &c.gate_error {
            return Err(GateError::Rpc { code: "gate_unavailable".into(), message: format!("gate-agent: {e}") });
        }
        Ok(c)
    }

    pub async fn get_config(&self) -> Result<ConfigSnapshot, GateError> {
        if self.kind().await? == ApiKind::GateApi {
            return self.call("GetConfig", &serde_json::json!({})).await;
        }
        let c = self.agent_config().await?;
        let mut warnings = vec![];
        let payload = match c.effective {
            Some(effective) => {
                // the panel plans against what Gate runs; say so when the
                // file holds something else (a reload Gate rejected)
                let routes = |p: &str| parse_gate_config(p, None).map(|c| c.routes).ok();
                if let (Some(file), Some(running)) = (routes(&c.payload), routes(&effective)) {
                    if !routes_equivalent(&file, &running) {
                        warnings.push(
                            "Gate is not running the routes in its config file: it probably rejected the last reload \
                             (`docker compose logs gate`, look for `config reload rejected`)"
                                .into(),
                        );
                    }
                }
                effective
            }
            None => c.payload,
        };
        Ok(ConfigSnapshot { payload, version: c.version, warnings })
    }

    /// Replaces `config.lite.routes`. Through Gate's API, an RFC 7396 merge
    /// patch (arrays are replaced whole); through gate-agent, an edit of the
    /// config file, confirmed once Gate runs the new routes (when the agent
    /// can see Gate's API). `persist` applies to Gate's API only: the agent
    /// always writes the file.
    pub async fn apply_routes(&self, routes: &[LiteRoute], if_match: &str, persist: bool) -> Result<ApplyResult, GateError> {
        if self.kind().await? == ApiKind::GateApi {
            let patch = serde_json::json!({ "config": { "lite": { "routes": routes } } });
            let req = ApplyRequest { merge_patch: patch.to_string(), if_match, persist };
            return self.call("ApplyConfig", &req).await;
        }
        let body = serde_json::to_string(&AgentPutRequest { routes, if_match })
            .map_err(|e| GateError::InvalidArgument(e.to_string()))?;
        let put: AgentPut = Self::decode(self.send(reqwest::Method::PUT, "/v1/routes", Some(body)).await?)?;
        if put.gate_api {
            let deadline = tokio::time::Instant::now() + RELOAD_WAIT;
            loop {
                let c = self.agent_config().await?;
                let running = c.effective.as_deref().and_then(|p| parse_gate_config(p, None).ok()).map(|c| c.routes);
                if running.is_some_and(|r| routes_equivalent(&r, routes)) {
                    break;
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(GateError::NotLoaded(RELOAD_WAIT.as_secs()));
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        Ok(ApplyResult { warnings: vec![], version: put.version })
    }
}

/// Trust on first use, confirmed by an admin: returns the certificate the
/// server at `url` presents, as PEM. Only a TLS handshake takes place (no
/// HTTP request, no client certificate, no token); the admin compares the
/// fingerprint with the one the gateway's setup script printed before
/// saving it.
pub async fn fetch_certificate(url: &str) -> Result<String, String> {
    let u = url::Url::parse(url).map_err(|e| e.to_string())?;
    if u.scheme() != "https" {
        return Err("only an https:// URL has a certificate to fetch".into());
    }
    let host = u.host_str().ok_or("the URL has no host")?.trim_start_matches('[').trim_end_matches(']').to_string();
    let port = u.port_or_known_default().unwrap_or(443);
    tls::peer_certificate(&host, port, Duration::from_secs(10)).await.map(|der| tls::der_to_pem(&der))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A one-response-per-connection HTTP server that records request heads.
    async fn fake(status: u16, body: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}", l.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(vec![]));
        let seen2 = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let mut n = 0;
                loop {
                    n += s.read(&mut buf[n..]).await.unwrap();
                    let txt = String::from_utf8_lossy(&buf[..n]).to_string();
                    if let Some(i) = txt.find("\r\n\r\n") {
                        let len = txt.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if n >= i + 4 + len {
                            seen2.lock().unwrap().push(txt[..i].to_string());
                            break;
                        }
                    }
                }
                let resp = format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                s.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        (addr, seen)
    }

    /// An address nothing listens on.
    async fn closed() -> String {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        a
    }

    const STATUS: &str = r#"{"version":"v0.83.4","mode":"lite"}"#;

    /// A server that answers by request line (`GET /v1/status`); each entry
    /// holds answers given in turn, the last one repeating.
    async fn fake_paths(answers: Vec<(&'static str, Vec<(u16, String)>)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}", l.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(vec![]));
        let seen2 = seen.clone();
        let answers = Arc::new(Mutex::new(answers));
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let (seen, answers) = (seen2.clone(), answers.clone());
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let mut n = 0;
                    loop {
                        let mut head = String::new();
                        loop {
                            let r = s.read(&mut buf[n..]).await.unwrap_or(0);
                            if r == 0 {
                                return;
                            }
                            n += r;
                            let txt = String::from_utf8_lossy(&buf[..n]).to_string();
                            if let Some(i) = txt.find("\r\n\r\n") {
                                let len = txt.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                                if n >= i + 4 + len {
                                    head = txt[..i].to_string();
                                    buf.copy_within(i + 4 + len..n, 0);
                                    n -= i + 4 + len;
                                    break;
                                }
                            }
                        }
                        let line = head.lines().next().unwrap_or_default().rsplit_once(' ').map(|x| x.0).unwrap_or_default().to_string();
                        seen.lock().unwrap().push(head.clone());
                        let (status, body) = {
                            let mut a = answers.lock().unwrap();
                            match a.iter_mut().find(|(k, _)| *k == line) {
                                Some((_, list)) if list.len() > 1 => list.remove(0),
                                Some((_, list)) => list[0].clone(),
                                None => (404, "404 page not found".to_string()),
                            }
                        };
                        let resp = format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len());
                        if s.write_all(resp.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (addr, seen)
    }

    fn config_yaml(host: &str) -> String {
        format!("config:\n  lite:\n    enabled: true\n    routes:\n      - host: {host}\n        backend: 10.0.0.1:25565\n")
    }

    fn agent_config(file_host: &str, running_host: Option<&str>) -> String {
        serde_json::json!({
            "payload": config_yaml(file_host), "version": format!("sha-{file_host}"),
            "effective": running_host.map(config_yaml), "gate_error": null
        })
        .to_string()
    }

    const AGENT_STATUS: &str = r#"{"agent":"gate-agent","version":"1","gate":{"version":"v0.83.4","mode":"PROXY_MODE_LITE","lite":{"connections":3}},"gate_error":null}"#;

    #[tokio::test]
    async fn a_gateway_without_the_agent_is_reached_through_gates_api() {
        let (u, seen) = fake_paths(vec![
            ("POST /minekube.gate.v1.GateService/GetStatus", vec![(200, STATUS.into())]),
            ("POST /minekube.gate.v1.GateService/GetConfig", vec![(200, r#"{"payload":"config: {}","version":"v1"}"#.into())]),
        ])
        .await;
        let c = GateClient::new(&u, Some("tok".into())).unwrap();
        let st = c.get_status().await.unwrap();
        assert_eq!((st.version.as_str(), st.api), ("v0.83.4", Some(ApiKind::GateApi)));
        assert_eq!(c.get_config().await.unwrap().version, "v1");
        let lines: Vec<String> = seen.lock().unwrap().iter().map(|h| h.lines().next().unwrap().to_string()).collect();
        // asked once, then remembered
        assert_eq!(lines.iter().filter(|l| l.starts_with("GET /v1/status")).count(), 1, "{lines:?}");
    }

    #[tokio::test]
    async fn the_agent_is_detected_and_its_apply_waits_for_gate() {
        let (u, seen) = fake_paths(vec![
            ("GET /v1/status", vec![(200, AGENT_STATUS.into())]),
            (
                "GET /v1/config",
                vec![
                    (200, agent_config("old.example.com", Some("old.example.com"))),
                    // after the write: Gate has not reloaded yet, then has
                    (200, agent_config("new.example.com", Some("old.example.com"))),
                    (200, agent_config("new.example.com", Some("new.example.com"))),
                ],
            ),
            ("PUT /v1/routes", vec![(200, r#"{"version":"sha-new","changed":true,"gate_api":true}"#.into())]),
        ])
        .await;
        let c = GateClient::new(&u, Some("tok".into())).unwrap();
        let st = c.get_status().await.unwrap();
        assert_eq!((st.version.as_str(), st.api), ("v0.83.4", Some(ApiKind::Agent)));
        let snap = c.get_config().await.unwrap();
        assert_eq!(snap.version, "sha-old.example.com");
        assert!(snap.warnings.is_empty());
        let res = c.apply_routes(&[LiteRoute::new("new.example.com", "10.0.0.1:25565")], &snap.version, true).await.unwrap();
        assert_eq!(res.version, "sha-new");
        let heads = seen.lock().unwrap().clone();
        let put = heads.iter().find(|h| h.starts_with("PUT /v1/routes")).unwrap();
        assert!(put.to_ascii_lowercase().contains("authorization: bearer tok"));
        assert_eq!(heads.iter().filter(|h| h.starts_with("GET /v1/config")).count(), 3);
    }

    #[tokio::test]
    async fn the_agent_reports_what_gate_refused() {
        let (u, _) = fake_paths(vec![
            ("GET /v1/status", vec![(200, AGENT_STATUS.into())]),
            ("GET /v1/config", vec![(200, agent_config("new.example.com", Some("old.example.com")))]),
            ("PUT /v1/routes", vec![(409, r#"{"code":"aborted","message":"version does not match"}"#.into())]),
        ])
        .await;
        let c = GateClient::new(&u, None).unwrap();
        let snap = c.get_config().await.unwrap();
        // the panel plans against what Gate runs, and says the file differs
        assert!(snap.payload.contains("old.example.com"));
        assert!(snap.warnings[0].contains("config reload rejected"), "{:?}", snap.warnings);
        let r = c.apply_routes(&[LiteRoute::new("x.example.com", "10.0.0.1:1")], "stale", true).await;
        assert!(matches!(r, Err(GateError::StaleVersion)), "{r:?}");
    }

    #[tokio::test]
    async fn gate_down_behind_the_agent_is_an_error() {
        let (u, _) = fake_paths(vec![(
            "GET /v1/status",
            vec![(200, r#"{"agent":"gate-agent","gate":null,"gate_error":"Gate's API is not answering"}"#.into())],
        )])
        .await;
        let e = GateClient::new(&u, None).unwrap().get_status().await.unwrap_err();
        assert!(e.to_string().contains("not answering"), "{e}");
    }

    #[test]
    fn api_url_rules() {
        for ok in [
            "https://gw.example.com:8443",
            "http://100.92.199.53:8444",
            "http://[fd7a:115c:a1e0::1]:8444",
            "http://10.50.0.11:8443",
            "http://127.0.0.1:18081",
            "http://gw-tyo.tail1234.ts.net:8444",
            "http://gate:8080",
        ] {
            assert_eq!(check_api_url(ok), Ok(()), "{ok}");
        }
        for bad in [
            "http://139.162.74.11:8443",
            "http://100.128.0.1:8444",
            "http://gw.example.com:8444",
            "https://user:pw@gw.example.com",
            "https://gw.example.com/?x=1",
            "ftp://gw",
            "gw:8443",
        ] {
            assert!(check_api_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_redirect_names_where_it_points() {
        assert!(matches!(redirect_error(302, None), GateError::Redirected { status: 302, .. }));
        // Caddy's port-80 redirect for an https site, e.g. http://gate.example.com
        let e = redirect_error(308, Some("https://gate.example.com:8446/minekube.gate.v1.GateService/GetStatus?a=b".into()));
        assert!(matches!(&e, GateError::Redirected { status: 308, location } if location == "https://gate.example.com:8446/minekube.gate.v1.GateService/GetStatus"), "{e}");
        assert!(e.to_string().contains("redirects (HTTP 308) to https://gate.example.com:8446/"), "{e}");
    }

    #[tokio::test]
    async fn errors_are_classified() {
        let (u, _) = fake(401, "unauthorized").await;
        assert!(matches!(GateClient::new(&u, None).unwrap().get_status().await, Err(GateError::Unauthorized(401))));
        let (u, _) = fake(502, "").await;
        assert!(matches!(GateClient::new(&u, None).unwrap().get_status().await, Err(GateError::GateDown(502))));
        let c = GateClient::new(&closed().await, None).unwrap();
        assert!(matches!(c.get_status().await, Err(GateError::Transport(_))));
    }

    #[tokio::test]
    async fn sends_the_bearer_token() {
        let (u, seen) = fake(200, STATUS).await;
        GateClient::new(&u, Some("tok".into())).unwrap().get_status().await.unwrap();
        assert!(seen.lock().unwrap()[0].to_ascii_lowercase().contains("authorization: bearer tok"));
    }
}
