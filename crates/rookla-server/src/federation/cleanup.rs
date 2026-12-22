//! Forgets users of other servers that have nothing left here.
//!
//! A remote user gets a local `users` row when they join a guild or a DM
//! hosted here. Once they are in no guild and no DM anymore, the row (with
//! its sessions, devices, read states and profile) has no purpose. The
//! cleanup task marks such users (`inactive_since`) and, after
//! [`Config::remote_user_retention`](crate::config::Config::remote_user_retention),
//! ends their sessions and removes the row. Where messages, bans, reports or
//! audit entries still refer to the user, the row stays (so those keep
//! their author or target, and a ban keeps working) without the personal
//! data and sessions (`pruned_at`). Coming back (a new federation session,
//! a DM) brings the profile back; a new guild or DM clears the mark.

use std::sync::Arc;
use std::time::Duration;

use rookla_proto::gateway::ServerEvent;
use sqlx::AssertSqlSafe;

use crate::error::ApiResult;
use crate::events::Topic;
use crate::state::{sf, AppState};

/// How often the task runs.
const INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Users handled per run (the rest follow in the next one).
const BATCH: i64 = 200;
/// A session refreshed this recently counts as in use: e.g. a user who
/// just connected to accept an invite and hasn't joined yet.
const IN_USE_SECS: f64 = 60.0 * 60.0;

/// SQL condition: user `u` still needs their row to take part here.
const ACTIVE: &str = "(EXISTS (SELECT 1 FROM members m WHERE m.user_id = u.id)
     OR EXISTS (SELECT 1 FROM dm_participants d WHERE d.user_id = u.id))";

/// SQL condition: something here still refers to user `u`, so the row is
/// kept (without personal data) instead of deleted. Join notices
/// (`kind` 1) don't count: they go with the user.
const REFERENCED: &str =
    "(EXISTS (SELECT 1 FROM messages x WHERE x.author_id = u.id AND x.kind = 0)
     OR EXISTS (SELECT 1 FROM guild_bans x WHERE x.user_id = u.id)
     OR EXISTS (SELECT 1 FROM voice_mutes x WHERE x.user_id = u.id)
     OR EXISTS (SELECT 1 FROM reports x
                WHERE x.reporter_id = u.id OR x.reported_user_id = u.id)
     OR EXISTS (SELECT 1 FROM audit_log x WHERE x.actor_id = u.id OR x.target_id = u.id)
     OR EXISTS (SELECT 1 FROM operator_audit_log x
                WHERE x.actor_id = u.id OR x.target_id = u.id))";

/// What one run did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Users newly marked as inactive.
    pub marked: u64,
    /// Rows deleted.
    pub deleted: u64,
    /// Rows kept without personal data and sessions.
    pub pruned: u64,
}

/// One pass: updates the marks and handles users inactive for longer than
/// the retention period (nothing, with the retention off).
pub async fn run_once(state: &AppState) -> ApiResult<Outcome> {
    let Some(retention) = state.config.remote_user_retention else {
        return Ok(Outcome::default());
    };
    sqlx::query(AssertSqlSafe(format!(
        "UPDATE users u SET inactive_since = NULL
         WHERE home_server IS NOT NULL AND inactive_since IS NOT NULL AND {ACTIVE}"
    )))
    .execute(&state.db)
    .await?;
    let marked = sqlx::query(AssertSqlSafe(format!(
        "UPDATE users u SET inactive_since = now()
         WHERE home_server IS NOT NULL AND inactive_since IS NULL AND pruned_at IS NULL
           AND deleted_at IS NULL AND NOT {ACTIVE}"
    )))
    .execute(&state.db)
    .await?
    .rows_affected();

    let due: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM users
         WHERE home_server IS NOT NULL AND pruned_at IS NULL
           AND inactive_since < now() - make_interval(secs => $1)
         ORDER BY inactive_since LIMIT $2",
    )
    .bind(retention.as_secs_f64())
    .bind(BATCH)
    .fetch_all(&state.db)
    .await?;
    let mut outcome = Outcome {
        marked,
        ..Outcome::default()
    };
    for id in due {
        match forget(state, id).await {
            Ok(Some(true)) => outcome.deleted += 1,
            Ok(Some(false)) => outcome.pruned += 1,
            Ok(None) => {}
            // One stubborn row must not keep the others.
            Err(e) => {
                tracing::warn!(user_id = id, error = %e.message, "forgetting a remote user failed");
            }
        }
    }
    Ok(outcome)
}

