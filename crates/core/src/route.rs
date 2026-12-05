//! Gate Lite route representation, matching the YAML/JSON shape of
//! `config.lite.routes[]` in Gate (`pkg/edition/java/lite/config/config.go`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A single Gate Lite route.
///
/// Unknown fields are preserved in `extra` so that importing and re-applying a
/// route written by a human never silently drops options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteRoute {
    #[serde(with = "one_or_many")]
    pub host: Vec<String>,
    #[serde(with = "one_or_many")]
    pub backend: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<String>,
    #[serde(
        default,
        rename = "cachePingTTL",
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_ping_ttl: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Fallback>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub proxy_protocol: bool,
    #[serde(default, rename = "tcpShieldRealIP", skip_serializing_if = "is_false")]
    pub tcp_shield_real_ip: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub modify_virtual_host: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fallback {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<FallbackVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub players: Option<FallbackPlayers>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favicon: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FallbackVersion {
    pub name: String,
    pub protocol: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FallbackPlayers {
    pub online: i32,
    pub max: i32,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl LiteRoute {
    pub fn new(host: impl Into<String>, backend: impl Into<String>) -> Self {
        Self {
            host: vec![host.into()],
            backend: vec![backend.into()],
            strategy: None,
            cache_ping_ttl: None,
            fallback: None,
            proxy_protocol: false,
            tcp_shield_real_ip: false,
            modify_virtual_host: false,
            extra: BTreeMap::new(),
        }
    }

    /// Returns a copy normalised for equality comparison with what Gate
    /// echoes back from `GetConfig` (lowercased hosts, canonical durations,
    /// default strategy spelled out).
    pub fn normalized(&self) -> Self {
        let mut r = self.clone();
        r.host = r.host.iter().map(|h| h.trim().to_ascii_lowercase()).collect();
        r.cache_ping_ttl = r
            .cache_ping_ttl
            .as_deref()
            .and_then(parse_go_duration_ms)
            .map(|ms| format!("{ms}ms"));
        if r.strategy.as_deref() == Some("") {
            r.strategy = None;
        }
        if let Some(fb) = &r.fallback {
            if *fb == Fallback::default() {
                r.fallback = None;
            }
        }
        r
    }

    /// The route that only keeps a gateway's list non-empty (see
    /// [`crate::render::placeholder_route`]); it routes no player.
    pub fn is_placeholder(&self) -> bool {
        self.host.len() == 1 && self.host[0].eq_ignore_ascii_case(crate::render::PLACEHOLDER_HOST)
    }

    pub fn is_catch_all(&self) -> bool {
        self.host.len() == 1 && self.host[0] == "*"
    }

    pub fn has_glob(&self) -> bool {
        self.host.iter().any(|h| h.contains(['*', '?']))
    }
}

/// Compares two route lists the way Gate would treat them.
pub fn routes_equivalent(a: &[LiteRoute], b: &[LiteRoute]) -> bool {
    a.len() == b.len()
        && a
            .iter()
            .zip(b)
            .all(|(x, y)| x.normalized() == y.normalized())
}

/// Parses a Go `time.Duration` string such as `5s`, `1m0s`, `250ms`, `1h2m3.5s`.
pub fn parse_go_duration_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if s == "0" {
        return Some(0);
    }
    let (neg, mut rest) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let mut total = 0f64;
    while !rest.is_empty() {
        let num_end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        if num_end == 0 {
            return None;
        }
        let value: f64 = rest[..num_end].parse().ok()?;
        rest = &rest[num_end..];
        let unit_end = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        let factor = match &rest[..unit_end] {
            "ns" => 1e-6,
            "us" | "µs" => 1e-3,
            "ms" => 1.0,
            "s" => 1e3,
            "m" => 60e3,
            "h" => 3600e3,
            _ => return None,
        };
        total += value * factor;
        rest = &rest[unit_end..];
    }
    let ms = total.round() as i64;
    Some(if neg { -ms } else { ms })
}

mod one_or_many {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }

    pub fn serialize<S: Serializer>(v: &[String], s: S) -> Result<S::Ok, S::Error> {
        if v.len() == 1 {
            v[0].serialize(s)
        } else {
            v.serialize(s)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
        Ok(match OneOrMany::deserialize(d)? {
            OneOrMany::One(s) => vec![s],
            OneOrMany::Many(v) => v,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_go_duration_ms("5s"), Some(5000));
        assert_eq!(parse_go_duration_ms("1m0s"), Some(60000));
        assert_eq!(parse_go_duration_ms("1h2m3.5s"), Some(3_723_500));
        assert_eq!(parse_go_duration_ms("250ms"), Some(250));
        assert_eq!(parse_go_duration_ms("-1s"), Some(-1000));
        assert_eq!(parse_go_duration_ms("abc"), None);
    }

    #[test]
    fn one_or_many_roundtrip() {
        let r: LiteRoute =
            serde_yaml::from_str("host: a.example.com\nbackend: [1.2.3.4:1, 1.2.3.5:1]\n").unwrap();
        assert_eq!(r.host, vec!["a.example.com"]);
        assert_eq!(r.backend.len(), 2);
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["host"], "a.example.com");
        assert!(json["backend"].is_array());
    }

    #[test]
    fn unknown_fields_preserved() {
        let r: LiteRoute =
            serde_yaml::from_str("host: a\nbackend: b\nrealIP: true\n").unwrap();
        assert_eq!(r.extra.get("realIP"), Some(&serde_json::Value::Bool(true)));
        let back = serde_json::to_value(&r).unwrap();
        assert_eq!(back["realIP"], true);
    }

    #[test]
    fn equivalence_ignores_duration_spelling() {
        let mut a = LiteRoute::new("A.example.com", "x:1");
        a.cache_ping_ttl = Some("60s".into());
        let mut b = LiteRoute::new("a.example.com", "x:1");
        b.cache_ping_ttl = Some("1m0s".into());
        assert!(routes_equivalent(&[a], &[b]));
    }
}
