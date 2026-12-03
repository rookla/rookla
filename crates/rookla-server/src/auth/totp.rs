//! Time-based one-time passwords (RFC 6238: HMAC-SHA1, 30 s, 6 digits, the
//! parameters every authenticator app supports) and recovery codes.

use anyhow::{anyhow, Result};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha256};

const STEP_SECS: i64 = 30;
const DIGITS: u32 = 6;
/// Accepted clock drift in steps, each way.
const DRIFT: i64 = 1;
pub const SECRET_LEN: usize = 20;
pub const RECOVERY_CODE_COUNT: usize = 10;

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn generate_secret() -> Result<Vec<u8>> {
    let mut secret = vec![0u8; SECRET_LEN];
    getrandom::getrandom(&mut secret).map_err(|e| anyhow!("rng failed: {e}"))?;
    Ok(secret)
}

/// RFC 4648 base32 without padding, as authenticator apps expect.
pub fn base32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &b in bytes {
        buffer = (buffer << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// `otpauth://` URI for QR codes; `issuer` is the server name.
pub fn uri(issuer: &str, account: &str, secret: &[u8]) -> String {
    let enc = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    format!(
        "otpauth://totp/{}:{}?secret={}&issuer={}&algorithm=SHA1&digits={DIGITS}&period={STEP_SECS}",
        enc(issuer),
        enc(account),
        base32(secret),
        enc(issuer),
    )
}

pub fn step_at(unix_secs: i64) -> i64 {
    unix_secs.div_euclid(STEP_SECS)
}

/// The code for one time step (public for tests).
pub fn code_at(secret: &[u8], step: i64) -> u32 {
    let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(secret).expect("any key length");
    mac.update(&step.to_be_bytes());
    let hash = mac.finalize().into_bytes();
    let offset = (hash[hash.len() - 1] & 0x0f) as usize;
    let value = u32::from_be_bytes([
        hash[offset] & 0x7f,
        hash[offset + 1],
        hash[offset + 2],
        hash[offset + 3],
    ]);
    value % 10u32.pow(DIGITS)
}

/// Whether `code` looks like a TOTP code (rather than a recovery code).
pub fn is_totp_format(code: &str) -> bool {
    let digits: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    digits.len() == DIGITS as usize && digits.bytes().all(|b| b.is_ascii_digit())
}

/// The time step `code` is valid for around `now_step`, if any and if it
/// is later than `last_step` (a code is accepted only once).
pub fn verify(secret: &[u8], code: &str, now_step: i64, last_step: Option<i64>) -> Option<i64> {
    if !is_totp_format(code) {
        return None;
    }
    let digits: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let wanted: u32 = digits.parse().ok()?;
    (now_step - DRIFT..=now_step + DRIFT)
        .filter(|step| last_step.is_none_or(|last| *step > last))
        // Compare every candidate so timing doesn't reveal which matched.
        .fold(None, |found, step| {
            if code_at(secret, step) == wanted {
                Some(step)
            } else {
                found
            }
        })
}

/// Fresh recovery codes like `k7m2p-x9q4w` (about 49 bits each).
pub fn generate_recovery_codes() -> Result<Vec<String>> {
    // No 0/1/i/l/o: easy to read off paper.
    const ALPHABET: &[u8; 31] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut codes = Vec::with_capacity(RECOVERY_CODE_COUNT);
    for _ in 0..RECOVERY_CODE_COUNT {
        let mut bytes = [0u8; 10];
        getrandom::getrandom(&mut bytes).map_err(|e| anyhow!("rng failed: {e}"))?;
        let chars: String = bytes
            .iter()
            // The slight modulo bias doesn't matter at 49+ bits.
            .map(|b| ALPHABET[usize::from(*b) % ALPHABET.len()] as char)
            .collect();
        codes.push(format!("{}-{}", &chars[..5], &chars[5..]));
    }
    Ok(codes)
}

/// Hash of a recovery code, ignoring case, spaces and dashes.
pub fn hash_recovery_code(code: &str) -> Vec<u8> {
    let normalized: String = code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    Sha256::digest(normalized.as_bytes()).to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RFC_SECRET: &[u8] = b"12345678901234567890";

    #[test]
    fn rfc6238_vectors() {
        // RFC 6238 appendix B (SHA-1), last six digits.
        for (time, code) in [
            (59, 287_082),
            (1_111_111_109, 81_804),
            (1_234_567_890, 5_924),
            (2_000_000_000, 279_037),
        ] {
            assert_eq!(code_at(RFC_SECRET, step_at(time)), code, "t={time}");
        }
    }

    #[test]
    fn verify_window_and_replay() {
        let step = step_at(1_111_111_109);
        assert_eq!(verify(RFC_SECRET, "081804", step, None), Some(step));
        assert_eq!(verify(RFC_SECRET, "081 804", step + 1, None), Some(step));
        assert_eq!(verify(RFC_SECRET, "081804", step + 2, None), None);
        assert_eq!(verify(RFC_SECRET, "081804", step, Some(step)), None);
        assert_eq!(verify(RFC_SECRET, "000000", step, None), None);
        assert_eq!(verify(RFC_SECRET, "abcdef", step, None), None);
    }

    #[test]
    fn base32_encoding() {
        assert_eq!(base32(b""), "");
        assert_eq!(base32(b"f"), "MY");
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI");
        assert_eq!(base32(RFC_SECRET), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
    }

    #[test]
    fn uri_format() {
        let uri = uri("chat.example.org", "alice@chat.example.org", RFC_SECRET);
        assert!(
            uri.starts_with("otpauth://totp/chat.example.org:alice%40chat.example.org?secret=GEZD")
        );
        assert!(uri.contains("&issuer=chat.example.org&"));
    }

    #[test]
    fn recovery_codes() {
        let codes = generate_recovery_codes().unwrap();
        assert_eq!(codes.len(), RECOVERY_CODE_COUNT);
        assert!(codes
            .iter()
            .all(|c| c.len() == 11 && c.as_bytes()[5] == b'-'));
        assert!(!is_totp_format(&codes[0]));
        assert_eq!(
            hash_recovery_code(&codes[0]),
            hash_recovery_code(&codes[0].to_uppercase().replace('-', " "))
        );
    }
}
