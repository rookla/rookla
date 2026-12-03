//! Key backup: decrypted message history, encrypted with a backup key that
//! only the user's devices know, stored on the home server.
//!
//! The backup key is 32 random bytes, shown to the user as a recovery key
//! (Crockford base32, groups of four). Entries are sealed with
//! XChaCha20-Poly1305; the associated data binds each entry to its
//! message so the server cannot move entries between messages.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use sha2::{Digest, Sha256};

use crate::Error;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
const CHECK_CONTEXT: &[u8] = b"rookla-backup-check-v1\0";
const AAD_CONTEXT: &str = "rookla-backup-entry-v1";

/// A backup key.
#[derive(Clone, PartialEq, Eq)]
pub struct BackupKey([u8; KEY_LEN]);

impl std::fmt::Debug for BackupKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BackupKey(..)")
    }
}

impl BackupKey {
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// Formats the key as a recovery key, e.g. `ABCD-EFGH-...`.
    pub fn to_recovery_key(&self) -> String {
        let mut out = String::new();
        let mut buffer: u32 = 0;
        let mut bits = 0;
        let mut chars = 0;
        let mut push = |c: u8, out: &mut String| {
            if chars > 0 && chars % 4 == 0 {
                out.push('-');
            }
            out.push(char::from(c));
            chars += 1;
        };
        for byte in self.0 {
            buffer = (buffer << 8) | u32::from(byte);
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                push(ALPHABET[((buffer >> bits) & 31) as usize], &mut out);
            }
        }
        if bits > 0 {
            push(ALPHABET[((buffer << (5 - bits)) & 31) as usize], &mut out);
        }
        out
    }

    /// Parses a recovery key. Case, spaces and dashes are ignored and the
    /// commonly confused letters I/L (as 1) and O (as 0) are accepted.
    pub fn from_recovery_key(text: &str) -> Result<Self, Error> {
        let mut buffer: u32 = 0;
        let mut bits = 0;
        let mut bytes = Vec::with_capacity(KEY_LEN + 1);
        for c in text.chars() {
            let c = match c.to_ascii_uppercase() {
                ' ' | '-' => continue,
                'I' | 'L' => '1',
                'O' => '0',
                c => c,
            };
            let value = ALPHABET
                .iter()
                .position(|&a| char::from(a) == c)
                .ok_or(Error::InvalidRecoveryKey)?;
            buffer = (buffer << 5) | value as u32;
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                bytes.push(((buffer >> bits) & 0xff) as u8);
            }
        }
        let key: [u8; KEY_LEN] = bytes.try_into().map_err(|_| Error::InvalidRecoveryKey)?;
        Ok(Self(key))
    }

    /// Public check value stored on the server to recognize the right key.
    pub fn key_check(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(CHECK_CONTEXT);
        hasher.update(self.0);
        URL_SAFE_NO_PAD.encode(&hasher.finalize()[..16])
    }

    /// Encrypts one entry. `nonce` must be 24 fresh random bytes.
    pub fn seal(
        &self,
        nonce: [u8; NONCE_LEN],
        aad: &EntryAad<'_>,
        plaintext: &[u8],
    ) -> Result<String, Error> {
        let cipher = XChaCha20Poly1305::new((&self.0).into());
        let aad = aad.encode();
        let ciphertext = cipher
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| Error::Backup)?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&ciphertext);
        Ok(URL_SAFE_NO_PAD.encode(out))
    }

    /// Decrypts one entry.
    pub fn open(&self, aad: &EntryAad<'_>, data: &str) -> Result<Vec<u8>, Error> {
        let raw = URL_SAFE_NO_PAD.decode(data).map_err(|_| Error::Backup)?;
        if raw.len() < NONCE_LEN {
            return Err(Error::Backup);
        }
        let (nonce, ciphertext) = raw.split_at(NONCE_LEN);
        let cipher = XChaCha20Poly1305::new((&self.0).into());
        let aad = aad.encode();
        cipher
            .decrypt(
                &XNonce::try_from(nonce).map_err(|_| Error::Backup)?,
                Payload {
                    msg: ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| Error::Backup)
    }
}

/// What a backup entry is bound to.
pub struct EntryAad<'a> {
    pub server: &'a str,
    pub channel_id: &'a str,
    pub message_id: &'a str,
}

impl EntryAad<'_> {
    fn encode(&self) -> String {
        format!(
            "{AAD_CONTEXT}\0{}\0{}\0{}",
            self.server, self.channel_id, self.message_id
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AAD: EntryAad<'static> = EntryAad {
        server: "a.example",
        channel_id: "1",
        message_id: "2",
    };

    #[test]
    fn recovery_key_round_trips() {
        let key = BackupKey::from_bytes([0xa5; 32]);
        let text = key.to_recovery_key();
        assert_eq!(text.replace('-', "").len(), 52);
        assert_eq!(BackupKey::from_recovery_key(&text).unwrap(), key);
        let sloppy = text.to_lowercase().replace('-', " ");
        assert_eq!(BackupKey::from_recovery_key(&sloppy).unwrap(), key);
        assert!(BackupKey::from_recovery_key("ABCD").is_err());
        assert!(BackupKey::from_recovery_key(&format!("{text}U")).is_err());
    }

    #[test]
    fn entries_are_bound_to_their_message() {
        let key = BackupKey::from_bytes([7; 32]);
        let sealed = key.seal([1; 24], &AAD, b"hello").unwrap();
        assert_eq!(key.open(&AAD, &sealed).unwrap(), b"hello");
        let other = EntryAad {
            message_id: "3",
            ..AAD
        };
        assert!(key.open(&other, &sealed).is_err());
        assert!(BackupKey::from_bytes([8; 32]).open(&AAD, &sealed).is_err());
        assert_ne!(key.key_check(), BackupKey::from_bytes([8; 32]).key_check());
    }
}
