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
    let encrypted = req.encrypted.unwrap_or(true);
    let channel_id = if req.recipient.server_name() == state.config.server_name {
        let other: i64 = sqlx::query_scalar(
            "SELECT id FROM users
             WHERE username = $1 AND home_server IS NULL AND deleted_at IS NULL",
        )
        .bind(req.recipient.localpart())
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found("user"))?;
        if sf(other) == me {
            return Err(ApiError::bad_request(
                "invalid_recipient",
                "cannot DM yourself",
            ));
        }
        let dm = insert_dm(&state, me, sf(other), encrypted, true).await?;
        if dm.created {
            publish_new_dm(&state, dm.channel_id).await?;
        }
        dm.channel_id
    } else {
        // Hosted here too, but the other server is told. One request per
        // pair at a time, without holding a database connection meanwhile
        // (an in-process lock is enough: one process serves a database).
        let _lock = pair_lock(&format!(
            "{}:{me}:{}",
            state.config.server_name, req.recipient
        ))
        .await;
        crate::federation::open_remote_dm(&state, me, &req.recipient, encrypted).await?
    };
    // Opening a DM I closed brings it back (for me, not the other side).
    reveal_dm(&state, channel_id, Some(me)).await?;
    let row = fetch_channel(&state, db_id(channel_id)).await?;
    Ok(Json(load_channel(&state, row).await?))
}

/// The result of [`insert_dm`].
pub struct NewDm {
    pub channel_id: Snowflake,
    /// false: the pair had a DM already.
    pub created: bool,
}

/// Creates the DM of `me` and `other`, or finds the existing one. A new one
/// starts out closed if a local participant blocks the other. Not
/// `announced`: `other` lives on another server that has yet to be told, so
/// `me` doesn't see the DM until [`publish_new_dm`]; otherwise `other` is
/// local and their privacy settings are checked here.
pub async fn insert_dm(
    state: &AppState,
    me: Snowflake,
    other: Snowflake,
    encrypted: bool,
    announced: bool,
) -> ApiResult<NewDm> {
    let (a, b) = if me < other { (me, other) } else { (other, me) };
    let mut tx = state.db.begin().await?;
    super::privacy::lock_links(&mut tx, a).await?;
    super::privacy::lock_links(&mut tx, b).await?;
    let existing: Option<i64> =
        sqlx::query_scalar("SELECT channel_id FROM dm_pairs WHERE user_a = $1 AND user_b = $2")
            .bind(db_id(a))
            .bind(db_id(b))
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(id) = existing {
        return Ok(NewDm {
            channel_id: sf(id),
            created: false,
        });
    }
    let mut handles = Vec::with_capacity(2);
    for user in [me, other] {
        let row: crate::state::UserRow = sqlx::query_as(AssertSqlSafe(format!(
            "SELECT {} FROM users WHERE id = $1",
            super::USER_COLUMNS
        )))
        .bind(db_id(user))
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::not_found("user"))?;
        handles.push(state.user_from_row(row).handle);
    }
    if announced {
        super::privacy::check_new_dm(&mut tx, Some(me), &handles[0], other, false).await?;
    }
    let id = state.ids.next();
    sqlx::query("INSERT INTO channels (id, kind, encrypted) VALUES ($1, $2, $3)")
        .bind(db_id(id))
        .bind(KIND_DM)
        .bind(encrypted)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO dm_pairs (user_a, user_b, channel_id, announced) VALUES ($1, $2, $3, $4)",
    )
    .bind(db_id(a))
    .bind(db_id(b))
    .bind(db_id(id))
    .bind(announced)
    .execute(&mut *tx)
    .await?;
    for (user, theirs) in [(me, &handles[1]), (other, &handles[0])] {
        let blocked = super::privacy::blocks(&mut *tx, user, theirs).await?;
        sqlx::query(
            "INSERT INTO dm_participants (channel_id, user_id, blocked, hidden)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(db_id(id))
        .bind(db_id(user))
        .bind(blocked)
        .bind(!announced && user == me)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(NewDm {
        channel_id: id,
        created: true,
    })
}

/// Shows a DM that was just created (or announced) to both participants.
pub async fn publish_new_dm(state: &AppState, channel_id: Snowflake) -> ApiResult<()> {
    let users: Vec<i64> = sqlx::query_scalar(
        "UPDATE dm_participants SET hidden = false WHERE channel_id = $1 RETURNING user_id",
    )
    .bind(db_id(channel_id))
    .fetch_all(&state.db)
    .await?;
    let row = fetch_channel(state, db_id(channel_id)).await?;
    let channel = load_channel(state, row).await?;
    for user in users {
        state.bus.publish(
            Topic::User(sf(user)),
            ServerEvent::ChannelCreate(channel.clone()),
        );
    }
    Ok(())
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
