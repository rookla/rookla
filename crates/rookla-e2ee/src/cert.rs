//! Device certificates: a home server's attestation that an MLS signature
//! key belongs to one device of one of its users.

use std::collections::HashMap;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{Signature, VerifyingKey};
use rookla_proto::e2ee::{
    DeviceCertificate, DeviceCertificatePayload, DeviceRef, DEVICE_CERT_CONTEXT,
};
use rookla_proto::PublicSigningKey;

use crate::Error;

/// Published signing keys per server name, from each server's discovery
/// document (`/.well-known/rookla`).
pub type ServerKeys = HashMap<String, Vec<PublicSigningKey>>;

/// The bytes a home server signs for a certificate payload.
pub fn signing_input(payload: &str) -> Vec<u8> {
    let mut input = Vec::with_capacity(DEVICE_CERT_CONTEXT.len() + payload.len());
    input.extend_from_slice(DEVICE_CERT_CONTEXT);
    input.extend_from_slice(payload.as_bytes());
    input
}

/// A certificate whose signature checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDevice {
    pub device: DeviceRef,
    /// Raw Ed25519 MLS signature public key.
    pub signature_key: Vec<u8>,
}

/// Verifies a certificate against the keys of the user's home server.
pub fn verify(cert: &DeviceCertificate, keys: &ServerKeys) -> Result<VerifiedDevice, Error> {
    let payload: DeviceCertificatePayload =
        serde_json::from_str(&cert.payload).map_err(|_| Error::InvalidCertificate("payload"))?;
    if payload.v != 1 {
        return Err(Error::InvalidCertificate("version"));
    }
    let server = payload.user.server_name();
    let key = keys
        .get(server)
        .and_then(|keys| keys.iter().find(|k| k.key_id == cert.key_id))
        .ok_or_else(|| Error::UnknownServerKey(server.to_owned()))?;
    if key.algorithm != "ed25519" {
        return Err(Error::InvalidCertificate("algorithm"));
    }
    // A retired key only vouches for what it signed while it was current.
    if key.retired_at.is_some_and(|at| payload.issued_at > at) {
        return Err(Error::InvalidCertificate(
            "issued after the key was retired",
        ));
    }
    let public = decode_fixed::<32>(&key.public_key).ok_or(Error::InvalidCertificate("key"))?;
    let public = VerifyingKey::from_bytes(&public).map_err(|_| Error::InvalidCertificate("key"))?;
    let signature =
        decode_fixed::<64>(&cert.signature).ok_or(Error::InvalidCertificate("signature"))?;
    // Strict: no weak keys, and only one valid encoding of a signature.
    public
        .verify_strict(
            &signing_input(&cert.payload),
            &Signature::from_bytes(&signature),
        )
        .map_err(|_| Error::InvalidCertificate("signature"))?;
    let signature_key = URL_SAFE_NO_PAD
        .decode(&payload.signature_key)
        .map_err(|_| Error::InvalidCertificate("signature_key"))?;
    Ok(VerifiedDevice {
        device: DeviceRef {
            user: payload.user,
            device_id: payload.device_id,
        },
        signature_key,
    })
}

/// Parses the certificate carried as an MLS basic credential identity.
pub fn from_identity(identity: &[u8]) -> Result<DeviceCertificate, Error> {
    serde_json::from_slice(identity).map_err(|_| Error::InvalidCertificate("credential"))
}

/// Serializes a certificate as an MLS basic credential identity.
pub fn to_identity(cert: &DeviceCertificate) -> Vec<u8> {
    serde_json::to_vec(cert).expect("certificate serializes")
}

fn decode_fixed<const N: usize>(encoded: &str) -> Option<[u8; N]> {
    URL_SAFE_NO_PAD.decode(encoded).ok()?.try_into().ok()
}
