//! Guild text and voice channels.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{
    limits, Channel, ChannelKind, CreateChannelRequest, OverwriteKind, SetOverwriteRequest,
    UpdateChannelRequest,
};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use sqlx::AssertSqlSafe;

use super::perms::{TARGET_MEMBER, TARGET_ROLE};
use super::{
    channel_access, guild_access, load_channel, load_member, ChannelAccess, ChannelRow,
    GuildAccess, CHANNEL_COLUMNS, KIND_TEXT, KIND_VOICE,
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

/// A voice channel's user limit: 0 means none.
fn normalize_user_limit(raw: u16) -> ApiResult<Option<i16>> {
    match raw {
        0 => Ok(None),
        n if n <= limits::VOICE_USER_LIMIT_MAX => Ok(Some(n as i16)),
        _ => Err(ApiError::bad_request(
            "invalid_field",
            "user_limit is out of range",
        )),
    }
}

fn voice_only() -> ApiError {
    ApiError::bad_request("invalid_field", "only voice channels have a user limit")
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
    let kind = match req.kind.unwrap_or(ChannelKind::Text) {
        ChannelKind::Text => KIND_TEXT,
        ChannelKind::Voice => KIND_VOICE,
        ChannelKind::Dm => {
            return Err(ApiError::bad_request(
                "invalid_field",
                "kind must be text or voice",
            ))
        }
    };
    let user_limit = match req.user_limit {
        Some(n) if n > 0 && kind != KIND_VOICE => return Err(voice_only()),
        Some(n) => normalize_user_limit(n)?,
        None => None,
    };

    let row: ChannelRow = sqlx::query_as(AssertSqlSafe(format!(
        "INSERT INTO channels (id, kind, guild_id, name, topic, position, user_limit)
         VALUES ($1, $2, $3, $4, $5,
                 (SELECT COALESCE(max(position) + 1, 0) FROM channels WHERE guild_id = $3), $6)
         RETURNING {CHANNEL_COLUMNS}"
    )))
    .bind(db_id(state.ids.next()))
    .bind(kind)
    .bind(db_id(guild_id))
    .bind(name)
    .bind(topic)
    .bind(user_limit)
    .fetch_one(&state.db)
    .await?;

    let mut channel = load_channel(&state, row).await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::ChannelCreate(channel.clone()),
    );
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::CHANNEL_CREATE,
        Some(channel.id),
        &[("name", channel.name.as_deref().unwrap_or(""))],
    )
    .await;
    channel.my_permissions = my_channel_permissions(&state, channel.id, me).await;
    Ok((StatusCode::CREATED, Json(channel)))
}

pub async fn update(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
    Json(req): Json<UpdateChannelRequest>,
) -> ApiResult<Json<Channel>> {
    let (current, access) = channel_access(&state, channel_id, me).await?;
    let ChannelAccess::Guild { guild_id, access } = access else {
        return Err(ApiError::bad_request(
            "invalid_channel",
            "DM channels cannot be edited",
        ));
    };
    access.require(Permissions::MANAGE_CHANNELS)?;
    let (set_limit, user_limit) = match req.user_limit {
        Some(n) if n > 0 && current.kind != KIND_VOICE => return Err(voice_only()),
        Some(n) => (true, normalize_user_limit(n)?),
        None => (false, None),
    };
    let name = req.name.as_deref().map(normalize_name).transpose()?;
    // An empty topic clears it.
    let (set_topic, topic) = match req.topic.as_deref() {
        Some(t) => (true, normalize_topic(Some(t))?),
        None => (false, None),
    };

    let row: ChannelRow = sqlx::query_as(AssertSqlSafe(format!(
        "UPDATE channels SET name = COALESCE($2, name),
                             topic = CASE WHEN $3 THEN $4 ELSE topic END,
                             position = COALESCE($5, position),
                             user_limit = CASE WHEN $6 THEN $7 ELSE user_limit END
         WHERE id = $1 RETURNING {CHANNEL_COLUMNS}"
    )))
    .bind(db_id(channel_id))
    .bind(name)
    .bind(set_topic)
    .bind(topic)
    .bind(req.position)
    .bind(set_limit)
    .bind(user_limit)
    .fetch_one(&state.db)
    .await?;

    let mut channel = load_channel(&state, row).await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::ChannelUpdate(channel.clone()),
    );
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::CHANNEL_UPDATE,
        Some(channel.id),
        &[("name", channel.name.as_deref().unwrap_or(""))],
    )
    .await;
    channel.my_permissions = my_channel_permissions(&state, channel.id, me).await;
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
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::CHANNEL_DELETE,
        Some(channel_id),
        &[],
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Creates or replaces a permission overwrite in a guild channel.
///
/// Requires MANAGE_ROLES. Like role edits, non-owners can only target roles
/// below their highest role and only allow or deny permissions they have.
pub async fn set_overwrite(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((channel_id, target_id)): Path<(Snowflake, Snowflake)>,
    Json(req): Json<SetOverwriteRequest>,
) -> ApiResult<Json<Channel>> {
    let (row, guild_id, access) = overwrite_access(&state, channel_id, me).await?;
    let kind = match req.kind {
        OverwriteKind::Role => {
            let position: i32 =
                sqlx::query_scalar("SELECT position FROM roles WHERE id = $1 AND guild_id = $2")
                    .bind(db_id(target_id))
                    .bind(db_id(guild_id))
                    .fetch_optional(&state.db)
                    .await?
                    .ok_or_else(|| ApiError::not_found("role"))?;
            if position >= access.top_position {
                return Err(ApiError::forbidden());
            }
            TARGET_ROLE
        }
        OverwriteKind::Member => {
            load_member(&state, guild_id, target_id).await?;
            TARGET_MEMBER
        }
    };

    let deny = req.deny.0 & Permissions::CHANNEL_SCOPED.0;
    // Deny wins if a bit is in both sets.
    let allow = req.allow.0 & Permissions::CHANNEL_SCOPED.0 & !deny;
    let touched = Permissions(allow | deny);
    if !access.permissions.has(Permissions::ADMINISTRATOR) && touched.0 & !access.permissions.0 != 0
    {
        return Err(ApiError::forbidden());
    }

    sqlx::query(
        "INSERT INTO channel_overwrites (channel_id, target_id, target_kind, allow, deny)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (channel_id, target_id)
         DO UPDATE SET target_kind = EXCLUDED.target_kind, allow = EXCLUDED.allow, deny = EXCLUDED.deny",
    )
    .bind(db_id(channel_id))
    .bind(db_id(target_id))
    .bind(kind)
    .bind(allow as i64)
    .bind(deny as i64)
    .execute(&state.db)
    .await?;

    let (allow_s, deny_s) = (allow.to_string(), deny.to_string());
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::OVERWRITE_SET,
        Some(target_id),
        &[
            ("channel", &channel_id.to_string()),
            ("allow", &allow_s),
            ("deny", &deny_s),
        ],
    )
    .await;
    respond_with_channel(&state, row, guild_id, me).await
}

