//! Fake Cloudflare v4 DNS API for the lab.
//!
//! Env: `CF_MOCK_TOKEN` (required bearer token), `CF_MOCK_ZONES`
//! (`id=name,id=name`), `CF_MOCK_BIND` (default `0.0.0.0:8787`).
//! Extra endpoints: `GET /_mock/records` (dump), `POST /_mock/records`
//! (seed a record without auth), `DELETE /_mock/records` (reset).
//!
//! Enforces the rules that matter to the integration: CNAME records cannot
//! share a name with any other record, records must be inside the zone, and
//! a batch is all-or-nothing, applied as deletes → patches → posts.

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
struct Record {
    id: String,
    zone: String,
    name: String,
    rtype: String,
    content: String,
    proxied: bool,
    ttl: u64,
    comment: Option<String>,
}

impl Record {
    fn json(&self) -> Value {
        json!({"id": self.id, "zone_id": self.zone, "name": self.name, "type": self.rtype,
               "content": self.content, "proxied": self.proxied, "ttl": self.ttl, "comment": self.comment})
    }
}

#[derive(Default)]
struct Db {
    zones: HashMap<String, String>,
    records: Vec<Record>,
}

type Shared = Arc<(Mutex<Db>, String)>;

fn ok(result: Value) -> Response {
    Json(json!({"success": true, "errors": [], "messages": [], "result": result})).into_response()
}
fn ok_paged(result: Vec<Value>, page: usize, per_page: usize, total: usize) -> Response {
    let total_pages = total.div_ceil(per_page.max(1)).max(1);
    Json(json!({"success": true, "errors": [], "messages": [], "result": result,
                "result_info": {"page": page, "per_page": per_page, "count": result.len(),
                                "total_count": total, "total_pages": total_pages}}))
        .into_response()
}
fn err(status: StatusCode, code: i64, msg: &str) -> Response {
    (status, Json(json!({"success": false, "errors": [{"code": code, "message": msg}], "messages": [], "result": null})))
        .into_response()
}

fn authed(st: &Shared, h: &HeaderMap) -> bool {
    h.get("authorization").and_then(|v| v.to_str().ok()) == Some(&format!("Bearer {}", st.1))
}

#[derive(Deserialize)]
struct NewRec {
    name: String,
    #[serde(rename = "type")]
    rtype: String,
    content: String,
    #[serde(default)]
    proxied: bool,
    #[serde(default = "one")]
    ttl: u64,
    #[serde(default)]
    comment: Option<String>,
}
fn one() -> u64 {
    1
}

fn lower(s: &str) -> String {
    s.trim_end_matches('.').to_ascii_lowercase()
}

fn check_insert(db: &Db, zone: &str, r: &Record, ignore_id: Option<&str>) -> Result<(), (i64, String)> {
    let zname = db.zones.get(zone).ok_or((7003, "zone not found".to_string()))?;
    if !(r.name == *zname || r.name.ends_with(&format!(".{zname}"))) {
        return Err((9005, format!("record name {} is not in zone {zname}", r.name)));
    }
    let others = db
        .records
        .iter()
        .filter(|o| o.zone == zone && o.name == r.name && Some(o.id.as_str()) != ignore_id);
    for o in others {
        if r.rtype == "CNAME" || o.rtype == "CNAME" {
            return Err((81053, format!("An A, AAAA, or CNAME record with that host already exists ({})", r.name)));
        }
        if o.rtype == r.rtype && o.content == r.content {
            return Err((81058, "An identical record already exists.".into()));
        }
    }
    Ok(())
}

fn build(zone: &str, n: NewRec, id: Option<String>) -> Record {
    Record {
        id: id.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()),
        zone: zone.into(),
        name: lower(&n.name),
        rtype: n.rtype.to_ascii_uppercase(),
        content: n.content,
        proxied: n.proxied,
        ttl: n.ttl,
        comment: n.comment,
    }
}

async fn verify(State(st): State<Shared>, h: HeaderMap) -> Response {
    if !authed(&st, &h) {
        return err(StatusCode::UNAUTHORIZED, 1000, "Invalid API Token");
    }
    ok(json!({"id": "mock", "status": "active"}))
}

async fn zones(State(st): State<Shared>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if !authed(&st, &h) {
        return err(StatusCode::UNAUTHORIZED, 1000, "Invalid API Token");
    }
    let db = st.0.lock().unwrap();
    let list: Vec<Value> = db
        .zones
        .iter()
        .filter(|(_, n)| q.get("name").map(|x| lower(x) == **n).unwrap_or(true))
        .map(|(id, n)| json!({"id": id, "name": n}))
        .collect();
    ok(Value::Array(list))
}

