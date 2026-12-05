//! Admin API under `/api/admin/gate-routing`. These endpoints serve the
//! extension's own admin page, so they are registered without OpenAPI docs.

mod gateways;
mod graph;
mod hostnames;
mod kinds;
mod lan;
mod servers;
mod settings;
mod setup;
mod status;

use axum::routing::{get, post, put};
use serde::Deserialize;
use shared::{response::ApiResponse, State};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

const READ: &str = "gate-routing.read";
const MANAGE: &str = "gate-routing.manage";
const INFRA: &str = "gate-routing.infrastructure";

fn bad(msg: impl Into<String>) -> ApiResponse {
    ApiResponse::error(msg.into())
}

fn map_unique(e: sqlx::Error) -> ApiResponse {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => bad("name or upstream address already in use"),
        sqlx::Error::Database(d) if d.is_foreign_key_violation() => bad("still referenced (edge target or zone)"),
        _ => e.into(),
    }
}

#[derive(Deserialize)]
struct SearchQuery {
    search: Option<String>,
    server: Option<Uuid>,
}

pub fn router(state: &State) -> OpenApiRouter<State> {
    OpenApiRouter::new()
        .route("/status", get(status::status))
        .route("/sync", post(status::sync))
        .route("/plan", get(status::plan))
        .route("/settings", get(settings::get_settings).put(settings::put_settings))
        .route("/gateways", get(gateways::list_gateways).post(gateways::create_gateway))
        .route("/gateways/{id}", axum::routing::patch(gateways::update_gateway).delete(gateways::delete_gateway))
        .route("/gateways/{id}/probe", post(gateways::probe_gateway))
        .route("/gateways/{id}/diff", get(gateways::diff_gateway))
        .route("/gateways/{id}/mode", post(gateways::set_gateway_mode))
        .route("/gateways/{id}/static-routes/{position}", axum::routing::delete(gateways::delete_static_route))
        .route("/gateways/{id}/catch-all", axum::routing::delete(gateways::delete_catch_all))
        .route("/links", get(graph::list_links).put(graph::put_links))
        .route("/targets", get(graph::list_targets).post(graph::create_target))
        .route("/targets/{id}", put(graph::update_target).delete(graph::delete_target))
        .route("/zones", get(graph::list_zones).post(graph::create_zone))
        .route("/zones/{name}", axum::routing::delete(graph::delete_zone))
        .route("/nodes", get(servers::list_nodes))
        .route("/nodes/{id}", put(servers::update_node))
        .route("/servers", get(servers::list_servers))
        .route("/servers/{id}/limit", put(servers::set_limit))
        .route("/servers/{id}/routing", put(kinds::set_server_routing))
        .route("/eggs", get(kinds::list_eggs))
        .route("/lan", get(lan::lan_status))
        .route("/lan/next", post(lan::lan_create_next).delete(lan::lan_drop_next))
        .route("/lan/promote", post(lan::lan_promote))
        .route("/lan/fetch", post(lan::lan_fetch))
        .route("/eggs/{id}/routing", put(kinds::set_egg_routing))
        .route("/hostnames", get(hostnames::list_hostnames).post(hostnames::create_hostname))
        .route("/hostnames/{id}", axum::routing::patch(hostnames::update_hostname).delete(hostnames::delete_hostname))
        .route("/pending", get(hostnames::list_pending))
        .route("/pending/{server}/generate", post(hostnames::generate_pending))
        .route("/setup/scratch", post(setup::setup_scratch))
        .route("/import/scan", post(setup::import_scan))
        .route("/import/commit", post(setup::import_commit))
        .with_state(state.clone())
}
