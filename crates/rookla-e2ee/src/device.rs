//! One device's MLS state: its signature key, certificate, key packages and
//! the groups (encrypted channels) it is a member of.
//!
//! Every operation that would change a group in a way other members must
//! learn about (create, add, remove, external join) produces a *pending*
//! commit. The caller submits it to the hosting server and then calls
//! [`Device::merge_pending`] if the server accepted it or
//! [`Device::discard_pending`] if another commit won the epoch.
//!
//! Membership is validated on every change: each member's credential must
//! be a device certificate signed by the user's home server, its MLS
//! signature key must match the certificate, and its user must be one of
//! the channel's participants (see [`Trust`]).
//!
//! The log of a channel is replayed later than it was written, so it may
//! add users who have left since. Such *outsiders* don't break the group:
//! they are let in without checking their certificate, remembered, and
//! listed by [`Device::outsiders`]. The caller must remove them before it
//! encrypts anything for the group.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::{MemoryStorage, RustCrypto};
use openmls_traits::random::OpenMlsRand;
use openmls_traits::storage::StorageProvider as _;
use openmls_traits::types::SignatureScheme;
use openmls_traits::OpenMlsProvider;
use rookla_proto::e2ee::{ClaimedKeyPackage, DeviceCertificate, DeviceRef};
use rookla_proto::UserId;

use crate::cert::{self, ServerKeys};
use crate::{storage, Error};

/// The only ciphersuite Rookla uses.
pub const CIPHERSUITE: Ciphersuite = Ciphersuite::MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519;
const SIGNATURE_SCHEME: SignatureScheme = SignatureScheme::ED25519;
/// Plaintexts are padded to a multiple of this to hide their exact length.
const PADDING: usize = 64;

/// Who may be in a group, and how to check device certificates.
#[derive(Debug, Clone, Default)]
pub struct Trust {
    /// Users allowed in the group (the DM's participants).
    pub participants: Vec<UserId>,
    /// Signing keys of the participants' home servers.
    pub server_keys: ServerKeys,
}

impl Trust {
    /// Fails with [`Error::UnknownServerKey`] if the credential names a
    /// server key that isn't in `server_keys` (the caller should refetch
    /// the server's keys and retry). Anything else is left to `check`.
    fn knows_key(&self, credential: &Credential) -> Result<(), Error> {
        let Some(cert) = BasicCredential::try_from(credential.clone())
            .ok()
            .and_then(|b| cert::from_identity(b.identity()).ok())
        else {
            return Ok(());
        };
        let Ok(payload) =
            serde_json::from_str::<rookla_proto::e2ee::DeviceCertificatePayload>(&cert.payload)
        else {
            return Ok(());
        };
        let server = payload.user.server_name();
        let known = self
            .server_keys
            .get(server)
            .is_some_and(|keys| keys.iter().any(|k| k.key_id == cert.key_id));
        if known {
            Ok(())
        } else {
            Err(Error::UnknownServerKey(server.to_owned()))
        }
    }

    /// Checks a member's certificate and signature key, whether or not the
    /// user is (still) a participant.
    fn identify(&self, credential: &Credential, signature_key: &[u8]) -> Result<DeviceRef, Error> {
        let basic = BasicCredential::try_from(credential.clone())
            .map_err(|_| Error::InvalidCertificate("credential type"))?;
        let cert = cert::from_identity(basic.identity())?;
        let verified = cert::verify(&cert, &self.server_keys)?;
        if verified.signature_key != signature_key {
            return Err(Error::InvalidCertificate("signature key mismatch"));
        }
        Ok(verified.device)
    }

    /// Like `identify`, and the user must be a participant.
    fn check(&self, credential: &Credential, signature_key: &[u8]) -> Result<DeviceRef, Error> {
        let device = self.identify(credential, signature_key)?;
        if !self.participants.contains(&device.user) {
            return Err(Error::NotParticipant(device.user.to_string()));
        }
        Ok(device)
    }

    /// Checks a leaf that is in the group, or that a commit accepted by the
    /// server puts there. The certificate of an outsider isn't checked (the
    /// home server of someone who left may be gone for good).
    fn admit(&self, credential: &Credential, signature_key: &[u8]) -> Result<Admitted, Error> {
        let claimed =
            credential_device(credential).ok_or(Error::InvalidCertificate("credential"))?;
        if self.participants.contains(&claimed.user) {
            return Ok(Admitted {
                device: self.check(credential, signature_key)?,
                unverified: None,
            });
        }
        Ok(Admitted {
            device: claimed,
            unverified: Some(signature_key.to_vec()),
        })
    }
}

/// A leaf that may be in the group (see [`Trust::admit`]).
struct Admitted {
    device: DeviceRef,
    /// Signature key of an outsider, whose certificate wasn't checked.
    unverified: Option<Vec<u8>>,
}

