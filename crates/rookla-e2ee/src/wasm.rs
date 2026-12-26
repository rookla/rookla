//! JavaScript bindings (wasm-bindgen). Structured values cross the
//! boundary as JSON strings; binary MLS data as base64url strings. Errors
//! are thrown as `Error("<code>: <message>")` with codes from
//! [`crate::Error::code`].

use std::collections::HashMap;

use rookla_proto::e2ee::{ClaimedKeyPackage, DeviceCertificate, DeviceRef};
use rookla_proto::{PublicSigningKey, UserId};
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

use crate::device::{b64, unb64};
use crate::{BackupKey, CommitOutput, Device, EntryAad, Error, Processed, Trust};

fn js(err: Error) -> JsError {
    JsError::new(&format!("{}: {err}", err.code()))
}

fn json<T: for<'de> Deserialize<'de>>(text: &str) -> Result<T, JsError> {
    serde_json::from_str(text).map_err(|e| JsError::new(&format!("invalid_input: {e}")))
}

fn to_json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("serializable")
}

fn group(id: &str) -> Result<Vec<u8>, JsError> {
    unb64(id).map_err(js)
}

#[derive(Deserialize)]
struct TrustInput {
    participants: Vec<UserId>,
    server_keys: HashMap<String, Vec<PublicSigningKey>>,
}

fn trust(text: &str) -> Result<Trust, JsError> {
    let input: TrustInput = json(text)?;
    Ok(Trust {
        participants: input.participants,
        server_keys: input.server_keys,
    })
}

#[derive(Serialize)]
struct CommitJson {
    commit: String,
    group_info: String,
    welcome: Option<String>,
    welcome_recipients: Vec<DeviceRef>,
    epoch: u64,
}

