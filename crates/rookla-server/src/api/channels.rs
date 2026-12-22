//! Guild text and voice channels.

use std::collections::{HashMap, HashSet};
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

use super::perms::{GuildOverwrites, MemberContext, OverwriteRow, TARGET_MEMBER, TARGET_ROLE};
use super::{
    channel_access, channel_access_locked, guild_access, load_channel, member_or_none,
    ChannelAccess, ChannelRow, GuildAccess, CHANNEL_COLUMNS, KIND_TEXT, KIND_VOICE,
};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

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
        let mut conn = state.db.acquire().await?;
        super::categories::access(&mut conn, guild_id, category, me)
            .await?
            .require(Permissions::MANAGE_CHANNELS)?;
    }

    let mut tx = state.db.begin().await?;
    // Concurrent creations wait, so the limit holds.
    super::categories::lock_layout(&mut tx, guild_id).await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM channels WHERE guild_id = $1")
        .bind(db_id(guild_id))
        .fetch_one(&mut *tx)
        .await?;
    if count as usize >= limits::CHANNELS_MAX {
        return Err(ApiError::bad_request(
            "too_many_channels",
            format!("a guild can have at most {} channels", limits::CHANNELS_MAX),
        ));
    }
    // At the end of its category (or of the uncategorized channels).
    let row: ChannelRow = sqlx::query_as(AssertSqlSafe(format!(
        "INSERT INTO channels (id, kind, guild_id, name, topic, position, user_limit, category_id, bitrate)
         VALUES ($1, $2, $3, $4, $5,
                 (SELECT LEAST(COALESCE(max(position), -1), {POSITION_MAX}) + 1 FROM channels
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
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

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

/// Far more than any guild has channels, far from overflowing.
pub const POSITION_MAX: i32 = 1_000_000;

fn clamp_position(position: i32) -> i32 {
    position.clamp(0, POSITION_MAX)
}

/// `PATCH /guilds/{id}/channels`: moves channels (position and category).
///
/// Clients send the new placement of the visible channels they reorder;
/// channels they can't see keep theirs. Needs MANAGE_CHANNELS in every
/// listed channel and in the category it moves to; channels and categories
/// the caller can't see are 404. A move that changes which permissions the
/// channel inherits is also an overwrite edit, with the same rules.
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

    let mut tx = state.db.begin().await?;
    super::categories::lock_layout(&mut tx, guild_id).await?;
    // Overwrite edits of these channels wait for the move (and vice versa).
    let ids: Vec<i64> = ids.iter().map(|id| db_id(*id)).collect();
    let current: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT id, category_id FROM channels WHERE guild_id = $1 AND id = ANY($2)
         ORDER BY id FOR NO KEY UPDATE",
    )
    .bind(db_id(guild_id))
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await?;
    let current: HashMap<_, _> = current.into_iter().collect();
    let overwrites = GuildOverwrites::load(&mut tx, guild_id).await?;
    let ctx = MemberContext::load(&mut *tx, guild_id, me, access).await?;
    for placement in &req {
        let id = db_id(placement.id);
        let perms = ctx.channel_permissions(overwrites.effective(id));
        let category = match current.get(&id) {
            Some(category) if perms.has(Permissions::VIEW_CHANNELS) => *category,
            _ => return Err(ApiError::not_found("channel")),
        };
        if !perms.has(Permissions::MANAGE_CHANNELS) {
            return Err(ApiError::forbidden());
        }
        let target = placement.category_id.map(db_id);
        if target == category {
            continue;
        }
        if let Some(target) = target {
            if !overwrites.category_visible(&ctx, target) {
                return Err(ApiError::not_found("category"));
            }
            if !ctx
                .channel_permissions(overwrites.effective(target))
                .has(Permissions::MANAGE_CHANNELS)
            {
                return Err(ApiError::forbidden());
            }
        }
        let editor = OverwriteContext {
            me,
            guild_id,
            guild: access,
            scope: perms,
        };
        let before = overwrites.effective(id);
        let after = overwrites.effective_in(id, target);
        editor.check_move(&mut tx, before, &after).await?;
    }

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
        .bind(clamp_position(placement.position))
        .bind(placement.category_id.map(db_id))
        .fetch_optional(&mut *tx)
        .await?;
        rows.extend(row);
    }
    tx.commit().await?;

    // Moving can change the caller's own permissions.
    let visible = super::visible_channels(&state, guild_id, me, access).await?;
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
    .bind(req.position.map(clamp_position))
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
    let (row, ctx) = overwrite_access(&mut tx, channel_id, me).await?;
    let kind = ctx.check_new_target(&mut tx, req.kind, target_id).await?;

    let (allow, deny) = overwrite_bits(&req);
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
    respond_with_channel(&state, row, ctx.guild_id, me).await
}

pub async fn delete_overwrite(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((channel_id, target_id)): Path<(Snowflake, Snowflake)>,
) -> ApiResult<Json<Channel>> {
    // Same channel lock as `set_overwrite`.
    let mut tx = state.db.begin().await?;
    let (row, ctx) = overwrite_access(&mut tx, channel_id, me).await?;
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
    ctx.check_target(&mut tx, kind, target_id).await?;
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
    respond_with_channel(&state, row, ctx.guild_id, me).await
}

/// The allow and deny bits of a request, limited to channel-scoped ones.
/// Deny wins if a bit is in both sets.
pub(super) fn overwrite_bits(req: &SetOverwriteRequest) -> (u64, u64) {
    let deny = req.deny.0 & Permissions::CHANNEL_SCOPED.0;
    let allow = req.allow.0 & Permissions::CHANNEL_SCOPED.0 & !deny;
    (allow, deny)
}

/// The caller's standing for an overwrite edit in a channel or category.
pub(super) struct OverwriteContext {
    pub me: Snowflake,
    pub guild_id: Snowflake,
    /// Guild-level access: MANAGE_ROLES and the role hierarchy.
    pub guild: GuildAccess,
    /// Permissions in this channel or category, after overwrites.
    pub scope: Permissions,
}

impl OverwriteContext {
    /// No escalation: only bits the caller has in this scope can change.
    pub fn check_bits(&self, touched: u64) -> ApiResult<()> {
        self.check_bits_in(touched, self.scope)
    }

    /// Like [`Self::check_bits`], against the caller's permissions in
    /// another channel the edit affects.
    pub fn check_bits_in(&self, touched: u64, mine: Permissions) -> ApiResult<()> {
        let touched = touched & Permissions::CHANNEL_SCOPED.0;
        if self.guild.permissions.has(Permissions::ADMINISTRATOR) || touched & !mine.0 == 0 {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }

    /// Member targets must rank below the caller, which also rules out
    /// overwrites on oneself. The owner is exempt.
    fn check_member_rank(&self, rank: i32) -> ApiResult<()> {
        if self.guild.owner_id == self.me || rank < self.guild.top_position {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }

    /// The target of an overwrite to set: an existing role or member that
    /// ranks below the caller. Returns the stored target kind.
    pub async fn check_new_target(
        &self,
        conn: &mut PgConnection,
        kind: OverwriteKind,
        target_id: Snowflake,
    ) -> ApiResult<i16> {
        match kind {
            OverwriteKind::Role => {
                let position: i32 = sqlx::query_scalar(
                    "SELECT position FROM roles WHERE id = $1 AND guild_id = $2",
                )
                .bind(db_id(target_id))
                .bind(db_id(self.guild_id))
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| ApiError::not_found("role"))?;
                if position >= self.guild.top_position {
                    return Err(ApiError::forbidden());
                }
                Ok(TARGET_ROLE)
            }
            OverwriteKind::Member => {
                let rank = member_rank(conn, self.guild_id, target_id)
                    .await?
                    .ok_or_else(|| ApiError::not_found("member"))?;
                self.check_member_rank(rank)?;
                Ok(TARGET_MEMBER)
            }
        }
    }

    /// The target of an existing overwrite must rank below the caller.
    /// Overwrites of members who left can be changed by anyone allowed.
    pub async fn check_target(
        &self,
        conn: &mut PgConnection,
        kind: i16,
        target_id: Snowflake,
    ) -> ApiResult<()> {
        if kind == TARGET_ROLE {
            let position: Option<i32> =
                sqlx::query_scalar("SELECT position FROM roles WHERE id = $1")
                    .bind(db_id(target_id))
                    .fetch_optional(&mut *conn)
                    .await?;
            if position.is_some_and(|p| p >= self.guild.top_position) {
                return Err(ApiError::forbidden());
            }
        } else if let Some(rank) = member_rank(conn, self.guild_id, target_id).await? {
            self.check_member_rank(rank)?;
        }
        Ok(())
    }

    /// Moving a channel to another category changes what it inherits: every
    /// difference must be one the caller could also make as an overwrite.
    async fn check_move(
        &self,
        conn: &mut PgConnection,
        before: &[OverwriteRow],
        after: &[OverwriteRow],
    ) -> ApiResult<()> {
        let bits = |rows: &[OverwriteRow], target: i64| {
            rows.iter()
                .find(|o| o.target_id == target)
                .map_or((0, 0), |o| (o.allow, o.deny))
        };
        let mut checked = HashSet::new();
        for row in before.iter().chain(after) {
            if !checked.insert(row.target_id) {
                continue;
            }
            let (old, new) = (bits(before, row.target_id), bits(after, row.target_id));
            let changed = ((old.0 ^ new.0) | (old.1 ^ new.1)) as u64;
            if changed == 0 {
                continue;
            }
            let allowed = match self.guild.require(Permissions::MANAGE_ROLES) {
                Ok(_) => self
                    .check_target(&mut *conn, row.target_kind, sf(row.target_id))
                    .await
                    .and_then(|()| self.check_bits(changed)),
                Err(err) => Err(err),
            };
            allowed.map_err(|err| {
                if err.status == StatusCode::FORBIDDEN {
                    ApiError::new(
                        StatusCode::FORBIDDEN,
                        "move_changes_permissions",
                        "the move would change channel permissions you can't edit",
                    )
                } else {
                    err
                }
            })?;
        }
        Ok(())
    }
}

/// Checks MANAGE_ROLES in the channel's guild (at guild level: overwrites
/// never grant MANAGE_ROLES) and returns the caller's access. Locks the
/// channel row until `conn`'s transaction ends.
async fn overwrite_access(
    conn: &mut PgConnection,
    channel_id: Snowflake,
    me: Snowflake,
) -> ApiResult<(ChannelRow, OverwriteContext)> {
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
    let ctx = OverwriteContext {
        me,
        guild_id,
        guild,
        scope: access.permissions,
    };
    Ok((row, ctx))
}

/// A member's highest role position (`i32::MAX` for the owner), or `None`
/// if the user is not a member.
async fn member_rank(
    conn: &mut PgConnection,
    guild_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<Option<i32>> {
    let access = member_or_none(guild_access(&mut *conn, guild_id, user_id).await)?;
    Ok(access.map(|a| a.top_position))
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
