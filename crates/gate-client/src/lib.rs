//! Talks to Gate's API using the Connect protocol's JSON encoding
//! (`POST /minekube.gate.v1.GateService/<Rpc>`, `application/json`).
//! No protobuf toolchain is needed.
//!
//! A gateway can have two API endpoints (STUDY D15): the primary, normally
//! on the tailnet, and an optional HTTPS fallback (a public API front, or a
//! Cloudflare Tunnel behind Access). The fallback is used only when the
//! primary cannot be reached at all; an answer from the primary, even an
//! error, is final, so a misconfigured primary is never masked.
//!
//! An endpoint on a private LAN can use self-signed TLS instead (D17, see
//! [`tls`]): it trusts only the gateway's own certificate(s) and presents
//! the panel's client certificate.

pub mod tls;

use gate_routing_core::route::LiteRoute;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

const SERVICE: &str = "minekube.gate.v1.GateService";

#[derive(Debug, Error)]
pub enum GateError {
    #[error("transport: {}", explain(.0))]
    Transport(#[from] reqwest::Error),
    /// Neither endpoint could be reached.
    #[error("primary API unreachable ({primary}); fallback unreachable too ({fallback})")]
    BothUnreachable { primary: String, fallback: String },
    /// The API front (e.g. Caddy) refuses a wrong token and a disallowed
    /// source address alike.
    #[error("unauthorized (HTTP {0}); check the gateway API token, that the API front allows the panel's IP, and any Cloudflare Access service token")]
    Unauthorized(u16),
    /// A reverse proxy in front of the API answered, but Gate behind it did not.
    /// The API URL answered with a redirect that is not Cloudflare Access's
    /// login page, e.g. Caddy sending `http://` on port 80 to HTTPS (308).
    /// The client never follows it (the token would go along).
    #[error("the API URL redirects (HTTP {status}) to {location}; set the API URL to the address that actually serves the API (often https:// and the channel's port, e.g. :8443)")]
    Redirected { status: u16, location: String },
    #[error("the API front answered HTTP {0} but Gate behind it is not responding; is Gate running on the gateway host?")]
    GateDown(u16),
    /// Cloudflare answered for a tunnel with no connected cloudflared (530 / error 1033).
    #[error("Cloudflare cannot reach the gateway's tunnel ({0}); is cloudflared running on the gateway host?")]
    TunnelDown(String),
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

/// Cloudflare Access sends a request without a valid service token to its
/// login page (`<team>.cloudflareaccess.com`): that is an auth failure. Any
/// other redirect means the API URL points at the wrong address.
fn redirect_error(status: u16, location: Option<String>) -> GateError {
    let Some(location) = location else { return GateError::Unauthorized(status) };
    let host = reqwest::Url::parse(&location).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
    if host == "cloudflareaccess.com" || host.ends_with(".cloudflareaccess.com") || location.contains("/cdn-cgi/access/") {
        return GateError::Unauthorized(status);
    }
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

/// One way to reach a gateway's API.
#[derive(Debug, Clone)]
pub struct Endpoint {
    base: String,
    headers: Vec<(String, String)>,
    /// Its own HTTP client when it uses LAN TLS (pinned certificates and a
    /// client certificate); otherwise the shared one.
    http: Option<reqwest::Client>,
}

impl Endpoint {
    pub fn new(base_url: &str) -> Self {
        Self { base: base_url.trim_end_matches('/').to_string(), headers: vec![], http: None }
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

    /// Adds a Cloudflare Access service token (for an API published through
    /// a Cloudflare Tunnel). Sent only to this endpoint.
    pub fn cloudflare_access(mut self, client_id: &str, client_secret: &str) -> Self {
        self.headers.push(("CF-Access-Client-Id".into(), client_id.into()));
        self.headers.push(("CF-Access-Client-Secret".into(), client_secret.into()));
        self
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

/// Which endpoint answered last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Primary,
    Fallback,
}

const NONE: u8 = 0;
const PRIMARY: u8 = 1;
const FALLBACK: u8 = 2;

#[derive(Debug, Clone)]
pub struct GateClient {
    primary: Endpoint,
    fallback: Option<Endpoint>,
    token: Option<String>,
    http: reqwest::Client,
    /// Shared by clones. Once the primary has been unreachable, this client
    /// goes straight to the fallback; build a new client (one per pass) to
    /// try the primary again.
    state: Arc<State>,
}

#[derive(Debug, Default)]
struct State {
    last: AtomicU8,
    primary_down: std::sync::Mutex<Option<String>>,
}

impl GateClient {
    /// Fails only if the HTTP client cannot be built (e.g. no TLS roots).
    pub fn new(base_url: &str, token: Option<String>) -> Result<Self, GateError> {
        Self::with_endpoints(Endpoint::new(base_url), None, token)
    }

    /// A client with an optional fallback. The bearer token goes to both.
    pub fn with_endpoints(primary: Endpoint, fallback: Option<Endpoint>, token: Option<String>) -> Result<Self, GateError> {
        let http = builder().build()?;
        Ok(Self { primary, fallback, token, http, state: Arc::default() })
    }

    /// The endpoint that answered the last call, if any did.
    pub fn channel(&self) -> Option<Channel> {
        match self.state.last.load(Ordering::Relaxed) {
            PRIMARY => Some(Channel::Primary),
            FALLBACK => Some(Channel::Fallback),
            _ => None,
        }
    }

    /// Why the primary was skipped, when the fallback carried the calls.
    pub fn primary_error(&self) -> Option<String> {
        self.state.primary_down.lock().ok().and_then(|g| g.clone())
    }

    /// An error from a call, with the primary's failure in front when the
    /// fallback produced it (for display; match on the `GateError` itself).
    pub fn describe(&self, e: &GateError) -> String {
        match (e, self.primary_error()) {
            (GateError::BothUnreachable { .. }, _) | (_, None) => e.to_string(),
            (_, Some(p)) => format!("primary API unreachable ({p}); fallback: {e}"),
        }
    }

    async fn call<Req: Serialize, Resp: DeserializeOwned>(&self, rpc: &str, req: &Req) -> Result<Resp, GateError> {
        let skip_primary = self.fallback.is_some() && self.primary_error().is_some();
        if !skip_primary {
            match self.call_at(&self.primary, rpc, req).await {
                Err(GateError::Transport(e)) if self.fallback.is_some() => {
                    if let Ok(mut g) = self.state.primary_down.lock() {
                        *g = Some(explain(&e));
                    }
                }
                r => {
                    self.state.last.store(if r.is_ok() { PRIMARY } else { NONE }, Ordering::Relaxed);
                    return r;
                }
            }
        }
        // Replaying ApplyConfig here is safe even if the primary did apply it
        // before failing: the version check turns the replay into StaleVersion,
        // and the caller re-reads and re-applies the same routes.
        let fallback = self.fallback.as_ref().expect("checked above");
        let r = self.call_at(fallback, rpc, req).await;
        self.state.last.store(if r.is_ok() { FALLBACK } else { NONE }, Ordering::Relaxed);
        match r {
            Err(GateError::Transport(e)) => Err(GateError::BothUnreachable {
                primary: self.primary_error().unwrap_or_default(),
                fallback: explain(&e),
            }),
            r => r,
        }
    }

    async fn call_at<Req: Serialize, Resp: DeserializeOwned>(&self, ep: &Endpoint, rpc: &str, req: &Req) -> Result<Resp, GateError> {
        let mut rb = ep
            .http
            .as_ref()
            .unwrap_or(&self.http)
            .post(format!("{}/{SERVICE}/{rpc}", ep.base))
            .header("Content-Type", "application/json")
            .header("Connect-Protocol-Version", "1")
            .json(req);
        for (k, v) in &ep.headers {
            rb = rb.header(k, v);
        }
        if let Some(t) = &self.token {
            rb = rb.bearer_auth(t);
        }
        let resp = rb.send().await?;
        let status = resp.status().as_u16();
        let location = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_owned);
        let body = resp.text().await?;
        if (200..300).contains(&status) {
            return serde_json::from_str(&body).map_err(|_| GateError::Unexpected { status, body });
        }
        if (300..400).contains(&status) {
            return Err(redirect_error(status, location));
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
            Err(_) if status == 530 => Err(GateError::TunnelDown(body.trim().chars().take(80).collect())),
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
    use std::sync::Mutex;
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

    #[tokio::test]
    async fn primary_answers_fallback_unused() {
        let (p, pseen) = fake(200, STATUS).await;
        let (f, fseen) = fake(200, STATUS).await;
        let c = GateClient::with_endpoints(Endpoint::new(&p), Some(Endpoint::new(&f).cloudflare_access("id", "sec")), Some("tok".into())).unwrap();
        c.get_status().await.unwrap();
        assert_eq!(c.channel(), Some(Channel::Primary));
        assert_eq!(pseen.lock().unwrap().len(), 1);
        assert!(fseen.lock().unwrap().is_empty());
        let head = pseen.lock().unwrap()[0].to_ascii_lowercase();
        assert!(head.contains("authorization: bearer tok"));
        assert!(!head.contains("cf-access"), "Access headers go only to the fallback");
    }

    #[tokio::test]
    async fn unreachable_primary_falls_back_and_stays_there() {
        let p = closed().await;
        let (f, fseen) = fake(200, STATUS).await;
        let c = GateClient::with_endpoints(Endpoint::new(&p), Some(Endpoint::new(&f).cloudflare_access("id", "sec")), Some("tok".into())).unwrap();
        c.get_status().await.unwrap();
        assert_eq!(c.channel(), Some(Channel::Fallback));
        assert!(c.primary_error().unwrap().contains("onnect"), "{:?}", c.primary_error());
        c.clone().get_status().await.unwrap();
        let seen = fseen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let head = seen[0].to_ascii_lowercase();
        assert!(head.contains("cf-access-client-id: id") && head.contains("cf-access-client-secret: sec"));
        assert!(head.contains("authorization: bearer tok"));
    }

    #[tokio::test]
    async fn an_answer_from_the_primary_is_final() {
        let (p, _) = fake(401, "unauthorized").await;
        let (f, fseen) = fake(200, STATUS).await;
        let c = GateClient::with_endpoints(Endpoint::new(&p), Some(Endpoint::new(&f)), None).unwrap();
        assert!(matches!(c.get_status().await, Err(GateError::Unauthorized(401))));
        let (p, _) = fake(502, "").await;
        let c = GateClient::with_endpoints(Endpoint::new(&p), Some(Endpoint::new(&f)), None).unwrap();
        assert!(matches!(c.get_status().await, Err(GateError::GateDown(502))));
        assert!(fseen.lock().unwrap().is_empty());
        assert_eq!(c.channel(), None);
    }

    #[test]
    fn only_an_access_login_redirect_is_unauthorized() {
        let access = "https://team.cloudflareaccess.com/cdn-cgi/access/login/gate-api.example.com?kid=x&redirect_url=%2F";
        assert!(matches!(redirect_error(302, Some(access.into())), GateError::Unauthorized(302)));
        assert!(matches!(redirect_error(302, Some("https://gate-api.example.com/cdn-cgi/access/login".into())), GateError::Unauthorized(302)));
        assert!(matches!(redirect_error(302, None), GateError::Unauthorized(302)));
        // Caddy's port-80 redirect for an https site, e.g. http://gate.example.com
        let e = redirect_error(308, Some("https://gate.example.com:8443/minekube.gate.v1.GateService/GetStatus?a=b".into()));
        assert!(matches!(&e, GateError::Redirected { status: 308, location } if location == "https://gate.example.com:8443/minekube.gate.v1.GateService/GetStatus"), "{e}");
        assert!(e.to_string().contains("redirects (HTTP 308) to https://gate.example.com:8443/"), "{e}");
    }

    #[tokio::test]
    async fn access_redirect_is_unauthorized_and_both_down_names_both() {
        let (f, _) = fake(530, "error code: 1033").await;
        let c = GateClient::with_endpoints(Endpoint::new(&closed().await), Some(Endpoint::new(&f)), None).unwrap();
        let e = c.get_status().await.unwrap_err();
        assert!(matches!(e, GateError::TunnelDown(_)));
        assert!(c.describe(&e).starts_with("primary API unreachable"), "{}", c.describe(&e));
        let (f, _) = fake(302, "").await;
        let c = GateClient::with_endpoints(Endpoint::new(&closed().await), Some(Endpoint::new(&f)), None).unwrap();
        assert!(matches!(c.get_status().await, Err(GateError::Unauthorized(302))));
        let c = GateClient::with_endpoints(Endpoint::new(&closed().await), Some(Endpoint::new(&closed().await)), None).unwrap();
        let e = c.get_status().await.unwrap_err();
        assert!(matches!(e, GateError::BothUnreachable { .. }), "{e}");
        let c = GateClient::new(&closed().await, None).unwrap();
        assert!(matches!(c.get_status().await, Err(GateError::Transport(_))));
    }
}
