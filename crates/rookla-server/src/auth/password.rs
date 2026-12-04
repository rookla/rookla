//! Argon2id password hashing.
//!
//! Hashing is CPU- and memory-heavy by design, so it runs on the blocking
//! thread pool instead of an async worker, and only a few hashes run at once
//! (about half the cores): a flood of logins queues up instead of starving
//! everything else of CPU and memory.

use std::sync::OnceLock;

use anyhow::{anyhow, Result};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use tokio::sync::{Semaphore, SemaphorePermit};

fn slots() -> &'static Semaphore {
    static SLOTS: OnceLock<Semaphore> = OnceLock::new();
    SLOTS.get_or_init(|| {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        Semaphore::new((cores / 2).max(1))
    })
}

async fn slot() -> Result<SemaphorePermit<'static>> {
    slots()
        .acquire()
        .await
        .map_err(|e| anyhow!("hashing slots closed: {e}"))
}

/// Hashes a password with Argon2id and a random salt (PHC string format).
pub async fn hash(password: String) -> Result<String> {
    let _slot = slot().await?;
    tokio::task::spawn_blocking(move || hash_blocking(&password)).await?
}

/// Verifies a password against a stored PHC hash.
///
/// Pass `None` for unknown users: a dummy hash is checked anyway so that the
/// response time does not reveal whether a username exists.
pub async fn verify(password: String, stored: Option<String>) -> Result<bool> {
    let _slot = slot().await?;
    tokio::task::spawn_blocking(move || {
        let stored = match stored {
            Some(s) => s,
            None => dummy_hash().to_owned(),
        };
        let parsed = PasswordHash::new(&stored).map_err(|e| anyhow!("invalid stored hash: {e}"))?;
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok())
    })
    .await?
}

fn hash_blocking(password: &str) -> Result<String> {
    let mut salt_bytes = [0u8; 16];
    getrandom::getrandom(&mut salt_bytes).map_err(|e| anyhow!("rng failed: {e}"))?;
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|e| anyhow!("salt: {e}"))?;
    Ok(Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow!("hashing failed: {e}"))?
        .to_string())
}

fn dummy_hash() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| hash_blocking("rookla-dummy-password").expect("dummy hash"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hash_and_verify() {
        let h = hash("correct horse".into()).await.unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify("correct horse".into(), Some(h.clone()))
            .await
            .unwrap());
        assert!(!verify("wrong".into(), Some(h)).await.unwrap());
        assert!(!verify("anything".into(), None).await.unwrap());
    }
}