/// A leaf admitted without checking its certificate. It stays suspicious
/// even if its user becomes a participant, until the certificate checks out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnverifiedLeaf {
    pub(crate) group_id: Vec<u8>,
    pub(crate) signature_key: Vec<u8>,
}

/// A commit to submit to the hosting server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitOutput {
    pub commit: String,
    pub group_info: String,
    pub welcome: Option<String>,
    pub welcome_recipients: Vec<DeviceRef>,
    /// Epoch the commit was created in (the server's current epoch).
    pub epoch: u64,
}

/// An encrypted application message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub data: String,
    pub epoch: u64,
}

/// Result of processing an incoming MLS message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Processed {
    Application {
        sender: DeviceRef,
        plaintext: Vec<u8>,
        epoch: u64,
    },
    Commit {
        sender: Option<DeviceRef>,
        /// Epoch after the commit.
        epoch: u64,
        added: Vec<DeviceRef>,
        removed: Vec<DeviceRef>,
        /// This device was removed; the group is gone.
        self_removed: bool,
    },
    /// A commit for an epoch this device already left behind (for example
    /// its own commit, echoed back after it was merged).
    Stale,
    /// This device's own application message, echoed back.
    Own,
}

#[derive(Default, Debug)]
pub(crate) struct Provider {
    crypto: RustCrypto,
    pub(crate) storage: MemoryStorage,
}

impl OpenMlsProvider for Provider {
    type CryptoProvider = RustCrypto;
    type RandProvider = RustCrypto;
    type StorageProvider = MemoryStorage;

    fn storage(&self) -> &Self::StorageProvider {
        &self.storage
    }

    fn crypto(&self) -> &Self::CryptoProvider {
        &self.crypto
    }

    fn rand(&self) -> &Self::RandProvider {
        &self.crypto
    }
}

fn sender_ratchet() -> SenderRatchetConfiguration {
    // Tolerate some reordering, but bound how far ahead a sender may skip.
    SenderRatchetConfiguration::new(20, 1000)
}

/// Commits are signed but not encrypted, so the hosting server can check them
/// before anyone gets them (see [`crate::verify`]); it knows the group's
/// members anyway. Application messages are always encrypted. Encrypted
/// commits of older clients are still read.
const WIRE_FORMAT: WireFormatPolicy = MIXED_PLAINTEXT_WIRE_FORMAT_POLICY;

fn join_config() -> MlsGroupJoinConfig {
    MlsGroupJoinConfig::builder()
        .wire_format_policy(WIRE_FORMAT)
        .padding_size(PADDING)
        .max_past_epochs(rookla_proto::e2ee::limits::PAST_EPOCHS as usize)
        .sender_ratchet_configuration(sender_ratchet())
        .use_ratchet_tree_extension(true)
        .build()
}

/// Leaf node capabilities: the ciphersuite (the post-quantum ones aren't in
/// OpenMLS' defaults) and the key package extensions in use.
pub(crate) fn capabilities() -> Capabilities {
    Capabilities::new(
        None,
        Some(&[CIPHERSUITE]),
        Some(&[ExtensionType::LastResort]),
        None,
        None,
    )
}

fn create_config() -> MlsGroupCreateConfig {
    MlsGroupCreateConfig::builder()
        .ciphersuite(CIPHERSUITE)
        .capabilities(capabilities())
        .wire_format_policy(WIRE_FORMAT)
        .padding_size(PADDING)
        .max_past_epochs(rookla_proto::e2ee::limits::PAST_EPOCHS as usize)
        .sender_ratchet_configuration(sender_ratchet())
        .use_ratchet_tree_extension(true)
        .build()
}

pub(crate) fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn unb64(text: &str) -> Result<Vec<u8>, Error> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| Error::InvalidMessage("not base64url".into()))
}

/// MLS exporter label of [`Device::call_secret`].
const CALL_SECRET_LABEL: &str = "rookla call key v1";

pub(crate) fn mls<E: std::fmt::Display>(err: E) -> Error {
    Error::Mls(err.to_string())
}

fn out_bytes(message: &MlsMessageOut) -> Result<String, Error> {
    Ok(b64(&message.to_bytes().map_err(mls)?))
}

fn parse(data: &str) -> Result<MlsMessageIn, Error> {
    MlsMessageIn::tls_deserialize_exact(unb64(data)?)
        .map_err(|e| Error::InvalidMessage(e.to_string()))
}

/// Device reference stored in a credential, without verifying it again.
pub(crate) fn credential_device(credential: &Credential) -> Option<DeviceRef> {
    let basic = BasicCredential::try_from(credential.clone()).ok()?;
    let cert = cert::from_identity(basic.identity()).ok()?;
    let payload: rookla_proto::e2ee::DeviceCertificatePayload =
        serde_json::from_str(&cert.payload).ok()?;
    Some(DeviceRef {
        user: payload.user,
        device_id: payload.device_id,
    })
}

