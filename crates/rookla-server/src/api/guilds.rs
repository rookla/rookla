//! Guild lifecycle and membership.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{
    limits, ChannelViewers, CreateGuildRequest, Guild, GuildDetail, Member, MemberQuery, PageQuery,
    PublicGuild, PublicGuildQuery, UpdateGuildRequest,
};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::moderation::PublicDirectorySettings;
use rookla_proto::{Permissions, Snowflake};
use sqlx::AssertSqlSafe;

use super::perms::GuildSnapshot;
use super::{
    guild_access, load_guild_detail, load_member, GuildRow, MemberRow, GUILD_COLUMNS, KIND_TEXT,
    MEMBER_GROUP, MEMBER_SELECT,
};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

/// Most entries `GET /guilds/public` returns.
const DIRECTORY_MAX: i64 = 100;

pub async fn create(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<CreateGuildRequest>,
) -> ApiResult<(StatusCode, Json<GuildDetail>)> {
    state.rate_limit(&format!("guild:{me}"), state.config.limits.guilds)?;
    let name = validate_text(&req.name, limits::GUILD_NAME_MAX, "name")?;
    let guild_id = state.ids.next();
    let channel_id = state.ids.next();

    let mut tx = state.db.begin().await?;
    // Waits for an account deletion in progress and then refuses: a guild
    // must not end up owned by a deleted account.
    let created = sqlx::query(
        "INSERT INTO guilds (id, name, owner_id)
         SELECT $1, $2, id FROM users WHERE id = $3 AND deleted_at IS NULL FOR KEY SHARE",
    )
    .bind(db_id(guild_id))
    .bind(&name)
    .bind(db_id(me))
    .execute(&mut *tx)
    .await?;
    if created.rows_affected() == 0 {
        return Err(ApiError::unauthorized());
    }
    // The @everyone role shares the guild's id.
    sqlx::query(
        "INSERT INTO roles (id, guild_id, name, permissions, position) VALUES ($1, $1, '@everyone', $2, 0)",
    )
    .bind(db_id(guild_id))
    .bind(Permissions::DEFAULT_EVERYONE.0 as i64)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO members (guild_id, user_id) VALUES ($1, $2)")
        .bind(db_id(guild_id))
        .bind(db_id(me))
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO channels (id, kind, guild_id, name, position) VALUES ($1, $2, $3, 'general', 0)",
    )
    .bind(db_id(channel_id))
    .bind(KIND_TEXT)
    .bind(db_id(guild_id))
    .execute(&mut *tx)
    .await?;
    // New members are announced in the first channel.
    sqlx::query("UPDATE guilds SET system_channel_id = $2 WHERE id = $1")
        .bind(db_id(guild_id))
        .bind(db_id(channel_id))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    let detail = load_guild_detail(&state, guild_id, me).await?;
    state
        .bus
        .publish(Topic::User(me), ServerEvent::GuildCreate(detail.clone()));
    Ok((StatusCode::CREATED, Json(detail)))
}

pub async fn get(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
) -> ApiResult<Json<GuildDetail>> {
    Ok(Json(load_guild_detail(&state, guild_id, me).await?))
}

