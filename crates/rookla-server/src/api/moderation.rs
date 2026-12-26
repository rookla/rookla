//! Kicks, bans and the audit log.
//!
//! Hierarchy rules for kicks and bans (as for roles): the owner can never
//! be targeted, nobody can target themselves, and non-owners can only
//! target members whose highest role is below their own.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::PageQuery;
use rookla_proto::gateway::ServerEvent;
use rookla_proto::moderation::{limits, AuditLogEntry, AuditLogQuery, Ban, BanRequest, KickQuery};
use rookla_proto::{Permissions, Snowflake};
use sqlx::PgExecutor;
use time::OffsetDateTime;

use super::{guild_access, member_or_none, GuildAccess};
use crate::audit::{self, action};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState, UserRow};

/// Whether `user` is banned from `guild`. Every way of joining a guild
/// (invites, federation) must check this.
pub async fn is_banned(
    db: impl PgExecutor<'_>,
    guild_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM guild_bans WHERE guild_id = $1 AND user_id = $2)",
    )
    .bind(db_id(guild_id))
    .bind(db_id(user_id))
    .fetch_one(db)
    .await?)
}

fn optional_reason(reason: Option<&str>) -> ApiResult<Option<String>> {
    match reason {
        Some(r) if !r.trim().is_empty() => {
            Ok(Some(validate_text(r, limits::REASON_MAX, "reason")?))
        }
        _ => Ok(None),
    }
}

/// Checks that `actor` may act on `target`. Returns whether the target is
/// currently a member.
async fn check_target(
    state: &AppState,
    guild_id: Snowflake,
    actor: Snowflake,
    access: &GuildAccess,
    target: Snowflake,
) -> ApiResult<bool> {
    if target == actor {
        return Err(ApiError::bad_request(
            "invalid_target",
            "you cannot moderate yourself",
        ));
    }
    if target == access.owner_id {
        return Err(ApiError::forbidden());
    }
    match member_or_none(guild_access(&state.db, guild_id, target).await)? {
        Some(theirs) if theirs.top_position >= access.top_position => Err(ApiError::forbidden()),
        theirs => Ok(theirs.is_some()),
    }
}

