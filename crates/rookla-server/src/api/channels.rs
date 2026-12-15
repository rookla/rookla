//! Guild text and voice channels.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{
    limits, Channel, ChannelKind, ChannelPlacement, CreateChannelRequest, OverwriteKind,
    SetOverwriteRequest, UpdateChannelRequest,
};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use sqlx::{AssertSqlSafe, PgConnection};

use super::perms::{TARGET_MEMBER, TARGET_ROLE};
use super::{
    channel_access, channel_access_locked, guild_access, load_channel, ChannelAccess, ChannelRow,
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

/// A voice channel's audio bitrate in kbps: 0 means the client default.
fn normalize_bitrate(raw: u16) -> ApiResult<Option<i16>> {
    match raw {
        0 => Ok(None),
        n if (limits::VOICE_BITRATE_MIN..=limits::VOICE_BITRATE_MAX).contains(&n) => {
            Ok(Some(n as i16))
        }
        _ => Err(ApiError::bad_request(
            "invalid_field",
            "bitrate is out of range",
        )),
    }
}

fn voice_only() -> ApiError {
    ApiError::bad_request(
        "invalid_field",
        "only voice channels have a user limit or bitrate",
    )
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
    let bitrate = match req.bitrate {
        Some(n) if n > 0 && kind != KIND_VOICE => return Err(voice_only()),
        Some(n) => normalize_bitrate(n)?,
        None => None,
    };
    if let Some(category) = req.category_id {
        check_categories(&state, guild_id, &[db_id(category)]).await?;
    }

    // At the end of its category (or of the uncategorized channels).
    let row: ChannelRow = sqlx::query_as(AssertSqlSafe(format!(
        "INSERT INTO channels (id, kind, guild_id, name, topic, position, user_limit, category_id, bitrate)
         VALUES ($1, $2, $3, $4, $5,
                 (SELECT COALESCE(max(position) + 1, 0) FROM channels
                  WHERE guild_id = $3 AND category_id IS NOT DISTINCT FROM $7),
                 $6, $7, $8)
         RETURNING {CHANNEL_COLUMNS}"
    )))
    .bind(db_id(state.ids.next()))
    .bind(kind)
    .bind(db_id(guild_id))
    .bind(name)
    .bind(topic)
    .bind(user_limit)
    .bind(req.category_id.map(db_id))
    .bind(bitrate)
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

/// Fails with 404 unless every id is a category of the guild.
async fn check_categories(state: &AppState, guild_id: Snowflake, ids: &[i64]) -> ApiResult<()> {
    let found: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM channel_categories WHERE guild_id = $1 AND id = ANY($2)",
    )
    .bind(db_id(guild_id))
    .bind(ids)
    .fetch_one(&state.db)
    .await?;
    if found as usize == ids.len() {
        Ok(())
    } else {
        Err(ApiError::not_found("category"))
    }
}

/// `PATCH /guilds/{id}/channels`: moves channels (position and category).
///
/// Clients send the new placement of the visible channels they reorder;
/// channels they can't see keep theirs. Needs MANAGE_CHANNELS in every
/// listed channel; channels the caller can't see are 404.
pub async fn place(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Json(req): Json<Vec<ChannelPlacement>>,
) -> ApiResult<Json<Vec<Channel>>> {
    let access = guild_access(&state.db, guild_id, me).await?;
    if req.len() > limits::CHANNEL_MOVE_MAX {
        return Err(ApiError::bad_request(
            "invalid_field",
            format!("at most {} channels at once", limits::CHANNEL_MOVE_MAX),
        ));
    }
    let mut ids: Vec<Snowflake> = req.iter().map(|p| p.id).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() != req.len() {
        return Err(ApiError::bad_request(
            "invalid_field",
            "each channel may be listed once",
        ));
    }
    let visible = super::visible_channels(&state, guild_id, me, access).await?;
    for placement in &req {
        let channel = visible
            .iter()
            .find(|c| c.id == placement.id)
            .ok_or_else(|| ApiError::not_found("channel"))?;
        let perms = channel.my_permissions.unwrap_or(access.permissions);
        if !perms.has(Permissions::MANAGE_CHANNELS) {
            return Err(ApiError::forbidden());
        }
    }
    let mut categories: Vec<i64> = req
        .iter()
        .filter_map(|p| p.category_id.map(db_id))
        .collect();
    categories.sort_unstable();
    categories.dedup();
    check_categories(&state, guild_id, &categories).await?;

    let mut tx = state.db.begin().await?;
    let mut rows = Vec::new();
    for placement in &req {
        let row: Option<ChannelRow> = sqlx::query_as(AssertSqlSafe(format!(
            "UPDATE channels SET position = $3, category_id = $4
             WHERE id = $1 AND guild_id = $2
               AND (position <> $3 OR category_id IS DISTINCT FROM $4)
             RETURNING {CHANNEL_COLUMNS}"
        )))
        .bind(db_id(placement.id))
        .bind(db_id(guild_id))
        .bind(placement.position)
        .bind(placement.category_id.map(db_id))
        .fetch_optional(&mut *tx)
        .await?;
        rows.extend(row);
    }
    tx.commit().await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut channel = load_channel(&state, row).await?;
        state.bus.publish(
            Topic::Guild(guild_id),
            ServerEvent::ChannelUpdate(channel.clone()),
        );
        channel.my_permissions = visible
            .iter()
            .find(|c| c.id == channel.id)
            .and_then(|c| c.my_permissions);
        out.push(channel);
    }
    if !out.is_empty() {
        crate::audit::record(
            &state,
            guild_id,
            me,
            crate::audit::action::CHANNEL_UPDATE,
            None,
            &[("moved", &out.len().to_string())],
        )
        .await;
    }
    Ok(Json(out))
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
    let (set_bitrate, bitrate) = match req.bitrate {
        Some(n) if n > 0 && current.kind != KIND_VOICE => return Err(voice_only()),
        Some(n) => (true, normalize_bitrate(n)?),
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
                             user_limit = CASE WHEN $6 THEN $7 ELSE user_limit END,
                             bitrate = CASE WHEN $8 THEN $9 ELSE bitrate END
         WHERE id = $1 RETURNING {CHANNEL_COLUMNS}"
    )))
    .bind(db_id(channel_id))
    .bind(name)
    .bind(set_topic)
    .bind(topic)
    .bind(req.position)
    .bind(set_limit)
    .bind(user_limit)
    .bind(set_bitrate)
    .bind(bitrate)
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
/// and members below their highest role, and can only change permissions
/// they have in this channel (including bits of the overwrite replaced).
pub async fn set_overwrite(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((channel_id, target_id)): Path<(Snowflake, Snowflake)>,
    Json(req): Json<SetOverwriteRequest>,
) -> ApiResult<Json<Channel>> {
    // Read, authorize and write under the channel lock, so the decision
    // still holds when the write happens (also if there was no row yet).
    let mut tx = state.db.begin().await?;
    let ctx = overwrite_access(&mut tx, channel_id, me).await?;
    let kind = match req.kind {
        OverwriteKind::Role => {
            let position: i32 =
                sqlx::query_scalar("SELECT position FROM roles WHERE id = $1 AND guild_id = $2")
                    .bind(db_id(target_id))
                    .bind(db_id(ctx.guild_id))
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or_else(|| ApiError::not_found("role"))?;
            if position >= ctx.guild.top_position {
                return Err(ApiError::forbidden());
            }
            TARGET_ROLE
        }
        OverwriteKind::Member => {
            let rank = member_rank(&mut tx, ctx.guild_id, target_id)
                .await?
                .ok_or_else(|| ApiError::not_found("member"))?;
            ctx.check_member_rank(me, rank)?;
            TARGET_MEMBER
        }
    };

    let deny = req.deny.0 & Permissions::CHANNEL_SCOPED.0;
    // Deny wins if a bit is in both sets.
    let allow = req.allow.0 & Permissions::CHANNEL_SCOPED.0 & !deny;
    // Replacing an overwrite also undoes the bits it set.
    let previous: Option<(i64, i64)> = sqlx::query_as(
        "SELECT allow, deny FROM channel_overwrites WHERE channel_id = $1 AND target_id = $2",
    )
    .bind(db_id(channel_id))
    .bind(db_id(target_id))
    .fetch_optional(&mut *tx)
    .await?;
    let previous = previous.map_or(0, |(a, d)| (a | d) as u64);
    ctx.check_bits(allow | deny | previous)?;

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
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let (allow_s, deny_s) = (allow.to_string(), deny.to_string());
    crate::audit::record(
        &state,
        ctx.guild_id,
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
    respond_with_channel(&state, ctx.row, ctx.guild_id, me).await
}

pub async fn delete_overwrite(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((channel_id, target_id)): Path<(Snowflake, Snowflake)>,
) -> ApiResult<Json<Channel>> {
    // Same channel lock as `set_overwrite`.
    let mut tx = state.db.begin().await?;
    let ctx = overwrite_access(&mut tx, channel_id, me).await?;
    let existing: Option<(i16, i64, i64)> = sqlx::query_as(
        "SELECT target_kind, allow, deny FROM channel_overwrites WHERE channel_id = $1 AND target_id = $2",
    )
    .bind(db_id(channel_id))
    .bind(db_id(target_id))
    .fetch_optional(&mut *tx)
    .await?;
    let Some((kind, allow, deny)) = existing else {
        return Err(ApiError::not_found("overwrite"));
    };
    // Removing an overwrite changes the same bits as setting it did.
    if kind == TARGET_ROLE {
        let position: Option<i32> = sqlx::query_scalar("SELECT position FROM roles WHERE id = $1")
            .bind(db_id(target_id))
            .fetch_optional(&mut *tx)
            .await?;
        if position.is_some_and(|p| p >= ctx.guild.top_position) {
            return Err(ApiError::forbidden());
        }
    } else if let Some(rank) = member_rank(&mut tx, ctx.guild_id, target_id).await? {
        // Overwrites of members who left can be cleaned up by anyone allowed.
        ctx.check_member_rank(me, rank)?;
    }
    ctx.check_bits((allow | deny) as u64)?;
    sqlx::query("DELETE FROM channel_overwrites WHERE channel_id = $1 AND target_id = $2")
        .bind(db_id(channel_id))
        .bind(db_id(target_id))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    crate::audit::record(
        &state,
        ctx.guild_id,
        me,
        crate::audit::action::OVERWRITE_DELETE,
        Some(target_id),
        &[("channel", &channel_id.to_string())],
    )
    .await;
    respond_with_channel(&state, ctx.row, ctx.guild_id, me).await
}

/// The caller's standing for an overwrite edit.
struct OverwriteContext {
    row: ChannelRow,
    guild_id: Snowflake,
    /// Guild-level access: MANAGE_ROLES and the role hierarchy.
    guild: GuildAccess,
    /// Permissions in this channel, after overwrites.
    channel: Permissions,
}

impl OverwriteContext {
    /// No escalation: only bits the caller has in this channel can change.
    fn check_bits(&self, touched: u64) -> ApiResult<()> {
        let touched = touched & Permissions::CHANNEL_SCOPED.0;
        if self.guild.permissions.has(Permissions::ADMINISTRATOR) || touched & !self.channel.0 == 0
        {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }

    /// Member targets must rank below the caller, which also rules out
    /// overwrites on oneself. The owner is exempt.
    fn check_member_rank(&self, me: Snowflake, rank: i32) -> ApiResult<()> {
        if self.guild.owner_id == me || rank < self.guild.top_position {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }
}

/// Checks MANAGE_ROLES in the channel's guild (at guild level: overwrites
/// never grant MANAGE_ROLES) and returns the caller's access. Locks the
/// channel row until `conn`'s transaction ends.
async fn overwrite_access(
    conn: &mut PgConnection,
    channel_id: Snowflake,
    me: Snowflake,
) -> ApiResult<OverwriteContext> {
    let (row, access) = channel_access_locked(&mut *conn, channel_id, me).await?;
    let ChannelAccess::Guild { guild_id, access } = access else {
        return Err(ApiError::bad_request(
            "invalid_channel",
            "DM channels have no overwrites",
        ));
    };
    let guild = guild_access(&mut *conn, guild_id, me)
        .await?
        .require(Permissions::MANAGE_ROLES)?;
    Ok(OverwriteContext {
        row,
        guild_id,
        guild,
        channel: access.permissions,
    })
}

/// A member's highest role position (`i32::MAX` for the owner), or `None`
/// if the user is not a member.
async fn member_rank(
    conn: &mut PgConnection,
    guild_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<Option<i32>> {
    match guild_access(&mut *conn, guild_id, user_id).await {
        Ok(access) => Ok(Some(access.top_position)),
        Err(err) if err.status == StatusCode::NOT_FOUND => Ok(None),
        Err(err) => Err(err),
    }
}

/// Publishes CHANNEL_UPDATE and returns the channel as seen by `me`
/// (`my_permissions` is `None` if the change hid it from them).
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
    channel.my_permissions = my_channel_permissions(state, channel.id, me).await;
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
