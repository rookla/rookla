//! Retries for S2S notifications whose destination was unreachable.
//!
//! [`enqueue`] stores the notification (in the transaction of the change it
//! announces) and [`send`] sends it right away after the commit; on failure
//! it stays queued and a background task ([`spawn_background`]) retries due
//! entries with exponential backoff, then parks them (see [`MAX_ATTEMPTS`]). A newer notification with the same
//! dedupe key replaces a queued one, so the latest state wins (e.g. block,
//! then unblock while the other server is down sends only "unblocked").
//!
//! Only whoever holds a row's claim (`claimed_until` in the future) sends
//! it, a [`deliver`] call or a worker. A newer notification for the same key
//! is never sent in parallel, because it could arrive before the older
//! in-flight one; it replaces the row's body instead and goes out once the
//! claim holder is done. A row is deleted only if its body is still the one
//! that was sent.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use futures_util::StreamExt;
use serde::de::IgnoredAny;
use serde_json::Value;
use sqlx::PgConnection;

use crate::error::ApiResult;
use crate::state::{db_id, AppState};

/// After this many attempts (about two days with the backoff) a
/// notification is parked: it is retried only once a day, and right away
/// when the destination is reachable again ([`wake`]). It is never dropped,
/// so a peer that comes back after a long outage still gets the latest state.
pub const MAX_ATTEMPTS: i32 = 16;
const PARKED_RETRY_SECS: i64 = 24 * 3600;
const FLUSH_INTERVAL: Duration = Duration::from_secs(30);
/// Notifications taken per run, and of those for one server.
const BATCH: i64 = 400;
const BATCH_PER_SERVER: i64 = 50;
/// Servers written to at the same time, so those that don't answer hardly
/// delay the others.
const PARALLEL_SERVERS: usize = 16;
/// How long a worker owns claimed rows before others may retry them.
const CLAIM_SECS: i64 = 300;
/// A worker stops sending after this long and releases the rest of its
/// batch, so it never runs past its claim.
const BATCH_DEADLINE: Duration = Duration::from_secs(CLAIM_SECS as u64 / 2);
/// How many bodies one [`deliver`] call sends before leaving the rest to
/// the worker.
const DIRECT_ROUNDS: usize = 4;

/// Seconds to wait after the `attempts`-th failure: 1 min doubling up to 6 h.
pub fn backoff_secs(attempts: i32) -> i64 {
    let exp = attempts.clamp(1, 20) as u32 - 1;
    (60_i64 << exp.min(9)).min(6 * 3600)
}

/// Seconds to wait after the `attempts`-th failure, parked ones included.
fn retry_delay_secs(attempts: i32) -> i64 {
    if attempts >= MAX_ATTEMPTS {
        PARKED_RETRY_SECS
    } else {
        backoff_secs(attempts)
    }
}

/// Whether a failure is permanent (retrying won't help). The news of a
/// deleted account is never given up: receivers accept it for unknown users
/// too, so a 404 only means that something went wrong there.
fn permanent(status: StatusCode, path: &str) -> bool {
    status == StatusCode::NOT_FOUND && path != "/s2s/account-deleted"
}

/// Posts a stored JSON body.
async fn post(state: &AppState, destination: &str, path: &str, body: &str) -> ApiResult<()> {
    let body: Value = serde_json::from_str(body).map_err(anyhow::Error::from)?;
    super::s2s::post::<_, IgnoredAny>(state, destination, path, &body).await?;
    Ok(())
}

/// Queues a signed notification in the caller's transaction, replacing any
/// queued older one with the same key. Queue it in the transaction that
/// makes the change it announces, so a crash can't commit one without the
/// other; after the commit, [`send`] (or [`send_all`]) delivers it right
/// away, and otherwise the background worker does.
pub async fn enqueue(
    conn: &mut PgConnection,
    state: &AppState,
    destination: &str,
    path: &str,
    dedupe_key: &str,
    body: String,
) -> ApiResult<i64> {
    // A parked row starts over: the new body deserves its own attempts.
    Ok(sqlx::query_scalar(
        "INSERT INTO federation_outbox
             (id, destination, path, dedupe_key, body, attempts, next_attempt_at)
         VALUES ($1, $2, $3, $4, $5, 1, now())
         ON CONFLICT (destination, dedupe_key) DO UPDATE
             SET path = EXCLUDED.path, body = EXCLUDED.body, attempts = 1,
                 next_attempt_at = now()
         RETURNING id",
    )
    .bind(db_id(state.ids.next()))
    .bind(destination)
    .bind(path)
    .bind(dedupe_key)
    .bind(&body)
    .fetch_one(conn)
    .await?)
}