async fn remove_member(
    state: &AppState,
    guild_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<RemovedOverwrites> {
    let mut tx = state.db.begin().await?;
    if super::guilds::lock_owner(&mut tx, guild_id).await? == Some(user_id) {
        return Err(ApiError::forbidden());
    }
    sqlx::query("DELETE FROM members WHERE guild_id = $1 AND user_id = $2")
        .bind(db_id(guild_id))
        .bind(db_id(user_id))
        .execute(&mut *tx)
        .await?;
    let removed = delete_member_overwrites(&mut tx, guild_id, user_id).await?;
    tx.commit().await?;
    Ok(removed)
}

/// Where a removed member's own overwrites were deleted.
struct RemovedOverwrites {
    channels: Vec<i64>,
    categories: bool,
}

/// Removes a removed member's own channel and category overwrites, so they don't apply
/// again if the person rejoins later. (Leaving keeps them: a member must not
/// shed a deny by leaving and rejoining.)
async fn delete_member_overwrites(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    guild_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<RemovedOverwrites> {
    let channels = sqlx::query_scalar(
        "DELETE FROM channel_overwrites o USING channels c
         WHERE o.channel_id = c.id AND c.guild_id = $1
           AND o.target_id = $2 AND o.target_kind = $3
         RETURNING o.channel_id",
    )
    .bind(db_id(guild_id))
    .bind(db_id(user_id))
    .bind(super::perms::TARGET_MEMBER)
    .fetch_all(&mut **tx)
    .await?;
    let categories = sqlx::query(
        "DELETE FROM category_overwrites o USING channel_categories c
         WHERE o.category_id = c.id AND c.guild_id = $1
           AND o.target_id = $2 AND o.target_kind = $3",
    )
    .bind(db_id(guild_id))
    .bind(db_id(user_id))
    .bind(super::perms::TARGET_MEMBER)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    Ok(RemovedOverwrites {
        channels,
        categories: categories > 0,
    })
}

/// Publish the removal first: until then the member's connections would
/// follow the channels that lost a deny.
async fn publish_removed_overwrites(
    state: &AppState,
    guild_id: Snowflake,
    removed: &RemovedOverwrites,
) {
    if removed.categories {
        if let Err(err) = super::categories::announce(state, guild_id).await {
            tracing::warn!(error = %err.message, "failed to announce categories");
        }
    }
    for &id in &removed.channels {
        let Ok(row) = super::users::fetch_channel(state, id).await else {
            continue;
        };
        if let Ok(channel) = super::load_channel(state, row).await {
            state
                .bus
                .publish(Topic::Guild(guild_id), ServerEvent::ChannelUpdate(channel));
        }
    }
}

fn publish_removal(state: &AppState, guild_id: Snowflake, user_id: Snowflake) {
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::MemberRemove { guild_id, user_id },
    );
    state.bus.publish(
        Topic::User(user_id),
        ServerEvent::GuildDelete { id: guild_id },
    );
}

/// `DELETE /guilds/{guild}/members/{user}?reason=`
pub async fn kick(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, user_id)): Path<(Snowflake, Snowflake)>,
    Query(query): Query<KickQuery>,
) -> ApiResult<StatusCode> {
    let access = guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::KICK_MEMBERS)?;
    let reason = optional_reason(query.reason.as_deref())?;
    if !check_target(&state, guild_id, me, &access, user_id).await? {
        return Err(ApiError::not_found("member"));
    }
    let overwritten = remove_member(&state, guild_id, user_id).await?;
    publish_removal(&state, guild_id, user_id);
    publish_removed_overwrites(&state, guild_id, &overwritten).await;
    audit::record(
        &state,
        guild_id,
        me,
        action::MEMBER_KICK,
        Some(user_id),
        &[("reason", reason.as_deref().unwrap_or(""))],
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /guilds/{guild}/bans/{user}`
pub async fn ban(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, user_id)): Path<(Snowflake, Snowflake)>,
    body: Option<Json<BanRequest>>,
) -> ApiResult<StatusCode> {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let access = guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::BAN_MEMBERS)?;
    let reason = optional_reason(req.reason.as_deref())?;
    let purge_secs = req.delete_message_seconds.unwrap_or(0);
    if purge_secs > limits::BAN_DELETE_MESSAGES_MAX_SECS {
        return Err(ApiError::bad_request(
            "invalid_field",
            "delete_message_seconds must be at most 7 days",
        ));
    }
    let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM users WHERE id = $1")
        .bind(db_id(user_id))
        .fetch_optional(&state.db)
        .await?;
    if exists.is_none() {
        return Err(ApiError::not_found("user"));
    }
    check_target(&state, guild_id, me, &access, user_id).await?;

    let mut tx = state.db.begin().await?;
    // Waits for a join running right now, and new ones wait for the ban
    // (see `guilds::add_member`).
    if super::guilds::lock_guild(&mut tx, guild_id).await? == Some(user_id) {
        return Err(ApiError::forbidden());
    }
    sqlx::query(
        "INSERT INTO guild_bans (guild_id, user_id, actor_id, reason) VALUES ($1, $2, $3, $4)
         ON CONFLICT (guild_id, user_id)
         DO UPDATE SET actor_id = EXCLUDED.actor_id, reason = EXCLUDED.reason",
    )
    .bind(db_id(guild_id))
    .bind(db_id(user_id))
    .bind(db_id(me))
    .bind(&reason)
    .execute(&mut *tx)
    .await?;
    let was_member = sqlx::query("DELETE FROM members WHERE guild_id = $1 AND user_id = $2")
        .bind(db_id(guild_id))
        .bind(db_id(user_id))
        .execute(&mut *tx)
        .await?
        .rows_affected()
        > 0;
    let overwritten = delete_member_overwrites(&mut tx, guild_id, user_id).await?;
    // Not the commits of encrypted channels: every device needs all of them.
    let purged: Vec<(i64, i64)> = if purge_secs > 0 {
        sqlx::query_as(
            "DELETE FROM messages m USING channels c
             WHERE m.channel_id = c.id AND c.guild_id = $1 AND m.author_id = $2
               AND m.created_at > now() - make_interval(secs => $3)
               AND m.mls_kind IS DISTINCT FROM $4
             RETURNING m.id, m.channel_id",
        )
        .bind(db_id(guild_id))
        .bind(db_id(user_id))
        .bind(f64::from(purge_secs))
        .bind(super::e2ee::MLS_COMMIT)
        .fetch_all(&mut *tx)
        .await?
    } else {
        Vec::new()
    };
    tx.commit().await?;
    if was_member {
        publish_removal(&state, guild_id, user_id);
    }
    publish_removed_overwrites(&state, guild_id, &overwritten).await;

    for (id, channel_id) in &purged {
        state.bus.publish(
            Topic::Guild(guild_id),
            ServerEvent::MessageDelete {
                id: sf(*id),
                channel_id: sf(*channel_id),
            },
        );
    }
    let purged_count = purged.len().to_string();
    audit::record(
        &state,
        guild_id,
        me,
        action::MEMBER_BAN,
        Some(user_id),
        &[
            ("reason", reason.as_deref().unwrap_or("")),
            ("deleted_messages", &purged_count),
        ],
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /guilds/{guild}/bans/{user}`
pub async fn unban(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, user_id)): Path<(Snowflake, Snowflake)>,
) -> ApiResult<StatusCode> {
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::BAN_MEMBERS)?;
    let removed = sqlx::query("DELETE FROM guild_bans WHERE guild_id = $1 AND user_id = $2")
        .bind(db_id(guild_id))
        .bind(db_id(user_id))
        .execute(&state.db)
        .await?
        .rows_affected();
    if removed == 0 {
        return Err(ApiError::not_found("ban"));
    }
    audit::record(
        &state,
        guild_id,
        me,
        action::MEMBER_UNBAN,
        Some(user_id),
        &[],
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(sqlx::FromRow)]
struct BanRow {
    id: i64,
    username: String,
    home_server: Option<String>,
    display_name: String,
    reason: Option<String>,
    actor_id: Option<i64>,
    created_at: OffsetDateTime,
}

