//! DNS planning for one Cloudflare zone: what to create, update, delete,
//! adopt or convert so that every live hostname is a DNS-only CNAME to its
//! edge target. Only records tagged with `COMMENT_PREFIX` are ever modified,
//! except for explicit adoption/conversion of imported hostnames (D13).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use uuid::Uuid;

pub const COMMENT_PREFIX: &str = "calagopus-gate:";

/// Comment prefix of the records one installation owns:
/// `calagopus-gate:<instance>:`. The instance id keeps two installations
/// (say staging and production) that share a zone from deleting each
/// other's records: a record with another instance's tag is foreign.
pub fn owner_prefix(instance: &str) -> String {
    format!("{COMMENT_PREFIX}{instance}:")
}

/// Instance ids are short and safe to embed in a comment and a query string.
pub fn valid_instance(instance: &str) -> bool {
    (1..=32).contains(&instance.len())
        && instance.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn ownership_comment(prefix: &str, id: Uuid) -> String {
    format!("{prefix}{id}")
}

/// `None`: not ours. `Some(None)`: ours but unparseable (treated as orphan).
pub fn parse_ownership(comment: Option<&str>, prefix: &str) -> Option<Option<Uuid>> {
    let c = comment?;
    let rest = c.strip_prefix(prefix)?;
    Some(rest.trim().parse().ok())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DnsRecord {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub rtype: String,
    pub content: String,
    #[serde(default)]
    pub proxied: bool,
    #[serde(default)]
    pub ttl: u32,
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DesiredRecord {
    pub hostname_id: Uuid,
    pub name: String,
    pub target: String,
    /// Import marked this hostname: adopt/convert existing records.
    pub adoptable: bool,
}

/// A CNAME the integration wants to exist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRecord {
    pub name: String,
    #[serde(rename = "type")]
    pub rtype: String,
    pub content: String,
    pub proxied: bool,
    pub ttl: u32,
    pub comment: String,
}

impl NewRecord {
    pub fn cname(d: &DesiredRecord, prefix: &str) -> Self {
        Self {
            name: d.name.clone(),
            rtype: "CNAME".into(),
            content: d.target.clone(),
            // Cloudflare's proxy cannot carry Minecraft TCP: always DNS-only.
            proxied: false,
            ttl: 1,
            comment: ownership_comment(prefix, d.hostname_id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DnsOp {
    Delete { record_id: String, name: String, reason: String },
    Update { hostname_id: Uuid, record_id: String, record: NewRecord },
    Adopt { hostname_id: Uuid, record_id: String, record: NewRecord },
    Convert { hostname_id: Uuid, delete_ids: Vec<String>, record: NewRecord },
    Create { hostname_id: Uuid, record: NewRecord },
    Conflict { hostname_id: Uuid, name: String, reason: String },
}

impl DnsOp {
    fn rank(&self) -> u8 {
        match self {
            DnsOp::Delete { .. } => 0,
            DnsOp::Update { .. } => 1,
            DnsOp::Adopt { .. } => 2,
            DnsOp::Convert { .. } => 3,
            DnsOp::Create { .. } => 4,
            DnsOp::Conflict { .. } => 5,
        }
    }
    pub fn is_write(&self) -> bool {
        !matches!(self, DnsOp::Conflict { .. })
    }
}

/// What is currently in the zone.
#[derive(Debug, Clone, Default)]
pub struct ZoneState {
    /// Records whose comment starts with this installation's `owner_prefix`.
    pub managed: Vec<DnsRecord>,
    /// All records at the desired names (managed or not).
    pub at_names: HashMap<String, Vec<DnsRecord>>,
}

fn eq_name(a: &str, b: &str) -> bool {
    a.trim_end_matches('.').eq_ignore_ascii_case(b.trim_end_matches('.'))
}

/// `target_addrs`: live resolution of each edge target name, used to decide
/// whether A/AAAA records of an imported hostname may be converted.
pub fn plan_zone(
    desired: &[DesiredRecord],
    state: &ZoneState,
    target_addrs: &HashMap<String, Vec<IpAddr>>,
    prefix: &str,
) -> Vec<DnsOp> {
    let mut ops = Vec::new();
    let desired_ids: HashSet<Uuid> = desired.iter().map(|d| d.hostname_id).collect();

    // managed records by owner; extras and orphans are deleted
    let mut by_owner: BTreeMap<Uuid, &DnsRecord> = BTreeMap::new();
    let mut deleting: HashSet<&str> = HashSet::new();
    for r in &state.managed {
        if parse_ownership(r.comment.as_deref(), prefix).is_none() {
            continue; // not ours (the caller's filter should already exclude it)
        }
        match parse_ownership(r.comment.as_deref(), prefix).flatten() {
            Some(id) if desired_ids.contains(&id) && !by_owner.contains_key(&id) => {
                by_owner.insert(id, r);
            }
            Some(id) if desired_ids.contains(&id) => {
                ops.push(DnsOp::Delete { record_id: r.id.clone(), name: r.name.clone(), reason: "duplicate managed record".into() });
                deleting.insert(&r.id);
            }
            _ => {
                ops.push(DnsOp::Delete { record_id: r.id.clone(), name: r.name.clone(), reason: "hostname no longer exists".into() });
                deleting.insert(&r.id);
            }
        }
    }

    for d in desired {
        let want = NewRecord::cname(d, prefix);
        if let Some(m) = by_owner.get(&d.hostname_id) {
            if eq_name(&m.name, &d.name) {
                let same = m.rtype == "CNAME" && eq_name(&m.content, &d.target) && !m.proxied;
                if !same {
                    ops.push(DnsOp::Update { hostname_id: d.hostname_id, record_id: m.id.clone(), record: want });
                }
                continue;
            }
            // hostname renamed: drop the old record, then create below
            ops.push(DnsOp::Delete { record_id: m.id.clone(), name: m.name.clone(), reason: "hostname renamed".into() });
            deleting.insert(&m.id);
        }

        let others: Vec<&DnsRecord> = state
            .at_names
            .get(&d.name)
            .into_iter()
            .flatten()
            .filter(|r| !deleting.contains(r.id.as_str()))
            .filter(|r| parse_ownership(r.comment.as_deref(), prefix).flatten() != Some(d.hostname_id))
            .collect();

        if others.is_empty() {
            ops.push(DnsOp::Create { hostname_id: d.hostname_id, record: want });
            continue;
        }

        let describe = || {
            others
                .iter()
                .map(|r| format!("{} {}", r.rtype, r.content))
                .collect::<Vec<_>>()
                .join(", ")
        };
        // another installation's record (staging next to production) is
        // never adopted or converted, whatever it points at
        let foreign = others.iter().any(|r| r.comment.as_deref().is_some_and(|c| c.starts_with(COMMENT_PREFIX)));
        if foreign {
            ops.push(DnsOp::Conflict {
                hostname_id: d.hostname_id,
                name: d.name.clone(),
                reason: format!("record(s) owned by another Gate Routing installation: {}", describe()),
            });
            continue;
        }
        if !d.adoptable {
            ops.push(DnsOp::Conflict {
                hostname_id: d.hostname_id,
                name: d.name.clone(),
                reason: format!("unmanaged record(s) already exist: {}", describe()),
            });
            continue;
        }
        if others.len() == 1 && others[0].rtype == "CNAME" && eq_name(&others[0].content, &d.target) {
            ops.push(DnsOp::Adopt { hostname_id: d.hostname_id, record_id: others[0].id.clone(), record: want });
            continue;
        }
        let addrs = target_addrs.get(&d.target).cloned().unwrap_or_default();
        let convertible = !addrs.is_empty()
            && others.iter().all(|r| {
                (r.rtype == "A" || r.rtype == "AAAA")
                    && r.content.parse::<IpAddr>().map(|ip| addrs.contains(&ip)).unwrap_or(false)
            });
        if convertible {
            ops.push(DnsOp::Convert {
                hostname_id: d.hostname_id,
                delete_ids: others.iter().map(|r| r.id.clone()).collect(),
                record: want,
            });
        } else {
            ops.push(DnsOp::Conflict {
                hostname_id: d.hostname_id,
                name: d.name.clone(),
                reason: format!(
                    "existing record(s) do not point at edge target {} ({}): {}",
                    d.target,
                    if addrs.is_empty() { "target did not resolve".to_string() } else { addrs.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(", ") },
                    describe()
                ),
            });
        }
    }

    ops.sort_by_key(|o| o.rank());
    ops
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: &str = "calagopus-gate:t:";

    fn rec(id: &str, name: &str, t: &str, content: &str, comment: Option<String>) -> DnsRecord {
        DnsRecord { id: id.into(), name: name.into(), rtype: t.into(), content: content.into(), proxied: false, ttl: 1, comment }
    }
    fn want(id: u128, name: &str, adoptable: bool) -> DesiredRecord {
        DesiredRecord { hostname_id: Uuid::from_u128(id), name: name.into(), target: "edge.example.com".into(), adoptable }
    }

    #[test]
    fn create_update_noop_delete() {
        let a = want(1, "a.example.com", false);
        let b = want(2, "b.example.com", false);
        let state = ZoneState {
            managed: vec![
                rec("r-b", "b.example.com", "CNAME", "old.example.com", Some(ownership_comment(P, Uuid::from_u128(2)))),
                rec("r-x", "x.example.com", "CNAME", "edge.example.com", Some(ownership_comment(P, Uuid::from_u128(9)))),
            ],
            at_names: HashMap::new(),
        };
        let ops = plan_zone(&[a, b], &state, &HashMap::new(), P);
        assert!(matches!(&ops[0], DnsOp::Delete { record_id, .. } if record_id == "r-x"));
        assert!(matches!(&ops[1], DnsOp::Update { record_id, .. } if record_id == "r-b"));
        assert!(matches!(&ops[2], DnsOp::Create { record, .. } if record.name == "a.example.com" && !record.proxied));
        assert_eq!(ops.len(), 3);

        // already correct → no ops
        let state = ZoneState {
            managed: vec![rec("r-a", "a.example.com", "CNAME", "edge.example.com", Some(ownership_comment(P, Uuid::from_u128(1))))],
            at_names: HashMap::new(),
        };
        assert!(plan_zone(&[want(1, "a.example.com", false)], &state, &HashMap::new(), P).is_empty());
    }

    #[test]
    fn unmanaged_is_conflict_unless_adoptable() {
        let mut at = HashMap::new();
        at.insert("a.example.com".to_string(), vec![rec("u1", "a.example.com", "A", "198.51.100.1", None)]);
        let state = ZoneState { managed: vec![], at_names: at };
        let mut addrs = HashMap::new();
        addrs.insert("edge.example.com".to_string(), vec!["198.51.100.1".parse().unwrap(), "198.51.100.2".parse().unwrap()]);

        let ops = plan_zone(&[want(1, "a.example.com", false)], &state, &addrs, P);
        assert!(matches!(&ops[0], DnsOp::Conflict { .. }));

        let ops = plan_zone(&[want(1, "a.example.com", true)], &state, &addrs, P);
        assert!(matches!(&ops[0], DnsOp::Convert { delete_ids, .. } if delete_ids == &vec!["u1".to_string()]));
    }

    #[test]
    fn adopt_matching_cname_and_refuse_foreign_a() {
        let mut at = HashMap::new();
        at.insert("a.example.com".to_string(), vec![rec("c1", "a.example.com", "CNAME", "EDGE.example.com.", None)]);
        at.insert("b.example.com".to_string(), vec![rec("u2", "b.example.com", "A", "203.0.113.9", None)]);
        let state = ZoneState { managed: vec![], at_names: at };
        let mut addrs = HashMap::new();
        addrs.insert("edge.example.com".to_string(), vec!["198.51.100.1".parse().unwrap()]);
        let ops = plan_zone(&[want(1, "a.example.com", true), want(2, "b.example.com", true)], &state, &addrs, P);
        assert!(ops.iter().any(|o| matches!(o, DnsOp::Adopt { record_id, .. } if record_id == "c1")));
        assert!(ops.iter().any(|o| matches!(o, DnsOp::Conflict { name, .. } if name == "b.example.com")));
    }

    #[test]
    fn rename_deletes_old_and_creates_new() {
        let state = ZoneState {
            managed: vec![rec("r1", "old.example.com", "CNAME", "edge.example.com", Some(ownership_comment(P, Uuid::from_u128(1))))],
            at_names: HashMap::new(),
        };
        let ops = plan_zone(&[want(1, "new.example.com", false)], &state, &HashMap::new(), P);
        assert!(matches!(&ops[0], DnsOp::Delete { record_id, .. } if record_id == "r1"));
        assert!(matches!(&ops[1], DnsOp::Create { record, .. } if record.name == "new.example.com"));
    }

    #[test]
    fn other_installation_records_are_foreign() {
        let other = "calagopus-gate:staging:";
        let foreign = rec("s1", "a.example.com", "CNAME", "edge.example.com", Some(ownership_comment(other, Uuid::from_u128(7))));
        // listed among "managed" by mistake: still never deleted
        let state = ZoneState { managed: vec![foreign.clone()], at_names: HashMap::new() };
        assert!(plan_zone(&[], &state, &HashMap::new(), P).is_empty());
        // at a desired name: a conflict, not an adoption
        let mut at = HashMap::new();
        at.insert("a.example.com".to_string(), vec![foreign]);
        let state = ZoneState { managed: vec![], at_names: at };
        let ops = plan_zone(&[want(1, "a.example.com", false)], &state, &HashMap::new(), P);
        assert!(matches!(&ops[0], DnsOp::Conflict { .. }));
        // ...even for an imported (adoptable) hostname whose record matches
        let ops = plan_zone(&[want(1, "a.example.com", true)], &state, &HashMap::new(), P);
        assert!(matches!(&ops[0], DnsOp::Conflict { reason, .. } if reason.contains("another")), "{ops:?}");
        // ...and an A record with another installation's tag is not converted
        let a_rec = rec("s2", "a.example.com", "A", "192.0.2.1", Some(ownership_comment(other, Uuid::from_u128(7))));
        let state = ZoneState { managed: vec![], at_names: HashMap::from([("a.example.com".to_string(), vec![a_rec])]) };
        let addrs = HashMap::from([("edge.example.com".to_string(), vec!["192.0.2.1".parse().unwrap()])]);
        let ops = plan_zone(&[want(1, "a.example.com", true)], &state, &addrs, P);
        assert!(matches!(&ops[0], DnsOp::Conflict { .. }), "{ops:?}");
        assert!(valid_instance("prod-1") && !valid_instance("Prod") && !valid_instance("a:b") && !valid_instance(""));
    }
}