pub async fn update(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Json(req): Json<UpdateGuildRequest>,
) -> ApiResult<Json<Guild>> {
    let access = guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_GUILD)?;
    if let Some(new_owner) = req.owner_id {
        return transfer(&state, guild_id, me, access, new_owner).await;
    }
    let name = req
        .name
        .as_deref()
        .map(|n| validate_text(n, limits::GUILD_NAME_MAX, "name"))
        .transpose()?;
    let description = req
        .description
        .as_deref()
        .map(|d| optional_text(d, limits::GUILD_DESCRIPTION_MAX, "description"))
        .transpose()?;
    let welcome = req
        .welcome_message
        .as_deref()
        .map(|w| optional_text(w, limits::WELCOME_MESSAGE_MAX, "welcome_message"))
        .transpose()?;
    if req.public == Some(true) && !directory_enabled(&state.db).await? {
        return Err(directory_disabled());
    }
    if let Some(Some(channel)) = req.system_channel_id {
        // An unencrypted text channel of this guild that the caller sees.
        let (row, channel_access) = super::channel_access(&state, channel, me).await?;
        let in_guild = matches!(channel_access, super::ChannelAccess::Guild { guild_id: g, .. } if g == guild_id);
        if !in_guild || row.kind != KIND_TEXT || row.encrypted {
            return Err(ApiError::bad_request(
                "invalid_channel",
                "join announcements need an unencrypted text channel of this guild",
            ));
        }
    }
    let row: GuildRow = sqlx::query_as(AssertSqlSafe(format!(
        "UPDATE guilds SET name = COALESCE($2, name), public = COALESCE($3, public),
                system_channel_id = CASE WHEN $4 THEN $5 ELSE system_channel_id END,
                description = CASE WHEN $6 THEN $7 ELSE description END,
                welcome_message = CASE WHEN $8 THEN $9 ELSE welcome_message END
         WHERE id = $1 RETURNING {GUILD_COLUMNS}"
    )))
    .bind(db_id(guild_id))
    .bind(name)
    .bind(req.public)
    .bind(req.system_channel_id.is_some())
    .bind(req.system_channel_id.flatten().map(db_id))
    .bind(description.is_some())
    .bind(description.flatten())
    .bind(welcome.is_some())
    .bind(welcome.flatten())
    .fetch_one(&state.db)
    .await?;
    let guild = Guild::from(row);
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::GuildUpdate(guild.clone()),
    );
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::GUILD_UPDATE,
        None,
        &[
            ("name", &guild.name),
            ("public", &guild.public.to_string()),
            (
                "system_channel",
                &guild
                    .system_channel_id
                    .map(|c| c.to_string())
                    .unwrap_or_default(),
            ),
            (
                "description",
                guild.description.as_deref().unwrap_or_default(),
            ),
            (
                "welcome_message",
                guild.welcome_message.as_deref().unwrap_or_default(),
            ),
        ],
    )
    .await;
    Ok(Json(guild))
}

/// Hands a guild over to another member. The old owner keeps their roles.
async fn transfer(
    state: &Arc<AppState>,
    guild_id: Snowflake,
    me: Snowflake,
    access: super::GuildAccess,
    new_owner: Snowflake,
) -> ApiResult<Json<Guild>> {
    if access.owner_id != me {
        return Err(ApiError::forbidden());
    }
    let eligible: Option<bool> = sqlx::query_scalar(
        "SELECT u.suspended_at IS NULL FROM members m JOIN users u ON u.id = m.user_id
         WHERE m.guild_id = $1 AND m.user_id = $2",
    )
    .bind(db_id(guild_id))
    .bind(db_id(new_owner))
    .fetch_optional(&state.db)
    .await?;
    match eligible {
        None => return Err(ApiError::not_found("member")),
        Some(false) => {
            return Err(ApiError::bad_request(
                "invalid_target",
                "suspended users cannot own guilds",
            ))
        }
        Some(true) => {}
    }
    let guild = set_owner(state, guild_id, me, new_owner).await?;
    Ok(Json(guild))
}

/// The guild's owner, who stays the owner until the transaction ends. Take
/// it before removing a member, so nobody is removed while becoming owner.
pub async fn lock_owner(
    conn: &mut sqlx::PgConnection,
    guild_id: Snowflake,
) -> ApiResult<Option<Snowflake>> {
    let owner: Option<i64> =
        sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = $1 FOR SHARE")
            .bind(db_id(guild_id))
            .fetch_optional(conn)
            .await?;
    Ok(owner.map(sf))
}

/// Like [`lock_owner`], for changing the guild: nobody else can change it,
/// join it or remove members until the transaction ends.
pub async fn lock_guild(
    conn: &mut sqlx::PgConnection,
    guild_id: Snowflake,
) -> ApiResult<Option<Snowflake>> {
    let owner: Option<i64> =
        sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = $1 FOR NO KEY UPDATE")
            .bind(db_id(guild_id))
            .fetch_optional(conn)
            .await?;
    Ok(owner.map(sf))
}