async fn list(State(st): State<Shared>, h: HeaderMap, Path(zone): Path<String>, Query(q): Query<HashMap<String, String>>) -> Response {
    if !authed(&st, &h) {
        return err(StatusCode::UNAUTHORIZED, 1000, "Invalid API Token");
    }
    let db = st.0.lock().unwrap();
    if !db.zones.contains_key(&zone) {
        return err(StatusCode::NOT_FOUND, 7003, "zone not found");
    }
    let page: usize = q.get("page").and_then(|p| p.parse().ok()).unwrap_or(1).max(1);
    let per_page: usize = q.get("per_page").and_then(|p| p.parse().ok()).unwrap_or(100).clamp(1, 5000);
    let all: Vec<&Record> = db
        .records
        .iter()
        .filter(|r| r.zone == zone)
        .filter(|r| q.get("name").map(|n| lower(n) == r.name).unwrap_or(true))
        .filter(|r| q.get("type").map(|t| t.eq_ignore_ascii_case(&r.rtype)).unwrap_or(true))
        .filter(|r| {
            q.get("comment.startswith")
                .map(|p| r.comment.as_deref().map(|c| c.starts_with(p.as_str())).unwrap_or(false))
                .unwrap_or(true)
        })
        .collect();
    let total = all.len();
    let items = all.iter().skip((page - 1) * per_page).take(per_page).map(|r| r.json()).collect();
    ok_paged(items, page, per_page, total)
}

async fn create(State(st): State<Shared>, h: HeaderMap, Path(zone): Path<String>, Json(n): Json<NewRec>) -> Response {
    if !authed(&st, &h) {
        return err(StatusCode::UNAUTHORIZED, 1000, "Invalid API Token");
    }
    let mut db = st.0.lock().unwrap();
    let r = build(&zone, n, None);
    if let Err((c, m)) = check_insert(&db, &zone, &r, None) {
        return err(StatusCode::BAD_REQUEST, c, &m);
    }
    db.records.push(r.clone());
    ok(r.json())
}

fn apply_patch(db: &mut Db, zone: &str, id: &str, patch: Value) -> Result<Record, (i64, String)> {
    let idx = db
        .records
        .iter()
        .position(|r| r.id == id && r.zone == zone)
        .ok_or((81044, "Record does not exist.".to_string()))?;
    let mut r = db.records[idx].clone();
    if let Some(v) = patch.get("name").and_then(Value::as_str) {
        r.name = lower(v);
    }
    if let Some(v) = patch.get("type").and_then(Value::as_str) {
        r.rtype = v.to_ascii_uppercase();
    }
    if let Some(v) = patch.get("content").and_then(Value::as_str) {
        r.content = v.into();
    }
    if let Some(v) = patch.get("proxied").and_then(Value::as_bool) {
        r.proxied = v;
    }
    if let Some(v) = patch.get("ttl").and_then(Value::as_u64) {
        r.ttl = v;
    }
    if let Some(v) = patch.get("comment") {
        r.comment = v.as_str().map(String::from);
    }
    check_insert(db, zone, &r, Some(id))?;
    db.records[idx] = r.clone();
    Ok(r)
}

async fn patch_rec(State(st): State<Shared>, h: HeaderMap, Path((zone, id)): Path<(String, String)>, Json(p): Json<Value>) -> Response {
    if !authed(&st, &h) {
        return err(StatusCode::UNAUTHORIZED, 1000, "Invalid API Token");
    }
    let mut db = st.0.lock().unwrap();
    match apply_patch(&mut db, &zone, &id, p) {
        Ok(r) => ok(r.json()),
        Err((c, m)) => err(StatusCode::BAD_REQUEST, c, &m),
    }
}

async fn delete_rec(State(st): State<Shared>, h: HeaderMap, Path((zone, id)): Path<(String, String)>) -> Response {
    if !authed(&st, &h) {
        return err(StatusCode::UNAUTHORIZED, 1000, "Invalid API Token");
    }
    let mut db = st.0.lock().unwrap();
    let before = db.records.len();
    db.records.retain(|r| !(r.id == id && r.zone == zone));
    if db.records.len() == before {
        return err(StatusCode::NOT_FOUND, 81044, "Record does not exist.");
    }
    ok(json!({"id": id}))
}

