//! Talks to Gate's API using the Connect protocol's JSON encoding
//! (`POST /minekube.gate.v1.GateService/<Rpc>`, `application/json`).
//! No protobuf toolchain is needed.
//!
//! A gateway's API is reached over a tailnet (Tailscale or Headscale), or on
//! a private LAN with self-signed TLS (D17, see [`tls`]): the panel trusts
//! only the gateway's own certificate(s) and presents its client certificate.

pub mod tls;

use gate_routing_core::route::LiteRoute;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;

const SERVICE: &str = "minekube.gate.v1.GateService";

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
}

impl GateClient {
    /// Fails only if the HTTP client cannot be built (e.g. no TLS roots).
    pub fn new(base_url: &str, token: Option<String>) -> Result<Self, GateError> {
        Self::with_endpoint(Endpoint::new(base_url), token)
    }

    pub fn with_endpoint(endpoint: Endpoint, token: Option<String>) -> Result<Self, GateError> {
        let http = builder().build()?;
        Ok(Self { endpoint, token, http })
    }

    async fn call<Req: Serialize, Resp: DeserializeOwned>(&self, rpc: &str, req: &Req) -> Result<Resp, GateError> {
        let ep = &self.endpoint;
        let mut rb = ep
            .http
            .as_ref()
            .unwrap_or(&self.http)
            .post(format!("{}/{SERVICE}/{rpc}", ep.base))
            .header("Content-Type", "application/json")
            .header("Connect-Protocol-Version", "1")
            .json(req);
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
        if (status == 401 || status == 403) && serde_json::from_str::<ConnectError>(&body).is_err() {
            return Err(GateError::Unauthorized(status));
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
