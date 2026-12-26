//! End-to-end encryption (MLS, RFC 9420) for DMs.
//!
//! Servers never see plaintext of encrypted DMs. They act as the MLS
//! *delivery service* (ordering commits, storing ciphertext, delivering
//! welcomes) and, for their own users, as the *authentication service*:
//! a user's home server signs a [`DeviceCertificate`] binding a device's
//! MLS signature key to the user's handle. The certificate is the MLS
//! basic credential of the device, so every member of a group can verify
//! every other member against the home server's published signing key.
//!
//! All binary MLS data (key packages, messages, welcomes, group infos)
//! travels as unpadded base64url strings.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::{Snowflake, UserId};

/// Domain separation prefix for device certificate signatures.
pub const DEVICE_CERT_CONTEXT: &[u8] = b"rookla-device-cert-v1\0";

/// Domain separation prefix of MLS group ids of DM channels.
pub const DM_GROUP_PREFIX: &str = "rookla-dm";

/// Domain separation prefix of MLS group ids of guild channels.
pub const CHANNEL_GROUP_PREFIX: &str = "rookla-ch";

/// Limits enforced by servers.
pub mod limits {
    /// Devices per user.
    pub const DEVICES_MAX: usize = 20;
    /// Devices in the group of an encrypted guild channel.
    pub const CHANNEL_DEVICES_MAX: usize = 200;
    pub const DEVICE_NAME_MAX: usize = 64;
    /// Unclaimed key packages stored per device.
    pub const KEY_PACKAGES_MAX: usize = 100;
    /// Key packages per upload request.
    pub const KEY_PACKAGES_PER_UPLOAD: usize = 50;
    /// Encoded size of one key package. A post-quantum one is about 4 KB.
    pub const KEY_PACKAGE_BYTES_MAX: usize = 8 * 1024;
    /// Users per key claim or query request.
    pub const USERS_PER_QUERY: usize = 10;
    /// Encoded size of an encrypted application message.
    pub const MLS_APPLICATION_BYTES_MAX: usize = 48 * 1024;
    /// Encoded size of a commit, welcome or group info. These carry about
    /// one key package's worth of data per device (the ratchet tree, or the
    /// key packages of added devices), so the bound follows from the
    /// largest group.
    pub const MLS_HANDSHAKE_BYTES_MAX: usize =
        CHANNEL_DEVICES_MAX * KEY_PACKAGE_BYTES_MAX + 16 * 1024;
    /// Body of a commit request: commit, group info and welcome.
    pub const COMMIT_REQUEST_BYTES_MAX: usize = 3 * MLS_HANDSHAKE_BYTES_MAX + 16 * 1024;
    /// Body of a key package upload.
    pub const KEY_PACKAGE_UPLOAD_BYTES_MAX: usize =
        KEY_PACKAGES_PER_UPLOAD * (KEY_PACKAGE_BYTES_MAX + 16) + 4 * 1024;
    /// Response to a key claim between servers: one key package and
    /// certificate per device of the claimed users.
    pub const KEY_CLAIM_RESPONSE_BYTES_MAX: usize =
        USERS_PER_QUERY * DEVICES_MAX * (KEY_PACKAGE_BYTES_MAX + 2 * 1024);
    /// Encrypted application messages may lag this many epochs behind the
    /// group's current epoch (clients keep that many past epochs).
    pub const PAST_EPOCHS: u64 = 3;
    /// Key packages older than this are no longer handed out (one-time
    /// ones are deleted). Clients rotate their last-resort package well
    /// before, and OpenMLS packages expire after 84 days.
    pub const KEY_PACKAGE_MAX_AGE_DAYS: i64 = 60;
    /// Deleted encrypted messages are remembered this long, so offline
    /// devices can drop their local copies.
    pub const TOMBSTONE_RETENTION_DAYS: i64 = 180;
    /// Tombstones per page.
    pub const TOMBSTONES_PER_PAGE: u32 = 500;
    /// Welcomes per page.
    pub const WELCOMES_PER_PAGE: u32 = 200;
    /// Backup entries per upload request.
    pub const BACKUP_ENTRIES_PER_UPLOAD: usize = 100;
    /// Encoded size of one backup entry.
    pub const BACKUP_ENTRY_BYTES_MAX: usize = 24 * 1024;
    /// Body of a backup upload: a full batch of maximum-size entries plus
    /// their server names and ids.
    pub const BACKUP_UPLOAD_BYTES_MAX: usize =
        BACKUP_ENTRIES_PER_UPLOAD * (BACKUP_ENTRY_BYTES_MAX + 512) + 4 * 1024;
}