/// `GET /guilds/{guild}/bans`
pub async fn bans(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Query(page): Query<PageQuery>,
) -> ApiResult<Json<Vec<Ban>>> {
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::BAN_MEMBERS)?;
    let rows: Vec<BanRow> = sqlx::query_as(
        "SELECT u.id, u.username, u.home_server, u.display_name, b.reason, b.actor_id, b.created_at
         FROM guild_bans b JOIN users u ON u.id = b.user_id
         WHERE b.guild_id = $1
           AND ($2::BIGINT IS NULL OR (b.created_at, b.user_id) <
                (COALESCE($4, (SELECT created_at FROM guild_bans WHERE guild_id = $1 AND user_id = $2)), $2))
         ORDER BY b.created_at DESC, b.user_id DESC LIMIT $3",
    )
    .bind(db_id(guild_id))
    .bind(page.after.map(db_id))
    .bind(page.limit())
    .bind(page.after_time)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| Ban {
                user: state.user_from_row(UserRow {
                    id: r.id,
                    username: r.username,
                    home_server: r.home_server,
                    display_name: r.display_name,
                    avatar_hash: None,
                    ..Default::default()
                }),
                reason: r.reason,
                actor_id: r.actor_id.map(sf),
                created_at: r.created_at,
            })
            .collect(),
    ))
}

#[derive(sqlx::FromRow)]
struct AuditRow {
    id: i64,
    guild_id: i64,
    action: String,
    target_id: Option<i64>,
    details: String,
    created_at: OffsetDateTime,
    actor_id: Option<i64>,
    username: Option<String>,
    home_server: Option<String>,
    display_name: Option<String>,
}

/// `GET /guilds/{guild}/audit-log?before=&limit=`
pub async fn audit_log(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Query(query): Query<AuditLogQuery>,
) -> ApiResult<Json<Vec<AuditLogEntry>>> {
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_GUILD)?;
    let limit = query.limit.unwrap_or(50).clamp(1, limits::AUDIT_LIMIT_MAX);
    let rows: Vec<AuditRow> = sqlx::query_as(
        "SELECT a.id, a.guild_id, a.action, a.target_id, a.details, a.created_at,
                u.id AS actor_id, u.username, u.home_server, u.display_name
         FROM audit_log a LEFT JOIN users u ON u.id = a.actor_id
         WHERE a.guild_id = $1 AND a.id < $2
         ORDER BY a.id DESC LIMIT $3",
    )
    .bind(db_id(guild_id))
    .bind(query.before.map(db_id).unwrap_or(i64::MAX))
    .bind(i64::from(limit))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| {
                let actor = match (r.actor_id, r.username, r.display_name) {
                    (Some(id), Some(username), Some(display_name)) => {
                        Some(state.user_from_row(UserRow {
                            id,
                            username,
                            home_server: r.home_server,
                            display_name,
                            avatar_hash: None,
                            ..Default::default()
                        }))
                    }
                    _ => None,
                };
                AuditLogEntry {
                    id: sf(r.id),
                    guild_id: sf(r.guild_id),
                    actor,
                    action: r.action,
                    target_id: r.target_id.map(sf),
                    details: serde_json::from_str::<BTreeMap<String, String>>(&r.details)
                        .unwrap_or_default(),
                    created_at: r.created_at,
                }
            })
            .collect(),
    ))
}