/// Makes `new_owner` (a member) the owner of the guild, which `me` owns, and
/// tells everyone.
pub async fn set_owner(
    state: &Arc<AppState>,
    guild_id: Snowflake,
    me: Snowflake,
    new_owner: Snowflake,
) -> ApiResult<Guild> {
    let mut tx = state.db.begin().await?;
    // Waits for members being removed right now (see `lock_owner`), so the
    // next statement sees whether the new owner still is one. The guild may
    // have been handed over or deleted since the caller looked.
    match lock_guild(&mut tx, guild_id).await? {
        None => return Err(ApiError::not_found("guild")),
        Some(owner) if owner != me => return Err(ApiError::forbidden()),
        Some(_) => {}
    }
    // The new owner must still be an active member when the row changes:
    // the lock waits for an account deletion in progress and then sees it.
    let row: Option<GuildRow> = sqlx::query_as(AssertSqlSafe(format!(
        "UPDATE guilds SET owner_id = $2 WHERE id = $1
           AND EXISTS (SELECT 1 FROM users u JOIN members m ON m.user_id = u.id AND m.guild_id = $1
                       WHERE u.id = $2 AND u.deleted_at IS NULL AND u.suspended_at IS NULL
                       FOR KEY SHARE OF u)
         RETURNING {GUILD_COLUMNS}"
    )))
    .bind(db_id(guild_id))
    .bind(db_id(new_owner))
    .fetch_optional(&mut *tx)
    .await?;
    let row = row.ok_or_else(|| ApiError::not_found("member"))?;
    tx.commit().await?;
    let guild = Guild::from(row);
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::GuildUpdate(guild.clone()),
    );
    // Both permission sets changed: clients and gateway sessions reload.
    for user in [me, new_owner] {
        match super::load_member(state, guild_id, user).await {
            Ok(member) => state.bus.publish(
                Topic::Guild(guild_id),
                ServerEvent::MemberUpdate { guild_id, member },
            ),
            // The change is committed. Someone who left meanwhile needs no
            // update; otherwise their connections start over.
            Err(_) => state.guard.resync_user(user),
        }
    }
    let owner = new_owner.to_string();
    crate::audit::record(
        state,
        guild_id,
        me,
        crate::audit::action::GUILD_UPDATE,
        None,
        &[("owner", &owner)],
    )
    .await;
    Ok(guild)
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    let access = guild_access(&state.db, guild_id, me).await?;
    if access.owner_id != me {
        return Err(ApiError::forbidden());
    }
    if remove(&state, guild_id, Some(me)).await?.is_none() {
        // Handed over or deleted this very moment.
        return Err(ApiError::not_found("guild"));
    }
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::GuildDelete { id: guild_id },
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes a guild with everything in it, including its icon. Returns its
/// name, or `None` if it didn't exist (or isn't owned by `owner`, if given).
/// Callers publish `GUILD_DELETE`.
pub async fn remove(
    state: &Arc<AppState>,
    guild_id: Snowflake,
    owner: Option<Snowflake>,
) -> ApiResult<Option<String>> {
    let mut tx = state.db.begin().await?;
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "DELETE FROM guilds WHERE id = $1 AND ($2::BIGINT IS NULL OR owner_id = $2)
         RETURNING name, icon_hash",
    )
    .bind(db_id(guild_id))
    .bind(owner.map(db_id))
    .fetch_optional(&mut *tx)
    .await?;
    removed(state, tx, guild_id, row).await
}

/// Like [`remove`], but only while no active member besides `owner` is left.
/// Returns whether the guild is gone.
pub async fn remove_abandoned(
    state: &Arc<AppState>,
    guild_id: Snowflake,
    owner: Snowflake,
) -> ApiResult<bool> {
    let mut tx = state.db.begin().await?;
    // Whoever joins right now waits (their foreign key locks the row) or is
    // seen by the next statement.
    sqlx::query("SELECT 1 FROM guilds WHERE id = $1 FOR UPDATE")
        .bind(db_id(guild_id))
        .execute(&mut *tx)
        .await?;
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "DELETE FROM guilds g WHERE g.id = $1 AND g.owner_id = $2
           AND NOT EXISTS (SELECT 1 FROM members m JOIN users u ON u.id = m.user_id
                           WHERE m.guild_id = g.id AND m.user_id <> $2
                             AND u.suspended_at IS NULL AND u.deleted_at IS NULL)
         RETURNING name, icon_hash",
    )
    .bind(db_id(guild_id))
    .bind(db_id(owner))
    .fetch_optional(&mut *tx)
    .await?;
    Ok(removed(state, tx, guild_id, row).await?.is_some())
}

/// Commits the deletion of a guild (its name and icon). The icon's file goes
/// in the background: the storage may be slow or fail.
async fn removed(
    state: &Arc<AppState>,
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    guild_id: Snowflake,
    row: Option<(String, Option<String>)>,
) -> ApiResult<Option<String>> {
    let Some((name, icon)) = row else {
        return Ok(None);
    };
    if let Some(hash) = icon {
        super::unused_files::queue(&mut tx, &super::guild_icons::key(guild_id, &hash)).await?;
    }
    tx.commit().await?;
    super::unused_files::delete_soon(state);
    Ok(Some(name))
}