/// MLS group id of a DM channel: binds the group to the hosting server and
/// channel so a server cannot swap one DM's group for another.
pub fn dm_group_id(hosting_server: &str, channel_id: Snowflake) -> Vec<u8> {
    format!("{DM_GROUP_PREFIX}\0{hosting_server}\0{channel_id}").into_bytes()
}

/// MLS group id of an encrypted guild channel.
pub fn channel_group_id(hosting_server: &str, channel_id: Snowflake) -> Vec<u8> {
    format!("{CHANNEL_GROUP_PREFIX}\0{hosting_server}\0{channel_id}").into_bytes()
}

/// MLS group id of a DM (`dm`) or guild channel.
pub fn group_id(hosting_server: &str, channel_id: Snowflake, dm: bool) -> Vec<u8> {
    if dm {
        dm_group_id(hosting_server, channel_id)
    } else {
        channel_group_id(hosting_server, channel_id)
    }
}

/// What a home server attests about one device. Serialized as JSON into
/// [`DeviceCertificate::payload`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCertificatePayload {
    /// Format version, currently 1.
    pub v: u32,
    pub user: UserId,
    /// Device id, unique per user (a snowflake of the home server).
    pub device_id: Snowflake,
    /// The device's MLS signature public key (Ed25519, base64url).
    pub signature_key: String,
    /// Unix timestamp (seconds) of issuance.
    pub issued_at: i64,
}

/// A device certificate signed by the user's home server.
///
/// The signature covers `DEVICE_CERT_CONTEXT || payload` (the payload's
/// exact UTF-8 bytes), so verifiers never re-serialize JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCertificate {
    pub payload: String,
    /// Id of the home server signing key (see the discovery document).
    pub key_id: String,
    /// Ed25519 signature, base64url.
    pub signature: String,
}

/// Identifies one device of one (possibly remote) user.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceRef {
    pub user: UserId,
    pub device_id: Snowflake,
}

/// A device of the requesting user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: Snowflake,
    pub name: String,
    pub certificate: DeviceCertificate,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Unclaimed key packages left (excluding the last-resort one and
    /// expired ones).
    pub key_packages: i64,
    /// When the current last-resort package was uploaded (`None` if there
    /// is none, or it expired).
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_resort_at: Option<OffsetDateTime>,
}

/// A device of any user, as returned by key queries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicDevice {
    pub user: UserId,
    pub device_id: Snowflake,
    pub certificate: DeviceCertificate,
}

/// A device together with a key package claimed for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimedKeyPackage {
    pub user: UserId,
    pub device_id: Snowflake,
    pub certificate: DeviceCertificate,
    /// The key package; one-time packages are consumed by the claim, the
    /// last-resort package is handed out again.
    pub key_package: String,
}

// -------------------------------------------------------------- requests

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterDeviceRequest {
    pub name: String,
    /// MLS signature public key (Ed25519, base64url).
    pub signature_key: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UploadKeyPackagesRequest {
    #[serde(default)]
    pub key_packages: Vec<String>,
    /// Replaces the device's last-resort key package.
    pub last_resort: Option<String>,
}

/// Body of `POST /keys/query` and `POST /keys/claim` (and their
/// federation counterparts).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeysRequest {
    pub users: Vec<UserId>,
    /// Claims only: skip this device (the requester's own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_device: Option<DeviceRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeysQueryResponse {
    pub devices: Vec<PublicDevice>,
    /// Users whose device list is complete: their home server answered.
    /// A user listed here without devices has none (signed out everywhere,
    /// or the account is gone); users of unreachable servers are missing.
    #[serde(default)]
    pub answered: Vec<UserId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeysClaimResponse {
    pub key_packages: Vec<ClaimedKeyPackage>,
}

/// MLS state of an encrypted channel as stored by the hosting server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupState {
    /// The MLS group id (base64url).
    pub group_id: String,
    /// Current epoch; `None` until the first device created the group.
    pub epoch: Option<u64>,
    /// Latest group info (with ratchet tree), for external joins.
    pub group_info: Option<String>,
}

