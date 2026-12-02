//! `servers.gate_hostname_limit`, surfaced as `feature_limits.hostnames`.

use garde::Validate;
use serde::{Deserialize, Serialize};
use shared::models::{ModelExtension, SafeModelExtension};
use sqlx::{postgres::PgRow, Row};
use std::collections::BTreeMap;
use utoipa::ToSchema;

pub const PACKAGE: &str = "dev.felix920506.gaterouting";

#[derive(Serialize, Deserialize)]
pub struct ServerExtensionData {
    pub gate_hostname_limit: i32,
}

pub struct ServerExtension;

impl SafeModelExtension for ServerExtension {
    type Value = ServerExtensionData;

    fn name() -> &'static str {
        ServerExtension.extension_name()
    }
}

impl ModelExtension for ServerExtension {
    fn extension_name(&self) -> &'static str {
        PACKAGE
    }

    fn extended_columns(&self, prefix: &str) -> BTreeMap<&'static str, compact_str::CompactString> {
        BTreeMap::from([(
            "servers.gate_hostname_limit",
            compact_str::format_compact!("{prefix}gate_hostname_limit"),
        )])
    }

    fn map_extended(
        &self,
        prefix: &str,
        row: &PgRow,
    ) -> Result<shared::models::ModelExtensionMapType, shared::database::DatabaseError> {
        Ok(Box::new(ServerExtensionData {
            gate_hostname_limit: row.try_get(compact_str::format_compact!("{prefix}gate_hostname_limit").as_str())?,
        }))
    }
}

/// `feature_limits.hostnames` on the server API structs (D6: default 1,
/// admins may raise it).
#[derive(ToSchema, Validate, Serialize, Deserialize)]
pub struct ExtendedApiServerFeatureLimits {
    #[garde(range(min = 0, max = 64))]
    #[schema(minimum = 0, maximum = 64)]
    pub hostnames: Option<i32>,
}
