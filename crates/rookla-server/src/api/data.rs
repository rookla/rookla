//! Self-service data export and account deletion (GDPR articles 15, 17
//! and 20).
//!
//! Deleted accounts stay as an anonymous tombstone row: the username is
//! never handed out again, because other servers know the account by its
//! handle and a new owner of the name would inherit its identity there.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use rookla_proto::gateway::ServerEvent;
use rookla_proto::moderation::DeleteAccountRequest;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgConnection};

use super::account::require_local;
use crate::auth::{password, AuthUser};
use crate::error::{ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

/// Shown instead of the display name of deleted accounts.
pub const DELETED_NAME: &str = "Deleted user";

/// Runs `sql` (with the user id as `$1`) and returns its rows as a JSON
/// array. Ids must be selected as text: JSON numbers lose precision above
/// 2^53 in JavaScript.
async fn rows(conn: &mut PgConnection, user: i64, sql: &str) -> ApiResult<Value> {
    let text: String = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT COALESCE(jsonb_agg(to_jsonb(x)), '[]'::jsonb)::text FROM ({sql}) x"
    )))
    .bind(user)
    .fetch_one(conn)
    .await?;
    serde_json::from_str(&text).map_err(|_| ApiError::internal())
}

/// `GET /users/@me/export`: everything this server stores about the user,
/// as JSON. Encrypted messages are listed without content (the server
/// only has ciphertext); files are listed and can be downloaded one by one.
pub async fn export(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<impl IntoResponse> {
    state.rate_limit(
        &format!("export:{me}"),
        crate::ratelimit::Rule::new(3, 3600),
    )?;
    let id = db_id(me);
    // Everything as of the same moment.
    let mut tx = state.db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let account = rows(
        &mut tx,
        id,
        "SELECT id::text, username, home_server, display_name, avatar_hash, created_at,
                bio, accent_color, banner_color, frame_hash, nameplate_hash, banner_hash, dm_policy, guild_order, storage_quota, now() AS exported_at
         FROM users WHERE id = $1",
    )
    .await?;
    let account = account.get(0).cloned().unwrap_or(Value::Null);
    let guilds = rows(
        &mut tx,
        id,
        "SELECT g.id::text, g.name, m.joined_at, g.owner_id = $1 AS owner,
                COALESCE(array_agg(r.name ORDER BY r.position) FILTER (WHERE r.name IS NOT NULL), '{}') AS roles
         FROM members m
         JOIN guilds g ON g.id = m.guild_id
         LEFT JOIN member_roles mr ON mr.guild_id = m.guild_id AND mr.user_id = m.user_id
         LEFT JOIN roles r ON r.id = mr.role_id
         WHERE m.user_id = $1
         GROUP BY g.id, m.joined_at
         ORDER BY m.joined_at",
    )
    .await?;
    let direct_messages = rows(
        &mut tx,
        id,
        "SELECT c.id::text, c.encrypted,
                ARRAY(SELECT u.username || COALESCE(':' || u.home_server, '')
                      FROM dm_participants p2 JOIN users u ON u.id = p2.user_id
                      WHERE p2.channel_id = c.id AND p2.user_id <> $1) AS participants
         FROM dm_participants p JOIN channels c ON c.id = p.channel_id
         WHERE p.user_id = $1 ORDER BY c.id",
    )
    .await?;
    let messages = rows(
        &mut tx,
        id,
        &format!(
            "SELECT m.id::text, m.channel_id::text, c.guild_id::text, c.name AS channel,
                    m.created_at, m.edited_at,
                    CASE WHEN m.mls_kind IS NULL THEN m.content END AS content,
                    m.mls_kind IS NOT NULL AS encrypted
             FROM messages m JOIN channels c ON c.id = m.channel_id
             WHERE m.author_id = $1 AND m.kind = 0 AND m.mls_kind IS DISTINCT FROM {}
             ORDER BY m.id",
            super::e2ee::MLS_COMMIT
        ),
    )
    .await?;
    // Written by the server when the user joined.
    let join_notices = rows(
        &mut tx,
        id,
        "SELECT m.id::text, m.channel_id::text, c.guild_id::text, m.created_at
         FROM messages m JOIN channels c ON c.id = m.channel_id
         WHERE m.author_id = $1 AND m.kind <> 0 ORDER BY m.id",
    )
    .await?;
    let attachments = rows(
        &mut tx,
        id,
        "SELECT id::text, message_id::text, channel_id::text, filename, size, content_type,
                encrypted, created_at, expires_at, deleted
         FROM attachments WHERE uploader_id = $1 ORDER BY id",
    )
    .await?;
    let devices = rows(
        &mut tx,
        id,
        "SELECT id::text, name, created_at FROM devices WHERE user_id = $1 ORDER BY id",
    )
    .await?;
    let blocks = rows(
        &mut tx,
        id,
        "SELECT blocked_handle, created_at FROM user_blocks WHERE user_id = $1",
    )
    .await?;
    let notification_settings = rows(
        &mut tx,
        id,
        "SELECT target_id::text, level, muted FROM notification_settings WHERE user_id = $1",
    )
    .await?;
    let read_states = rows(
        &mut tx,
        id,
        "SELECT channel_id::text, last_read_id::text FROM read_states WHERE user_id = $1",
    )
    .await?;
    let reports = rows(
        &mut tx,
        id,
        "SELECT id::text, guild_id::text, message_id::text, category, reason, created_at
         FROM reports WHERE reporter_id = $1 ORDER BY id",
    )
    .await?;
    let decorations = rows(
        &mut tx,
        id,
        "SELECT id::text, kind, name, hash, status, review_note, created_at
         FROM decorations WHERE creator_id = $1 ORDER BY id",
    )
    .await?;
    let decoration_reports = rows(
        &mut tx,
        id,
        "SELECT hash, reason, created_at FROM decoration_reports
         WHERE reporter_id = $1 ORDER BY created_at",
    )
    .await?;
    let guild_invites = rows(
        &mut tx,
        id,
        "SELECT code, guild_id::text, created_at, expires_at, max_uses, uses
         FROM invites WHERE creator_id = $1 ORDER BY created_at",
    )
    .await?;
    let registration_invites = rows(
        &mut tx,
        id,
        "SELECT code, created_at, expires_at, max_uses, uses
         FROM registration_invites WHERE created_by = $1 ORDER BY created_at",
    )
    .await?;
    let invited_accounts = rows(
        &mut tx,
        id,
        "SELECT username FROM users WHERE invited_by = $1 AND deleted_at IS NULL ORDER BY id",
    )
    .await?;
    let sessions = rows(
        &mut tx,
        id,
        // A session's id is made when signing in; its tokens are newer.
        &format!(
            "SELECT to_timestamp(((family_id >> 22) + {}) / 1000.0) AS signed_in_at,
                    max(expires_at) AS expires_at
             FROM refresh_tokens
             WHERE user_id = $1 AND used_at IS NULL AND expires_at > now()
             GROUP BY family_id ORDER BY 1",
            rookla_proto::id::EPOCH_MS
        ),
    )
    .await?;
    tx.commit().await?;
    let body = json!({
        "format": "rookla-export/1",
        "server": state.config.server_name,
        "account": account,
        "guilds": guilds,
        "direct_messages": direct_messages,
        "messages": messages,
        "join_notices": join_notices,
        "attachments": attachments,
        "encryption_devices": devices,
        "blocked_users": blocks,
        "guild_invites": guild_invites,
        "registration_invites": registration_invites,
        "invited_accounts": invited_accounts,
        "notification_settings": notification_settings,
        "read_states": read_states,
        "reports_filed": reports,
        "decorations": decorations,
        "decoration_reports_filed": decoration_reports,
        "sessions": sessions,
    });
    Ok((
        [(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"rookla-export.json\"",
        )],
        Json(body),
    ))
}

/// `DELETE /users/@me` `{password, delete_messages}`: deletes the account.
/// Owners must hand over or delete their guilds first (409 `owns_guilds`).
pub async fn delete_account(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<DeleteAccountRequest>,
) -> ApiResult<StatusCode> {
    require_local(&state, me).await?;
    state.rate_limit(&format!("password:{me}"), state.config.limits.auth)?;
    let id = db_id(me);
    let stored: Option<String> =
        sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
    if !password::verify(req.password, stored).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "invalid_credentials",
            "the password is wrong",
        ));
    }
    check_owns_none(&mut *state.db.acquire().await?, me).await?;

    // Not stopped halfway by the request's timeout or a closed connection.
    tokio::spawn(async move {
        let queued = erase(&state, me, req.delete_messages, true).await?;
        // The account is gone, whatever happens now.
        if let Err(e) = super::users::profile_changed(&state, me, queued).await {
            tracing::warn!(user_id = %me, error = %e.message, "announcing a deleted account failed");
        }
        tracing::info!(user_id = %me, "account deleted by its owner");
        ApiResult::Ok(())
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(StatusCode::NO_CONTENT)
}

/// Refuses with `owns_guilds` while the user owns a guild.
async fn check_owns_none(
    conn: &mut sqlx::PgConnection,
    me: rookla_proto::Snowflake,
) -> ApiResult<()> {
    let owned: Vec<String> =
        sqlx::query_scalar("SELECT name FROM guilds WHERE owner_id = $1 ORDER BY name")
            .bind(db_id(me))
            .fetch_all(conn)
            .await?;
    if !owned.is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "owns_guilds",
            format!(
                "transfer or delete these guilds first: {}",
                owned.join(", ")
            ),
        ));
    }
    Ok(())
}

