//! End-to-end encryption for Rookla: MLS (RFC 9420) via OpenMLS.
//!
//! The same code runs natively (server tests, future native clients) and
//! in the browser and desktop app as WebAssembly (`wasm` module, built
//! with wasm-pack into `client/src/e2ee/pkg`).

pub mod backup;
pub mod cert;
pub mod device;
pub mod franking;
mod storage;
pub mod verify;
#[cfg(target_arch = "wasm32")]
mod wasm;

pub use backup::{BackupKey, EntryAad};
pub use cert::{ServerKeys, VerifiedDevice};
pub use device::{CommitOutput, Device, Outgoing, Processed, Trust, CIPHERSUITE};

/// Errors of all E2EE operations. [`Error::code`] gives a stable code for
/// clients.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid device certificate: {0}")]
    InvalidCertificate(&'static str),
    #[error("unknown signing key of server {0}")]
    UnknownServerKey(String),
    #[error("{0} is not a participant of this channel")]
    NotParticipant(String),
    #[error("invalid MLS message: {0}")]
    InvalidMessage(String),
    #[error("message belongs to another group")]
    WrongGroup,
    #[error("not a member of this group")]
    NoGroup,
    #[error("device has no certificate yet")]
    NoCertificate,
    #[error("a commit is pending")]
    PendingCommit,
    #[error("nothing to do")]
    Nothing,
    #[error("MLS error: {0}")]
    Mls(String),
    #[error("invalid device state")]
    InvalidState,
    #[error("invalid recovery key")]
    InvalidRecoveryKey,
    #[error("backup entry could not be decrypted")]
    Backup,
}

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidCertificate(_) => "invalid_certificate",
            Self::UnknownServerKey(_) => "unknown_server_key",
            Self::NotParticipant(_) => "not_participant",
            Self::InvalidMessage(_) => "invalid_message",
            Self::WrongGroup => "wrong_group",
            Self::NoGroup => "no_group",
            Self::NoCertificate => "no_certificate",
            Self::PendingCommit => "pending_commit",
            Self::Nothing => "nothing",
            Self::Mls(_) => "mls",
            Self::InvalidState => "invalid_state",
            Self::InvalidRecoveryKey => "invalid_recovery_key",
            Self::Backup => "backup",
        }
    }
}

/// Inspects an MLS message without any group state (used by servers).
pub mod inspect {
    use openmls::prelude::tls_codec::Deserialize as _;
    use openmls::prelude::*;

    use rookla_proto::e2ee::DeviceRef;

    use crate::device::{credential_device, unb64};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        Application,
        Commit,
        Proposal,
    }

    /// Public framing of a protocol message.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Framing {
        pub group_id: Vec<u8>,
        pub epoch: u64,
        pub kind: Kind,
        /// Encrypted (`PrivateMessage`) rather than signed plaintext.
        pub private: bool,
    }

    /// Reads group id, epoch and content type of a protocol message.
    pub fn message(data: &str) -> Option<Framing> {
        let message = MlsMessageIn::tls_deserialize_exact(unb64(data).ok()?).ok()?;
        let private = matches!(message.wire_format(), WireFormat::PrivateMessage);
        let message = message.try_into_protocol_message().ok()?;
        let kind = match message.content_type() {
            ContentType::Application => Kind::Application,
            ContentType::Commit => Kind::Commit,
            ContentType::Proposal => Kind::Proposal,
        };
        Some(Framing {
            group_id: message.group_id().as_slice().to_vec(),
            epoch: message.epoch().as_u64(),
            kind,
            private,
        })
    }

    /// Reads group id and epoch of a group info; `None` for other data and
    /// for groups of another ciphersuite.
    pub fn group_info(data: &str) -> Option<(Vec<u8>, u64)> {
        let message = MlsMessageIn::tls_deserialize_exact(unb64(data).ok()?).ok()?;
        match message.extract() {
            MlsMessageBodyIn::GroupInfo(info) if info.ciphersuite() == crate::CIPHERSUITE => {
                Some((info.group_id().as_slice().to_vec(), info.epoch().as_u64()))
            }
            _ => None,
        }
    }

    /// The members in a group info's ratchet tree (Rookla always includes the
    /// tree) as they name themselves, `None` for a leaf without a readable
    /// certificate. `None` as a whole if it is not a group info with a tree.
    pub fn group_info_members(data: &str) -> Option<Vec<Option<DeviceRef>>> {
        let message = MlsMessageIn::tls_deserialize_exact(unb64(data).ok()?).ok()?;
        match message.extract() {
            MlsMessageBodyIn::GroupInfo(info) => Some(
                info.extensions()
                    .ratchet_tree()?
                    .ratchet_tree()
                    .leaves()
                    .map(|leaf| credential_device(leaf.credential()))
                    .collect(),
            ),
            _ => None,
        }
    }

    /// Whether the data is a welcome message.
    pub fn is_welcome(data: &str) -> bool {
        unb64(data)
            .ok()
            .and_then(|bytes| MlsMessageIn::tls_deserialize_exact(bytes).ok())
            .is_some_and(|m| matches!(m.extract(), MlsMessageBodyIn::Welcome(_)))
    }

    /// A validly signed key package, reduced to what a server checks.
    pub struct KeyPackageInfo {
        pub identity: Vec<u8>,
        pub signature_key: Vec<u8>,
        pub last_resort: bool,
    }

    /// Parses and verifies the signature of a key package.
    pub fn key_package(data: &str) -> Option<KeyPackageInfo> {
        let crypto = openmls_rust_crypto::RustCrypto::default();
        let package = KeyPackageIn::tls_deserialize_exact(unb64(data).ok()?)
            .ok()?
            .validate(&crypto, ProtocolVersion::Mls10)
            .ok()?;
        if package.ciphersuite() != crate::CIPHERSUITE {
            return None;
        }
        let leaf = package.leaf_node();
        let basic = BasicCredential::try_from(leaf.credential().clone()).ok()?;
        Some(KeyPackageInfo {
            identity: basic.identity().to_vec(),
            signature_key: leaf.signature_key().as_slice().to_vec(),
            last_resort: package.last_resort(),
        })
    }
}
