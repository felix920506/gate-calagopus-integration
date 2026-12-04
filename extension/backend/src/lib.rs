//! Gate routing: public hostnames → Minecraft servers through Gate Lite
//! gateways, with Cloudflare DNS. See docs/STUDY.md in the source repository.

use indexmap::IndexMap;
use shared::{
    extensions::{
        background_tasks::BackgroundTaskBuilder, Extension, ExtensionPermissionsBuilder, ExtensionRouteBuilder,
    },
    models::{
        server::{ApiServerFeatureLimits, Server},
        BaseModel, CreatableModel, EventEmittingModel, ListenerPriority, UpdatableModel,
    },
    permissions::PermissionGroup,
    Extendible, State,
};
use std::sync::Arc;

mod db;
mod hostnames;
mod kinds;
mod lan;
mod model;
mod reconciler;
mod routes;
mod settings;

#[derive(Default)]
pub struct ExtensionStruct;

fn limit_from(extended: Option<model::ExtendedApiServerFeatureLimits>) -> Option<i32> {
    extended.and_then(|e| e.hostnames)
}

#[async_trait::async_trait]
impl Extension for ExtensionStruct {
    async fn initialize(&mut self, _state: State) {
        Server::register_model_extension(model::ServerExtension);

        // feature_limits.hostnames on create/update (D6)
        Server::register_create_handler(ListenerPriority::Normal, |options, query_builder, _state, _tx| {
            Box::pin(async move {
                if let Some(v) = limit_from(options.feature_limits.parse_extended::<model::ExtendedApiServerFeatureLimits>().ok()) {
                    query_builder.set("gate_hostname_limit", v);
                }
                Ok(())
            })
        });
        Server::register_update_handler(ListenerPriority::Normal, |server, options, query_builder, _state, tx| {
            Box::pin(async move {
                // A new egg may change whether the server is routed (D16).
                if let Some(egg) = options.egg_uuid
                    && egg != server.egg.uuid
                {
                    let s = [server.uuid];
                    let before = kinds::decisions(&mut **tx, Some(&s), None).await?;
                    let after = kinds::decisions(&mut **tx, Some(&s), Some((server.uuid, egg))).await?;
                    kinds::requeue(&mut **tx, &before, &after).await?;
                }
                if let Some(fl) = &options.feature_limits
                    && let Some(v) = limit_from(fl.parse_extended::<model::ExtendedApiServerFeatureLimits>().ok())
                {
                    query_builder.set("gate_hostname_limit", Some(v));
                }
                Ok(())
            })
        });
        ApiServerFeatureLimits::extend_validated(
            |server, _state| Box::pin(async move { Ok(server.parse_model_extension::<model::ServerExtension>()?) }),
            |_limits, ext, _state| model::ExtendedApiServerFeatureLimits { hostnames: Some(ext.gate_hostname_limit) },
        );

        // New servers wait for an admin to assign a hostname; one is generated
        // from the short id after the grace period, if one is configured (D4).
        // Servers that are not Minecraft Java are left out (D16).
        Server::register_after_create_handler(ListenerPriority::Normal, |server, _options, state, tx| {
            Box::pin(async move {
                if let Some(d) = kinds::decision(&mut **tx, server.uuid).await?
                    && d.routing == gate_routing_core::kind::Routing::Exclude
                {
                    return Ok(());
                }
                let grace = settings::load(state).await.map(|(_, g)| g.hostname_grace_minutes).unwrap_or(0);
                sqlx::query(
                    "INSERT INTO gate_pending_hostnames (server_uuid, deadline, note) \
                     VALUES ($1, CASE WHEN $2 > 0 THEN now() + make_interval(mins => $2::int) END, 'new server') \
                     ON CONFLICT (server_uuid) DO NOTHING",
                )
                .bind(server.uuid)
                .bind(grace)
                .execute(&mut **tx)
                .await?;
                Ok(())
            })
        });

        // Anything that can change a route: suspension, allocations, installs.
        Server::register_after_update_handler(ListenerPriority::Normal, |_server, _state, _tx| {
            Box::pin(async move {
                reconciler::kick_after_commit();
                Ok(())
            })
        });
        Server::register_event_handler(|_state, _event| async move {
            reconciler::kick();
            Ok(())
        });
    }

    async fn initialize_router(&mut self, state: State, builder: ExtensionRouteBuilder) -> ExtensionRouteBuilder {
        builder
            .add_admin_api_router(|r| r.nest("/gate-routing", routes::admin::router(&state)))
            .add_client_server_api_router(|r| r.nest("/gate-routing", routes::client::router(&state)))
    }

    async fn initialize_permissions(
        &mut self,
        _state: State,
        builder: ExtensionPermissionsBuilder,
    ) -> ExtensionPermissionsBuilder {
        builder
            .add_admin_permission_group(
                "gate-routing",
                PermissionGroup {
                    description: "Hostname routing through Gate gateways.",
                    permissions: IndexMap::from([
                        ("read", "Allows viewing gateways, hostnames, the pending queue and sync status."),
                        ("manage", "Allows assigning, changing and removing server hostnames and running a sync."),
                        (
                            "infrastructure",
                            "Allows managing gateways, links, edge targets, zones, API tokens and importing an existing setup.",
                        ),
                    ]),
                },
            )
            .add_server_permission_group(
                "hostnames",
                PermissionGroup {
                    description: "Public hostnames players use to join this server.",
                    permissions: IndexMap::from([("read", "Allows viewing the server's hostnames.")]),
                },
            )
    }

    async fn initialize_background_tasks(&mut self, _state: State, builder: BackgroundTaskBuilder) -> BackgroundTaskBuilder {
        builder.add_task("gate-routing-sync", reconciler::tick).await;
        builder
    }

    async fn settings_deserializer(&self, _state: State) -> shared::extensions::settings::ExtensionSettingsDeserializer {
        Arc::new(settings::ExtensionSettingsDataDeserializer)
    }
}
