//! Checks a hosting server makes on commits before anyone receives them.
//!
//! Commits are signed but not encrypted, and the group info each one leaves
//! behind carries the whole public state of the group. So the server can
//! apply a commit to the previous group info and compare the result with the
//! new one, without storing anything else and without any secret.
//!
//! What it can't see is whether the secret parts of a commit (path secrets,
//! confirmation and membership tag, external key) are right. A commit that is
//! only wrong there still throws members out of the group, but the public
//! state stays sound, so they can join again by external commit.

use std::sync::OnceLock;

use openmls::prelude::tls_codec::Deserialize as _;
use openmls::prelude::*;
use openmls_basic_credential::SignatureKeyPair;

use openmls_rust_crypto::{MemoryStorage, RustCrypto};
use rookla_proto::e2ee::DeviceRef;

use crate::device::{capabilities, credential_device, mls, unb64, Provider};
use crate::{Error, CIPHERSUITE};

/// OpenMLS only builds a public group without checking lifetimes as part of an
/// external join, and stores it right before merging the join. This keeps a
/// copy of the first state that is stored.
#[derive(Default)]
struct Snapshot {
    inner: Provider,
    first: OnceLock<MemoryStorage>,
}

impl OpenMlsProvider for Snapshot {
    type CryptoProvider = RustCrypto;
    type RandProvider = RustCrypto;
    type StorageProvider = MemoryStorage;

    fn storage(&self) -> &MemoryStorage {
        let storage = self.inner.storage();
        if self.first.get().is_none() {
            let values = storage.values.read().expect("storage lock poisoned");
            if !values.is_empty() {
                let copy = MemoryStorage::default();
                *copy.values.write().expect("storage lock poisoned") = values.clone();
                let _ = self.first.set(copy);
            }
        }
        storage
    }

    fn crypto(&self) -> &RustCrypto {
        self.inner.crypto()
    }

    fn rand(&self) -> &RustCrypto {
        self.inner.rand()
    }
}

/// The public state described by a group info, checked by preparing an
/// external join with it: what passes here can be joined by others.
fn public_group(group_info: &str) -> Result<PublicGroup, Error> {
    let message = MlsMessageIn::tls_deserialize_exact(unb64(group_info)?)
        .map_err(|e| Error::InvalidMessage(e.to_string()))?;
    let MlsMessageBodyIn::GroupInfo(info) = message.extract() else {
        return Err(Error::InvalidMessage("not a group info".into()));
    };
    if info.ciphersuite() != CIPHERSUITE {
        return Err(Error::InvalidMessage("unsupported ciphersuite".into()));
    }
    let (group_id, epoch) = (info.group_id().clone(), info.epoch());
    // A throwaway member that is never told to anyone.
    let provider = Snapshot::default();
    let signer = SignatureKeyPair::new(CIPHERSUITE.signature_algorithm()).map_err(mls)?;
    let credential = CredentialWithKey {
        credential: BasicCredential::new(Vec::new()).into(),
        signature_key: signer.public().into(),
    };
    MlsGroup::external_commit_builder()
        // Leaves that were never updated keep the lifetime of their key
        // package; an old one doesn't make the group invalid.
        .skip_lifetime_validation()
        .build_group(&provider, info, credential)
        .map_err(mls)?
        .leaf_node_parameters(
            LeafNodeParameters::builder()
                .with_capabilities(capabilities())
                .build(),
        )
        .load_psks(provider.storage())
        .map_err(mls)?
        .build(provider.rand(), provider.crypto(), &signer, |_| true)
        .map_err(mls)?
        .finalize(&provider)
        .map_err(mls)?;
    let before = provider.first.get().ok_or(Error::NoGroup)?;
    PublicGroup::load(before, &group_id)
        .map_err(mls)?
        .filter(|group| group.group_context().epoch() == epoch)
        .ok_or(Error::NoGroup)
}

/// Checks that a group info is validly signed by a member and can be used
/// to join. Costs about as much as an external join.
pub fn group_info(group_info: &str) -> Result<(), Error> {
    public_group(group_info).map(|_| ())
}