pub async fn members(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Query(page): Query<MemberQuery>,
) -> ApiResult<Json<Vec<Member>>> {
    guild_access(&state.db, guild_id, me).await?;
    if let Some(ids) = &page.ids {
        let ids: Vec<i64> = ids
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| s.trim().parse::<i64>())
            .collect::<Result<_, _>>()
            .map_err(|_| ApiError::bad_request("invalid_ids", "ids must be user ids"))?;
        if ids.len() > limits::MEMBER_LOOKUP_MAX {
            return Err(ApiError::bad_request(
                "invalid_ids",
                format!("at most {} ids", limits::MEMBER_LOOKUP_MAX),
            ));
        }
        let rows: Vec<MemberRow> = sqlx::query_as(AssertSqlSafe(format!(
            "{MEMBER_SELECT} WHERE m.guild_id = $1 AND m.user_id = ANY($2)
             {MEMBER_GROUP} ORDER BY m.joined_at, u.id"
        )))
        .bind(db_id(guild_id))
        .bind(&ids)
        .fetch_all(&state.db)
        .await?;
        return Ok(Json(
            rows.into_iter().map(|r| state.member_from_row(r)).collect(),
        ));
    }
    if let Some(query) = &page.query {
        let query = query.trim().to_lowercase();
        if query.is_empty() || query.chars().count() > limits::DISPLAY_NAME_MAX {
            return Err(ApiError::bad_request("invalid_query", "invalid search"));
        }
        // Prefix match on the username or the display name.
        let pattern = format!(
            "{}%",
            query
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        let rows: Vec<MemberRow> = sqlx::query_as(AssertSqlSafe(format!(
            "{MEMBER_SELECT} WHERE m.guild_id = $1
               AND (lower(u.username) LIKE $2 OR lower(u.display_name) LIKE $2)
             {MEMBER_GROUP} ORDER BY lower(u.display_name), u.id LIMIT $3"
        )))
        .bind(db_id(guild_id))
        .bind(&pattern)
        .bind(limits::MEMBER_SEARCH_MAX)
        .fetch_all(&state.db)
        .await?;
        return Ok(Json(
            rows.into_iter().map(|r| state.member_from_row(r)).collect(),
        ));
    }
    let page = PageQuery {
        after: page.after,
        after_time: page.after_time,
        limit: page.limit,
    };
    // Oldest members first; `after` continues behind that member.
    let rows: Vec<MemberRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{MEMBER_SELECT} WHERE m.guild_id = $1
           AND ($2::BIGINT IS NULL OR (m.joined_at, m.user_id) >
                (COALESCE($4, (SELECT joined_at FROM members WHERE guild_id = $1 AND user_id = $2)), $2))
         {MEMBER_GROUP} ORDER BY m.joined_at, u.id LIMIT $3"
    )))
    .bind(db_id(guild_id))
    .bind(page.after.map(db_id))
    .bind(page.limit())
    .bind(page.after_time)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter().map(|r| state.member_from_row(r)).collect(),
    ))
}

/// `GET /channels/{id}/viewers`: which members can see a guild channel (for
/// the member list). Clients can't work it out: they don't know the
/// overwrites unless they may edit them.
pub async fn channel_viewers(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
) -> ApiResult<Json<ChannelViewers>> {
    let (row, access) = super::channel_access(&state, channel_id, me).await?;
    let super::ChannelAccess::Guild { guild_id, .. } = access else {
        return Err(ApiError::not_found("channel"));
    };
    let snapshot = GuildSnapshot::load(&state.db, guild_id).await?;
    if snapshot.all_can_view(row.id) {
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM members WHERE guild_id = $1")
            .bind(db_id(guild_id))
            .fetch_one(&state.db)
            .await?;
        return Ok(Json(ChannelViewers {
            count: count as u64,
            only: None,
            except: None,
        }));
    }
    let (viewers, others): (Vec<_>, Vec<_>) = super::perms::members_with_roles(&state.db, guild_id)
        .await?
        .into_iter()
        .partition(|(user, roles)| snapshot.can_view(row.id, sf(*user), roles.clone()));
    let ids = |list: &[(i64, Vec<i64>)]| Some(list.iter().map(|(user, _)| sf(*user)).collect());
    let except = viewers.len() > others.len();
    Ok(Json(ChannelViewers {
        count: viewers.len() as u64,
        only: if except { None } else { ids(&viewers) },
        // Also when it is empty: the next member may not see the channel.
        except: if except { ids(&others) } else { None },
    }))
}