/// Submits a commit to an encrypted channel. The server accepts it only
/// if its epoch equals the group's current epoch (or the group does not
/// exist yet and the epoch is 0), which totally orders commits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitRequest {
    /// The commit (MLS message).
    pub commit: String,
    /// Group info for the epoch after the commit.
    pub group_info: String,
    /// Welcome for devices added by this commit.
    pub welcome: Option<String>,
    /// Devices the welcome is addressed to.
    #[serde(default)]
    pub welcome_recipients: Vec<DeviceRef>,
    /// Sending device.
    pub device_id: Snowflake,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitResponse {
    /// Id of the message row carrying the commit.
    pub message_id: Snowflake,
    /// Epoch after the commit.
    pub epoch: u64,
}

/// A welcome waiting for one of the user's devices.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingWelcome {
    pub id: Snowflake,
    pub channel_id: Snowflake,
    pub device_id: Snowflake,
    /// Empty in the `MLS_WELCOME` event: it is fetched with
    /// `GET /users/@me/mls/welcomes`.
    pub welcome: String,
    /// Message id of the commit that created the welcome; the joined device
    /// continues with messages after it.
    pub commit_message_id: Snowflake,
}

/// `GET /channels/{id}/mls/commits`, oldest first.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CommitsQuery {
    /// Only commits with a larger message id.
    pub after: Option<Snowflake>,
    /// Only the commit that ended this epoch.
    pub epoch: Option<u64>,
    pub limit: Option<u32>,
}

/// `GET /users/@me/mls/welcomes`, oldest first.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WelcomeQuery {
    /// Only welcomes for this device.
    pub device_id: Option<Snowflake>,
    /// Only welcomes for this channel's group.
    pub channel_id: Option<Snowflake>,
    /// Only welcomes with a larger id.
    pub after: Option<Snowflake>,
    /// At most this many (default and maximum: `limits::WELCOMES_PER_PAGE`).
    pub limit: Option<u32>,
}

/// Encrypted body of a message in an encrypted channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedContent {
    pub kind: EncryptedKind,
    /// The MLS message (base64url).
    pub data: String,
    /// Device that sent it (as claimed; MLS authenticates the real sender).
    pub device_id: Snowflake,
    pub epoch: u64,
    /// Declared by the sender as an edit of an earlier message.
    #[serde(default, skip_serializing_if = "crate::api::is_false")]
    pub edit: bool,
    /// Franking tag of application messages; recipients reject a message
    /// whose decrypted body and franking key don't match it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub franking_tag: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncryptedKind {
    /// An application message (chat content).
    Application,
    /// A commit changing the group (not shown to users).
    Commit,
}

// ---------------------------------------------------------------- backup

/// Server-side key backup of the user's decrypted message history. The
/// backup key never leaves the user's devices; `key_check` lets a device
/// verify an entered recovery key before using it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupInfo {
    pub version: Snowflake,
    pub key_check: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateBackupRequest {
    pub key_check: String,
    /// Version of the backup to replace. Without it the request only
    /// succeeds if there is none.
    #[serde(default)]
    pub replaces: Option<Snowflake>,
}

/// One backed-up message, encrypted with the backup key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupEntry {
    /// Server hosting the channel.
    pub server: String,
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadBackupRequest {
    /// Must match the current backup version.
    pub version: Snowflake,
    pub entries: Vec<BackupEntry>,
}

/// Body of `DELETE /users/@me/backup/entries`: drops backed-up copies of
/// messages that were deleted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteBackupEntriesRequest {
    pub server: String,
    pub channel_id: Snowflake,
    pub message_ids: Vec<Snowflake>,
}

/// A deleted encrypted message (`GET /channels/{id}/mls/deleted`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tombstone {
    /// Increasing cursor (not a snowflake).
    pub id: i64,
    pub message_id: Snowflake,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TombstoneQuery {
    /// Only tombstones with a larger `id`.
    pub after: Option<i64>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupQuery {
    pub server: String,
    pub channel_id: Snowflake,
    /// Only entries with a smaller message id.
    pub before: Option<Snowflake>,
    pub limit: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_id_binds_server_and_channel() {
        let a = dm_group_id("a.example", Snowflake(7));
        assert_eq!(a, b"rookla-dm\0a.example\x007".to_vec());
        assert_ne!(a, dm_group_id("b.example", Snowflake(7)));
        assert_ne!(a, channel_group_id("a.example", Snowflake(7)));
        assert_eq!(group_id("a.example", Snowflake(7), true), a);
    }

    #[test]
    fn encrypted_kind_is_snake_case() {
        assert_eq!(
            serde_json::to_string(&EncryptedKind::Application).unwrap(),
            "\"application\""
        );
    }
}