/// Sends a queued notification now, if nobody else is sending it; on
/// failure it stays queued for the worker.
///
/// Only the holder of the row's claim sends it, so notifications for one
/// key never race each other: if another call or a worker is already
/// sending, a newer body waits in the row and the claim holder sends it next.
pub async fn send(state: &AppState, id: i64) -> ApiResult<()> {
    let claimed: Option<(String, String, String)> = sqlx::query_as(
        "UPDATE federation_outbox SET claimed_until = now() + make_interval(secs => $2)
         WHERE id = $1 AND (claimed_until IS NULL OR claimed_until <= now())
         RETURNING destination, path, body",
    )
    .bind(id)
    .bind(CLAIM_SECS as f64)
    .fetch_optional(&state.db)
    .await?;
    let Some((destination, mut path, mut body)) = claimed else {
        // Already delivered, or someone is sending an older body right now
        // and ours goes out next.
        return Ok(());
    };

    // Bounded, so a burst of changes can't keep one request busy; the
    // worker picks up whatever is left.
    for _ in 0..DIRECT_ROUNDS {
        match post(state, &destination, &path, &body).await {
            Ok(_) => wake(state, &destination).await?,
            Err(err) if permanent(err.status, &path) => {
                tracing::info!(%destination, path, code = err.code, "S2S notification refused");
            }
            Err(err) => {
                tracing::warn!(%destination, path, code = err.code, "S2S notification queued for retry");
                // A newer body (if one replaced ours) stays due right away.
                sqlx::query(
                    "UPDATE federation_outbox SET next_attempt_at = now() + make_interval(secs => $3)
                     WHERE id = $1 AND body = $2",
                )
                .bind(id)
                .bind(&body)
                .bind(backoff_secs(1) as f64)
                .execute(&state.db)
                .await?;
                break;
            }
        }
        let done = sqlx::query("DELETE FROM federation_outbox WHERE id = $1 AND body = $2")
            .bind(id)
            .bind(&body)
            .execute(&state.db)
            .await?
            .rows_affected()
            == 1;
        if done {
            return Ok(());
        }
        // A newer body arrived while we were sending: send it too.
        let Some((next_path, next_body)) =
            sqlx::query_as("SELECT path, body FROM federation_outbox WHERE id = $1")
                .bind(id)
                .fetch_optional(&state.db)
                .await?
        else {
            return Ok(());
        };
        (path, body) = (next_path, next_body);
    }
    release(state, id).await
}

/// Sends queued notifications in order and waits for that; whatever fails
/// stays queued for the worker.
pub async fn send_now(state: &AppState, ids: &[i64]) {
    for &id in ids {
        if let Err(e) = send(state, id).await {
            tracing::warn!(code = e.code, "sending a queued S2S notification failed");
        }
    }
}

/// Like [`send_now`], in the background.
pub fn send_all(state: &Arc<AppState>, ids: Vec<i64>) {
    if ids.is_empty() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move { send_now(&state, &ids).await });
}

/// `destination` answered (a delivery went through or it sent us a signed
/// request): parked notifications for it are due again.
pub async fn wake(state: &AppState, destination: &str) -> ApiResult<()> {
    let woken = sqlx::query(
        "UPDATE federation_outbox SET attempts = 1, next_attempt_at = now()
         WHERE destination = $1 AND attempts >= $2",
    )
    .bind(destination)
    .bind(MAX_ATTEMPTS)
    .execute(&state.db)
    .await?
    .rows_affected();
    if woken > 0 {
        tracing::info!(%destination, woken, "server reachable again, resending parked S2S notifications");
    }
    Ok(())
}

