//! Web Push message encryption (RFC 8291, `aes128gcm` from RFC 8188).
//!
//! Every push is encrypted for one device with an ephemeral P-256 key, the
//! device's public key (`p256dh`) and its authentication secret, so push
//! gateways and UnifiedPush distributors only see ciphertext. The same
//! format is what UnifiedPush recommends, so the app decrypts both kinds
//! the same way.

use hmac::{Hmac, KeyInit, Mac};
use ring::{aead, agreement, rand::SystemRandom};
use sha2::Sha256;

/// Length of an uncompressed P-256 public key.
pub const PUBLIC_KEY_LEN: usize = 65;
/// Length of the authentication secret.
pub const AUTH_LEN: usize = 16;
/// Record size announced in the header (one record per push).
const RECORD_SIZE: u32 = 4096;
/// Largest plaintext that fits into one record (padding delimiter + tag).
pub const PLAINTEXT_MAX: usize = RECORD_SIZE as usize - 1 - 16 - 86;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EncryptError {
    #[error("invalid device key")]
    InvalidKey,
    #[error("payload too large")]
    TooLarge,
    #[error("crypto failure")]
    Crypto,
}

fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes any key");
    for p in parts {
        mac.update(p);
    }
    mac.finalize().into_bytes().into()
}

/// Checks the device keys a client registers.
pub fn validate_keys(p256dh: &[u8], auth: &[u8]) -> bool {
    p256dh.len() == PUBLIC_KEY_LEN && p256dh[0] == 0x04 && auth.len() == AUTH_LEN
}

/// Encrypts `plaintext` for a device: `ua_public` is its P-256 key,
/// `auth` its authentication secret. Returns the complete `aes128gcm`
/// body (header with salt and the sender key, then the record).
pub fn encrypt(ua_public: &[u8], auth: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, EncryptError> {
    if !validate_keys(ua_public, auth) {
        return Err(EncryptError::InvalidKey);
    }
    if plaintext.len() > PLAINTEXT_MAX {
        return Err(EncryptError::TooLarge);
    }
    let rng = SystemRandom::new();
    let private = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
        .map_err(|_| EncryptError::Crypto)?;
    let as_public = private
        .compute_public_key()
        .map_err(|_| EncryptError::Crypto)?;
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, ua_public);
    let ecdh_secret = agreement::agree_ephemeral(private, &peer, |s| s.to_vec())
        .map_err(|_| EncryptError::InvalidKey)?;
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|_| EncryptError::Crypto)?;
    seal(
        &ecdh_secret,
        auth,
        &salt,
        ua_public,
        as_public.as_ref(),
        plaintext,
    )
}

/// The deterministic part of [`encrypt`], given the ECDH secret and salt.
fn seal(
    ecdh_secret: &[u8],
    auth: &[u8],
    salt: &[u8; 16],
    ua_public: &[u8],
    as_public: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, EncryptError> {
    // RFC 8291 section 3.4: combine the ECDH secret with the auth secret.
    let prk_key = hmac_sha256(auth, &[ecdh_secret]);
    let ikm = hmac_sha256(&prk_key, &[b"WebPush: info\0", ua_public, as_public, &[1]]);
    // RFC 8188 section 2.2/2.3: content encryption key and nonce.
    let prk = hmac_sha256(salt, &[&ikm]);
    let cek = hmac_sha256(&prk, &[b"Content-Encoding: aes128gcm\0", &[1]]);
    let nonce = hmac_sha256(&prk, &[b"Content-Encoding: nonce\0", &[1]]);

    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_128_GCM, &cek[..16]).map_err(|_| EncryptError::Crypto)?,
    );
    let nonce =
        aead::Nonce::try_assume_unique_for_key(&nonce[..12]).map_err(|_| EncryptError::Crypto)?;
    // A single (and therefore last) record: delimiter 0x02, no padding.
    let mut record = Vec::with_capacity(plaintext.len() + 17);
    record.extend_from_slice(plaintext);
    record.push(2);
    key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut record)
        .map_err(|_| EncryptError::Crypto)?;

    let mut body = Vec::with_capacity(16 + 4 + 1 + as_public.len() + record.len());
    body.extend_from_slice(salt);
    body.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    body.push(as_public.len() as u8);
    body.extend_from_slice(as_public);
    body.extend_from_slice(&record);
    Ok(body)
}