/// Removes an account's memberships, sessions, devices and personal data
/// and leaves an anonymous tombstone (`deleted_at`, suspended). Messages in
/// channels stay unless `delete_messages`. Works for local accounts and for
/// copies of remote ones (after their home server announced the deletion).
/// The caller handles owned guilds first.
///
/// With `announce` (a local account), the profile change and the deletion
/// are queued for every server that knows the user in the same transaction,
/// so they can't be lost once the local data is gone; the returned outbox
/// rows are for [`crate::federation::outbox::send_all`].
pub async fn erase(
    state: &Arc<AppState>,
    me: rookla_proto::Snowflake,
    delete_messages: bool,
    announce: bool,
) -> ApiResult<Vec<i64>> {
    let id = db_id(me);
    crate::voice::disconnect_everywhere(state, me).await;
    let mut attempts = 0;
    let mut tx = loop {
        let mut tx = state.db.begin().await?;
        // Images before the user's row, like everywhere else: the other way
        // round two changes could wait for each other.
        let locked = super::decorations::lock_images_of(&mut tx, id).await?;
        super::account::lock_sessions(&mut tx, me).await?;
        // One added between the two isn't locked: start over.
        let images = super::decorations::images_of(&mut tx, id).await?;
        if images.iter().all(|hash| locked.contains(hash)) {
            break tx;
        }
        attempts += 1;
        if attempts >= 10 {
            return Err(ApiError::internal());
        }
    };
    // Blocks guild creation and ownership transfers to this user (their
    // foreign key check locks the row), then checks again: one that
    // committed since the caller's check would be left without an owner.
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    check_owns_none(&mut tx, me).await?;
    let guilds: Vec<i64> =
        sqlx::query_scalar("DELETE FROM members WHERE user_id = $1 RETURNING guild_id")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    // Messages in channels: kept (shown as by a deleted user) unless asked.
    let deleted: Vec<(i64, i64)> = if delete_messages {
        sqlx::query_as(AssertSqlSafe(format!(
            "DELETE FROM messages WHERE author_id = $1 AND mls_kind IS DISTINCT FROM {}
             RETURNING id, channel_id",
            super::e2ee::MLS_COMMIT
        )))
        .bind(id)
        .fetch_all(&mut *tx)
        .await?
    } else {
        Vec::new()
    };
    for table in [
        "refresh_tokens",
        "devices",
        "key_backups",
        "mls_welcomes",
        "invites",
        "message_mentions",
        "notification_settings",
        "read_states",
        "remote_dms",
        "user_blocks",
        "voice_mutes",
        "decoration_reviewers",
    ] {
        let column = if table == "invites" {
            "creator_id"
        } else {
            "user_id"
        };
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE {column} = $1"
        )))
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    // Files go away with the account; the cleanup task removes the blobs.
    sqlx::query("UPDATE attachments SET expires_at = now() WHERE uploader_id = $1 AND NOT deleted")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    // Unused invites of a member; operators' invites belong to the server.
    sqlx::query("DELETE FROM registration_invites WHERE created_by = $1 AND by_member")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE registration_invites SET created_by = NULL WHERE created_by = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let decorations = super::decorations::forget_user(&mut tx, id).await?;
    let avatar: Option<String> = sqlx::query_scalar(
        "UPDATE users u SET display_name = $2, password_hash = NULL, avatar_hash = NULL,
                frame_hash = NULL, nameplate_hash = NULL, banner_hash = NULL,
                bio = '', accent_color = NULL, banner_color = NULL, guild_order = '{}',
                storage_quota = NULL, suspended_at = now(), suspension_reason = NULL,
                totp_secret = NULL, totp_pending_secret = NULL, must_change_password = false,
                deleted_at = now()
         FROM users o WHERE u.id = $1 AND o.id = u.id
         RETURNING o.avatar_hash",
    )
    .bind(id)
    .bind(DELETED_NAME)
    .fetch_one(&mut *tx)
    .await?;
    for table in ["recovery_codes", "password_resets"] {
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE user_id = $1"
        )))
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    if let Some(hash) = avatar {
        super::unused_files::queue(&mut tx, &super::avatars::key(id, &hash)).await?;
    }
    let mut queued = Vec::new();
    if announce {
        queued = crate::federation::queue_profile(&mut tx, state, me).await?;
        queued.extend(
            crate::federation::queue_account_deleted(&mut tx, state, me, delete_messages).await?,
        );
    }
    tx.commit().await?;

    if !decorations.is_empty() {
        super::decorations::delete_unused(state, decorations).await;
        super::reviews::decorations_changed(state).await;
    }

    // Rejects every token and closes gateway connections.
    state.guard.set_suspended(me, true);
    if let Err(e) = rename_in_guilds(state, me).await {
        tracing::warn!(user_id = %me, error = %e.message, "a deleted account keeps its name in open clients");
    }
    for guild in guilds {
        state.bus.publish(
            Topic::Guild(sf(guild)),
            ServerEvent::MemberRemove {
                guild_id: sf(guild),
                user_id: me,
            },
        );
    }
    let cleanup = state.clone();
    tokio::spawn(async move {
        publish_deleted_messages(&cleanup, deleted).await;
        let _ = super::attachments::cleanup_once(&cleanup).await;
    });
    Ok(queued)
}