/// Retries due notifications once. Returns how many were delivered.
pub async fn flush(state: &AppState) -> ApiResult<usize> {
    // Claim due rows, so parallel workers don't send them twice.
    let rows: Vec<(i64, String, String, String, i32)> = sqlx::query_as(
        "UPDATE federation_outbox SET claimed_until = now() + make_interval(secs => $2)
         WHERE (claimed_until IS NULL OR claimed_until <= now())
           AND id IN (SELECT id FROM (
                          SELECT id, attempts, next_attempt_at,
                                 row_number() OVER (PARTITION BY destination
                                                    ORDER BY next_attempt_at, id) AS place
                          FROM federation_outbox
                          WHERE next_attempt_at <= now()
                            AND (claimed_until IS NULL OR claimed_until <= now())) due
                      WHERE place <= $3
                      ORDER BY attempts, next_attempt_at LIMIT $1)
         RETURNING id, destination, path, body, attempts",
    )
    .bind(BATCH)
    .bind(CLAIM_SECS as f64)
    .bind(BATCH_PER_SERVER)
    .fetch_all(&state.db)
    .await?;
    let started = Instant::now();
    let mut by_server: HashMap<String, Vec<Due>> = HashMap::new();
    for (id, destination, path, body, attempts) in rows {
        by_server.entry(destination).or_default().push(Due {
            id,
            path,
            body,
            attempts,
        });
    }
    let results: Vec<ApiResult<usize>> = futures_util::stream::iter(by_server)
        .map(|(server, due)| flush_server(state, server, due, started))
        .buffer_unordered(PARALLEL_SERVERS)
        .collect()
        .await;
    results.into_iter().sum()
}

struct Due {
    id: i64,
    path: String,
    body: String,
    attempts: i32,
}

/// Sends the claimed notifications for one server, one after the other.
async fn flush_server(
    state: &AppState,
    destination: String,
    due: Vec<Due>,
    started: Instant,
) -> ApiResult<usize> {
    let mut unreachable = false;
    let mut delivered = 0;
    for Due {
        id,
        path,
        body,
        attempts,
    } in due
    {
        if started.elapsed() > BATCH_DEADLINE {
            // Leave the rest due for the next run.
            release(state, id).await?;
            continue;
        }
        if unreachable {
            // Don't wait for the same dead server again in this run.
            sqlx::query(
                "UPDATE federation_outbox SET next_attempt_at = now() + make_interval(secs => $3)
                 WHERE id = $1 AND body = $2",
            )
            .bind(id)
            .bind(&body)
            .bind(retry_delay_secs(attempts) as f64)
            .execute(&state.db)
            .await?;
            release(state, id).await?;
            continue;
        }
        let result = post(state, &destination, &path, &body).await;
        let done = match &result {
            Ok(_) => {
                delivered += 1;
                wake(state, &destination).await?;
                true
            }
            Err(err) => {
                let done = permanent(err.status, &path);
                unreachable = !done;
                done
            }
        };
        // Only touch the row if no newer body replaced it meanwhile; a
        // replaced row is released below and sent in the next run.
        if done {
            sqlx::query("DELETE FROM federation_outbox WHERE id = $1 AND body = $2")
                .bind(id)
                .bind(&body)
                .execute(&state.db)
                .await?;
        } else {
            if attempts + 1 == MAX_ATTEMPTS {
                if let Err(err) = &result {
                    tracing::warn!(%destination, path, code = err.code, attempts, "parking S2S notification until the server is reachable again");
                }
            }
            sqlx::query(
                "UPDATE federation_outbox SET attempts = attempts + 1,
                     next_attempt_at = now() + make_interval(secs => $3)
                 WHERE id = $1 AND body = $2",
            )
            .bind(id)
            .bind(&body)
            .bind(retry_delay_secs(attempts + 1) as f64)
            .execute(&state.db)
            .await?;
        }
        release(state, id).await?;
    }
    Ok(delivered)
}

/// Ends a worker's claim on a row (no-op if it was deleted).
async fn release(state: &AppState, id: i64) -> ApiResult<()> {
    sqlx::query("UPDATE federation_outbox SET claimed_until = NULL WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(())
}

/// Retries queued notifications and removes expired nonces every 30 seconds.
pub fn spawn_background(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(FLUSH_INTERVAL);
        loop {
            tick.tick().await;
            if let Err(err) = flush(&state).await {
                tracing::warn!(code = err.code, "federation outbox flush failed");
            }
            if let Err(err) = super::delete_expired_nonces(&state.db).await {
                tracing::warn!(code = err.code, "deleting expired federation nonces failed");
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
        assert_eq!(retry_delay_secs(MAX_ATTEMPTS - 1), 6 * 3600);
        assert_eq!(retry_delay_secs(MAX_ATTEMPTS), PARKED_RETRY_SECS);
    }
}
