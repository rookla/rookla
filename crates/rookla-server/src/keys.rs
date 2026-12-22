//! The server's Ed25519 signing key and the keys it replaced.
//!
//! The current key signs access and federation tokens, server-to-server
//! requests and device certificates. It is generated on first start and
//! stored in `<data_dir>/signing.key`.
//!
//! `rookla-server keys rotate` replaces it. The old public key moves to
//! `<data_dir>/retired_keys.json` and stays in the discovery document with a
//! `retired_at` time, so device certificates it signed keep verifying while
//! the server re-certifies its devices with the new key on the next start.
//! `--revoke` (for a leaked key) drops the old key instead; certificates it
//! signed stop verifying until the devices pick up their new ones.

use std::path::Path;

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{SigningKey, VerifyingKey};
use rookla_proto::PublicSigningKey;
use serde::{Deserialize, Serialize};

const KEY_FILE: &str = "signing.key";
const RETIRED_FILE: &str = "retired_keys.json";

/// A key the server no longer signs with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetiredKey {
    pub key_id: String,
    /// Raw public key, base64url without padding.
    pub public_key: String,
    /// Unix seconds.
    pub retired_at: i64,
}

/// The server's signing key together with its public identifier.
pub struct ServerKey {
    signing_key: SigningKey,
    key_id: String,
    retired: Vec<RetiredKey>,
}

impl ServerKey {
    /// Loads the key from `data_dir`, generating a new one if none exists.
    pub fn load_or_generate(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join(KEY_FILE);
        let signing_key = if path.exists() {
            read_key(&path)?
        } else {
            std::fs::create_dir_all(data_dir)
                .with_context(|| format!("creating {}", data_dir.display()))?;
            let key = Self::generate()?;
            write_secret(&path, &URL_SAFE_NO_PAD.encode(key.to_bytes()))?;
            tracing::info!(path = %path.display(), "generated new server signing key");
            key
        };
        let mut key = Self::from_signing_key(signing_key);
        key.retired = read_retired(data_dir)?;
        key.retired.retain(|r| r.key_id != key.key_id);
        Ok(key)
    }

    /// Wraps an existing signing key.
    pub fn from_signing_key(signing_key: SigningKey) -> Self {
        let key_id = key_id(&signing_key.verifying_key());
        Self {
            signing_key,
            key_id,
            retired: Vec::new(),
        }
    }

    /// Adds retired keys (used by tests).
    pub fn with_retired(mut self, retired: Vec<RetiredKey>) -> Self {
        self.retired = retired;
        self
    }

    /// Generates a fresh random key from the OS RNG.
    pub fn generate() -> Result<SigningKey> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed)
            .map_err(|e| anyhow::anyhow!("OS random number generator failed: {e}"))?;
        Ok(SigningKey::from_bytes(&seed))
    }

    pub fn signing_key(&self) -> &SigningKey {
        &self.signing_key
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    pub fn retired(&self) -> &[RetiredKey] {
        &self.retired
    }

    /// Public part of the current key.
    pub fn public(&self) -> PublicSigningKey {
        PublicSigningKey {
            key_id: self.key_id.clone(),
            algorithm: "ed25519".to_owned(),
            public_key: URL_SAFE_NO_PAD.encode(self.signing_key.verifying_key().as_bytes()),
            retired_at: None,
        }
    }

    /// All keys for the discovery document: the current one first, then
    /// the retired ones.
    pub fn published(&self) -> Vec<PublicSigningKey> {
        let mut keys = vec![self.public()];
        keys.extend(self.retired.iter().map(|r| PublicSigningKey {
            key_id: r.key_id.clone(),
            algorithm: "ed25519".to_owned(),
            public_key: r.public_key.clone(),
            retired_at: Some(r.retired_at),
        }));
        keys
    }
}

/// Replaces the signing key in `data_dir` with a new one. Without
/// `revoke`, the old public key is kept as retired. Returns the old and the
/// new key id. Run it while the server is stopped.
pub fn rotate(data_dir: &Path, revoke: bool, now: i64) -> Result<(String, String)> {
    let path = data_dir.join(KEY_FILE);
    if !path.exists() {
        bail!("no signing key in {}", data_dir.display());
    }
    let old = read_key(&path)?;
    let old_id = key_id(&old.verifying_key());
    let mut retired = read_retired(data_dir)?;
    retired.retain(|r| r.key_id != old_id);
    if !revoke {
        retired.push(RetiredKey {
            key_id: old_id.clone(),
            public_key: URL_SAFE_NO_PAD.encode(old.verifying_key().as_bytes()),
            retired_at: now,
        });
    }
    let new = ServerKey::generate()?;
    let new_id = key_id(&new.verifying_key());
    // Write the new key next to the old one, then swap, so a crash never
    // leaves the server without a key.
    let tmp = data_dir.join(format!("{KEY_FILE}.new"));
    let _ = std::fs::remove_file(&tmp);
    write_secret(&tmp, &URL_SAFE_NO_PAD.encode(new.to_bytes()))?;
    write_retired(data_dir, &retired)?;
    std::fs::rename(&tmp, &path).with_context(|| format!("replacing {}", path.display()))?;
    sync_dir(data_dir);
    Ok((old_id, new_id))
}

