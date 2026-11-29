//! The server's Ed25519 signing key.
//!
//! The key signs federation tokens and server-to-server requests. It is
//! generated on first start and stored in `<data_dir>/signing.key`.

use std::path::Path;

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{SigningKey, VerifyingKey};
use opencom_proto::PublicSigningKey;

const KEY_FILE: &str = "signing.key";

/// The server's signing key together with its public identifier.
pub struct ServerKey {
    signing_key: SigningKey,
    key_id: String,
}

impl ServerKey {
    /// Loads the key from `data_dir`, generating a new one if none exists.
    pub fn load_or_generate(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join(KEY_FILE);
        let signing_key = if path.exists() {
            let encoded = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            let bytes = URL_SAFE_NO_PAD
                .decode(encoded.trim())
                .context("signing key is not valid base64url")?;
            let Ok(seed) = <[u8; 32]>::try_from(bytes.as_slice()) else {
                bail!("signing key must be 32 bytes");
            };
            SigningKey::from_bytes(&seed)
        } else {
            std::fs::create_dir_all(data_dir)
                .with_context(|| format!("creating {}", data_dir.display()))?;
            let key = Self::generate()?;
            write_secret(&path, &URL_SAFE_NO_PAD.encode(key.to_bytes()))?;
            tracing::info!(path = %path.display(), "generated new server signing key");
            key
        };
        Ok(Self::from_signing_key(signing_key))
    }

    /// Wraps an existing signing key.
    pub fn from_signing_key(signing_key: SigningKey) -> Self {
        let key_id = key_id(&signing_key.verifying_key());
        Self {
            signing_key,
            key_id,
        }
    }

    /// Generates a fresh random key from the OS RNG.
    pub fn generate() -> Result<SigningKey> {
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed)
            .map_err(|e| anyhow::anyhow!("OS random number generator failed: {e}"))?;
        Ok(SigningKey::from_bytes(&seed))
    }

    pub fn signing_key(&self) -> &SigningKey {
        &self.signing_key
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// Public part of the key as published in the discovery document.
    pub fn public(&self) -> PublicSigningKey {
        PublicSigningKey {
            key_id: self.key_id.clone(),
            algorithm: "ed25519".to_owned(),
            public_key: URL_SAFE_NO_PAD.encode(self.signing_key.verifying_key().as_bytes()),
        }
    }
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
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("creating {}", path.display()))?;
        file.write_all(contents.as_bytes())?;
    }
    #[cfg(not(unix))]
    std::fs::write(path, contents).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_and_reloads() {
        let dir = std::env::temp_dir().join(format!("opencom-key-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = ServerKey::load_or_generate(&dir).unwrap();
        let second = ServerKey::load_or_generate(&dir).unwrap();
        assert_eq!(first.public(), second.public());
        assert!(first.key_id().starts_with("ed25519:"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
