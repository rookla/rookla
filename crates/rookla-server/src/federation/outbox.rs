//! Retries for S2S notifications whose destination was unreachable.
//!
//! [`deliver`] sends right away and queues the notification on failure; a
//! background task ([`spawn_background`]) retries due entries with
//! exponential backoff. A newer notification with the same dedupe key
//! replaces a queued one, so the latest state wins (e.g. block, then
//! unblock while the other server is down sends only "unblocked").

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use serde::de::IgnoredAny;
use serde_json::Value;

use crate::error::ApiResult;
use crate::state::{db_id, AppState};

/// Gives up after this many attempts (about two days with the backoff).
pub const MAX_ATTEMPTS: i32 = 16;
const FLUSH_INTERVAL: Duration = Duration::from_secs(30);
const BATCH: i64 = 50;
/// How long a worker owns claimed rows before others may retry them.
const CLAIM_SECS: i64 = 300;

/// Seconds to wait after the `attempts`-th failure: 1 min doubling up to 6 h.
pub fn backoff_secs(attempts: i32) -> i64 {
    let exp = attempts.clamp(1, 20) as u32 - 1;
    (60_i64 << exp.min(9)).min(6 * 3600)
}

/// Whether a failure is permanent (retrying won't help).
fn permanent(status: StatusCode) -> bool {
    status == StatusCode::NOT_FOUND
}

/// Posts a stored JSON body.
async fn post(state: &AppState, destination: &str, path: &str, body: &str) -> ApiResult<()> {
    let body: Value = serde_json::from_str(body).map_err(anyhow::Error::from)?;
    super::s2s::post::<_, IgnoredAny>(state, destination, path, &body).await?;
    Ok(())
}

/// Sends a signed notification now; queues it for retries if that fails.
/// Any queued older notification with the same key is dropped.
pub async fn deliver(
    state: &AppState,
    destination: &str,
    path: &str,
    dedupe_key: &str,
    body: String,
) -> ApiResult<()> {
    sqlx::query("DELETE FROM federation_outbox WHERE destination = $1 AND dedupe_key = $2")
        .bind(destination)
        .bind(dedupe_key)
        .execute(&state.db)
        .await?;
    match post(state, destination, path, &body).await {
        Ok(_) => Ok(()),
        Err(err) if permanent(err.status) => {
            tracing::info!(%destination, path, code = err.code, "S2S notification refused");
            Ok(())
        }
        Err(err) => {
            tracing::warn!(%destination, path, code = err.code, "S2S notification queued for retry");
            sqlx::query(
                "INSERT INTO federation_outbox
                     (id, destination, path, dedupe_key, body, attempts, next_attempt_at)
                 VALUES ($1, $2, $3, $4, $5, 1, now() + make_interval(secs => $6))
                 ON CONFLICT (destination, dedupe_key) DO UPDATE
                 SET path = EXCLUDED.path, body = EXCLUDED.body, attempts = 1,
                     next_attempt_at = EXCLUDED.next_attempt_at",
            )
            .bind(db_id(state.ids.next()))
            .bind(destination)
            .bind(path)
            .bind(dedupe_key)
            .bind(&body)
            .bind(backoff_secs(1) as f64)
            .execute(&state.db)
            .await?;
            Ok(())
        }
    }
}

/// Retries due notifications once. Returns how many were delivered.
pub async fn flush(state: &AppState) -> ApiResult<usize> {
    // Claim due rows, so parallel workers don't send them twice.
    let rows: Vec<(i64, String, String, String, i32)> = sqlx::query_as(
        "UPDATE federation_outbox SET next_attempt_at = now() + make_interval(secs => $2)
         WHERE id IN (SELECT id FROM federation_outbox WHERE next_attempt_at <= now()
                      ORDER BY next_attempt_at LIMIT $1 FOR UPDATE SKIP LOCKED)
         RETURNING id, destination, path, body, attempts",
    )
    .bind(BATCH)
    .bind(CLAIM_SECS as f64)
    .fetch_all(&state.db)
    .await?;
    let mut delivered = 0;
    for (id, destination, path, body, attempts) in rows {
        let result = post(state, &destination, &path, &body).await;
        let done = match &result {
            Ok(_) => {
                delivered += 1;
                true
            }
            Err(err) => permanent(err.status) || attempts + 1 >= MAX_ATTEMPTS,
        };
        if done {
            if let Err(err) = &result {
                tracing::warn!(%destination, path, code = err.code, attempts, "giving up on S2S notification");
            }
            sqlx::query("DELETE FROM federation_outbox WHERE id = $1")
                .bind(id)
                .execute(&state.db)
                .await?;
        } else {
            sqlx::query(
                "UPDATE federation_outbox SET attempts = attempts + 1,
                     next_attempt_at = now() + make_interval(secs => $2)
                 WHERE id = $1",
            )
            .bind(id)
            .bind(backoff_secs(attempts + 1) as f64)
            .execute(&state.db)
            .await?;
        }
    }
    Ok(delivered)
}

/// Retries queued notifications every 30 seconds.
pub fn spawn_background(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(FLUSH_INTERVAL);
        loop {
            tick.tick().await;
            if let Err(err) = flush(&state).await {
                tracing::warn!(code = err.code, "federation outbox flush failed");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff_secs(1), 60);
        assert_eq!(backoff_secs(2), 120);
        assert_eq!(backoff_secs(5), 960);
        assert_eq!(backoff_secs(10), 6 * 3600);
        assert_eq!(backoff_secs(MAX_ATTEMPTS), 6 * 3600);
    }
}
