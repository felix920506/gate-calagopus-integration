//! Hostname validation, glob matching (Gate-compatible) and zone resolution.

use crate::model::Zone;
use regex::Regex;
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum HostnameError {
    #[error("hostname is empty")]
    Empty,
    #[error("hostname is longer than 253 characters")]
    TooLong,
    #[error("hostname must not contain wildcards, ports or spaces")]
    IllegalCharacters,
    #[error("label `{0}` is not a valid DNS label")]
    BadLabel(String),
    #[error("hostname needs at least two labels")]
    NotQualified,
    #[error("`{0}` is reserved")]
    Reserved(String),
}

/// Lowercases, strips a trailing dot and validates an exact (non-glob) hostname.
/// IDNs must already be in punycode (`xn--`) form.
pub fn normalize_hostname(input: &str, reserved: &[String]) -> Result<String, HostnameError> {
    let h = input.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() {
        return Err(HostnameError::Empty);
    }
    if h.len() > 253 {
        return Err(HostnameError::TooLong);
    }
    if h.contains(|c: char| matches!(c, '*' | '?' | '$' | ':' | '/' | ' ' | '\0')) {
        return Err(HostnameError::IllegalCharacters);
    }
    let labels: Vec<&str> = h.split('.').collect();
    if labels.len() < 2 {
        return Err(HostnameError::NotQualified);
    }
    for l in &labels {
        let ok = !l.is_empty()
            && l.len() <= 63
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !l.starts_with('-')
            && !l.ends_with('-');
        if !ok {
            return Err(HostnameError::BadLabel(l.to_string()));
        }
    }
    if labels.last().is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit())) {
        return Err(HostnameError::NotQualified); // an IP address, or no real TLD
    }
    for r in reserved {
        let r = r.trim_end_matches('.').to_ascii_lowercase();
        if h == r || h.ends_with(&format!(".{r}")) {
            return Err(HostnameError::Reserved(r));
        }
    }
    Ok(h)
}

/// Builds a hostname under a zone from a single label (e.g. a short id).
pub fn hostname_in_zone(label: &str, zone: &str) -> String {
    format!("{}.{}", label.to_ascii_lowercase(), zone.trim_end_matches('.').to_ascii_lowercase())
}

/// Longest configured zone that contains `hostname` (the zone apex itself
/// counts), or `None` for externally managed DNS.
pub fn resolve_zone<'a>(hostname: &str, zones: &'a [Zone]) -> Option<&'a Zone> {
    zones
        .iter()
        .filter(|z| {
            let zn = z.name.trim_end_matches('.').to_ascii_lowercase();
            hostname == zn || hostname.ends_with(&format!(".{zn}"))
        })
        .max_by_key(|z| z.name.len())
}

/// Gate Lite host pattern matching: case-insensitive, `*` and `?` globs,
/// anchored (see `pkg/edition/java/lite/match.go`).
pub fn glob_match(pattern: &str, host: &str) -> bool {
    let mut re = String::from("^");
    for c in pattern.to_ascii_lowercase().chars() {
        match c {
            '*' => re.push_str("(.*)"),
            '?' => re.push_str("(.)"),
            c => re.push_str(&regex::escape(&c.to_string())),
        }
    }
    re.push('$');
    Regex::new(&re)
        .map(|r| r.is_match(&host.to_ascii_lowercase()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation() {
        let reserved = vec!["edge.play.example.com".to_string()];
        assert_eq!(normalize_hostname("Survival.Play.Example.com.", &reserved).unwrap(), "survival.play.example.com");
        assert_eq!(normalize_hostname("*.example.com", &reserved), Err(HostnameError::IllegalCharacters));
        assert_eq!(normalize_hostname("a.example.com:25565", &reserved), Err(HostnameError::IllegalCharacters));
        assert_eq!(normalize_hostname("localhost", &reserved), Err(HostnameError::NotQualified));
        assert_eq!(normalize_hostname("10.0.0.1", &reserved), Err(HostnameError::NotQualified));
        assert!(matches!(normalize_hostname("-a.example.com", &reserved), Err(HostnameError::BadLabel(_))));
        assert!(matches!(normalize_hostname("edge.play.example.com", &reserved), Err(HostnameError::Reserved(_))));
        assert!(matches!(normalize_hostname("x.edge.play.example.com", &reserved), Err(HostnameError::Reserved(_))));
    }

    #[test]
    fn zones() {
        let zones = vec![
            Zone { name: "example.com".into(), cf_zone_id: "z1".into(), default_target: "t".into() },
            Zone { name: "play.example.com".into(), cf_zone_id: "z1".into(), default_target: "t".into() },
        ];
        assert_eq!(resolve_zone("a.play.example.com", &zones).unwrap().name, "play.example.com");
        assert_eq!(resolve_zone("a.example.com", &zones).unwrap().name, "example.com");
        assert!(resolve_zone("a.other.net", &zones).is_none());
        assert!(resolve_zone("aexample.com", &zones).is_none());
    }

    #[test]
    fn globs() {
        assert!(glob_match("*.example.com", "A.example.com"));
        assert!(!glob_match("*.example.com", "example.com"));
        assert!(glob_match("mc?.example.com", "mc1.example.com"));
        assert!(glob_match("*", "anything"));
        assert!(!glob_match("a.example.com", "a.example.com.evil"));
    }
}
