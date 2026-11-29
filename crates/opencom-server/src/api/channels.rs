//! Guild text channels.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use opencom_proto::api::{limits, Channel, CreateChannelRequest, UpdateChannelRequest};
use opencom_proto::gateway::ServerEvent;
use opencom_proto::{Permissions, Snowflake};

use super::{
    channel_access, guild_access, load_channel, ChannelAccess, ChannelRow, CHANNEL_COLUMNS,
    KIND_TEXT,
};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, AppState};

/// Channel names are lowercase, without spaces, like `off-topic`.
fn normalize_name(raw: &str) -> ApiResult<String> {
    let name = validate_text(raw, limits::CHANNEL_NAME_MAX, "name")?
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-");
    Ok(name)
}

fn normalize_topic(raw: Option<&str>) -> ApiResult<Option<String>> {
    match raw {
        Some(t) if !t.trim().is_empty() => {
            Ok(Some(validate_text(t, limits::CHANNEL_TOPIC_MAX, "topic")?))
        }
        _ => Ok(None),
    }
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Json(req): Json<CreateChannelRequest>,
) -> ApiResult<(StatusCode, Json<Channel>)> {
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_CHANNELS)?;
    let name = normalize_name(&req.name)?;
    let topic = normalize_topic(req.topic.as_deref())?;

    let row: ChannelRow = sqlx::query_as(&format!(
        "INSERT INTO channels (id, kind, guild_id, name, topic, position)
         VALUES ($1, $2, $3, $4, $5,
                 (SELECT COALESCE(max(position) + 1, 0) FROM channels WHERE guild_id = $3))
         RETURNING {CHANNEL_COLUMNS}"
    ))
    .bind(db_id(state.ids.next()))
    .bind(KIND_TEXT)
    .bind(db_id(guild_id))
    .bind(name)
    .bind(topic)
    .fetch_one(&state.db)
    .await?;

    let channel = load_channel(&state, row).await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::ChannelCreate(channel.clone()),
    );
    Ok((StatusCode::CREATED, Json(channel)))
}

pub async fn update(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Json(req): Json<UpdateChannelRequest>,
) -> ApiResult<Json<Channel>> {
    let (_, access) = channel_access(&state, channel_id, me).await?;
    let ChannelAccess::Guild { guild_id, access } = access else {
        return Err(ApiError::bad_request(
            "invalid_channel",
            "DM channels cannot be edited",
        ));
    };
    access.require(Permissions::MANAGE_CHANNELS)?;
    let name = req.name.as_deref().map(normalize_name).transpose()?;
    // An empty topic clears it.
    let (set_topic, topic) = match req.topic.as_deref() {
        Some(t) => (true, normalize_topic(Some(t))?),
        None => (false, None),
    };

    let row: ChannelRow = sqlx::query_as(&format!(
        "UPDATE channels SET name = COALESCE($2, name),
                             topic = CASE WHEN $3 THEN $4 ELSE topic END,
                             position = COALESCE($5, position)
         WHERE id = $1 RETURNING {CHANNEL_COLUMNS}"
    ))
    .bind(db_id(channel_id))
    .bind(name)
    .bind(set_topic)
    .bind(topic)
    .bind(req.position)
    .fetch_one(&state.db)
    .await?;

    let channel = load_channel(&state, row).await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::ChannelUpdate(channel.clone()),
    );
    Ok(Json(channel))
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    let (_, access) = channel_access(&state, channel_id, me).await?;
    let ChannelAccess::Guild { guild_id, access } = access else {
        return Err(ApiError::bad_request(
            "invalid_channel",
            "DM channels cannot be deleted",
        ));
    };
    access.require(Permissions::MANAGE_CHANNELS)?;
    sqlx::query("DELETE FROM channels WHERE id = $1")
        .bind(db_id(channel_id))
        .execute(&state.db)
        .await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::ChannelDelete {
            id: channel_id,
            guild_id: Some(guild_id),
        },
    );
    Ok(StatusCode::NO_CONTENT)
}