/// A key package this device generated, remembered so its private part can
/// be dropped once the package can no longer be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IssuedKeyPackage {
    /// The package's hash reference, serialized as OpenMLS stores it.
    pub(crate) hash_ref: Vec<u8>,
    /// Unix seconds.
    pub(crate) issued_at: u64,
    pub(crate) last_resort: bool,
}

/// The MLS state of one device.
pub struct Device {
    pub(crate) provider: Provider,
    pub(crate) signer: SignatureKeyPair,
    pub(crate) certificate: Option<(DeviceCertificate, DeviceRef)>,
    pub(crate) issued: Vec<IssuedKeyPackage>,
    pub(crate) unverified: Vec<UnverifiedLeaf>,
}

impl Device {
    /// Creates a new device with a fresh signature key.
    pub fn generate() -> Result<Self, Error> {
        let provider = Provider::default();
        let signer = SignatureKeyPair::new(SIGNATURE_SCHEME).map_err(mls)?;
        signer.store(provider.storage()).map_err(mls)?;
        Ok(Self {
            provider,
            signer,
            certificate: None,
            issued: Vec::new(),
            unverified: Vec::new(),
        })
    }

    /// Serializes the complete state for persistence.
    pub fn export_state(&self) -> Vec<u8> {
        storage::export(self)
    }

    /// Restores a device from [`Device::export_state`].
    pub fn import_state(bytes: &[u8]) -> Result<Self, Error> {
        storage::import(bytes)
    }

    /// The MLS signature public key to register with the home server.
    pub fn signature_key(&self) -> String {
        b64(self.signer.public())
    }

    /// This device, once certified.
    pub fn me(&self) -> Option<&DeviceRef> {
        self.certificate.as_ref().map(|(_, me)| me)
    }

    /// The installed certificate.
    pub fn certificate(&self) -> Option<&DeviceCertificate> {
        self.certificate.as_ref().map(|(c, _)| c)
    }

    /// Installs the certificate the home server issued for this device.
    pub fn set_certificate(
        &mut self,
        certificate: DeviceCertificate,
        keys: &ServerKeys,
    ) -> Result<DeviceRef, Error> {
        let verified = cert::verify(&certificate, keys)?;
        if verified.signature_key != self.signer.public() {
            return Err(Error::InvalidCertificate("signature key mismatch"));
        }
        self.certificate = Some((certificate, verified.device.clone()));
        Ok(verified.device)
    }

    pub(crate) fn credential(&self) -> Result<CredentialWithKey, Error> {
        let (certificate, _) = self.certificate.as_ref().ok_or(Error::NoCertificate)?;
        Ok(CredentialWithKey {
            credential: BasicCredential::new(cert::to_identity(certificate)).into(),
            signature_key: self.signer.to_public_vec().into(),
        })
    }

