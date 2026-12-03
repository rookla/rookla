//! Message franking: makes reports of encrypted messages verifiable.
//!
//! The sender picks a random 32-byte franking key per message, puts it
//! inside the encrypted payload and sends `tag = HMAC-SHA256(key, context
//! || body)` next to the ciphertext. The hosting server stores the tag
//! with the message (bound to the authenticated author and the channel).
//! Recipients check the tag after decrypting and reject messages whose tag
//! doesn't match, so every shown message carries a valid commitment. A
//! reporter reveals body and key; the server recomputes the tag and so
//! knows the author really sent that text, without ever seeing other
//! messages. HMAC-SHA256 is a committing MAC: nobody can find a second
//! (key, body) for the same tag.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// Franking keys and tags are 32 bytes (43 base64url characters).
pub const LEN: usize = 32;
/// Length of a base64url-encoded key or tag.
pub const ENCODED_LEN: usize = 43;

const CONTEXT: &[u8] = b"rookla-franking-v1\0";

fn mac(key: &[u8; LEN], body: &str) -> Hmac<Sha256> {
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(CONTEXT);
    mac.update(body.as_bytes());
    mac
}

/// Decodes a base64url key or tag of the right length.
pub fn decode(value: &str) -> Option<[u8; LEN]> {
    if value.len() != ENCODED_LEN {
        return None;
    }
    B64.decode(value).ok()?.try_into().ok()
}

/// The tag of `body` under `key` (both base64url); `None` for a bad key.
pub fn tag(key: &str, body: &str) -> Option<String> {
    let key = decode(key)?;
    Some(B64.encode(mac(&key, body).finalize().into_bytes()))
}

/// Whether `tag` commits to `body` under `key` (constant time).
pub fn verify(key: &str, body: &str, tag: &str) -> bool {
    match (decode(key), decode(tag)) {
        (Some(key), Some(tag)) => mac(&key, body).verify_slice(&tag).is_ok(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

    #[test]
    fn tags_commit_to_key_and_body() {
        let t = tag(KEY, "hello").unwrap();
        assert_eq!(t.len(), ENCODED_LEN);
        assert!(verify(KEY, "hello", &t));
        assert!(!verify(KEY, "hello ", &t));
        let other = tag("AQECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8", "hello").unwrap();
        assert_ne!(t, other);
        assert!(!verify(KEY, "hello", &other));
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(tag("short", "x").is_none());
        assert!(!verify(KEY, "x", "not a tag"));
        assert!(decode(&"A".repeat(44)).is_none());
    }
}