/// The receiving side of [`encrypt`] with the device's (ephemeral) private
/// key; the app does the same. Used by tests.
pub fn decrypt(
    private: agreement::EphemeralPrivateKey,
    auth: &[u8],
    body: &[u8],
) -> Result<Vec<u8>, EncryptError> {
    let ua_public = private
        .compute_public_key()
        .map_err(|_| EncryptError::Crypto)?;
    let (salt, rest) = body.split_at_checked(16).ok_or(EncryptError::Crypto)?;
    let (_rs, rest) = rest.split_at_checked(4).ok_or(EncryptError::Crypto)?;
    let (&id_len, rest) = rest.split_first().ok_or(EncryptError::Crypto)?;
    let (as_public, record) = rest
        .split_at_checked(id_len as usize)
        .ok_or(EncryptError::Crypto)?;
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, as_public);
    let ecdh_secret = agreement::agree_ephemeral(private, &peer, |s| s.to_vec())
        .map_err(|_| EncryptError::InvalidKey)?;
    let prk_key = hmac_sha256(auth, &[&ecdh_secret]);
    let ikm = hmac_sha256(
        &prk_key,
        &[b"WebPush: info\0", ua_public.as_ref(), as_public, &[1]],
    );
    let prk = hmac_sha256(salt, &[&ikm]);
    let cek = hmac_sha256(&prk, &[b"Content-Encoding: aes128gcm\0", &[1]]);
    let nonce = hmac_sha256(&prk, &[b"Content-Encoding: nonce\0", &[1]]);
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_128_GCM, &cek[..16]).map_err(|_| EncryptError::Crypto)?,
    );
    let nonce =
        aead::Nonce::try_assume_unique_for_key(&nonce[..12]).map_err(|_| EncryptError::Crypto)?;
    let mut record = record.to_vec();
    let plain = key
        .open_in_place(nonce, aead::Aad::empty(), &mut record)
        .map_err(|_| EncryptError::Crypto)?;
    // Strip padding: trailing zeros, then the 0x02 delimiter.
    let end = plain
        .iter()
        .rposition(|&b| b != 0)
        .filter(|&i| plain[i] == 2)
        .ok_or(EncryptError::Crypto)?;
    Ok(plain[..end].to_vec())
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;

    use super::*;

    fn b64(s: &str) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(s).unwrap()
    }

    /// The example from RFC 8291 appendix A.
    #[test]
    fn matches_rfc_8291_example() {
        let body = seal(
            &b64("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs"),
            &b64("BTBZMqHH6r4Tts7J_aSIgg"),
            &b64("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap(),
            &b64("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"),
            &b64("BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8"),
            b"When I grow up, I want to be a watermelon",
        )
        .unwrap();
        assert_eq!(
            URL_SAFE_NO_PAD.encode(body),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn rejects_bad_keys_and_large_payloads() {
        let key = b64("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4");
        let auth = [7u8; 16];
        assert_eq!(
            encrypt(&key[1..], &auth, b"x"),
            Err(EncryptError::InvalidKey)
        );
        assert_eq!(
            encrypt(&key, &auth[1..], b"x"),
            Err(EncryptError::InvalidKey)
        );
        assert_eq!(
            encrypt(&key, &auth, &vec![0; PLAINTEXT_MAX + 1]),
            Err(EncryptError::TooLarge)
        );
        let body = encrypt(&key, &auth, b"hello").unwrap();
        assert_eq!(body.len(), 16 + 4 + 1 + 65 + 5 + 1 + 16);
    }

    #[test]
    fn round_trip() {
        let rng = SystemRandom::new();
        let private =
            agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng).unwrap();
        let public = private.compute_public_key().unwrap();
        let auth = [9u8; 16];
        let body = encrypt(public.as_ref(), &auth, b"ping").unwrap();
        assert_eq!(decrypt(private, &auth, &body).unwrap(), b"ping");
    }
}
