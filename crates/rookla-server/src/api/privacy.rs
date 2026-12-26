//! DM privacy settings and blocking.
//!
//! Both live at the user's home server. Who may open a new DM is checked
//! by the recipient's home server: directly when the DM is hosted there,
//! via `/s2s/dm` otherwise. Blocks also close existing DMs: the hosting
//! server sets `dm_participants.blocked` (told via `/s2s/dm/block` when it
//! is another server), and nobody can send while any participant blocks.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::federation::DmBlockNotification;
use rookla_proto::gateway::ServerEvent;
use rookla_proto::moderation::{DmPolicy, PrivacySettings, UpdatePrivacyRequest};
use rookla_proto::{Snowflake, UserId};

use super::account::require_local;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, AppState};

/// Maximum number of blocked users per account.
pub const BLOCKS_MAX: i64 = 1000;

pub fn dm_not_allowed() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "dm_not_allowed",
        "this user does not accept direct messages from you",
    )
}

fn parse_handle(raw: &str) -> ApiResult<UserId> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("invalid_handle", "invalid user handle"))
}

pub async fn load_privacy(state: &AppState, me: Snowflake) -> ApiResult<PrivacySettings> {
    let policy: i16 = sqlx::query_scalar("SELECT dm_policy FROM users WHERE id = $1")
        .bind(db_id(me))
        .fetch_one(&state.db)
        .await?;
    let blocked: Vec<String> = sqlx::query_scalar(
        "SELECT blocked_handle FROM user_blocks WHERE user_id = $1 ORDER BY created_at",
    )
    .bind(db_id(me))
    .fetch_all(&state.db)
    .await?;
    Ok(PrivacySettings {
        dm_policy: DmPolicy::from_db(policy),
        blocked: blocked.iter().filter_map(|h| h.parse().ok()).collect(),
    })
}

/// Loads the settings and tells all of the user's sessions.
async fn publish_privacy(state: &AppState, me: Snowflake) -> ApiResult<PrivacySettings> {
    let settings = load_privacy(state, me).await?;
    state.bus.publish(
        Topic::User(me),
        ServerEvent::PrivacyUpdate(settings.clone()),
    );
    Ok(settings)
}

/// `GET /users/@me/privacy`
pub async fn get(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<PrivacySettings>> {
    require_local(&state, me).await?;
    Ok(Json(load_privacy(&state, me).await?))
}

/// `PATCH /users/@me/privacy`
pub async fn update(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<UpdatePrivacyRequest>,
) -> ApiResult<Json<PrivacySettings>> {
    require_local(&state, me).await?;
    if let Some(policy) = req.dm_policy {
        sqlx::query("UPDATE users SET dm_policy = $2 WHERE id = $1")
            .bind(db_id(me))
            .bind(policy.to_db())
            .execute(&state.db)
            .await?;
    }
    Ok(Json(publish_privacy(&state, me).await?))
}

/// `PUT /users/@me/blocks/{handle}`
pub async fn block(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(handle): Path<String>,
) -> ApiResult<Json<PrivacySettings>> {
    require_local(&state, me).await?;
    state.rate_limit(&format!("block:{me}"), state.config.limits.dms)?;
    let handle = parse_handle(&handle)?;
    let my_handle = super::load_user(&state, me).await?.handle;
    if handle == my_handle {
        return Err(ApiError::bad_request(
            "invalid_handle",
            "cannot block yourself",
        ));
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM user_blocks WHERE user_id = $1")
        .bind(db_id(me))
        .fetch_one(&state.db)
        .await?;
    if count >= BLOCKS_MAX {
        return Err(ApiError::bad_request(
            "too_many_blocks",
            "block list is full",
        ));
    }
    let mut tx = state.db.begin().await?;
    lock_links(&mut tx, me).await?;
    sqlx::query(
        "INSERT INTO user_blocks (user_id, blocked_handle) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(db_id(me))
    .bind(handle.to_string())
    .execute(&mut *tx)
    .await?;
    let (local, queued) = set_dm_block(&mut tx, &state, me, &my_handle, &handle, true).await?;
    tx.commit().await?;
    for channel_id in local {
        crate::voice::end_dm_call(&state, crate::state::sf(channel_id)).await;
    }
    crate::federation::outbox::send_now(&state, &queued).await;
    Ok(Json(publish_privacy(&state, me).await?))
}

/// `DELETE /users/@me/blocks/{handle}`
pub async fn unblock(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(handle): Path<String>,
) -> ApiResult<Json<PrivacySettings>> {
    require_local(&state, me).await?;
    state.rate_limit(&format!("block:{me}"), state.config.limits.dms)?;
    let handle = parse_handle(&handle)?;
    let my_handle = super::load_user(&state, me).await?.handle;
    let mut tx = state.db.begin().await?;
    lock_links(&mut tx, me).await?;
    sqlx::query("DELETE FROM user_blocks WHERE user_id = $1 AND blocked_handle = $2")
        .bind(db_id(me))
        .bind(handle.to_string())
        .execute(&mut *tx)
        .await?;
    let (_, queued) = set_dm_block(&mut tx, &state, me, &my_handle, &handle, false).await?;
    tx.commit().await?;
    crate::federation::outbox::send_now(&state, &queued).await;
    Ok(Json(publish_privacy(&state, me).await?))
}

/// Serializes changes to a user's block list with new DMs of that user (here
/// and hosted elsewhere), until the transaction ends: a DM created at the
/// same moment as a block is either refused or closed by it. For two users,
/// lock the lower id first.
pub async fn lock_links(conn: &mut sqlx::PgConnection, user: Snowflake) -> ApiResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('dm-links:' || $1::text, 0))")
        .bind(db_id(user))
        .execute(conn)
        .await?;
    Ok(())
}

/// Whether local user `user` blocks `other`.
pub async fn blocks(
    db: impl sqlx::PgExecutor<'_>,
    user: Snowflake,
    other: &UserId,
) -> ApiResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM user_blocks WHERE user_id = $1 AND blocked_handle = $2)",
    )
    .bind(db_id(user))
    .bind(other.to_string())
    .fetch_one(db)
    .await?)
}

