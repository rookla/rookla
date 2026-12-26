//! Guild icons.
//!
//! Members with MANAGE_GUILD upload an icon (PNG, JPEG, GIF or WebP, same
//! size limit as avatars) to the guild's server. Members load it from there
//! with that server's token: `GET /guilds/{id}/icon/{hash}`, which answers
//! 404 to non-members like every other guild resource (except for public
//! guilds, whose icons the directory shows). A new image gets a
//! new hash, so responses are cached for good (privately).

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::response::Response;
use axum::Json;
use rookla_proto::api::{limits, Guild};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use sqlx::AssertSqlSafe;

use super::attachments::UploadSlot;
use super::avatars::{cached_image, prepare_image, unreadable, valid_hash};
use super::{guild_access, GuildRow, GUILD_COLUMNS};
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, AppState};

pub(super) fn key(guild_id: Snowflake, hash: &str) -> String {
    format!("guildicons/{}/{hash}", db_id(guild_id))
}

fn no_icon() -> ApiError {
    ApiError::not_found("icon")
}

/// Removes a stored icon; failures only leave an orphaned blob behind.
async fn delete_blob(state: &AppState, guild_id: Snowflake, hash: &str) {
    if let Err(e) = state.storage.delete(&key(guild_id, hash)).await {
        tracing::warn!(error = %e, %guild_id, "deleting guild icon failed");
    }
}

/// Deletes an icon's file unless it is (again) the current one.
async fn drop_replaced(state: &AppState, guild_id: Snowflake, hash: &str) {
    let dropped = async {
        let mut tx = state.db.begin().await?;
        let current: Option<Option<String>> =
            sqlx::query_scalar("SELECT icon_hash FROM guilds WHERE id = $1 FOR UPDATE")
                .bind(db_id(guild_id))
                .fetch_optional(&mut *tx)
                .await?;
        if current.flatten().as_deref() != Some(hash) {
            delete_blob(state, guild_id, hash).await;
        }
        tx.commit().await
    };
    if let Err(e) = dropped.await {
        tracing::warn!(error = %e, %guild_id, "deleting an old guild icon failed");
    }
}

/// Stores the image, sets the icon hash, tells members and drops the previous image.
async fn set_hash(
    state: &AppState,
    guild_id: Snowflake,
    me: Snowflake,
    new: Option<(&str, Bytes)>,
) -> ApiResult<Guild> {
    let hash = new.as_ref().map(|(hash, _)| *hash);
    let mut tx = state.db.begin().await?;
    let old: Option<String> =
        sqlx::query_scalar("SELECT icon_hash FROM guilds WHERE id = $1 FOR UPDATE")
            .bind(db_id(guild_id))
            .fetch_one(&mut *tx)
            .await?;
    if let Some((hash, data)) = new {
        state
            .storage
            .put(&key(guild_id, hash), data, "application/octet-stream")
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "storing guild icon failed");
                ApiError::internal()
            })?;
    }
    let row: GuildRow = sqlx::query_as(AssertSqlSafe(format!(
        "UPDATE guilds SET icon_hash = $2 WHERE id = $1 RETURNING {GUILD_COLUMNS}"
    )))
    .bind(db_id(guild_id))
    .bind(hash)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    let guild = Guild::from(row);
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::GuildUpdate(guild.clone()),
    );
    // After the event: by then somebody may have changed the guild again.
    if let Some(old) = old {
        drop_replaced(state, guild_id, &old).await;
    }
    crate::audit::record(
        state,
        guild_id,
        me,
        crate::audit::action::GUILD_UPDATE,
        None,
        &[("icon", if hash.is_some() { "set" } else { "removed" })],
    )
    .await;
    Ok(guild)
}

/// `PUT /guilds/{id}/icon` (body: the image)
pub async fn upload(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    body: Body,
) -> ApiResult<Json<Guild>> {
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_GUILD)?;
    state.rate_limit(&format!("upload:{me}"), state.config.limits.uploads)?;
    let _slot = UploadSlot::take(me)?;
    let (data, hash) = prepare_image(
        body,
        "guild icons",
        state.config.uploads.avatar_max_bytes as usize,
        limits::AVATAR_SIDE_MAX,
    )
    .await?;
    Ok(Json(
        set_hash(&state, guild_id, me, Some((&hash, data))).await?,
    ))
}

/// `DELETE /guilds/{id}/icon`
pub async fn remove(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
) -> ApiResult<Json<Guild>> {
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_GUILD)?;
    Ok(Json(set_hash(&state, guild_id, me, None).await?))
}

/// `GET /guilds/{id}/icon/{hash}` (members only, anyone for public guilds:
/// the directory shows them)
pub async fn get(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, hash)): Path<(Snowflake, String)>,
) -> ApiResult<Response> {
    let guild: Option<(Option<String>, bool)> =
        sqlx::query_as("SELECT icon_hash, public FROM guilds WHERE id = $1")
            .bind(db_id(guild_id))
            .fetch_optional(&state.db)
            .await?;
    let Some((current, public)) = guild else {
        return Err(ApiError::not_found("guild"));
    };
    if !public {
        guild_access(&state.db, guild_id, me).await?;
    }
    if !valid_hash(&hash) {
        return Err(no_icon());
    }
    if current.as_deref() != Some(hash.as_str()) {
        return Err(no_icon());
    }
    let bytes = state
        .storage
        .get_bytes(
            &key(guild_id, &hash),
            state.config.uploads.avatar_max_bytes as usize,
        )
        .await
        .map_err(|e| unreadable(e, no_icon()))?;
    cached_image(bytes, "private, max-age=31536000, immutable").ok_or_else(no_icon)
}
