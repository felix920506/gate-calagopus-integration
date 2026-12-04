//! Self-signed TLS for a gateway API reached over a private LAN (STUDY D17).
//!
//! No CA is involved. Each side trusts the other's certificate directly:
//! - the panel keeps each gateway's certificate(s) and accepts nothing else
//!   on that endpoint;
//! - the gateway's Caddy keeps the panel's client certificate(s) and refuses
//!   a TLS client without one.
//!
//! Both trust lists may hold more than one certificate, so either side can be
//! rotated by adding the new certificate on the other side first.

use base64::Engine;
use sha2::{Digest, Sha256};

const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const END: &str = "-----END CERTIFICATE-----";

/// The panel's client identity: a certificate and its private key, as PEM.
#[derive(Debug, Clone)]
pub struct ClientIdentity {
    pub cert_pem: String,
    pub key_pem: String,
}

impl ClientIdentity {
    /// What reqwest's `Identity::from_pem` takes: key and certificate together.
    pub fn bundle(&self) -> String {
        format!("{}\n{}", self.key_pem.trim_end(), self.cert_pem)
    }
}

/// A new self-signed ECDSA P-256 client certificate, valid for 10 years.
/// It is not a CA, so it cannot vouch for anything but itself.
pub fn generate_client_identity(common_name: &str) -> Result<ClientIdentity, String> {
    use rcgen::{CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose};
    let key = KeyPair::generate().map_err(|e| e.to_string())?;
    let mut params = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, common_name);
    params.distinguished_name = dn;
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(3653);
    let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
    Ok(ClientIdentity { cert_pem: cert.pem(), key_pem: key.serialize_pem() })
}

/// The DER certificates in a PEM bundle. Anything outside
/// `BEGIN/END CERTIFICATE` blocks is ignored; a bundle with no certificate,
/// or a block that is not valid base64, is an error.
pub fn parse_pem_bundle(pem: &str) -> Result<Vec<Vec<u8>>, String> {
    let mut out = vec![];
    let mut rest = pem;
    while let Some(i) = rest.find(BEGIN) {
        let after = &rest[i + BEGIN.len()..];
        let j = after.find(END).ok_or("a certificate block has no END line")?;
        let b64: String = after[..j].chars().filter(|c| !c.is_whitespace()).collect();
        let der = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("a certificate block is not valid base64: {e}"))?;
        // a DER certificate is a SEQUENCE
        if der.first() != Some(&0x30) {
            return Err("a certificate block does not hold a DER certificate".into());
        }
        out.push(der);
        rest = &after[j + END.len()..];
    }
    if out.is_empty() {
        return Err("no PEM certificate found (expected -----BEGIN CERTIFICATE-----)".into());
    }
    Ok(out)
}

pub fn der_to_pem(der: &[u8]) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(der);
    let mut s = String::from(BEGIN);
    s.push('\n');
    for line in b64.as_bytes().chunks(64) {
        s.push_str(std::str::from_utf8(line).unwrap_or_default());
        s.push('\n');
    }
    s.push_str(END);
    s.push('\n');
    s
}

/// SHA-256 of the DER certificate, formatted like
/// `openssl x509 -noout -fingerprint -sha256` (`AB:CD:...`), so an admin can
/// compare it with what the gateway's setup script printed.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

/// Fingerprints of every certificate in a PEM bundle.
pub fn fingerprints(pem: &str) -> Result<Vec<String>, String> {
    Ok(parse_pem_bundle(pem)?.iter().map(|d| fingerprint(d)).collect())
}

/// One certificate per fingerprint, in order, as a normalized PEM bundle.
pub fn normalize_bundle(pem: &str) -> Result<String, String> {
    let mut seen = std::collections::HashSet::new();
    Ok(parse_pem_bundle(pem)?
        .into_iter()
        .filter(|d| seen.insert(fingerprint(d)))
        .map(|d| der_to_pem(&d))
        .collect())
}

/// A hint for a TLS failure on a pinned endpoint, from the error chain text.
pub(crate) fn hint(chain: &str) -> Option<&'static str> {
    let c = chain.to_ascii_lowercase();
    if c.contains("notvalidforname") || c.contains("not valid for name") {
        Some("the gateway's certificate does not cover the host in the API URL; regenerate it with that address")
    } else if c.contains("unknownissuer") || c.contains("invalid peer certificate") || c.contains("badsignature") {
        Some("the gateway presented a certificate the panel does not trust; if it was renewed, fetch and save it again")
    } else if c.contains("certificaterequired")
        || c.contains("certificate required")
        || c.contains("unknownca")
        || c.contains("unknown ca")
        || c.contains("badcertificate")
        || c.contains("bad certificate")
    {
        Some("the gateway refused the panel's client certificate; add it on the gateway with deploy/gate/lan-tls.sh trust-panel")
    } else if c.contains("expired") {
        Some("a certificate has expired")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_roundtrip_and_fingerprint() {
        let id = generate_client_identity("gate-routing panel").unwrap();
        assert!(id.key_pem.contains("PRIVATE KEY"));
        let ders = parse_pem_bundle(&id.cert_pem).unwrap();
        assert_eq!(ders.len(), 1);
        assert_eq!(der_to_pem(&ders[0]), id.cert_pem.replace("\r\n", "\n"));
        let fp = fingerprint(&ders[0]);
        assert_eq!(fp.len(), 32 * 3 - 1);
        assert!(fp.chars().all(|c| c.is_ascii_hexdigit() || c == ':'));
        // reqwest accepts the key+cert bundle as a client identity
        reqwest::Identity::from_pem(id.bundle().as_bytes()).unwrap();
    }

    #[test]
    fn bundles() {
        let a = generate_client_identity("a").unwrap().cert_pem;
        let b = generate_client_identity("b").unwrap().cert_pem;
        let both = format!("comment line\n{a}\n{b}{a}");
        assert_eq!(fingerprints(&both).unwrap().len(), 3);
        let n = normalize_bundle(&both).unwrap();
        assert_eq!(fingerprints(&n).unwrap().len(), 2, "duplicates dropped");
        assert!(parse_pem_bundle("nothing here").is_err());
        assert!(parse_pem_bundle(&format!("{BEGIN}\n!!!\n{END}")).is_err());
        assert!(parse_pem_bundle(&format!("{BEGIN}\nAAAA\n")).is_err());
    }

    #[test]
    fn hints() {
        assert!(hint("invalid peer certificate: UnknownIssuer").unwrap().contains("does not trust"));
        assert!(hint("invalid peer certificate: NotValidForName").unwrap().contains("does not cover"));
        assert!(hint("received fatal alert: CertificateRequired").unwrap().contains("trust-panel"));
        assert!(hint("connection refused").is_none());
    }
}