/// Closes DMs hosted here whose local participant blocks the other one but
/// that were left open (older versions could create such DMs). Runs on
/// start; returns how many were changed.
pub async fn repair_dm_blocks(state: &AppState) -> ApiResult<u64> {
    Ok(sqlx::query(
        "UPDATE dm_participants p SET blocked = true
         FROM dm_participants o JOIN users u ON u.id = o.user_id
         WHERE o.channel_id = p.channel_id AND o.user_id <> p.user_id AND NOT p.blocked
           AND EXISTS (SELECT 1 FROM user_blocks b WHERE b.user_id = p.user_id
                       AND b.blocked_handle = '@' || u.username || ':' || COALESCE(u.home_server, $1))",
    )
    .bind(&state.config.server_name)
    .execute(&state.db)
    .await?
    .rows_affected())
}

/// Closes or reopens the DMs between `me` and `other`, in the transaction
/// that changes the block list: locally hosted ones directly, the others
/// through their hosting server (queued in the same transaction, so a crash
/// can't leave the block list and a remote DM disagreeing). Returns the
/// local DM channels and the queued outbox rows.
async fn set_dm_block(
    tx: &mut sqlx::PgConnection,
    state: &AppState,
    me: Snowflake,
    my_handle: &UserId,
    other: &UserId,
    blocked: bool,
) -> ApiResult<(Vec<i64>, Vec<i64>)> {
    let home = (other.server_name() != state.config.server_name).then(|| other.server_name());
    let local: Vec<i64> = sqlx::query_scalar(
        "UPDATE dm_participants SET blocked = $3
         WHERE user_id = $1 AND channel_id IN (
             SELECT p.channel_id FROM dm_participants p JOIN users u ON u.id = p.user_id
             WHERE u.username = $2 AND u.home_server IS NOT DISTINCT FROM $4)
         RETURNING channel_id",
    )
    .bind(db_id(me))
    .bind(other.localpart())
    .bind(blocked)
    .bind(home)
    .fetch_all(&mut *tx)
    .await?;

    let remote: Vec<(String, i64)> = sqlx::query_as(
        "SELECT server, channel_id FROM remote_dms WHERE user_id = $1 AND with_handle = $2",
    )
    .bind(db_id(me))
    .bind(other.to_string())
    .fetch_all(&mut *tx)
    .await?;
    let mut queued = Vec::with_capacity(remote.len());
    for (server, channel_id) in remote {
        let note = DmBlockNotification {
            channel_id: crate::state::sf(channel_id),
            user: my_handle.clone(),
            blocked,
            revision: Some(state.ids.next()),
        };
        // Retried in the background while the hosting server is down; only
        // the latest state per DM is sent.
        let body = serde_json::to_string(&note).map_err(anyhow::Error::from)?;
        queued.push(
            crate::federation::outbox::enqueue(
                tx,
                state,
                &server,
                "/s2s/dm/block",
                &format!("dm-block:{channel_id}:{my_handle}"),
                body,
            )
            .await?,
        );
    }
    Ok((local, queued))
}

/// Whether two users of this server's database share a guild here.
pub async fn shares_guild(
    db: impl sqlx::PgExecutor<'_>,
    a: Snowflake,
    b: Snowflake,
) -> ApiResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM members m1 JOIN members m2 ON m1.guild_id = m2.guild_id
                        WHERE m1.user_id = $1 AND m2.user_id = $2)",
    )
    .bind(db_id(a))
    .bind(db_id(b))
    .fetch_one(db)
    .await?)
}

/// Checks whether `sender` may open a new DM with the local user
/// `recipient`. `sender_id` is the sender's row here, if one exists;
/// `vouched` means the sender's server asserts a shared guild there. Call it
/// in the transaction that creates the DM, after [`lock_links`].
pub async fn check_new_dm(
    conn: &mut sqlx::PgConnection,
    sender_id: Option<Snowflake>,
    sender: &UserId,
    recipient: Snowflake,
    vouched: bool,
) -> ApiResult<()> {
    let (policy, blocked): (i16, bool) = sqlx::query_as(
        "SELECT u.dm_policy,
                EXISTS (SELECT 1 FROM user_blocks b
                        WHERE b.user_id = u.id AND b.blocked_handle = $2)
         FROM users u WHERE u.id = $1",
    )
    .bind(db_id(recipient))
    .bind(sender.to_string())
    .fetch_one(&mut *conn)
    .await?;
    if blocked {
        return Err(dm_not_allowed());
    }
    let allowed = match DmPolicy::from_db(policy) {
        DmPolicy::Everyone => true,
        DmPolicy::Nobody => false,
        DmPolicy::SharedGuilds => {
            vouched
                || match sender_id {
                    Some(id) => shares_guild(&mut *conn, id, recipient).await?,
                    None => false,
                }
        }
    };
    if allowed {
        Ok(())
    } else {
        Err(dm_not_allowed())
    }
}

/// Whether sending in a DM is closed because a participant blocks.
pub async fn dm_blocked(state: &AppState, channel_id: Snowflake) -> ApiResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM dm_participants WHERE channel_id = $1 AND blocked)",
    )
    .bind(db_id(channel_id))
    .fetch_one(&state.db)
    .await?)
}

pub fn dm_blocked_error() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "dm_blocked",
        "messages can't be sent while one of you blocks the other",
    )
}