async fn batch(State(st): State<Shared>, h: HeaderMap, Path(zone): Path<String>, Json(b): Json<Value>) -> Response {
    if !authed(&st, &h) {
        return err(StatusCode::UNAUTHORIZED, 1000, "Invalid API Token");
    }
    let mut guard = st.0.lock().unwrap();
    // apply to a scratch copy; commit only if everything succeeds
    let mut scratch = Db { zones: guard.zones.clone(), records: guard.records.clone() };
    let mut res = json!({"deletes": [], "patches": [], "posts": []});
    let fail = |c: i64, m: String| err(StatusCode::BAD_REQUEST, c, &format!("batch rolled back: {m}"));
    for d in b.get("deletes").and_then(Value::as_array).cloned().unwrap_or_default() {
        let id = d.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
        let before = scratch.records.len();
        scratch.records.retain(|r| !(r.id == id && r.zone == zone));
        if scratch.records.len() == before {
            return fail(81044, format!("delete {id}: record does not exist"));
        }
        res["deletes"].as_array_mut().unwrap().push(json!({"id": id}));
    }
    for p in b.get("patches").and_then(Value::as_array).cloned().unwrap_or_default() {
        let id = p.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
        match apply_patch(&mut scratch, &zone, &id, p) {
            Ok(r) => res["patches"].as_array_mut().unwrap().push(r.json()),
            Err((c, m)) => return fail(c, format!("patch {id}: {m}")),
        }
    }
    for p in b.get("posts").and_then(Value::as_array).cloned().unwrap_or_default() {
        let n: NewRec = match serde_json::from_value(p) {
            Ok(n) => n,
            Err(e) => return fail(9000, e.to_string()),
        };
        let r = build(&zone, n, None);
        if let Err((c, m)) = check_insert(&scratch, &zone, &r, None) {
            return fail(c, format!("post {}: {m}", r.name));
        }
        scratch.records.push(r.clone());
        res["posts"].as_array_mut().unwrap().push(r.json());
    }
    guard.records = scratch.records;
    ok(res)
}

async fn mock_dump(State(st): State<Shared>) -> Response {
    let db = st.0.lock().unwrap();
    Json(Value::Array(db.records.iter().map(Record::json).collect())).into_response()
}

#[derive(Deserialize)]
struct Seed {
    zone_id: String,
    #[serde(flatten)]
    rec: NewRec,
}

async fn mock_seed(State(st): State<Shared>, Json(s): Json<Seed>) -> Response {
    let mut db = st.0.lock().unwrap();
    let r = build(&s.zone_id, s.rec, None);
    if let Err((c, m)) = check_insert(&db, &s.zone_id, &r, None) {
        return err(StatusCode::BAD_REQUEST, c, &m);
    }
    db.records.push(r.clone());
    ok(r.json())
}

async fn mock_reset(State(st): State<Shared>) -> Response {
    st.0.lock().unwrap().records.clear();
    ok(json!({}))
}

#[tokio::main]
async fn main() {
    let token = std::env::var("CF_MOCK_TOKEN").expect("CF_MOCK_TOKEN");
    let mut db = Db::default();
    for pair in std::env::var("CF_MOCK_ZONES").unwrap_or_default().split(',').filter(|s| !s.is_empty()) {
        let (id, name) = pair.split_once('=').expect("CF_MOCK_ZONES entries are id=name");
        db.zones.insert(id.trim().into(), lower(name));
    }
    let st: Shared = Arc::new((Mutex::new(db), token));
    let app = Router::new()
        .route("/client/v4/user/tokens/verify", get(verify))
        .route("/client/v4/zones", get(zones))
        .route("/client/v4/zones/{zone}/dns_records", get(list).post(create))
        .route("/client/v4/zones/{zone}/dns_records/batch", axum::routing::post(batch))
        .route("/client/v4/zones/{zone}/dns_records/{id}", patch(patch_rec).delete(delete_rec))
        .route("/_mock/records", get(mock_dump).post(mock_seed).delete(mock_reset))
        .with_state(st);
    let bind = std::env::var("CF_MOCK_BIND").unwrap_or_else(|_| "0.0.0.0:8787".into());
    let listener = tokio::net::TcpListener::bind(&bind).await.unwrap();
    println!("cf-mock listening on {bind}");
    axum::serve(listener, app).await.unwrap();
}
