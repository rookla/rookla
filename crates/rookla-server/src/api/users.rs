//! The current user, their guilds and direct messages.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{Channel, CreateDmRequest, Guild, User};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::Snowflake;
use sqlx::AssertSqlSafe;

use super::{load_channel, load_user, ChannelRow, GuildRow, CHANNEL_COLUMNS, KIND_DM};
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

pub async fn me(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<User>> {
    Ok(Json(load_user(&state, me).await?))
}

pub async fn my_guilds(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<Vec<Guild>>> {
    let rows: Vec<GuildRow> = sqlx::query_as(
        "SELECT g.id, g.name, g.owner_id, g.created_at, g.icon_hash, g.public, g.system_channel_id,
                g.description, g.welcome_message
         FROM guilds g
         JOIN members m ON m.guild_id = g.id WHERE m.user_id = $1 ORDER BY m.joined_at",
    )
    .bind(db_id(me))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.into_iter().map(Guild::from).collect()))
}

/// Lists the DM channels of a user (without the ones they closed).
pub async fn list_dms(state: &AppState, user: rookla_proto::Snowflake) -> ApiResult<Vec<Channel>> {
    let rows: Vec<ChannelRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {CHANNEL_COLUMNS} FROM channels
         WHERE kind = {KIND_DM}
           AND id IN (SELECT channel_id FROM dm_participants WHERE user_id = $1 AND NOT hidden)
         ORDER BY id DESC"
    )))
    .bind(db_id(user))
    .fetch_all(&state.db)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(load_channel(state, row).await?);
    }
    Ok(out)
}

