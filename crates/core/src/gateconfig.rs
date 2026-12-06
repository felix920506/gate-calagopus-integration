//! Parsing of the YAML payload returned by Gate's `GetConfig` RPC (or a
//! `config.yml` pasted by an operator).

use crate::model::{Detected, InboundMode};
use crate::route::LiteRoute;
use ipnet::IpNet;
use serde_yaml::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ParseError {
    #[error("invalid YAML: {0}")]
    Yaml(#[from] serde_yaml::Error),
    #[error("route #{index} is invalid: {source}")]
    Route { index: usize, source: serde_yaml::Error },
    #[error("invalid trusted proxy `{0}`")]
    TrustedProxy(String),
}

#[derive(Debug, Clone)]
pub struct ParsedGateConfig {
    pub detected: Detected,
    pub routes: Vec<LiteRoute>,
}

/// Gate's defaults when `proxyProtocolTrustedProxies` is empty
/// (`DefaultProxyProtocolTrustedProxies`, pkg/edition/java/config/config.go).
pub fn default_trusted_proxies() -> Vec<IpNet> {
    [
        "127.0.0.0/8",
        "::1/128",
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "169.254.0.0/16",
        "fc00::/7",
        "fe80::/10",
    ]
    .iter()
    .map(|s| s.parse().unwrap())
    .collect()
}

fn get<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(v, |cur, k| cur.get(*k))
}

pub fn parse_gate_config(payload: &str, gate_version: Option<String>) -> Result<ParsedGateConfig, ParseError> {
    let root: Value = serde_yaml::from_str(payload)?;
    let lite_enabled = get(&root, &["config", "lite", "enabled"]).and_then(Value::as_bool).unwrap_or(false);
    let proxy_protocol = get(&root, &["config", "proxyProtocol"]).and_then(Value::as_bool).unwrap_or(false);

    let mut trusted = Vec::new();
    if let Some(Value::Sequence(items)) = get(&root, &["config", "proxyProtocolTrustedProxies"]) {
        for it in items {
            let s = it.as_str().unwrap_or_default().trim();
            let net = s
                .parse::<IpNet>()
                .or_else(|_| s.parse::<std::net::IpAddr>().map(IpNet::from))
                .map_err(|_| ParseError::TrustedProxy(s.to_string()))?;
            trusted.push(net);
        }
    }
    if trusted.is_empty() {
        trusted = default_trusted_proxies();
    }

    let mut routes = Vec::new();
    if let Some(Value::Sequence(items)) = get(&root, &["config", "lite", "routes"]) {
        for (index, it) in items.iter().enumerate() {
            let r: LiteRoute =
                serde_yaml::from_value(it.clone()).map_err(|source| ParseError::Route { index, source })?;
            routes.push(r);
        }
    }

    Ok(ParsedGateConfig {
        detected: Detected {
            gate_version,
            api: None,
            lite_enabled,
            inbound_mode: if proxy_protocol { InboundMode::Proxy } else { InboundMode::Direct },
            trusted_proxies: trusted,
        },
        routes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gate_payload() {
        let y = r#"
config:
    bind: 0.0.0.0:25565
    proxyProtocol: true
    proxyProtocolTrustedProxies:
        - 10.20.0.11/32
        - 10.20.0.12
    lite:
        enabled: true
        routes:
            - host: a.example.com
              backend:
                - 10.1.1.1:25565
                - 10.1.1.2:25565
              cachePingTTL: 5s
              proxyProtocol: true
              strategy: sequential
            - host: '*'
              backend: 127.0.0.1:1
              fallback:
                motd: unknown
api:
    enabled: true
"#;
        let p = parse_gate_config(y, None).unwrap();
        assert!(p.detected.lite_enabled);
        assert_eq!(p.detected.inbound_mode, InboundMode::Proxy);
        assert_eq!(p.detected.trusted_proxies.len(), 2);
        assert_eq!(p.routes.len(), 2);
        assert_eq!(p.routes[0].backend.len(), 2);
        assert!(p.routes[1].is_catch_all());
    }

    #[test]
    fn empty_trusted_means_defaults() {
        let p = parse_gate_config("config:\n  lite:\n    enabled: true\n", None).unwrap();
        assert_eq!(p.detected.inbound_mode, InboundMode::Direct);
        assert!(p.detected.trusted_proxies.iter().any(|n| n.to_string() == "10.0.0.0/8"));
    }
}