pub async fn delete_overwrite(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((channel_id, target_id)): Path<(Snowflake, Snowflake)>,
) -> ApiResult<Json<Channel>> {
    let (row, guild_id, access) = overwrite_access(&state, channel_id, me).await?;
    let existing: Option<(i16, i64, i64)> = sqlx::query_as(
        "SELECT target_kind, allow, deny FROM channel_overwrites WHERE channel_id = $1 AND target_id = $2",
    )
    .bind(db_id(channel_id))
    .bind(db_id(target_id))
    .fetch_optional(&state.db)
    .await?;
    let Some((kind, allow, deny)) = existing else {
        return Err(ApiError::not_found("overwrite"));
    };
    // Removing an overwrite changes the same bits as setting it did.
    if kind == TARGET_ROLE {
        let position: Option<i32> = sqlx::query_scalar("SELECT position FROM roles WHERE id = $1")
            .bind(db_id(target_id))
            .fetch_optional(&state.db)
            .await?;
        if position.is_some_and(|p| p >= access.top_position) {
            return Err(ApiError::forbidden());
        }
    }
    let touched = (allow | deny) as u64;
    if !access.permissions.has(Permissions::ADMINISTRATOR) && touched & !access.permissions.0 != 0 {
        return Err(ApiError::forbidden());
    }
    sqlx::query("DELETE FROM channel_overwrites WHERE channel_id = $1 AND target_id = $2")
        .bind(db_id(channel_id))
        .bind(db_id(target_id))
        .execute(&state.db)
        .await?;
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::OVERWRITE_DELETE,
        Some(target_id),
        &[("channel", &channel_id.to_string())],
    )
    .await;
    respond_with_channel(&state, row, guild_id, me).await
}

/// Checks MANAGE_ROLES in the channel's guild and returns the guild-level
/// access (overwrites never grant MANAGE_ROLES, so guild level is correct).
async fn overwrite_access(
    state: &AppState,
    channel_id: Snowflake,
    me: Snowflake,
) -> ApiResult<(ChannelRow, Snowflake, GuildAccess)> {
    let (row, access) = channel_access(state, channel_id, me).await?;
    let ChannelAccess::Guild { guild_id, .. } = access else {
        return Err(ApiError::bad_request(
            "invalid_channel",
            "DM channels have no overwrites",
        ));
    };
    let access = guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_ROLES)?;
    Ok((row, guild_id, access))
}

/// Publishes CHANNEL_UPDATE and returns the channel as seen by `me`.
async fn respond_with_channel(
    state: &AppState,
    row: ChannelRow,
    guild_id: Snowflake,
    me: Snowflake,
) -> ApiResult<Json<Channel>> {
    let mut channel = load_channel(state, row).await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::ChannelUpdate(channel.clone()),
    );
    let (_, access) = channel_access(state, channel.id, me).await?;
    if let ChannelAccess::Guild { access, .. } = access {
        channel.my_permissions = Some(access.permissions);
    }
    Ok(Json(channel))
}

/// The requester's permissions in a channel, if they can see it.
async fn my_channel_permissions(
    state: &AppState,
    channel_id: Snowflake,
    me: Snowflake,
) -> Option<Permissions> {
    match channel_access(state, channel_id, me).await {
        Ok((_, ChannelAccess::Guild { access, .. })) => Some(access.permissions),
        _ => None,
    }
}
