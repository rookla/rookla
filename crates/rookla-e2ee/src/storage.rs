//! Serialization of a device's complete state.
//!
//! Format (all integers little-endian u32 lengths/counts):
//! `"OCE2" | version | signature public key | certificate JSON (may be
//! empty) | entry count | (key, value)* | issued count | (hash ref,
//! issued_at u64, last_resort u8)* | unverified count | (group id,
//! signature key)*` where entries are the raw OpenMLS key-value store.
//! Version 1 has no issued key package list, version 2 no unverified
//! leaves; version 3 is only written if there are any, so older builds can
//! read the state otherwise.

use std::collections::HashMap;

use openmls_basic_credential::SignatureKeyPair;
use openmls_traits::types::SignatureScheme;

use crate::device::{Device, IssuedKeyPackage, Provider, UnverifiedLeaf};
use crate::{cert, Error};

const MAGIC: &[u8; 4] = b"OCE2";
const VERSION: u8 = 3;

pub(crate) fn export(device: &Device) -> Vec<u8> {
    let values = device
        .provider
        .storage
        .values
        .read()
        .expect("storage lock poisoned");
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.push(if device.unverified.is_empty() {
        2
    } else {
        VERSION
    });
    put(&mut out, device.signer.public());
    let cert = device
        .certificate
        .as_ref()
        .map(|(cert, _)| cert::to_identity(cert))
        .unwrap_or_default();
    put(&mut out, &cert);
    // Sorted for deterministic output.
    let mut entries: Vec<_> = values.iter().collect();
    entries.sort();
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for (key, value) in entries {
        put(&mut out, key);
        put(&mut out, value);
    }
    out.extend_from_slice(&(device.issued.len() as u32).to_le_bytes());
    for k in &device.issued {
        put(&mut out, &k.hash_ref);
        out.extend_from_slice(&k.issued_at.to_le_bytes());
        out.push(u8::from(k.last_resort));
    }
    if !device.unverified.is_empty() {
        out.extend_from_slice(&(device.unverified.len() as u32).to_le_bytes());
        for leaf in &device.unverified {
            put(&mut out, &leaf.group_id);
            put(&mut out, &leaf.signature_key);
        }
    }
    out
}

pub(crate) fn import(bytes: &[u8]) -> Result<Device, Error> {
    let mut reader = Reader(bytes);
    if reader.take(4)? != MAGIC {
        return Err(Error::InvalidState);
    }
    let version = reader.take(1)?[0];
    if !(1..=VERSION).contains(&version) {
        return Err(Error::InvalidState);
    }
    let public = reader.chunk()?.to_vec();
    let cert = reader.chunk()?.to_vec();
    let count = reader.u32()?;
    let mut values = HashMap::with_capacity(count as usize);
    for _ in 0..count {
        let key = reader.chunk()?.to_vec();
        let value = reader.chunk()?.to_vec();
        values.insert(key, value);
    }
    let mut issued = Vec::new();
    if version >= 2 {
        for _ in 0..reader.u32()? {
            let hash_ref = reader.chunk()?.to_vec();
            let at: [u8; 8] = reader
                .take(8)?
                .try_into()
                .map_err(|_| Error::InvalidState)?;
            let last_resort = reader.take(1)?[0] != 0;
            issued.push(IssuedKeyPackage {
                hash_ref,
                issued_at: u64::from_le_bytes(at),
                last_resort,
            });
        }
    }
    let mut unverified = Vec::new();
    if version >= 3 {
        for _ in 0..reader.u32()? {
            unverified.push(UnverifiedLeaf {
                group_id: reader.chunk()?.to_vec(),
                signature_key: reader.chunk()?.to_vec(),
            });
        }
    }
    if !reader.0.is_empty() {
        return Err(Error::InvalidState);
    }
    let provider = Provider::default();
    *provider
        .storage
        .values
        .write()
        .expect("storage lock poisoned") = values;
    let signer = SignatureKeyPair::read(&provider.storage, &public, SignatureScheme::ED25519)
        .ok_or(Error::InvalidState)?;
    let mut device = Device {
        provider,
        signer,
        certificate: None,
        issued,
        unverified,
    };
    if !cert.is_empty() {
        let certificate = cert::from_identity(&cert)?;
        let payload: rookla_proto::e2ee::DeviceCertificatePayload =
            serde_json::from_str(&certificate.payload).map_err(|_| Error::InvalidState)?;
        device.certificate = Some((
            certificate,
            rookla_proto::e2ee::DeviceRef {
                user: payload.user,
                device_id: payload.device_id,
            },
        ));
    }
    Ok(device)
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.0.len() < n {
            return Err(Error::InvalidState);
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        let bytes: [u8; 4] = self.take(4)?.try_into().map_err(|_| Error::InvalidState)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn chunk(&mut self) -> Result<&'a [u8], Error> {
        let len = self.u32()? as usize;
        self.take(len)
    }
}