pub async fn my_dms(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<Vec<Channel>>> {
    Ok(Json(list_dms(&state, me).await?))
}

/// Per-key async locks, dropped from the map once nobody holds them.
static PAIR_LOCKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
> = std::sync::LazyLock::new(Default::default);

/// Holds the in-process lock for `key` until dropped.
struct PairLock {
    key: String,
    lock: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Drop for PairLock {
    fn drop(&mut self) {
        let mut locks = PAIR_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
        let guard = self.lock.take();
        // The map's Arc and our guard's: nobody else waits for this key.
        let unused = locks
            .get(&self.key)
            .is_some_and(|m| Arc::strong_count(m) <= 2);
        drop(guard);
        if unused {
            locks.remove(&self.key);
        }
    }
}

async fn pair_lock(key: &str) -> PairLock {
    let mutex = PAIR_LOCKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key.to_owned())
        .or_default()
        .clone();
    let guard = mutex.lock_owned().await;
    PairLock {
        key: key.to_owned(),
        lock: Some(guard),
    }
}

/// Opens (or returns the existing) DM channel with another user.
pub async fn create_dm(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<CreateDmRequest>,
) -> ApiResult<Json<Channel>> {
    state.rate_limit(&format!("dm:{me}"), state.config.limits.dms)?;
    // DMs with users of other servers are hosted here; their server is
    // notified first (and confirms the user exists).
    let remote = req.recipient.server_name() != state.config.server_name;
    // Concurrent requests for the same pair would each notify the other
    // server with their own channel id, and only one channel would be
    // created. Serialize them: first within this process, so waiting
    // requests don't hold database connections (that could exhaust the
    // pool), then across processes with an advisory lock that ends with
    // the transaction (when `_pair_lock` is dropped at the end of the
    // request).
    let _local_lock = if remote {
        Some(
            pair_lock(&format!(
                "{}:{me}:{}",
                state.config.server_name, req.recipient
            ))
            .await,
        )
    } else {
        None
    };
    let _pair_lock = if remote {
        let mut tx = state.db.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(format!("dm:{me}:{}", req.recipient))
            .execute(&mut *tx)
            .await?;
        Some(tx)
    } else {
        None
    };
    let (other, preset_channel) = if remote {
        crate::federation::prepare_remote_dm(&state, me, &req.recipient).await?
    } else {
        let other: i64 =
            sqlx::query_scalar("SELECT id FROM users WHERE username = $1 AND home_server IS NULL AND deleted_at IS NULL")
                .bind(req.recipient.localpart())
                .fetch_optional(&state.db)
                .await?
                .ok_or_else(|| ApiError::not_found("user"))?;
        (sf(other), None)
    };
    if other == me {
        return Err(ApiError::bad_request(
            "invalid_recipient",
            "cannot DM yourself",
        ));
    }
    let (a, b) = if me < other { (me, other) } else { (other, me) };

    let existing: Option<i64> =
        sqlx::query_scalar("SELECT channel_id FROM dm_pairs WHERE user_a = $1 AND user_b = $2")
            .bind(db_id(a))
            .bind(db_id(b))
            .fetch_optional(&state.db)
            .await?;

    let channel_id = match existing {
        Some(id) => id,
        None => {
            if preset_channel.is_none() {
                // Local recipient: their privacy settings apply here. (A
                // remote recipient's server checked them in prepare_remote_dm.)
                let my_handle = load_user(&state, me).await?.handle;
                super::privacy::check_new_dm(&state, Some(me), &my_handle, other, false).await?;
            }
            let id = preset_channel.unwrap_or_else(|| db_id(state.ids.next()));
            let mut tx = state.db.begin().await?;
            sqlx::query("INSERT INTO channels (id, kind, encrypted) VALUES ($1, $2, $3)")
                .bind(id)
                .bind(KIND_DM)
                .bind(req.encrypted.unwrap_or(true))
                .execute(&mut *tx)
                .await?;
            let inserted = sqlx::query(
                "INSERT INTO dm_pairs (user_a, user_b, channel_id) VALUES ($1, $2, $3)
                 ON CONFLICT DO NOTHING",
            )
            .bind(db_id(a))
            .bind(db_id(b))
            .bind(id)
            .execute(&mut *tx)
            .await?;
            if inserted.rows_affected() == 0 {
                // Lost a race with a concurrent request: use its channel.
                tx.rollback().await?;
                sqlx::query_scalar(
                    "SELECT channel_id FROM dm_pairs WHERE user_a = $1 AND user_b = $2",
                )
                .bind(db_id(a))
                .bind(db_id(b))
                .fetch_one(&state.db)
                .await?
            } else {
                sqlx::query(
                    "INSERT INTO dm_participants (channel_id, user_id) VALUES ($1, $2), ($1, $3)",
                )
                .bind(id)
                .bind(db_id(a))
                .bind(db_id(b))
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                let row = fetch_channel(&state, id).await?;
                let channel = load_channel(&state, row).await?;
                for user in [a, b] {
                    state.bus.publish(
                        Topic::User(user),
                        ServerEvent::ChannelCreate(channel.clone()),
                    );
                }
                return Ok(Json(channel));
            }
        }
    };
    // Opening a DM I closed brings it back (for me, not the other side).
    reveal_dm(&state, sf(channel_id), Some(me)).await?;
    let row = fetch_channel(&state, channel_id).await?;
    Ok(Json(load_channel(&state, row).await?))
}

/// `DELETE /users/@me/channels/{channel_id}`: closes a DM. It leaves my
/// list (on all my devices) but nothing is deleted: the other participant
/// keeps it, and it comes back when either side writes or calls, or when I
/// open it again.
pub async fn close_dm(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(channel_id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    // Old value of `hidden`: no row = not my DM, already closed = no news.
    let was_hidden: Option<bool> = sqlx::query_scalar(
        "UPDATE dm_participants p SET hidden = true FROM dm_participants o
         WHERE p.channel_id = $1 AND p.user_id = $2
           AND o.channel_id = p.channel_id AND o.user_id = p.user_id
         RETURNING o.hidden",
    )
    .bind(db_id(channel_id))
    .bind(db_id(me))
    .fetch_optional(&state.db)
    .await?;
    match was_hidden {
        None => return Err(ApiError::not_found("channel")),
        Some(true) => return Ok(StatusCode::NO_CONTENT),
        Some(false) => {}
    }
    state.bus.publish(
        Topic::User(me),
        ServerEvent::ChannelDelete {
            id: channel_id,
            guild_id: None,
        },
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Shows a DM again to the participants who closed it (only to `only`, if
/// given), with a `CHANNEL_CREATE` before whatever brought it back. Does
/// nothing for guild channels.
pub async fn reveal_dm(
    state: &AppState,
    channel_id: Snowflake,
    only: Option<Snowflake>,
) -> ApiResult<()> {
    let revealed: Vec<i64> = sqlx::query_scalar(
        "UPDATE dm_participants SET hidden = false
         WHERE channel_id = $1 AND hidden AND ($2::bigint IS NULL OR user_id = $2)
         RETURNING user_id",
    )
    .bind(db_id(channel_id))
    .bind(only.map(db_id))
    .fetch_all(&state.db)
    .await?;
    if revealed.is_empty() {
        return Ok(());
    }
    let row = fetch_channel(state, db_id(channel_id)).await?;
    let channel = load_channel(state, row).await?;
    for user in revealed {
        state.bus.publish(
            Topic::User(sf(user)),
            ServerEvent::ChannelCreate(channel.clone()),
        );
    }
    Ok(())
}

/// Tells everyone who sees `user_id` on this server (the user, guild
/// members, DM partners) about a profile change.
pub async fn publish_user_update(state: &AppState, user_id: Snowflake) -> ApiResult<()> {
    let user = load_user(state, user_id).await?;
    let guilds: Vec<i64> = sqlx::query_scalar("SELECT guild_id FROM members WHERE user_id = $1")
        .bind(db_id(user_id))
        .fetch_all(&state.db)
        .await?;
    let partners: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT other.user_id FROM dm_participants mine
         JOIN dm_participants other
           ON other.channel_id = mine.channel_id AND other.user_id <> mine.user_id
         WHERE mine.user_id = $1",
    )
    .bind(db_id(user_id))
    .fetch_all(&state.db)
    .await?;
    let topics = std::iter::once(Topic::User(user_id))
        .chain(guilds.into_iter().map(|g| Topic::Guild(sf(g))))
        .chain(partners.into_iter().map(|u| Topic::User(sf(u))));
    for topic in topics {
        state
            .bus
            .publish(topic, ServerEvent::UserUpdate(user.clone()));
    }
    Ok(())
}

/// A local user changed their profile: tells everyone here and, in the
/// background, sends the notifications for the other servers that know the
/// user (queued with [`crate::federation::queue_profile`] in the
/// transaction that made the change).
pub async fn profile_changed(
    state: &Arc<AppState>,
    user_id: Snowflake,
    queued: Vec<i64>,
) -> ApiResult<()> {
    crate::federation::outbox::send_all(state, queued);
    publish_user_update(state, user_id).await
}

pub(crate) async fn fetch_channel(state: &AppState, id: i64) -> ApiResult<ChannelRow> {
    Ok(sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {CHANNEL_COLUMNS} FROM channels WHERE id = $1"
    )))
    .bind(id)
    .fetch_one(&state.db)
    .await?)
}