pub async fn leave(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    let access = guild_access(&state.db, guild_id, me).await?;
    if access.owner_id == me {
        return Err(ApiError::bad_request(
            "owner_cannot_leave",
            "the owner cannot leave the guild; delete it instead",
        ));
    }
    let mut tx = state.db.begin().await?;
    if lock_owner(&mut tx, guild_id).await? == Some(me) {
        // Handed over to them this very moment.
        return Err(ApiError::conflict(
            "owner_cannot_leave",
            "the owner cannot leave the guild; delete it instead",
        ));
    }
    sqlx::query("DELETE FROM members WHERE guild_id = $1 AND user_id = $2")
        .bind(db_id(guild_id))
        .bind(db_id(me))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::MemberRemove {
            guild_id,
            user_id: me,
        },
    );
    state
        .bus
        .publish(Topic::User(me), ServerEvent::GuildDelete { id: guild_id });
    Ok(StatusCode::NO_CONTENT)
}

/// Text that may be cleared: empty (after trimming) is `None`.
fn optional_text(value: &str, max: usize, field: &str) -> ApiResult<Option<String>> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    validate_text(value, max, field).map(Some)
}

/// Whether the operators list public guilds (`server_settings`).
pub async fn directory_enabled(db: impl sqlx::PgExecutor<'_>) -> ApiResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT public_directory FROM server_settings")
            .fetch_one(db)
            .await?,
    )
}

fn directory_disabled() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "directory_disabled",
        "this server doesn't list public communities",
    )
}

#[derive(sqlx::FromRow)]
struct PublicGuildRow {
    id: i64,
    name: String,
    icon_hash: Option<String>,
    description: Option<String>,
    member_count: i64,
    joined: bool,
}

/// `GET /guilds/public`: the server's public guilds, largest first,
/// without those that banned the caller.
pub async fn directory(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<PublicGuildQuery>,
) -> ApiResult<Json<Vec<PublicGuild>>> {
    if !directory_enabled(&state.db).await? {
        return Err(directory_disabled());
    }
    let pattern = match query.query.as_deref().map(str::trim) {
        Some(q) if q.chars().count() > limits::GUILD_NAME_MAX => {
            return Err(ApiError::bad_request("invalid_query", "invalid search"))
        }
        Some(q) if !q.is_empty() => Some(format!(
            "%{}%",
            q.to_lowercase()
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        )),
        _ => None,
    };
    let rows: Vec<PublicGuildRow> = sqlx::query_as(
        "SELECT g.id, g.name, g.icon_hash, g.description,
                (SELECT count(*) FROM members m WHERE m.guild_id = g.id) AS member_count,
                EXISTS (SELECT 1 FROM members m WHERE m.guild_id = g.id AND m.user_id = $1) AS joined
         FROM guilds g
         WHERE g.public
           AND ($2::TEXT IS NULL OR lower(g.name) LIKE $2 OR lower(g.description) LIKE $2)
           AND NOT EXISTS (SELECT 1 FROM guild_bans b WHERE b.guild_id = g.id AND b.user_id = $1)
         ORDER BY member_count DESC, g.id
         LIMIT $3",
    )
    .bind(db_id(me))
    .bind(pattern)
    .bind(DIRECTORY_MAX)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| PublicGuild {
                id: sf(r.id),
                name: r.name,
                icon: r.icon_hash,
                description: r.description,
                member_count: r.member_count,
                joined: r.joined,
            })
            .collect(),
    ))
}

/// `PUT /guilds/{id}/members/@me`: joins a public guild.
pub async fn join(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
) -> ApiResult<Json<GuildDetail>> {
    let mut tx = state.db.begin().await?;
    // Locked, so the guild can't turn private (or go away) meanwhile.
    let public: Option<bool> =
        sqlx::query_scalar("SELECT public FROM guilds WHERE id = $1 FOR SHARE")
            .bind(db_id(guild_id))
            .fetch_optional(&mut *tx)
            .await?;
    let is_member: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM members WHERE guild_id = $1 AND user_id = $2)",
    )
    .bind(db_id(guild_id))
    .bind(db_id(me))
    .fetch_one(&mut *tx)
    .await?;
    // Private guilds don't exist for non-members, nor do public ones
    // while the directory is off.
    let joinable = public == Some(true) && directory_enabled(&mut *tx).await?;
    if !joinable && !is_member {
        return Err(ApiError::not_found("guild"));
    }
    let joined = add_member(&state, &mut tx, guild_id, me).await?;
    tx.commit().await?;
    finish_join(&state, guild_id, me, joined).await.map(Json)
}