/// Checks a commit against the group info it builds on, and that the group
/// info submitted with it describes exactly the group after the commit.
/// Returns the device that committed.
pub fn commit(before: &str, commit: &str, after: &str) -> Result<DeviceRef, Error> {
    let provider = Provider::default();
    let mut group = public_group(before)?;
    let message = MlsMessageIn::tls_deserialize_exact(unb64(commit)?)
        .map_err(|e| Error::InvalidMessage(e.to_string()))?
        .try_into_protocol_message()
        .map_err(|e| Error::InvalidMessage(e.to_string()))?;
    let processed = group
        .process_message(provider.crypto(), message)
        .map_err(mls)?;
    let member = match processed.sender() {
        Sender::Member(index) => group
            .leaf(*index)
            .and_then(|leaf| credential_device(leaf.credential())),
        _ => None,
    };
    let ProcessedMessageContent::StagedCommitMessage(staged) = processed.into_content() else {
        return Err(Error::InvalidMessage("not a commit".into()));
    };
    let joined = staged
        .update_path_leaf_node()
        .and_then(|leaf| credential_device(leaf.credential()));
    let sender = member
        .or(joined)
        .ok_or(Error::InvalidCertificate("credential"))?;
    group
        .merge_commit(provider.storage(), *staged)
        .map_err(mls)?;
    let after = public_group(after)?;
    if after.group_context() != group.group_context()
        || after.confirmation_tag() != group.confirmation_tag()
    {
        return Err(Error::InvalidMessage(
            "the group info doesn't match the commit".into(),
        ));
    }
    Ok(sender)
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use ed25519_dalek::{Signer as _, SigningKey};
    use openmls_traits::signatures::Signer as _;
    use rookla_proto::e2ee::{
        dm_group_id, ClaimedKeyPackage, DeviceCertificate, DeviceCertificatePayload,
    };
    use rookla_proto::{PublicSigningKey, Snowflake, UserId};

    use super::*;
    use crate::device::b64;
    use crate::{cert, CommitOutput, Device, Processed, Trust};

    fn server_key() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    fn user(name: &str) -> UserId {
        format!("@{name}:a.example").parse().unwrap()
    }

    fn trust() -> Trust {
        Trust {
            participants: ["alice", "bob", "carol", "mallory"].map(user).to_vec(),
            server_keys: [(
                "a.example".to_owned(),
                vec![PublicSigningKey {
                    key_id: "k".into(),
                    algorithm: "ed25519".into(),
                    public_key: URL_SAFE_NO_PAD.encode(server_key().verifying_key().as_bytes()),
                    retired_at: None,
                }],
            )]
            .into(),
        }
    }

    fn device(name: &str, id: u64) -> Device {
        let mut device = Device::generate().unwrap();
        let payload = serde_json::to_string(&DeviceCertificatePayload {
            v: 1,
            user: user(name),
            device_id: Snowflake(id),
            signature_key: device.signature_key(),
            issued_at: 0,
        })
        .unwrap();
        let signature = server_key().sign(&cert::signing_input(&payload));
        let certificate = DeviceCertificate {
            payload,
            key_id: "k".into(),
            signature: URL_SAFE_NO_PAD.encode(signature.to_bytes()),
        };
        device
            .set_certificate(certificate, &trust().server_keys)
            .unwrap();
        device
    }

    fn claimed(device: &mut Device, key_package: String) -> ClaimedKeyPackage {
        let me = device.me().unwrap().clone();
        ClaimedKeyPackage {
            user: me.user,
            device_id: me.device_id,
            certificate: DeviceCertificate {
                payload: String::new(),
                key_id: String::new(),
                signature: String::new(),
            },
            key_package,
        }
    }

    fn claim(device: &mut Device) -> ClaimedKeyPackage {
        let package = device.key_packages(1, false, 0).unwrap().remove(0);
        claimed(device, package)
    }

    fn group() -> Vec<u8> {
        dm_group_id("a.example", Snowflake(1))
    }

    /// Mallory's group with Bob in it, and the group info the server has.
    fn setup() -> (Device, Device, String) {
        let mut mallory = device("mallory", 1);
        let mut bob = device("bob", 2);
        let kp = claim(&mut bob);
        let create = mallory.create_group(&group(), &[kp], &trust()).unwrap();
        mallory.merge_pending(&group()).unwrap();
        bob.join_welcome(&group(), create.welcome.as_ref().unwrap(), &trust())
            .unwrap();
        group_info(&create.group_info).unwrap();
        (mallory, bob, create.group_info)
    }

    /// Changes a byte counted from the end.
    fn flip(data: &str, from_end: usize) -> String {
        let mut bytes = unb64(data).unwrap();
        let at = bytes.len() - from_end;
        bytes[at] ^= 1;
        b64(&bytes)
    }

    /// Length prefix as MLS writes it.
    fn vl(bytes: &[u8]) -> Vec<u8> {
        let n = bytes.len();
        let mut out = match n {
            0..=63 => vec![n as u8],
            64..=16383 => (n as u16 | 0x4000).to_be_bytes().to_vec(),
            _ => (n as u32 | 0x8000_0000).to_be_bytes().to_vec(),
        };
        out.extend_from_slice(bytes);
        out
    }

    const HEADER: usize = 4;
    const SIGNATURE: usize = 2 + 64;

    /// Edits a group info and signs it again with the member's key.
    fn resign(device: &Device, info: &str, edit: impl FnOnce(&mut Vec<u8>)) -> String {
        let mut bytes = unb64(info).unwrap();
        bytes.truncate(bytes.len() - SIGNATURE);
        edit(&mut bytes);
        let mut content = vl(b"MLS 1.0 GroupInfoTBS");
        content.extend(vl(&bytes[HEADER..]));
        let signature = device.signer.sign(&content).unwrap();
        bytes.extend(vl(&signature));
        b64(&bytes)
    }

    fn external_pub(info: &str) -> Vec<u8> {
        let message = MlsMessageIn::tls_deserialize_exact(unb64(info).unwrap()).unwrap();
        let MlsMessageBodyIn::GroupInfo(info) = message.extract() else {
            panic!("not a group info");
        };
        let key = info.extensions().external_pub().unwrap();
        key.external_pub().as_slice().to_vec()
    }

    #[test]
    fn honest_commits_pass() {
        let (mut mallory, mut bob, start) = setup();
        let t = trust();
        let mut carol = device("carol", 3);
        let kp = claim(&mut carol);
        let add = mallory.add_members(&group(), &[kp], &t).unwrap();
        let sender = commit(&start, &add.commit, &add.group_info).unwrap();
        assert_eq!(Some(&sender), mallory.me());
        mallory.merge_pending(&group()).unwrap();
        bob.process(&group(), &add.commit, &t).unwrap();

        // An external join.
        let mut alice = device("alice", 4);
        let join = alice.join_external(&group(), &add.group_info, &t).unwrap();
        let sender = commit(&add.group_info, &join.commit, &join.group_info).unwrap();
        assert_eq!(Some(&sender), alice.me());
        alice.merge_pending(&group()).unwrap();
        bob.process(&group(), &join.commit, &t).unwrap();

        let carol_ref = carol.me().unwrap().clone();
        let remove = bob.remove_members(&group(), &[carol_ref]).unwrap();
        commit(&join.group_info, &remove.commit, &remove.group_info).unwrap();
        assert!(!crate::inspect::message(&remove.commit).unwrap().private);
        // The same commit doesn't fit anywhere else.
        assert!(commit(&start, &remove.commit, &remove.group_info).is_err());
    }

    /// Groups from before commits were readable switch over by themselves.
    #[test]
    fn groups_with_encrypted_commits_switch() {
        let (mut mallory, _, start) = setup();
        let old = MlsGroupJoinConfig::builder()
            .wire_format_policy(MIXED_CIPHERTEXT_WIRE_FORMAT_POLICY)
            .use_ratchet_tree_extension(true)
            .build();
        MlsGroup::load(mallory.provider.storage(), &GroupId::from_slice(&group()))
            .unwrap()
            .unwrap()
            .set_configuration(mallory.provider.storage(), &old)
            .unwrap();
        let kp = claim(&mut device("carol", 3));
        let add = mallory.add_members(&group(), &[kp], &trust()).unwrap();
        commit(&start, &add.commit, &add.group_info).unwrap();
    }

    #[test]
    fn forged_commits_and_group_infos_are_refused() {
        let (mut mallory, _, start) = setup();
        let t = trust();
        let mut carol = device("carol", 3);
        let kp = claim(&mut carol);
        let add = mallory.add_members(&group(), &[kp], &t).unwrap();

        // Layout from the end: membership tag, confirmation tag (33 bytes
        // each), signature.
        let broken_signature = flip(&add.commit, 66 + 10);
        assert!(commit(&start, &broken_signature, &add.group_info).is_err());
        let broken_tag = flip(&add.commit, 33 + 10);
        assert!(commit(&start, &broken_tag, &add.group_info).is_err());
        let unsigned = flip(&add.group_info, 10);
        assert!(commit(&start, &add.commit, &unsigned).is_err());
        assert!(group_info(&unsigned).is_err());
        // The group info from before the commit.
        assert!(commit(&start, &add.commit, &start).is_err());

        // A group of one's own with the same id, at the same epoch.
        let mut other = device("mallory", 1);
        other.create_group(&group(), &[], &t).unwrap();
        other.merge_pending(&group()).unwrap();
        let mut dave = device("carol", 5);
        let kp = claim(&mut dave);
        let own = other.add_members(&group(), &[kp], &t).unwrap();
        group_info(&own.group_info).unwrap();
        assert!(commit(&start, &add.commit, &own.group_info).is_err());
        assert!(commit(&start, &own.commit, &own.group_info).is_err());
    }

    /// Everyone left behind by an accepted commit joins again, and the group
    /// works for them.
    fn heals(bad: &CommitOutput, before: &str, mut others: Vec<Device>) {
        let t = trust();
        commit(before, &bad.commit, &bad.group_info).expect("the server can't tell");
        let mut log: Vec<String> = Vec::new();
        let mut info = bad.group_info.clone();
        for d in &mut others {
            assert!(d.process(&group(), &bad.commit, &t).is_err());
        }
        for i in 0..others.len() {
            others[i].delete_group(&group()).unwrap();
            let join = others[i].join_external(&group(), &info, &t).unwrap();
            commit(&info, &join.commit, &join.group_info).unwrap();
            others[i].merge_pending(&group()).unwrap();
            for joined in &mut others[..i] {
                joined.process(&group(), &join.commit, &t).unwrap();
            }
            info = join.group_info;
            log.push(join.commit);
        }
        assert_eq!(log.len(), others.len());
        let (first, rest) = others.split_first_mut().unwrap();
        let out = first.encrypt(&group(), b"back again").unwrap();
        for d in rest {
            let Processed::Application { plaintext, .. } =
                d.process(&group(), &out.data, &t).unwrap()
            else {
                panic!("expected a message");
            };
            assert_eq!(plaintext, b"back again");
        }
    }

    fn with_carol() -> (Device, Vec<Device>, String) {
        let (mut mallory, mut bob, _) = setup();
        let mut carol = device("carol", 3);
        let kp = claim(&mut carol);
        let add = mallory.add_members(&group(), &[kp], &trust()).unwrap();
        mallory.merge_pending(&group()).unwrap();
        bob.process(&group(), &add.commit, &trust()).unwrap();
        carol
            .join_welcome(&group(), add.welcome.as_ref().unwrap(), &trust())
            .unwrap();
        (mallory, vec![bob, carol], add.group_info)
    }

    #[test]
    fn a_wrong_membership_tag_heals() {
        let (mut mallory, others, before) = with_carol();
        let kp = claim(&mut device("alice", 4));
        let mut bad = mallory.add_members(&group(), &[kp], &trust()).unwrap();
        bad.commit = flip(&bad.commit, 10);
        heals(&bad, &before, others);
    }

    /// All secret parts are garbage: the confirmation tag (the same in both
    /// messages) and the key for external joins.
    #[test]
    fn a_wrong_external_key_heals() {
        let (mut mallory, others, before) = with_carol();
        let (_, _, foreign) = setup();
        let kp = claim(&mut device("alice", 4));
        let mut bad = mallory.add_members(&group(), &[kp], &trust()).unwrap();
        bad.commit = flip(&bad.commit, 33 + 10);
        let (old, new) = (external_pub(&bad.group_info), external_pub(&foreign));
        assert_eq!(old.len(), new.len());
        bad.group_info = resign(&mallory, &bad.group_info, |bytes| {
            let at = bytes.windows(old.len()).position(|w| w == old).unwrap();
            bytes[at..at + new.len()].copy_from_slice(&new);
            // The tag is followed by the signer's index.
            let tag = bytes.len() - 4 - 10;
            bytes[tag] ^= 1;
        });
        heals(&bad, &before, others);
    }

    /// Key packages expire, members don't: a leaf that was never updated
    /// must not keep others from joining.
    #[test]
    fn expired_leaves_dont_block_joins() {
        let t = trust();
        let mut mallory = device("mallory", 1);
        let mut bob = device("bob", 2);
        let bundle = KeyPackage::builder()
            .leaf_node_capabilities(capabilities())
            .key_package_lifetime(Lifetime::new(2))
            .build(
                CIPHERSUITE,
                &bob.provider,
                &bob.signer,
                bob.credential().unwrap(),
            )
            .unwrap();
        let bytes =
            openmls::prelude::tls_codec::Serialize::tls_serialize_detached(bundle.key_package())
                .unwrap();
        let kp = claimed(&mut bob, b64(&bytes));
        let create = mallory.create_group(&group(), &[kp], &t).unwrap();
        mallory.merge_pending(&group()).unwrap();
        bob.join_welcome(&group(), create.welcome.as_ref().unwrap(), &t)
            .unwrap();
        std::thread::sleep(std::time::Duration::from_secs(3));

        let mut carol = device("carol", 3);
        let kp = claim(&mut carol);
        let add = mallory.add_members(&group(), &[kp], &t).unwrap();
        commit(&create.group_info, &add.commit, &add.group_info).unwrap();
        mallory.merge_pending(&group()).unwrap();
        carol
            .join_welcome(&group(), add.welcome.as_ref().unwrap(), &t)
            .unwrap();
        let mut alice = device("alice", 4);
        let join = alice.join_external(&group(), &add.group_info, &t).unwrap();
        commit(&add.group_info, &join.commit, &join.group_info).unwrap();
    }
}
