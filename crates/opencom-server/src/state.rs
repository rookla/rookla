//! Shared application state.

use opencom_proto::api::User;
use opencom_proto::{Snowflake, UserId};
use sqlx::PgPool;

use crate::auth::tokens::TokenService;
use crate::config::Config;
use crate::events::EventBus;
use crate::ids::IdGenerator;
use crate::keys::ServerKey;

pub struct AppState {
    pub config: Config,
    pub key: ServerKey,
    pub db: PgPool,
    pub ids: IdGenerator,
    pub tokens: TokenService,
    pub bus: EventBus,
    /// Outbound federation: discovery cache and S2S client.
    pub federation: crate::federation::Federation,
}

/// A row of the `users` table as needed to build a public [`User`].
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UserRow {
    pub id: i64,
    pub username: String,
    pub home_server: Option<String>,
    pub display_name: String,
}

impl AppState {
    pub fn user_from_row(&self, row: UserRow) -> User {
        let server = row
            .home_server
            .as_deref()
            .unwrap_or(&self.config.server_name);
        let handle = UserId::new(&row.username, server).unwrap_or_else(|_| {
            // Rows are validated on insert, so this only happens on corruption.
            tracing::error!(user_id = row.id, "stored user has an invalid handle");
            UserId::new("invalid", &self.config.server_name).expect("static id is valid")
        });
        User {
            id: Snowflake(row.id as u64),
            handle,
            display_name: row.display_name,
        }
    }
}

/// Converts a Snowflake to the signed representation stored in Postgres.
pub fn db_id(id: Snowflake) -> i64 {
    id.0 as i64
}

/// Converts a stored id back to a Snowflake.
pub fn sf(id: i64) -> Snowflake {
    Snowflake(id as u64)
}
