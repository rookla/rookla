//! Shared application state.

use rookla_proto::api::User;
use rookla_proto::{Snowflake, UserId};
use sqlx::PgPool;

use crate::auth::tokens::TokenService;
use crate::config::Config;
use crate::error::{ApiError, ApiResult};
use crate::events::EventBus;
use crate::guard::Guard;
use crate::ids::IdGenerator;
use crate::keys::ServerKey;
use crate::ratelimit::{RateLimiter, Rule};

pub struct AppState {
    pub config: Config,
    pub key: ServerKey,
    pub db: PgPool,
    pub ids: IdGenerator,
    pub tokens: TokenService,
    pub bus: EventBus,
    pub guard: Guard,
    /// Online status per gateway connection.
    pub presence: crate::presence::PresenceTracker,
    pub limiter: Box<dyn RateLimiter>,
    /// Outbound federation: discovery cache and S2S client.
    pub federation: crate::federation::Federation,
    /// LiveKit connection; `None` when voice is not configured.
    pub voice: Option<crate::voice::Voice>,
    /// Attachments and avatars.
    pub storage: crate::storage::Storage,
}

/// A row of the `users` table as needed to build a public [`User`].
#[derive(Debug, Clone, Default, sqlx::FromRow)]
pub struct UserRow {
    pub id: i64,
    pub username: String,
    pub home_server: Option<String>,
    pub display_name: String,
    /// Selected where cheap; missing means "no avatar shown".
    #[sqlx(default)]
    pub avatar_hash: Option<String>,
    #[sqlx(default)]
    pub frame_hash: Option<String>,
    #[sqlx(default)]
    pub nameplate_hash: Option<String>,
}

impl AppState {
    /// Takes a token from the bucket `key` or fails with 429.
    pub fn rate_limit(&self, key: &str, rule: Rule) -> ApiResult<()> {
        if !self.config.limits.enabled {
            return Ok(());
        }
        self.limiter
            .check(key, rule)
            .map_err(ApiError::rate_limited)
    }

    /// Whether a local username belongs to a server operator.
    pub fn is_admin_username(&self, username: &str, home_server: Option<&str>) -> bool {
        home_server.is_none() && self.config.admins.iter().any(|a| a == username)
    }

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
            // Names stored before bidi controls were removed on input.
            display_name: if row.display_name.chars().any(crate::error::is_bidi_override) {
                crate::error::strip_bidi_overrides(&row.display_name)
            } else {
                row.display_name
            },
            avatar: row.avatar_hash,
            frame: row.frame_hash,
            nameplate: row.nameplate_hash,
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