fn commit_json(out: CommitOutput) -> String {
    to_json(&CommitJson {
        commit: out.commit,
        group_info: out.group_info,
        welcome: out.welcome,
        welcome_recipients: out.welcome_recipients,
        epoch: out.epoch,
    })
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ProcessedJson {
    Application {
        sender: DeviceRef,
        plaintext: String,
        epoch: u64,
    },
    Commit {
        sender: Option<DeviceRef>,
        epoch: u64,
        added: Vec<DeviceRef>,
        removed: Vec<DeviceRef>,
        self_removed: bool,
    },
    Stale,
    Own,
}

/// The MLS state of this device.
#[wasm_bindgen]
pub struct E2eeDevice(Device);

#[wasm_bindgen]
impl E2eeDevice {
    /// Creates a device with a fresh signature key.
    pub fn generate() -> Result<E2eeDevice, JsError> {
        Device::generate().map(Self).map_err(js)
    }

    /// Restores a device from `exportState()`.
    #[wasm_bindgen(js_name = importState)]
    pub fn import_state(state: &[u8]) -> Result<E2eeDevice, JsError> {
        Device::import_state(state).map(Self).map_err(js)
    }

    #[wasm_bindgen(js_name = exportState)]
    pub fn export_state(&self) -> Vec<u8> {
        self.0.export_state()
    }

    #[wasm_bindgen(js_name = signatureKey)]
    pub fn signature_key(&self) -> String {
        self.0.signature_key()
    }

    /// `DeviceRef` JSON once certified, else `undefined`.
    pub fn me(&self) -> Option<String> {
        self.0.me().map(to_json)
    }

    /// The installed `DeviceCertificate` JSON, else `undefined`.
    pub fn certificate(&self) -> Option<String> {
        self.0.certificate().map(to_json)
    }

    /// Installs a certificate (`DeviceCertificate` JSON), verified against
    /// `serverKeys` (`{server: PublicSigningKey[]}` JSON).
    #[wasm_bindgen(js_name = setCertificate)]
    pub fn set_certificate(&mut self, cert: &str, server_keys: &str) -> Result<String, JsError> {
        let cert: DeviceCertificate = json(cert)?;
        let keys: HashMap<String, Vec<PublicSigningKey>> = json(server_keys)?;
        self.0
            .set_certificate(cert, &keys)
            .map(|d| to_json(&d))
            .map_err(js)
    }

    /// JSON array of base64url key packages; `now` is Unix seconds.
    #[wasm_bindgen(js_name = keyPackages)]
    pub fn key_packages(
        &mut self,
        count: usize,
        last_resort: bool,
        now: f64,
    ) -> Result<String, JsError> {
        self.0
            .key_packages(count, last_resort, now as u64)
            .map(|p| to_json(&p))
            .map_err(js)
    }

    /// Drops private parts of key packages older than `max_age` seconds
    /// (keeping the newest last-resort one). Returns how many.
    #[wasm_bindgen(js_name = pruneKeyPackages)]
    pub fn prune_key_packages(&mut self, now: f64, max_age: f64) -> Result<usize, JsError> {
        self.0
            .prune_key_packages(now as u64, max_age as u64)
            .map_err(js)
    }

    #[wasm_bindgen(js_name = hasGroup)]
    pub fn has_group(&self, group_id: &str) -> Result<bool, JsError> {
        Ok(self.0.has_group(&group(group_id)?))
    }

    pub fn epoch(&self, group_id: &str) -> Result<f64, JsError> {
        // Epochs stay far below 2^53.
        self.0
            .epoch(&group(group_id)?)
            .map(|e| e as f64)
            .map_err(js)
    }

    /// `{epoch, secret}` with the call key material of the current epoch
    /// (32 bytes, base64url), see `Device::call_secret`.
    #[wasm_bindgen(js_name = callSecret)]
    pub fn call_secret(&self, group_id: &str) -> Result<String, JsError> {
        let (epoch, secret) = self.0.call_secret(&group(group_id)?).map_err(js)?;
        Ok(serde_json::json!({ "epoch": epoch, "secret": b64(&secret) }).to_string())
    }

    /// `DeviceRef[]` JSON.
    pub fn members(&self, group_id: &str) -> Result<String, JsError> {
        self.0
            .members(&group(group_id)?)
            .map(|m| to_json(&m))
            .map_err(js)
    }

    /// `{user, device_id, signature_key}[]` JSON.
    #[wasm_bindgen(js_name = memberKeys)]
    pub fn member_keys(&self, group_id: &str) -> Result<String, JsError> {
        let members = self.0.member_keys(&group(group_id)?).map_err(js)?;
        let members: Vec<_> = members
            .iter()
            .map(|(d, key)| {
                serde_json::json!({
                    "user": d.user, "device_id": d.device_id, "signature_key": key,
                })
            })
            .collect();
        Ok(to_json(&members))
    }

    /// Devices to remove before anything is encrypted for the group, as
    /// `DeviceRef[]` JSON (see `Device::outsiders`).
    pub fn outsiders(&self, group_id: &str, trust_json: &str) -> Result<String, JsError> {
        self.0
            .outsiders(&group(group_id)?, &trust(trust_json)?)
            .map(|m| to_json(&m))
            .map_err(js)
    }

    /// `claimed`: `ClaimedKeyPackage[]` JSON; `trust`: `{participants,
    /// server_keys}` JSON. Returns the commit JSON.
    #[wasm_bindgen(js_name = createGroup)]
    pub fn create_group(
        &mut self,
        group_id: &str,
        claimed: &str,
        trust_json: &str,
    ) -> Result<String, JsError> {
        let claimed: Vec<ClaimedKeyPackage> = json(claimed)?;
        self.0
            .create_group(&group(group_id)?, &claimed, &trust(trust_json)?)
            .map(commit_json)
            .map_err(js)
    }

    #[wasm_bindgen(js_name = addMembers)]
    pub fn add_members(
        &mut self,
        group_id: &str,
        claimed: &str,
        trust_json: &str,
    ) -> Result<String, JsError> {
        let claimed: Vec<ClaimedKeyPackage> = json(claimed)?;
        self.0
            .add_members(&group(group_id)?, &claimed, &trust(trust_json)?)
            .map(commit_json)
            .map_err(js)
    }

    /// `devices`: `DeviceRef[]` JSON.
    #[wasm_bindgen(js_name = removeMembers)]
    pub fn remove_members(&mut self, group_id: &str, devices: &str) -> Result<String, JsError> {
        let devices: Vec<DeviceRef> = json(devices)?;
        self.0
            .remove_members(&group(group_id)?, &devices)
            .map(commit_json)
            .map_err(js)
    }

    #[wasm_bindgen(js_name = credentialOutdated)]
    pub fn credential_outdated(&self, group_id: &str) -> Result<bool, JsError> {
        self.0.credential_outdated(&group(group_id)?).map_err(js)
    }

    #[wasm_bindgen(js_name = refreshCredential)]
    pub fn refresh_credential(&mut self, group_id: &str) -> Result<String, JsError> {
        self.0
            .refresh_credential(&group(group_id)?)
            .map(commit_json)
            .map_err(js)
    }

    #[wasm_bindgen(js_name = joinExternal)]
    pub fn join_external(
        &mut self,
        group_id: &str,
        group_info: &str,
        trust_json: &str,
    ) -> Result<String, JsError> {
        self.0
            .join_external(&group(group_id)?, group_info, &trust(trust_json)?)
            .map(commit_json)
            .map_err(js)
    }

    #[wasm_bindgen(js_name = hasPendingCommit)]
    pub fn has_pending_commit(&self, group_id: &str) -> Result<bool, JsError> {
        self.0.has_pending_commit(&group(group_id)?).map_err(js)
    }

    #[wasm_bindgen(js_name = mergePending)]
    pub fn merge_pending(&mut self, group_id: &str) -> Result<(), JsError> {
        self.0.merge_pending(&group(group_id)?).map_err(js)
    }

    #[wasm_bindgen(js_name = discardPending)]
    pub fn discard_pending(&mut self, group_id: &str) -> Result<(), JsError> {
        self.0.discard_pending(&group(group_id)?).map_err(js)
    }

    /// Returns the epoch joined.
    #[wasm_bindgen(js_name = joinWelcome)]
    pub fn join_welcome(
        &mut self,
        group_id: &str,
        welcome: &str,
        trust_json: &str,
    ) -> Result<f64, JsError> {
        self.0
            .join_welcome(&group(group_id)?, welcome, &trust(trust_json)?)
            .map(|e| e as f64)
            .map_err(js)
    }

    /// Encrypts UTF-8 text. Returns `{data, epoch}` JSON.
    pub fn encrypt(&mut self, group_id: &str, plaintext: &str) -> Result<String, JsError> {
        let out = self
            .0
            .encrypt(&group(group_id)?, plaintext.as_bytes())
            .map_err(js)?;
        Ok(to_json(
            &serde_json::json!({ "data": out.data, "epoch": out.epoch }),
        ))
    }

    /// Returns the processed message as JSON tagged by `kind`
    /// (`application`, `commit`, `stale`, `own`). Fails with
    /// `unknown_server_key` before using up the message if a certificate
    /// names a key missing from `trust`; fetch the keys and retry. A failed
    /// commit leaves the state unchanged.
    pub fn process(
        &mut self,
        group_id: &str,
        data: &str,
        trust_json: &str,
    ) -> Result<String, JsError> {
        let processed = self
            .0
            .process(&group(group_id)?, data, &trust(trust_json)?)
            .map_err(js)?;
        let out = match processed {
            Processed::Application {
                sender,
                plaintext,
                epoch,
            } => ProcessedJson::Application {
                sender,
                plaintext: String::from_utf8(plaintext)
                    .map_err(|_| JsError::new("invalid_message: plaintext is not UTF-8"))?,
                epoch,
            },
            Processed::Commit {
                sender,
                epoch,
                added,
                removed,
                self_removed,
            } => ProcessedJson::Commit {
                sender,
                epoch,
                added,
                removed,
                self_removed,
            },
            Processed::Stale => ProcessedJson::Stale,
            Processed::Own => ProcessedJson::Own,
        };
        Ok(to_json(&out))
    }

    #[wasm_bindgen(js_name = groupInfo)]
    pub fn group_info(&self, group_id: &str) -> Result<String, JsError> {
        self.0.group_info(&group(group_id)?).map_err(js)
    }

    #[wasm_bindgen(js_name = deleteGroup)]
    pub fn delete_group(&mut self, group_id: &str) -> Result<(), JsError> {
        self.0.delete_group(&group(group_id)?).map_err(js)
    }

    /// Generates a new backup key and returns it as a recovery key.
    #[wasm_bindgen(js_name = generateRecoveryKey)]
    pub fn generate_recovery_key(&self) -> Result<String, JsError> {
        let bytes: [u8; 32] = self.0.random().map_err(js)?;
        Ok(BackupKey::from_bytes(bytes).to_recovery_key())
    }

    /// Encrypts a backup entry with a fresh nonce.
    #[wasm_bindgen(js_name = backupSeal)]
    pub fn backup_seal(
        &self,
        recovery_key: &str,
        server: &str,
        channel_id: &str,
        message_id: &str,
        plaintext: &str,
    ) -> Result<String, JsError> {
        let key = BackupKey::from_recovery_key(recovery_key).map_err(js)?;
        let nonce: [u8; 24] = self.0.random().map_err(js)?;
        key.seal(
            nonce,
            &EntryAad {
                server,
                channel_id,
                message_id,
            },
            plaintext.as_bytes(),
        )
        .map_err(js)
    }
}

/// Normalizes a recovery key (throws `invalid_recovery_key`).
#[wasm_bindgen(js_name = normalizeRecoveryKey)]
pub fn normalize_recovery_key(recovery_key: &str) -> Result<String, JsError> {
    BackupKey::from_recovery_key(recovery_key)
        .map(|k| k.to_recovery_key())
        .map_err(js)
}

/// The public check value of a recovery key.
#[wasm_bindgen(js_name = recoveryKeyCheck)]
pub fn recovery_key_check(recovery_key: &str) -> Result<String, JsError> {
    BackupKey::from_recovery_key(recovery_key)
        .map(|k| k.key_check())
        .map_err(js)
}

/// The franking tag of a message body (see `franking`); `undefined` for a
/// malformed key.
#[wasm_bindgen(js_name = frankingTag)]
pub fn franking_tag(key: &str, body: &str) -> Option<String> {
    crate::franking::tag(key, body)
}

/// Decrypts a backup entry.
#[wasm_bindgen(js_name = backupOpen)]
pub fn backup_open(
    recovery_key: &str,
    server: &str,
    channel_id: &str,
    message_id: &str,
    data: &str,
) -> Result<String, JsError> {
    let key = BackupKey::from_recovery_key(recovery_key).map_err(js)?;
    let plaintext = key
        .open(
            &EntryAad {
                server,
                channel_id,
                message_id,
            },
            data,
        )
        .map_err(js)?;
    String::from_utf8(plaintext).map_err(|_| js(Error::Backup))
}

/// The MLS group id (base64url) of a DM (`dm`) or guild channel.
#[wasm_bindgen(js_name = groupId)]
pub fn group_id(hosting_server: &str, channel_id: &str, dm: bool) -> Result<String, JsError> {
    let id: rookla_proto::Snowflake = channel_id
        .parse()
        .map_err(|_| JsError::new("invalid_input: channel id"))?;
    Ok(b64(&rookla_proto::e2ee::group_id(hosting_server, id, dm)))
}
