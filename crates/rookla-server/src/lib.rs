//! Rookla server library. The binary in `main.rs` only wires it up, which
//! lets integration tests build the full application in-process.

pub mod api;
pub mod audit;
pub mod auth;
pub mod config;
pub mod error;
pub mod events;
pub mod federation;
pub mod gateway;
pub mod guard;
pub mod ids;
pub mod keys;
pub mod metadata;
pub mod presence;
pub mod previews;
pub mod push;
pub mod ratelimit;
pub mod routes;
pub mod state;
pub mod storage;
pub mod thumbnails;
pub mod voice;

use std::sync::Arc;

use anyhow::{Context, Result};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

use crate::auth::tokens::TokenService;
use crate::config::Config;
use crate::events::EventBus;
use crate::ids::IdGenerator;
use crate::keys::ServerKey;
use crate::state::AppState;

/// Embedded database migrations from `/migrations`.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

/// Connects to the database, runs migrations and builds the state.
pub async fn init(config: Config) -> Result<Arc<AppState>> {
    let key = ServerKey::load_or_generate(&config.data_dir)?;
    let db = PgPoolOptions::new()
        .max_connections(20)
        // Fail fast when the pool is exhausted instead of piling up requests.
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&config.database_url)
        .await
        .context("connecting to database")?;
    MIGRATOR.run(&db).await.context("running migrations")?;
    let state = build_state(config, key, db)?;
    let last: Option<i64> = sqlx::query_scalar(
        "SELECT GREATEST((SELECT max(id) FROM attachments), (SELECT max(id) FROM messages),
                         (SELECT max(id) FROM users), (SELECT max(id) FROM channels))",
    )
    .fetch_one(&state.db)
    .await
    .context("looking up the last id")?;
    if let Some(last) = last {
        state.ids.start_after(state::sf(last));
    }
    let ended = federation::end_denied_sessions(&state)
        .await
        .map_err(|e| anyhow::anyhow!("ending denied sessions: {}", e.message))?;
    if ended > 0 {
        tracing::info!(
            ended,
            "ended sessions of servers we no longer federate with"
        );
    }
    load_guard(&state).await?;
    let recertified = api::e2ee::recertify_devices(&state)
        .await
        .map_err(|e| anyhow::anyhow!("re-certifying devices: {}", e.message))?;
    if recertified > 0 {
        tracing::info!(
            devices = recertified,
            "re-certified devices with the new signing key"
        );
    }
    let repaired = api::privacy::repair_dm_blocks(&state)
        .await
        .map_err(|e| anyhow::anyhow!("applying blocks to DMs: {}", e.message))?;
    if repaired > 0 {
        tracing::info!(repaired, "closed DMs with blocked users");
    }
    // Not worth refusing to start for; the next start tries again.
    if let Err(e) = api::decorations::seed(&state).await {
        tracing::warn!(error = %e.message, "adding built-in decorations failed");
    }
    // The image cache of older versions, which had no limit.
    if let Err(e) = state.storage.delete_folder("avatarcache").await {
        tracing::warn!(error = %e, "removing the old image cache failed");
    }
    voice::spawn_background(state.clone());
    federation::outbox::spawn_background(state.clone());
    federation::cleanup::spawn_background(state.clone());
    api::attachments::spawn_background(state.clone());
    api::admin::spawn_background(state.clone());
    api::e2ee::spawn_background(state.clone());
    api::auth::spawn_background(state.clone());
    Ok(state)
}

/// Builds the state from already prepared parts (used by tests).
/// Fills the session guard from the database: suspended users and
/// revocations whose tokens may not have expired yet. Runs on start,
/// before the server accepts requests.
pub async fn load_guard(state: &AppState) -> Result<()> {
    let suspended: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM users WHERE suspended_at IS NOT NULL")
            .fetch_all(&state.db)
            .await
            .context("loading suspended users")?;
    state
        .guard
        .load_suspended(suspended.into_iter().map(state::sf));
    let revoked = guard::load_persisted_revoked(&state.db)
        .await
        .context("loading revoked sessions")?;
    state.guard.load_revoked(revoked);
    Ok(())
}

pub fn build_state(config: Config, key: ServerKey, db: PgPool) -> Result<Arc<AppState>> {
    let tokens = TokenService::new(key.signing_key(), &config.server_name)?;
    let voice = config.voice.clone().map(voice::Voice::new);
    let config_storage = config.storage.clone();
    Ok(Arc::new(AppState {
        ids: IdGenerator::new(config.worker_id),
        config,
        key,
        db,
        tokens,
        bus: EventBus::new(),
        guard: guard::Guard::new(),
        presence: presence::PresenceTracker::default(),
        limiter: Box::new(ratelimit::MemoryLimiter::default()),
        federation: federation::Federation::new(),
        voice,
        storage: storage::Storage::new(&config_storage)?,
    }))
}