    /// Generates key packages for upload. The private parts stay in this
    /// device's state until a welcome consumes them or
    /// [`Device::prune_key_packages`] drops them. `now` is Unix seconds.
    pub fn key_packages(
        &mut self,
        count: usize,
        last_resort: bool,
        now: u64,
    ) -> Result<Vec<String>, Error> {
        let credential = self.credential()?;
        let mut issued = Vec::with_capacity(count);
        let packages = (0..count)
            .map(|_| {
                let mut builder = KeyPackage::builder().leaf_node_capabilities(capabilities());
                if last_resort {
                    builder = builder.mark_as_last_resort();
                }
                let bundle = builder
                    .build(
                        CIPHERSUITE,
                        &self.provider,
                        &self.signer,
                        credential.clone(),
                    )
                    .map_err(mls)?;
                let hash_ref = bundle
                    .key_package()
                    .hash_ref(self.provider.crypto())
                    .map_err(mls)?;
                issued.push(IssuedKeyPackage {
                    hash_ref: serde_json::to_vec(&hash_ref).map_err(mls)?,
                    issued_at: now,
                    last_resort,
                });
                let bytes = bundle.key_package().tls_serialize_detached().map_err(mls)?;
                Ok(b64(&bytes))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        self.issued.extend(issued);
        Ok(packages)
    }

    /// Drops the private parts of key packages issued more than `max_age`
    /// seconds before `now`, except the newest last-resort package. Servers
    /// stop handing out packages long before that, so a welcome for a
    /// dropped package is rare; the device then joins by external commit.
    /// Returns how many were dropped.
    pub fn prune_key_packages(&mut self, now: u64, max_age: u64) -> Result<usize, Error> {
        let newest_last_resort = self
            .issued
            .iter()
            .filter(|k| k.last_resort)
            .map(|k| k.issued_at)
            .max();
        let (expired, kept): (Vec<_>, Vec<_>) = self.issued.drain(..).partition(|k| {
            now.saturating_sub(k.issued_at) > max_age
                && !(k.last_resort && Some(k.issued_at) == newest_last_resort)
        });
        self.issued = kept;
        for k in &expired {
            let hash_ref: KeyPackageRef =
                serde_json::from_slice(&k.hash_ref).map_err(|_| Error::InvalidState)?;
            self.provider
                .storage()
                .delete_key_package(&hash_ref)
                .map_err(mls)?;
        }
        Ok(expired.len())
    }

    /// Number of key packages whose private part this device keeps.
    pub fn issued_key_packages(&self) -> usize {
        self.issued.len()
    }

    /// Loads a group. A group of an older ciphersuite is deleted and
    /// treated as missing, so the device joins the group's successor.
    fn load(&self, group_id: &[u8]) -> Result<MlsGroup, Error> {
        let mut group = MlsGroup::load(self.provider.storage(), &GroupId::from_slice(group_id))
            .map_err(mls)?
            .ok_or(Error::NoGroup)?;
        if group.ciphersuite() != CIPHERSUITE {
            group.delete(self.provider.storage()).map_err(mls)?;
            return Err(Error::NoGroup);
        }
        // Groups keep the configuration they were created with.
        if group.configuration().wire_format_policy() != WIRE_FORMAT {
            group
                .set_configuration(self.provider.storage(), &join_config())
                .map_err(mls)?;
        }
        Ok(group)
    }

    /// Whether this device is a member of the group.
    pub fn has_group(&self, group_id: &[u8]) -> bool {
        self.load(group_id).is_ok()
    }

    /// Current epoch of the group.
    pub fn epoch(&self, group_id: &[u8]) -> Result<u64, Error> {
        Ok(self.load(group_id)?.epoch().as_u64())
    }

    /// The key material for end-to-end encrypted calls in the group: the
    /// MLS exporter secret of the current epoch (bound to the group id).
    /// Every member derives the same secret in the same epoch, so the
    /// epoch serves as the call key's index. Returns `(epoch, secret)`.
    pub fn call_secret(&self, group_id: &[u8]) -> Result<(u64, Vec<u8>), Error> {
        let group = self.load(group_id)?;
        let secret = group
            .export_secret(self.provider.crypto(), CALL_SECRET_LABEL, group_id, 32)
            .map_err(mls)?;
        Ok((group.epoch().as_u64(), secret))
    }

    /// Devices in the group.
    pub fn members(&self, group_id: &[u8]) -> Result<Vec<DeviceRef>, Error> {
        Ok(self
            .load(group_id)?
            .members()
            .filter_map(|m| credential_device(&m.credential))
            .collect())
    }

    /// Devices in the group with their signature keys (base64url). What
    /// verifying a contact is about: a server can leave a device out of its
    /// list, but not out of the group.
    pub fn member_keys(&self, group_id: &[u8]) -> Result<Vec<(DeviceRef, String)>, Error> {
        Ok(self
            .load(group_id)?
            .members()
            .filter_map(|m| Some((credential_device(&m.credential)?, b64(&m.signature_key))))
            .collect())
    }

    /// Runs `op`; if it fails, the MLS state is as if it never ran. Without
    /// this, a failure after decrypting would use up the message's key, and
    /// a failed join the group or key package it replaces.
    fn atomic<T>(&mut self, op: impl FnOnce(&mut Self) -> Result<T, Error>) -> Result<T, Error> {
        let lock = "storage lock poisoned";
        let values = self.provider.storage.values.read().expect(lock).clone();
        let unverified = self.unverified.clone();
        let result = op(self);
        if result.is_err() {
            *self.provider.storage.values.write().expect(lock) = values;
            self.unverified = unverified;
        }
        result
    }

    /// Remembers leaves admitted unchecked and forgets those that are gone.
    fn note_unverified(&mut self, group: &MlsGroup, keys: Vec<Vec<u8>>) {
        let group_id = group.group_id().as_slice();
        for signature_key in keys {
            let leaf = UnverifiedLeaf {
                group_id: group_id.to_vec(),
                signature_key,
            };
            if !self.unverified.contains(&leaf) {
                self.unverified.push(leaf);
            }
        }
        if self.unverified.iter().any(|l| l.group_id == group_id) {
            let present: Vec<Vec<u8>> = group.members().map(|m| m.signature_key).collect();
            self.unverified
                .retain(|l| l.group_id != group_id || present.contains(&l.signature_key));
        }
    }

    /// Devices that must be removed before anything is encrypted for the
    /// group: those of users who aren't participants, and those that were
    /// let in unchecked and whose certificate still doesn't check out.
    pub fn outsiders(&self, group_id: &[u8], trust: &Trust) -> Result<Vec<DeviceRef>, Error> {
        let group = self.load(group_id)?;
        Ok(group
            .members()
            .filter_map(|m| {
                let device = credential_device(&m.credential)?;
                let suspicious = self
                    .unverified
                    .iter()
                    .any(|l| l.group_id == group_id && l.signature_key == m.signature_key);
                let fine = trust.participants.contains(&device.user)
                    && (!suspicious || trust.check(&m.credential, &m.signature_key).is_ok());
                (!fine).then_some(device)
            })
            .collect())
    }

    /// Validates claimed key packages and returns the parsed packages.
    fn check_key_packages(
        &self,
        members: &[ClaimedKeyPackage],
        trust: &Trust,
    ) -> Result<(Vec<KeyPackage>, Vec<DeviceRef>), Error> {
        let mut packages = Vec::with_capacity(members.len());
        let mut recipients = Vec::with_capacity(members.len());
        for claimed in members {
            let package = KeyPackageIn::tls_deserialize_exact(unb64(&claimed.key_package)?)
                .map_err(|e| Error::InvalidMessage(e.to_string()))?
                .validate(self.provider.crypto(), ProtocolVersion::Mls10)
                .map_err(mls)?;
            if package.ciphersuite() != CIPHERSUITE {
                return Err(Error::InvalidMessage("unsupported ciphersuite".into()));
            }
            let leaf = package.leaf_node();
            let device = trust.check(leaf.credential(), leaf.signature_key().as_slice())?;
            if device.user != claimed.user || device.device_id != claimed.device_id {
                return Err(Error::InvalidCertificate("key package of another device"));
            }
            if Some(&device) == self.me() || recipients.contains(&device) {
                continue;
            }
            packages.push(package);
            recipients.push(device);
        }
        Ok((packages, recipients))
    }

    fn commit_output(
        epoch: u64,
        commit: &MlsMessageOut,
        welcome: Option<&MlsMessageOut>,
        group_info: Option<MlsMessageOut>,
        welcome_recipients: Vec<DeviceRef>,
    ) -> Result<CommitOutput, Error> {
        let group_info = group_info.ok_or_else(|| Error::Mls("no group info".into()))?;
        Ok(CommitOutput {
            commit: out_bytes(commit)?,
            group_info: out_bytes(&group_info)?,
            welcome: welcome.map(out_bytes).transpose()?,
            welcome_recipients,
            epoch,
        })
    }

    /// Creates the group of a channel, adding the given devices. Without
    /// members, the commit is an empty self-update that still moves the
    /// group to epoch 1, so creation always goes through the server.
    pub fn create_group(
        &mut self,
        group_id: &[u8],
        members: &[ClaimedKeyPackage],
        trust: &Trust,
    ) -> Result<CommitOutput, Error> {
        let me = self.me().cloned().ok_or(Error::NoCertificate)?;
        if !trust.participants.contains(&me.user) {
            return Err(Error::NotParticipant(me.user.to_string()));
        }
        let (packages, recipients) = self.check_key_packages(members, trust)?;
        if let Ok(mut stale) = self.load(group_id) {
            stale.delete(self.provider.storage()).map_err(mls)?;
        }
        let mut group = MlsGroup::new_with_group_id(
            &self.provider,
            &self.signer,
            &create_config(),
            GroupId::from_slice(group_id),
            self.credential()?,
        )
        .map_err(mls)?;
        if packages.is_empty() {
            let bundle = group
                .self_update(&self.provider, &self.signer, LeafNodeParameters::default())
                .map_err(mls)?;
            let (commit, welcome, group_info) = bundle.into_messages();
            Self::commit_output(0, &commit, welcome.as_ref(), group_info, Vec::new())
        } else {
            let (commit, welcome, group_info) = group
                .add_members(&self.provider, &self.signer, &packages)
                .map_err(mls)?;
            Self::commit_output(
                0,
                &commit,
                Some(&welcome),
                group_info.map(Into::into),
                recipients,
            )
        }
    }

    /// Adds devices to a group this device is a member of.
    pub fn add_members(
        &mut self,
        group_id: &[u8],
        members: &[ClaimedKeyPackage],
        trust: &Trust,
    ) -> Result<CommitOutput, Error> {
        let mut group = self.load(group_id)?;
        let present = self.members(group_id)?;
        let claimed: Vec<ClaimedKeyPackage> = members
            .iter()
            .filter(|c| {
                !present
                    .iter()
                    .any(|p| p.user == c.user && p.device_id == c.device_id)
            })
            .cloned()
            .collect();
        let (packages, recipients) = self.check_key_packages(&claimed, trust)?;
        if packages.is_empty() {
            return Err(Error::Nothing);
        }
        let epoch = group.epoch().as_u64();
        let (commit, welcome, group_info) = group
            .add_members(&self.provider, &self.signer, &packages)
            .map_err(mls)?;
        Self::commit_output(
            epoch,
            &commit,
            Some(&welcome),
            group_info.map(Into::into),
            recipients,
        )
    }

    /// Removes devices (for example ones their owner logged out) from a
    /// group. Devices not in the group are ignored.
    pub fn remove_members(
        &mut self,
        group_id: &[u8],
        devices: &[DeviceRef],
    ) -> Result<CommitOutput, Error> {
        let mut group = self.load(group_id)?;
        let me = self.me().cloned();
        let leaves: Vec<LeafNodeIndex> = group
            .members()
            .filter(|m| {
                credential_device(&m.credential)
                    .is_some_and(|d| devices.contains(&d) && Some(&d) != me.as_ref())
            })
            .map(|m| m.index)
            .collect();
        if leaves.is_empty() {
            return Err(Error::Nothing);
        }
        let epoch = group.epoch().as_u64();
        let (commit, welcome, group_info) = group
            .remove_members(&self.provider, &self.signer, &leaves)
            .map_err(mls)?;
        Self::commit_output(
            epoch,
            &commit,
            welcome.as_ref(),
            group_info.map(Into::into),
            Vec::new(),
        )
    }

    /// Whether this device's leaf in the group still carries an older
    /// certificate than the one installed (the home server re-certified
    /// the device after rotating its key).
    pub fn credential_outdated(&self, group_id: &[u8]) -> Result<bool, Error> {
        let group = self.load(group_id)?;
        let current = self.credential()?.credential;
        Ok(group
            .own_leaf()
            .is_some_and(|leaf| leaf.credential() != &current))
    }

    /// Commits an update of this device's leaf to the installed
    /// certificate. Fails with [`Error::Nothing`] when it is current.
    pub fn refresh_credential(&mut self, group_id: &[u8]) -> Result<CommitOutput, Error> {
        if !self.credential_outdated(group_id)? {
            return Err(Error::Nothing);
        }
        let mut group = self.load(group_id)?;
        let epoch = group.epoch().as_u64();
        let params = LeafNodeParameters::builder()
            .with_credential_with_key(self.credential()?)
            .build();
        let bundle = group
            .self_update(&self.provider, &self.signer, params)
            .map_err(mls)?;
        let (commit, welcome, group_info) = bundle.into_messages();
        Self::commit_output(epoch, &commit, welcome.as_ref(), group_info, Vec::new())
    }

    /// Joins a group on its own via an external commit, using the group
    /// info stored by the hosting server. Also repairs a broken group
    /// state: an older leaf with this device's credential is removed.
    /// If it fails, the state is unchanged.
    pub fn join_external(
        &mut self,
        group_id: &[u8],
        group_info: &str,
        trust: &Trust,
    ) -> Result<CommitOutput, Error> {
        self.atomic(|d| d.join_external_inner(group_id, group_info, trust))
    }

    fn join_external_inner(
        &mut self,
        group_id: &[u8],
        group_info: &str,
        trust: &Trust,
    ) -> Result<CommitOutput, Error> {
        let me = self.me().cloned().ok_or(Error::NoCertificate)?;
        if !trust.participants.contains(&me.user) {
            return Err(Error::NotParticipant(me.user.to_string()));
        }
        let MlsMessageBodyIn::GroupInfo(info) = parse(group_info)?.extract() else {
            return Err(Error::InvalidMessage("not a group info".into()));
        };
        if info.group_id().as_slice() != group_id {
            return Err(Error::WrongGroup);
        }
        if info.ciphersuite() != CIPHERSUITE {
            return Err(Error::InvalidMessage("unsupported ciphersuite".into()));
        }
        if let Ok(mut stale) = self.load(group_id) {
            stale.delete(self.provider.storage()).map_err(mls)?;
        }
        let epoch = info.epoch().as_u64();
        let (group, bundle) = MlsGroup::external_commit_builder()
            .with_config(join_config())
            // The expiry of a key package says nothing about its device's
            // membership later on.
            .skip_lifetime_validation()
            .build_group(&self.provider, info, self.credential()?)
            .map_err(mls)?
            .leaf_node_parameters(
                LeafNodeParameters::builder()
                    .with_capabilities(capabilities())
                    .build(),
            )
            .load_psks(self.provider.storage())
            .map_err(mls)?
            .build(
                self.provider.rand(),
                self.provider.crypto(),
                &self.signer,
                |_| true,
            )
            .map_err(mls)?
            .finalize(&self.provider)
            .map_err(mls)?;
        // Validate the group we are about to join (before telling anyone).
        let mut unverified = Vec::new();
        for m in group.members() {
            unverified.extend(trust.admit(&m.credential, &m.signature_key)?.unverified);
        }
        self.note_unverified(&group, unverified);
        let (commit, welcome, group_info) = bundle.into_messages();
        Self::commit_output(epoch, &commit, welcome.as_ref(), group_info, Vec::new())
    }

    /// Whether this device has a commit in the group the server hasn't
    /// answered yet (for example because the app was closed meanwhile).
    pub fn has_pending_commit(&self, group_id: &[u8]) -> Result<bool, Error> {
        Ok(self.load(group_id)?.pending_commit().is_some())
    }

    /// Applies this device's pending commit after the server accepted it.
    pub fn merge_pending(&mut self, group_id: &[u8]) -> Result<(), Error> {
        let mut group = self.load(group_id)?;
        group.merge_pending_commit(&self.provider).map_err(mls)
    }

    /// Drops this device's pending commit after the server rejected it.
    /// A group that only existed because of that commit (creation or
    /// external join) is deleted.
    pub fn discard_pending(&mut self, group_id: &[u8]) -> Result<(), Error> {
        let Ok(mut group) = self.load(group_id) else {
            return Ok(());
        };
        let can_clear = group.epoch().as_u64() > 0
            && group.own_leaf().is_some()
            && group.clear_pending_commit(self.provider.storage()).is_ok();
        if !can_clear {
            group.delete(self.provider.storage()).map_err(mls)?;
        }
        Ok(())
    }

    /// Joins a group from a welcome addressed to this device. If it fails,
    /// the state is unchanged (the key package isn't used up).
    pub fn join_welcome(
        &mut self,
        group_id: &[u8],
        welcome: &str,
        trust: &Trust,
    ) -> Result<u64, Error> {
        self.atomic(|d| d.join_welcome_inner(group_id, welcome, trust))
    }

    fn join_welcome_inner(
        &mut self,
        group_id: &[u8],
        welcome: &str,
        trust: &Trust,
    ) -> Result<u64, Error> {
        let MlsMessageBodyIn::Welcome(welcome) = parse(welcome)?.extract() else {
            return Err(Error::InvalidMessage("not a welcome".into()));
        };
        let staged = StagedWelcome::build_from_welcome(&self.provider, &join_config(), welcome)
            .map_err(mls)?
            .skip_lifetime_validation()
            .build()
            .map_err(mls)?;
        if staged.group_context().group_id().as_slice() != group_id {
            return Err(Error::WrongGroup);
        }
        let mut unverified = Vec::new();
        for m in staged.members() {
            unverified.extend(trust.admit(&m.credential, &m.signature_key)?.unverified);
        }
        if let Ok(mut stale) = self.load(group_id) {
            stale.delete(self.provider.storage()).map_err(mls)?;
        }
        let group = staged.into_group(&self.provider).map_err(mls)?;
        self.note_unverified(&group, unverified);
        Ok(group.epoch().as_u64())
    }

    /// Encrypts an application message.
    pub fn encrypt(&mut self, group_id: &[u8], plaintext: &[u8]) -> Result<Outgoing, Error> {
        let mut group = self.load(group_id)?;
        if group.pending_commit().is_some() {
            return Err(Error::PendingCommit);
        }
        let message = group
            .create_message(&self.provider, &self.signer, plaintext)
            .map_err(mls)?;
        Ok(Outgoing {
            data: out_bytes(&message)?,
            epoch: group.epoch().as_u64(),
        })
    }

    /// Processes an incoming application message or commit.
    ///
    /// Fails with [`Error::UnknownServerKey`] if a certificate that has to
    /// be checked names a key missing from `trust`; the caller should fetch
    /// that server's keys and try again. A failed commit leaves the state
    /// unchanged, and so does a missing server key.
    pub fn process(
        &mut self,
        group_id: &[u8],
        data: &str,
        trust: &Trust,
    ) -> Result<Processed, Error> {
        let group = self.load(group_id)?;
        let message = parse(data)?
            .try_into_protocol_message()
            .map_err(|e| Error::InvalidMessage(e.to_string()))?;
        // Going back needs a copy of the state: skip it for messages that
        // can't fail for a missing key.
        let certain = message.content_type() == ContentType::Application
            && group
                .members()
                .all(|m| trust.knows_key(&m.credential).is_ok());
        if certain {
            self.process_inner(group_id, message, trust)
        } else {
            self.atomic(|d| d.process_inner(group_id, message, trust))
        }
    }

    fn process_inner(
        &mut self,
        group_id: &[u8],
        message: ProtocolMessage,
        trust: &Trust,
    ) -> Result<Processed, Error> {
        let mut group = self.load(group_id)?;
        if message.group_id().as_slice() != group_id {
            return Err(Error::WrongGroup);
        }
        let is_commit = message.content_type() == ContentType::Commit;
        if is_commit && message.epoch() < group.epoch() {
            return Ok(Processed::Stale);
        }
        let processed = group
            .process_message(&self.provider, message)
            .map_err(mls)?;
        // The sender's leaf as it was before this message. A commit with an
        // update path replaces it (for example with a re-issued
        // certificate), so then the new leaf is checked instead.
        let member = match processed.sender() {
            Sender::Member(index) => group.members().find(|m| m.index == *index),
            Sender::NewMemberCommit => None,
            _ => return Err(Error::InvalidMessage("unsupported sender".into())),
        };
        let epoch = processed.epoch().as_u64();
        match processed.into_content() {
            ProcessedMessageContent::ApplicationMessage(app) => Ok(Processed::Application {
                // The sender may have left the channel since.
                sender: member
                    .as_ref()
                    .map(|m| trust.identify(&m.credential, &m.signature_key))
                    .transpose()?
                    .ok_or_else(|| Error::InvalidMessage("unknown sender".into()))?,
                plaintext: app.into_bytes(),
                epoch,
            }),
            ProcessedMessageContent::StagedCommitMessage(staged) => {
                let mut added = Vec::new();
                let mut unverified = Vec::new();
                for add in staged.add_proposals() {
                    let leaf = add.add_proposal().key_package().leaf_node();
                    let new = trust.admit(leaf.credential(), leaf.signature_key().as_slice())?;
                    added.push(new.device);
                    unverified.extend(new.unverified);
                }
                for update in staged.update_proposals() {
                    let leaf = update.update_proposal().leaf_node();
                    let new = trust.admit(leaf.credential(), leaf.signature_key().as_slice())?;
                    unverified.extend(new.unverified);
                }
                let sender = if let Some(leaf) = staged.update_path_leaf_node() {
                    let new = trust.admit(leaf.credential(), leaf.signature_key().as_slice())?;
                    let device = new.device;
                    unverified.extend(new.unverified);
                    match &member {
                        Some(m) => {
                            if credential_device(&m.credential).as_ref() != Some(&device) {
                                return Err(Error::InvalidCertificate("leaf changed device"));
                            }
                        }
                        // External commit: the committer joins the group.
                        None => added.push(device.clone()),
                    }
                    Some(device)
                } else {
                    member
                        .as_ref()
                        .map(|m| trust.admit(&m.credential, &m.signature_key))
                        .transpose()?
                        .map(|m| m.device)
                };
                let removed: Vec<DeviceRef> = staged
                    .remove_proposals()
                    .filter_map(|r| group.member(r.remove_proposal().removed()))
                    .filter_map(credential_device)
                    .collect();
                let self_removed = staged.self_removed();
                group
                    .merge_staged_commit(&self.provider, *staged)
                    .map_err(mls)?;
                let epoch = group.epoch().as_u64();
                self.note_unverified(&group, unverified);
                if self_removed {
                    group.delete(self.provider.storage()).map_err(mls)?;
                }
                Ok(Processed::Commit {
                    sender,
                    epoch,
                    added,
                    removed,
                    self_removed,
                })
            }
            // Our own commit in the log at our epoch: the server accepted
            // it, but its answer never arrived (for example the app was
            // closed in between). Commits are encrypted, so this is how it
            // shows up; apply it now.
            ProcessedMessageContent::OwnPrivateMessage
                if is_commit && group.pending_commit().is_some() =>
            {
                group.merge_pending_commit(&self.provider).map_err(mls)?;
                Ok(Processed::Commit {
                    sender: self.me().cloned(),
                    epoch: group.epoch().as_u64(),
                    added: Vec::new(),
                    removed: Vec::new(),
                    self_removed: false,
                })
            }
            // Our own commit, but we dropped it: the group moved on without
            // us and can't be followed any more.
            ProcessedMessageContent::OwnPrivateMessage if is_commit => {
                Err(Error::Mls("own commit is no longer pending".into()))
            }
            // Our own message, echoed back: the sender already has it.
            ProcessedMessageContent::OwnPrivateMessage => Ok(Processed::Own),
            // Our own commit, echoed back before the server's response
            // arrived: it was accepted, so apply it.
            ProcessedMessageContent::OwnPendingCommit => {
                group.merge_pending_commit(&self.provider).map_err(mls)?;
                Ok(Processed::Commit {
                    sender: self.me().cloned(),
                    epoch: group.epoch().as_u64(),
                    added: Vec::new(),
                    removed: Vec::new(),
                    self_removed: false,
                })
            }
            ProcessedMessageContent::ProposalMessage(_)
            | ProcessedMessageContent::ExternalJoinProposalMessage(_) => {
                // Rookla does not use standalone proposals.
                group
                    .clear_pending_proposals(self.provider.storage())
                    .map_err(mls)?;
                Err(Error::InvalidMessage("proposals are not supported".into()))
            }
        }
    }

    /// Group info for the current epoch (to repair the server's copy).
    pub fn group_info(&self, group_id: &[u8]) -> Result<String, Error> {
        let group = self.load(group_id)?;
        let info = group
            .export_group_info(self.provider.crypto(), &self.signer, true)
            .map_err(mls)?;
        out_bytes(&info)
    }

    /// Forgets a group.
    pub fn delete_group(&mut self, group_id: &[u8]) -> Result<(), Error> {
        if let Ok(mut group) = self.load(group_id) {
            group.delete(self.provider.storage()).map_err(mls)?;
        }
        Ok(())
    }

    /// Random bytes from the crypto provider.
    pub fn random<const N: usize>(&self) -> Result<[u8; N], Error> {
        self.provider.crypto.random_array().map_err(mls)
    }
}
