//! Avatars and decorations of other servers' users, kept in the storage
//! after the first fetch. Other servers decide how many images there are,
//! so the total size is limited; the least recently used ones go first.

use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::state::AppState;

/// What all cached images may take up.
const MAX_BYTES: i64 = 512 * 1024 * 1024;
/// Added to the size of each image: small files take up space too, and the
/// table must not grow without end either.
const OVERHEAD: i64 = 4096;

/// The key of the image with this hash that `from` (a user or a server) has.
pub(super) fn key(from: &str, hash: &str) -> String {
    let digest = Sha256::digest(format!("{from}|{hash}").as_bytes());
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("imagecache/{hex}")
}

pub(super) async fn get(state: &AppState, key: &str, max: usize) -> Option<Vec<u8>> {
    let bytes = state.storage.get_bytes(key, max).await.ok()?;
    let used = sqlx::query(
        "UPDATE cached_images SET used_at = now()
         WHERE key = $1 AND used_at < now() - interval '1 day'",
    )
    .bind(key)
    .execute(&state.db)
    .await;
    if let Err(e) = used {
        tracing::warn!(error = %e, "noting the use of a cached image failed");
    }
    Some(bytes)
}

/// Keeps an image. Failures only mean that it is fetched again.
pub(super) async fn put(state: &AppState, key: &str, bytes: Vec<u8>) {
    let size = bytes.len() as i64 + OVERHEAD;
    // The row first: a file without one would never be deleted.
    let noted = sqlx::query(
        "INSERT INTO cached_images (key, size) VALUES ($1, $2)
         ON CONFLICT (key) DO UPDATE SET size = EXCLUDED.size, used_at = now()",
    )
    .bind(key)
    .bind(size)
    .execute(&state.db)
    .await;
    if let Err(e) = noted {
        tracing::warn!(error = %e, "caching an image failed");
        return;
    }
    if let Err(e) = state
        .storage
        .put(key, bytes.into(), "application/octet-stream")
        .await
    {
        tracing::warn!(error = %e, "caching an image failed");
    }
    match shrink(&state.db, MAX_BYTES).await {
        Ok(0) => {}
        Ok(n) => tracing::info!(images = n, "dropped cached images"),
        Err(e) => tracing::warn!(error = %e, "limiting the image cache failed"),
    }
}

/// If the cache is larger than `max`, drops the images unused for longest
/// until a tenth is free again. Their files are deleted by the cleanup task.
async fn shrink(db: &PgPool, max: i64) -> sqlx::Result<usize> {
    let total: i64 = sqlx::query_scalar("SELECT COALESCE(sum(size), 0)::BIGINT FROM cached_images")
        .fetch_one(db)
        .await?;
    if total <= max {
        return Ok(0);
    }
    let dropped = sqlx::query(
        "WITH old AS (
             DELETE FROM cached_images WHERE key IN (
                 SELECT key FROM (
                     SELECT key, sum(size) OVER (ORDER BY used_at DESC, key) AS total
                     FROM cached_images) c
                 WHERE total > $1)
             RETURNING key)
         INSERT INTO unused_files (key) SELECT key FROM old ON CONFLICT DO NOTHING",
    )
    .bind(max / 10 * 9)
    .execute(db)
    .await?;
    Ok(dropped.rows_affected() as usize)
}

/// Deletes a dropped image, unless it has been fetched again since.
pub(super) async fn delete_dropped(state: &AppState, key: &str) -> Result<(), String> {
    let kept: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM cached_images WHERE key = $1)")
            .bind(key)
            .fetch_one(&state.db)
            .await
            .map_err(|e| e.to_string())?;
    if kept {
        return Ok(());
    }
    state.storage.delete(key).await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        let k = key("@a:b.example", "0123456789abcdef");
        assert!(k.starts_with("imagecache/") && k.len() == "imagecache/".len() + 32);
        assert_ne!(k, key("@a:c.example", "0123456789abcdef"));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn the_least_recently_used_go_first(db: PgPool) {
        for (key, age) in [("a", 3), ("b", 2), ("c", 1), ("d", 0)] {
            sqlx::query(
                "INSERT INTO cached_images VALUES ($1, 30, now() - make_interval(days => $2))",
            )
            .bind(key)
            .bind(age)
            .execute(&db)
            .await
            .unwrap();
        }
        assert_eq!(shrink(&db, 120).await.unwrap(), 0);
        assert_eq!(shrink(&db, 100).await.unwrap(), 1);
        let left: Vec<String> = sqlx::query_scalar("SELECT key FROM cached_images ORDER BY key")
            .fetch_all(&db)
            .await
            .unwrap();
        assert_eq!(left, ["b", "c", "d"]);
        let queued: Vec<String> = sqlx::query_scalar("SELECT key FROM unused_files")
            .fetch_all(&db)
            .await
            .unwrap();
        assert_eq!(queued, ["a"]);
    }
}