/// Ends the sessions of remote user `id` and deletes the row, or clears its
/// personal data where it is still referred to. `Some(true)` = deleted,
/// `Some(false)` = kept, `None` = in use again (nothing done).
async fn forget(state: &AppState, id: i64) -> ApiResult<Option<bool>> {
    let mut tx = state.db.begin().await?;
    // Joining a guild or DM meanwhile waits for this (their foreign key
    // locks the row) and sees the outcome; checked again under the lock.
    let still_due: bool = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT NOT {ACTIVE} AND NOT EXISTS (
                    SELECT 1 FROM refresh_tokens t
                    WHERE t.user_id = u.id AND t.used_at IS NULL
                      AND t.created_at > now() - make_interval(secs => $2))
         FROM users u WHERE u.id = $1 AND u.pruned_at IS NULL FOR UPDATE"
    )))
    .bind(id)
    .bind(IN_USE_SECS)
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or(false);
    if !still_due {
        return Ok(None);
    }
    let sessions: Vec<i64> =
        sqlx::query_scalar("SELECT DISTINCT family_id FROM refresh_tokens WHERE user_id = $1")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    crate::guard::persist_revoked(&mut tx, &sessions).await?;
    let referenced: bool = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT {REFERENCED} FROM users u WHERE u.id = $1"
    )))
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let notices = if referenced {
        for table in [
            "refresh_tokens",
            "devices",
            "key_backups",
            "mls_welcomes",
            "message_mentions",
            "notification_settings",
            "read_states",
        ] {
            sqlx::query(AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE user_id = $1"
            )))
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("DELETE FROM invites WHERE creator_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        // The name stays: it is shown with the user's old messages.
        sqlx::query(
            "UPDATE users SET avatar_hash = NULL, frame_hash = NULL, nameplate_hash = NULL, bio = '', accent_color = NULL,
                    banner_color = NULL, storage_quota = NULL,
                    inactive_since = NULL, pruned_at = now()
             WHERE id = $1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        Vec::new()
    } else {
        let notices: Vec<(i64, i64, Option<i64>)> = sqlx::query_as(
            "DELETE FROM messages m USING channels c
             WHERE m.author_id = $1 AND c.id = m.channel_id
             RETURNING m.id, m.channel_id, c.guild_id",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM users WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        notices
    };
    tx.commit().await?;
    for (message, channel, guild) in notices {
        if let Some(guild) = guild {
            state.bus.publish(
                Topic::Guild(sf(guild)),
                ServerEvent::MessageDelete {
                    id: sf(message),
                    channel_id: sf(channel),
                },
            );
        }
    }
    if !sessions.is_empty() {
        state
            .guard
            .revoke_sessions(sf(id), sessions.into_iter().map(sf), None);
    }
    Ok(Some(!referenced))
}

/// Runs [`run_once`] every hour.
pub fn spawn_background(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(INTERVAL);
        loop {
            tick.tick().await;
            match run_once(&state).await {
                Ok(Outcome {
                    deleted: 0,
                    pruned: 0,
                    ..
                }) => {}
                Ok(o) => tracing::info!(
                    deleted = o.deleted,
                    pruned = o.pruned,
                    "forgot users of other servers that have nothing left here"
                ),
                Err(e) => tracing::warn!(error = %e.message, "remote user cleanup failed"),
            }
        }
    });
}