/// Tells every guild with messages of a deleted account its new name, also
/// those it had left before: clients show it at the messages.
async fn rename_in_guilds(state: &AppState, me: rookla_proto::Snowflake) -> ApiResult<()> {
    let user = super::load_user(state, me).await?;
    let guilds: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT c.guild_id FROM messages m JOIN channels c ON c.id = m.channel_id
         WHERE m.author_id = $1 AND c.guild_id IS NOT NULL",
    )
    .bind(db_id(me))
    .fetch_all(&state.db)
    .await?;
    for guild in guilds {
        state.bus.publish(
            Topic::Guild(sf(guild)),
            ServerEvent::UserUpdate(user.clone()),
        );
    }
    Ok(())
}

/// Announces the messages of a deleted account, a few at a time so that
/// connections can keep up.
async fn publish_deleted_messages(state: &AppState, deleted: Vec<(i64, i64)>) {
    let mut by_channel: HashMap<i64, Vec<i64>> = HashMap::new();
    for (message, channel) in deleted {
        by_channel.entry(channel).or_default().push(message);
    }
    for (channel, messages) in by_channel {
        let topics = match channel_topics(state, channel).await {
            Ok(topics) => topics,
            Err(err) => {
                tracing::warn!(error = %err, channel, "failed to announce deleted messages");
                continue;
            }
        };
        for chunk in messages.chunks(50) {
            for &id in chunk {
                for topic in &topics {
                    state.bus.publish(
                        *topic,
                        ServerEvent::MessageDelete {
                            id: sf(id),
                            channel_id: sf(channel),
                        },
                    );
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}

/// Who hears about a channel's messages: its guild or the DM's participants.
async fn channel_topics(state: &AppState, channel: i64) -> sqlx::Result<Vec<Topic>> {
    let guild: Option<Option<i64>> =
        sqlx::query_scalar("SELECT guild_id FROM channels WHERE id = $1")
            .bind(channel)
            .fetch_optional(&state.db)
            .await?;
    Ok(match guild {
        Some(Some(guild)) => vec![Topic::Guild(sf(guild))],
        Some(None) => sqlx::query_scalar::<_, i64>(
            "SELECT user_id FROM dm_participants WHERE channel_id = $1",
        )
        .bind(channel)
        .fetch_all(&state.db)
        .await?
        .into_iter()
        .map(|user| Topic::User(sf(user)))
        .collect(),
        None => Vec::new(),
    })
}