/// The result of [`add_member`].
pub struct Joined {
    /// The join announcement: channel and message id.
    announcement: Option<(Snowflake, Snowflake)>,
}

/// Adds the user to the guild within the caller's transaction, unless
/// banned. Returns `None` if they were a member already. Locks the guild,
/// so take locks on what belongs to it (e.g. an invite) only afterwards or
/// lock it first with [`lock_owner`].
pub async fn add_member(
    state: &AppState,
    tx: &mut sqlx::PgConnection,
    guild_id: Snowflake,
    me: Snowflake,
) -> ApiResult<Option<Joined>> {
    // A ban running right now is either finished (and seen below) or waits
    // and then removes the new member.
    if lock_owner(&mut *tx, guild_id).await?.is_none() {
        return Err(ApiError::not_found("guild"));
    }
    if super::moderation::is_banned(&mut *tx, guild_id, me).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "banned",
            "you are banned from this guild",
        ));
    }
    let added = sqlx::query(
        "INSERT INTO members (guild_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(db_id(guild_id))
    .bind(db_id(me))
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if !added {
        return Ok(None);
    }
    let announcement =
        super::messages::insert_member_join(state, &mut *tx, db_id(guild_id), me).await?;
    // The join notice included: a new member starts with nothing unread.
    super::read_states::mark_guild_read(&mut *tx, db_id(guild_id), me).await?;
    Ok(Some(Joined { announcement }))
}

/// After the join committed: tells the user's connections and the members.
pub async fn finish_join(
    state: &AppState,
    guild_id: Snowflake,
    me: Snowflake,
    joined: Option<Joined>,
) -> ApiResult<GuildDetail> {
    let loaded = async {
        let detail = load_guild_detail(state, guild_id, me).await?;
        let member = load_member(state, guild_id, me).await?;
        let announcement = match joined.as_ref().and_then(|j| j.announcement) {
            Some((channel, id)) => Some(super::messages::load_message(state, channel, id).await?),
            None => None,
        };
        ApiResult::Ok((detail, member, announcement))
    }
    .await;
    let (detail, member, announcement) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => {
            // The membership is committed but the event that subscribes
            // the user's connections can't be built: make them reconnect,
            // so READY includes the guild.
            if joined.is_some() {
                state.guard.resync_user(me);
            }
            return Err(e);
        }
    };
    // GUILD_CREATE first: it subscribes the joining user's gateway sessions
    // to the guild, so they also receive the MEMBER_ADD. A repeated join
    // sends it again, in case the first one never reached them.
    state
        .bus
        .publish(Topic::User(me), ServerEvent::GuildCreate(detail.clone()));
    if joined.is_some() {
        state.bus.publish(
            Topic::Guild(guild_id),
            ServerEvent::MemberAdd { guild_id, member },
        );
    }
    if let Some(message) = announcement {
        state
            .bus
            .publish(Topic::Guild(guild_id), ServerEvent::MessageCreate(message));
    }
    Ok(detail)
}

/// `GET /admin/public-directory`.
pub async fn get_directory_settings(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<PublicDirectorySettings>> {
    super::admin::require_admin(&state, me).await?;
    Ok(Json(PublicDirectorySettings {
        enabled: directory_enabled(&state.db).await?,
    }))
}

/// `PUT /admin/public-directory`. Turning it off keeps the guilds' flag,
/// so they are listed again once it is back on.
pub async fn put_directory_settings(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<PublicDirectorySettings>,
) -> ApiResult<Json<PublicDirectorySettings>> {
    super::admin::require_admin(&state, me).await?;
    sqlx::query("UPDATE server_settings SET public_directory = $1")
        .bind(req.enabled)
        .execute(&state.db)
        .await?;
    crate::audit::record_operator(
        &state,
        me,
        crate::audit::operator::PUBLIC_DIRECTORY_SET,
        None,
        &[("enabled", &req.enabled.to_string())],
    )
    .await;
    Ok(Json(req))
}
