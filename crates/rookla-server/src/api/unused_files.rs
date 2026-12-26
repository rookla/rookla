//! Files nothing refers to anymore, deleted in the background and retried
//! until the storage confirms it.

use sqlx::PgConnection;

use super::decorations;
use crate::state::AppState;

/// Most files deleted per run.
const BATCH: i64 = 500;

/// Queues a file in the transaction that drops the last reference to it.
pub async fn queue(conn: &mut PgConnection, key: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO unused_files (key) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(key)
        .execute(conn)
        .await?;
    Ok(())
}

/// Deletes the queued files. Returns how many are gone.
pub async fn delete_queued(state: &AppState) -> sqlx::Result<usize> {
    let keys: Vec<String> =
        sqlx::query_scalar("SELECT key FROM unused_files ORDER BY queued_at LIMIT $1")
            .bind(BATCH)
            .fetch_all(&state.db)
            .await?;
    let mut deleted = 0;
    for key in keys {
        let result = match key.strip_prefix("decorations/") {
            // Somebody may have uploaded the same image again.
            Some(hash) => decorations::try_delete_unused(state, hash)
                .await
                .map_err(|e| e.message),
            None if key.starts_with("imagecache/") => {
                super::image_cache::delete_dropped(state, &key).await
            }
            None => state.storage.delete(&key).await.map_err(|e| e.to_string()),
        };
        match result {
            Ok(()) => {
                sqlx::query("DELETE FROM unused_files WHERE key = $1")
                    .bind(&key)
                    .execute(&state.db)
                    .await?;
                deleted += 1;
            }
            Err(e) => {
                tracing::warn!(key, error = %e, "deleting an unused file failed");
                // Behind the others, so it doesn't keep them waiting.
                sqlx::query("UPDATE unused_files SET queued_at = now() WHERE key = $1")
                    .bind(&key)
                    .execute(&state.db)
                    .await?;
            }
        }
    }
    Ok(deleted)
}

/// [`delete_queued`] right after a commit; what fails stays for the
/// cleanup task.
pub fn delete_soon(state: &std::sync::Arc<AppState>) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(e) = delete_queued(&state).await {
            tracing::warn!(error = %e, "deleting unused files failed");
        }
    });
}