/// Stops publishing a retired key. Certificates it signed stop verifying.
pub fn revoke(data_dir: &Path, key_id: &str) -> Result<()> {
    let mut retired = read_retired(data_dir)?;
    let before = retired.len();
    retired.retain(|r| r.key_id != key_id);
    if retired.len() == before {
        bail!("{key_id} is not a retired key");
    }
    write_retired(data_dir, &retired)
}

/// Lists the current key id and the retired keys.
pub fn list(data_dir: &Path) -> Result<(String, Vec<RetiredKey>)> {
    let key = read_key(&data_dir.join(KEY_FILE))?;
    Ok((key_id(&key.verifying_key()), read_retired(data_dir)?))
}

fn read_key(path: &Path) -> Result<SigningKey> {
    let encoded =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded.trim())
        .context("signing key is not valid base64url")?;
    let Ok(seed) = <[u8; 32]>::try_from(bytes.as_slice()) else {
        bail!("signing key must be 32 bytes");
    };
    Ok(SigningKey::from_bytes(&seed))
}

fn read_retired(data_dir: &Path) -> Result<Vec<RetiredKey>> {
    let path = data_dir.join(RETIRED_FILE);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

fn write_retired(data_dir: &Path, retired: &[RetiredKey]) -> Result<()> {
    let path = data_dir.join(RETIRED_FILE);
    let text = serde_json::to_string_pretty(retired).expect("retired keys serialize");
    let tmp = data_dir.join(format!("{RETIRED_FILE}.new"));
    write_synced(std::fs::File::create(&tmp), &text)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("replacing {}", path.display()))?;
    sync_dir(data_dir);
    Ok(())
}

/// Writes the file and waits until it is on the disk: losing the signing
/// key to a power cut would make the server a stranger to all others.
fn write_synced(file: std::io::Result<std::fs::File>, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = file?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()
}

/// Makes new names in a directory durable (Unix; elsewhere not needed or
/// not possible).
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(dir) {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Derives a short, stable key id from the public key.
fn key_id(key: &VerifyingKey) -> String {
    let b64 = URL_SAFE_NO_PAD.encode(key.as_bytes());
    format!("ed25519:{}", &b64[..8])
}

/// Writes a secret file that only the owner can read (on Unix).
fn write_secret(path: &Path, contents: &str) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path);
        write_synced(file, contents).with_context(|| format!("creating {}", path.display()))?;
    }
    #[cfg(not(unix))]
    write_synced(std::fs::File::create(path), contents)
        .with_context(|| format!("writing {}", path.display()))?;
    if let Some(dir) = path.parent() {
        sync_dir(dir);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rookla-key-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn persists_and_reloads() {
        let dir = temp_dir("reload");
        let first = ServerKey::load_or_generate(&dir).unwrap();
        let second = ServerKey::load_or_generate(&dir).unwrap();
        assert_eq!(first.public(), second.public());
        assert!(first.key_id().starts_with("ed25519:"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rotation_keeps_or_revokes_the_old_key() {
        let dir = temp_dir("rotate");
        let first = ServerKey::load_or_generate(&dir).unwrap();
        let (old, new) = rotate(&dir, false, 100).unwrap();
        assert_eq!(old, first.key_id());
        let second = ServerKey::load_or_generate(&dir).unwrap();
        assert_eq!(second.key_id(), new);
        let published = second.published();
        assert_eq!(published.len(), 2);
        assert_eq!(published[0].retired_at, None);
        assert_eq!(published[1].key_id, old);
        assert_eq!(published[1].retired_at, Some(100));
        assert_eq!(published[1].public_key, first.public().public_key);

        // A revoking rotation drops the current key; older retired ones stay.
        let (old2, _) = rotate(&dir, true, 200).unwrap();
        assert_eq!(old2, new);
        let third = ServerKey::load_or_generate(&dir).unwrap();
        let ids: Vec<_> = third.published().into_iter().map(|k| k.key_id).collect();
        assert_eq!(ids, vec![third.key_id().to_owned(), old.clone()]);

        revoke(&dir, &old).unwrap();
        assert!(revoke(&dir, &old).is_err());
        assert_eq!(
            ServerKey::load_or_generate(&dir).unwrap().published().len(),
            1
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
