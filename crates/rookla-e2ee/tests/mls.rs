//! Full MLS flows between simulated devices, with a fake delivery service.

use std::collections::HashMap;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use rookla_e2ee::{cert, inspect, CommitOutput, Device, Processed, Trust};
use rookla_proto::e2ee::{
    dm_group_id, ClaimedKeyPackage, DeviceCertificate, DeviceCertificatePayload, DeviceRef,
};
use rookla_proto::{PublicSigningKey, Snowflake, UserId};

struct Server {
    name: String,
    key: SigningKey,
}

impl Server {
    fn new(name: &str, seed: u8) -> Self {
        Self {
            name: name.to_owned(),
            key: SigningKey::from_bytes(&[seed; 32]),
        }
    }

    fn public(&self) -> PublicSigningKey {
        PublicSigningKey {
            key_id: format!("k{}", self.name),
            algorithm: "ed25519".into(),
            public_key: URL_SAFE_NO_PAD.encode(self.key.verifying_key().as_bytes()),
            retired_at: None,
        }
    }

    fn certify(&self, user: &UserId, device_id: u64, signature_key: &str) -> DeviceCertificate {
        let payload = serde_json::to_string(&DeviceCertificatePayload {
            v: 1,
            user: user.clone(),
            device_id: Snowflake(device_id),
            signature_key: signature_key.to_owned(),
            issued_at: 0,
        })
        .unwrap();
        let signature = self.key.sign(&cert::signing_input(&payload));
        DeviceCertificate {
            payload,
            key_id: self.public().key_id,
            signature: URL_SAFE_NO_PAD.encode(signature.to_bytes()),
        }
    }
}

struct Client {
    device: Device,
    me: DeviceRef,
}

fn keys(servers: &[&Server]) -> cert::ServerKeys {
    servers
        .iter()
        .map(|s| (s.name.clone(), vec![s.public()]))
        .collect::<HashMap<_, _>>()
}

fn client(server: &Server, user: &UserId, device_id: u64) -> Client {
    let mut device = Device::generate().unwrap();
    let cert = server.certify(user, device_id, &device.signature_key());
    let me = device.set_certificate(cert, &keys(&[server])).unwrap();
    Client { device, me }
}

fn claim(client: &mut Client) -> ClaimedKeyPackage {
    let package = client.device.key_packages(1, false, 0).unwrap().remove(0);
    ClaimedKeyPackage {
        user: client.me.user.clone(),
        device_id: client.me.device_id,
        // The certificate is carried in the key package's credential; the
        // claimed copy is informational for the client.
        certificate: DeviceCertificate {
            payload: String::new(),
            key_id: String::new(),
            signature: String::new(),
        },
        key_package: package,
    }
}

fn app(processed: Processed) -> (DeviceRef, Vec<u8>) {
    match processed {
        Processed::Application {
            sender, plaintext, ..
        } => (sender, plaintext),
        other => panic!("expected application message, got {other:?}"),
    }
}

fn deliver(clients: &mut [&mut Client], group: &[u8], commit: &CommitOutput, trust: &Trust) {
    for c in clients.iter_mut() {
        match c.device.process(group, &commit.commit, trust).unwrap() {
            Processed::Commit { .. } => {}
            other => panic!("expected commit, got {other:?}"),
        }
    }
}

#[test]
fn dm_with_multiple_devices_and_federation() {
    let a = Server::new("a.example", 1);
    let b = Server::new("b.example", 2);
    let alice: UserId = "@alice:a.example".parse().unwrap();
    let bob: UserId = "@bob:b.example".parse().unwrap();
    let trust = Trust {
        participants: vec![alice.clone(), bob.clone()],
        server_keys: keys(&[&a, &b]),
    };
    let group = dm_group_id("a.example", Snowflake(42));

    let mut alice1 = client(&a, &alice, 1);
    let mut bob1 = client(&b, &bob, 10);

    // Alice creates the group with Bob's device.
    let bob_kp = claim(&mut bob1);
    let create = alice1
        .device
        .create_group(&group, &[bob_kp], &trust)
        .unwrap();
    assert_eq!(create.epoch, 0);
    assert_eq!(create.welcome_recipients, vec![bob1.me.clone()]);
    let framing = inspect::message(&create.commit).unwrap();
    assert_eq!(framing.kind, inspect::Kind::Commit);
    assert_eq!(framing.group_id, group);
    assert_eq!(
        inspect::group_info(&create.group_info),
        Some((group.clone(), 1))
    );
    assert!(inspect::is_welcome(create.welcome.as_ref().unwrap()));
    // Can't send while the creation commit is pending.
    assert!(alice1.device.encrypt(&group, b"x").is_err());
    alice1.device.merge_pending(&group).unwrap();
    let epoch = bob1
        .device
        .join_welcome(&group, create.welcome.as_ref().unwrap(), &trust)
        .unwrap();
    assert_eq!(epoch, 1);

    // Messages both ways; the server can only see the framing.
    let out = alice1.device.encrypt(&group, b"hi bob").unwrap();
    let framing = inspect::message(&out.data).unwrap();
    assert_eq!(framing.kind, inspect::Kind::Application);
    assert!(framing.private);
    let (sender, text) = app(bob1.device.process(&group, &out.data, &trust).unwrap());
    assert_eq!(
        (sender, text.as_slice()),
        (alice1.me.clone(), &b"hi bob"[..])
    );
    assert_eq!(
        alice1.device.process(&group, &out.data, &trust).unwrap(),
        Processed::Own
    );
    let out = bob1.device.encrypt(&group, b"hi alice").unwrap();
    let (sender, _) = app(alice1.device.process(&group, &out.data, &trust).unwrap());
    assert_eq!(sender, bob1.me);

    // Both derive the same call key in the same epoch.
    let call = alice1.device.call_secret(&group).unwrap();
    assert_eq!(call.0, 1);
    assert_eq!(call.1.len(), 32);
    assert_eq!(bob1.device.call_secret(&group).unwrap(), call);

    // Alice's second device joins on its own with an external commit.
    let mut alice2 = client(&a, &alice, 2);
    let join = alice2
        .device
        .join_external(&group, &create.group_info, &trust)
        .unwrap();
    assert_eq!(join.epoch, 1);
    alice2.device.merge_pending(&group).unwrap();
    for c in [&mut alice1, &mut bob1] {
        match c.device.process(&group, &join.commit, &trust).unwrap() {
            Processed::Commit { added, epoch, .. } => {
                assert_eq!(added, vec![alice2.me.clone()]);
                assert_eq!(epoch, 2);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    // A new epoch gives a new call key, the same for every member.
    let call2 = alice2.device.call_secret(&group).unwrap();
    assert_eq!(call2.0, 2);
    assert_ne!(call2.1, call.1);
    assert_eq!(alice1.device.call_secret(&group).unwrap(), call2);
    assert_eq!(bob1.device.call_secret(&group).unwrap(), call2);

    let out = alice2.device.encrypt(&group, b"from my laptop").unwrap();
    for c in [&mut alice1, &mut bob1] {
        let (sender, _) = app(c.device.process(&group, &out.data, &trust).unwrap());
        assert_eq!(sender, alice2.me);
    }

    // State survives a round trip through storage.
    let restored = Device::import_state(&bob1.device.export_state()).unwrap();
    bob1.device = restored;
    assert_eq!(bob1.device.me(), Some(&bob1.me));
    assert_eq!(bob1.device.members(&group).unwrap().len(), 3);

    // Alice logs out her first device; Bob removes it.
    let remove = bob1
        .device
        .remove_members(&group, &[alice1.me.clone()])
        .unwrap();
    bob1.device.merge_pending(&group).unwrap();
    match alice2
        .device
        .process(&group, &remove.commit, &trust)
        .unwrap()
    {
        Processed::Commit { removed, .. } => assert_eq!(removed, vec![alice1.me.clone()]),
        other => panic!("unexpected {other:?}"),
    }
    match alice1
        .device
        .process(&group, &remove.commit, &trust)
        .unwrap()
    {
        Processed::Commit { self_removed, .. } => assert!(self_removed),
        other => panic!("unexpected {other:?}"),
    }
    assert!(!alice1.device.has_group(&group));
    let out = bob1.device.encrypt(&group, b"after removal").unwrap();
    app(alice2.device.process(&group, &out.data, &trust).unwrap());
    // An old commit is recognized as stale.
    assert_eq!(
        alice2.device.process(&group, &join.commit, &trust).unwrap(),
        Processed::Stale
    );
}

#[test]
fn lost_epoch_race_discards_pending_commit() {
    let a = Server::new("a.example", 1);
    let alice: UserId = "@alice:a.example".parse().unwrap();
    let bob: UserId = "@bob:a.example".parse().unwrap();
    let trust = Trust {
        participants: vec![alice.clone(), bob.clone()],
        server_keys: keys(&[&a]),
    };
    let group = dm_group_id("a.example", Snowflake(1));
    let mut alice1 = client(&a, &alice, 1);
    let mut bob1 = client(&a, &bob, 2);
    let mut bob2 = client(&a, &bob, 3);

    // Both of Bob's devices try to create the group; the server takes
    // bob1's, so bob2 discards its own and joins via the welcome.
    let kp_alice = claim(&mut alice1);
    let kp_bob2 = claim(&mut bob2);
    let winner = bob1
        .device
        .create_group(&group, &[kp_alice, kp_bob2], &trust)
        .unwrap();
    let kp_alice = claim(&mut alice1);
    let _loser = bob2
        .device
        .create_group(&group, &[kp_alice], &trust)
        .unwrap();
    bob1.device.merge_pending(&group).unwrap();
    bob2.device.discard_pending(&group).unwrap();
    assert!(!bob2.device.has_group(&group));
    let welcome = winner.welcome.as_ref().unwrap();
    bob2.device.join_welcome(&group, welcome, &trust).unwrap();
    alice1.device.join_welcome(&group, welcome, &trust).unwrap();

    // Two concurrent commits in epoch 1: alice's wins.
    let mut alice2 = client(&a, &alice, 4);
    let kp = claim(&mut alice2);
    let win = alice1
        .device
        .add_members(&group, std::slice::from_ref(&kp), &trust)
        .unwrap();
    let lose = bob1.device.add_members(&group, &[kp], &trust).unwrap();
    assert_eq!((win.epoch, lose.epoch), (1, 1));
    alice1.device.merge_pending(&group).unwrap();
    bob1.device.discard_pending(&group).unwrap();
    deliver(&mut [&mut bob1, &mut bob2], &group, &win, &trust);
    alice2
        .device
        .join_welcome(&group, win.welcome.as_ref().unwrap(), &trust)
        .unwrap();
    let out = alice2.device.encrypt(&group, b"hello").unwrap();
    for c in [&mut alice1, &mut bob1, &mut bob2] {
        app(c.device.process(&group, &out.data, &trust).unwrap());
    }
}

#[test]
fn outsiders_and_forged_certificates_are_rejected() {
    let a = Server::new("a.example", 1);
    let evil = Server::new("evil.example", 9);
    let alice: UserId = "@alice:a.example".parse().unwrap();
    let bob: UserId = "@bob:a.example".parse().unwrap();
    let mallory: UserId = "@mallory:a.example".parse().unwrap();
    let trust = Trust {
        participants: vec![alice.clone(), bob.clone()],
        server_keys: keys(&[&a]),
    };
    let group = dm_group_id("a.example", Snowflake(1));
    let mut alice1 = client(&a, &alice, 1);

    // A third user's device can't be added to a DM.
    let mut mallory1 = client(&a, &mallory, 5);
    let kp = claim(&mut mallory1);
    let err = alice1
        .device
        .create_group(&group, &[kp], &trust)
        .unwrap_err();
    assert_eq!(err.code(), "not_participant");

    // A device for Bob certified by another server than his home server
    // is rejected: only a.example's keys count for @bob:a.example.
    let mut fake = Device::generate().unwrap();
    let forged = evil.certify(&bob, 7, &fake.signature_key());
    assert_eq!(
        fake.set_certificate(forged.clone(), &keys(&[&a, &evil]))
            .map(|_| ())
            .unwrap_err()
            .code(),
        "unknown_server_key"
    );
    // ...even when the attacker claims the right key id.
    let mut tampered = forged;
    tampered.key_id = a.public().key_id;
    assert!(cert::verify(&tampered, &keys(&[&a])).is_err());

    // Key packages that belong to another device than claimed.
    let mut bob1 = client(&a, &bob, 2);
    let mut kp = claim(&mut bob1);
    kp.device_id = Snowflake(99);
    assert!(alice1.device.create_group(&group, &[kp], &trust).is_err());

    // A welcome for the wrong channel is rejected.
    let kp = claim(&mut bob1);
    let create = alice1.device.create_group(&group, &[kp], &trust).unwrap();
    let other_group = dm_group_id("a.example", Snowflake(2));
    let err = bob1
        .device
        .join_welcome(&other_group, create.welcome.as_ref().unwrap(), &trust)
        .unwrap_err();
    assert_eq!(err.code(), "wrong_group");
}

#[test]
fn server_side_key_package_inspection() {
    let a = Server::new("a.example", 1);
    let alice: UserId = "@alice:a.example".parse().unwrap();
    let mut alice1 = client(&a, &alice, 1);
    let normal = alice1.device.key_packages(1, false, 0).unwrap().remove(0);
    let last = alice1.device.key_packages(1, true, 0).unwrap().remove(0);
    let info = inspect::key_package(&normal).unwrap();
    assert!(!info.last_resort);
    assert!(inspect::key_package(&last).unwrap().last_resort);
    let cert = cert::from_identity(&info.identity).unwrap();
    let verified = cert::verify(&cert, &keys(&[&a])).unwrap();
    assert_eq!(verified.device, alice1.me);
    assert_eq!(
        URL_SAFE_NO_PAD.encode(&info.signature_key),
        alice1.device.signature_key()
    );
    assert!(inspect::key_package("AAAA").is_none());
}

#[test]
fn old_key_packages_are_pruned() {
    let a = Server::new("a.example", 1);
    let alice: UserId = "@alice:a.example".parse().unwrap();
    let bob: UserId = "@bob:a.example".parse().unwrap();
    let trust = Trust {
        participants: vec![alice.clone(), bob.clone()],
        server_keys: keys(&[&a]),
    };
    let group = dm_group_id("a.example", Snowflake(9));
    let mut alice1 = client(&a, &alice, 1);
    let mut bob1 = client(&a, &bob, 2);

    const DAY: u64 = 86_400;
    let old = bob1.device.key_packages(1, false, 0).unwrap().remove(0);
    let _old_last = bob1.device.key_packages(1, true, 0).unwrap();
    let fresh_last = bob1
        .device
        .key_packages(1, true, 50 * DAY)
        .unwrap()
        .remove(0);
    let fresh = bob1
        .device
        .key_packages(1, false, 50 * DAY)
        .unwrap()
        .remove(0);
    assert_eq!(bob1.device.issued_key_packages(), 4);

    // The list of issued packages survives a restart.
    let state = bob1.device.export_state();
    bob1.device = Device::import_state(&state).unwrap();
    assert_eq!(bob1.device.issued_key_packages(), 4);

    // After 60 days the first two are dropped; the newest last-resort
    // package is always kept.
    assert_eq!(
        bob1.device.prune_key_packages(70 * DAY, 60 * DAY).unwrap(),
        2
    );
    assert_eq!(
        bob1.device.prune_key_packages(200 * DAY, 60 * DAY).unwrap(),
        1
    );
    assert_eq!(bob1.device.issued_key_packages(), 1);

    let package = |data: String| ClaimedKeyPackage {
        user: bob1.me.user.clone(),
        device_id: bob1.me.device_id,
        certificate: DeviceCertificate {
            payload: String::new(),
            key_id: String::new(),
            signature: String::new(),
        },
        key_package: data,
    };
    // A welcome for a dropped package can't be used...
    let create = alice1
        .device
        .create_group(&group, &[package(old)], &trust)
        .unwrap();
    alice1.device.merge_pending(&group).unwrap();
    assert!(bob1
        .device
        .join_welcome(&group, create.welcome.as_ref().unwrap(), &trust)
        .is_err());
    // ...but one for the kept last-resort package can (the newer one-time
    // package `fresh` was dropped by the second prune). Alice first removes
    // Bob's leaf that he could never use.
    drop(fresh);
    let remove = alice1
        .device
        .remove_members(&group, std::slice::from_ref(&bob1.me))
        .unwrap();
    assert!(remove.welcome.is_none());
    alice1.device.merge_pending(&group).unwrap();
    let add = alice1
        .device
        .add_members(&group, &[package(fresh_last)], &trust)
        .unwrap();
    alice1.device.merge_pending(&group).unwrap();
    assert_eq!(
        inspect::group_info_members(&add.group_info).map(|m| m.len()),
        Some(2),
        "group info counts the members"
    );
    bob1.device
        .join_welcome(&group, add.welcome.as_ref().unwrap(), &trust)
        .unwrap();
}

#[test]
fn server_key_rotation_and_recertification() {
    let old = Server::new("a.example", 1);
    let alice: UserId = "@alice:a.example".parse().unwrap();
    let bob: UserId = "@bob:a.example".parse().unwrap();
    let trust_with = |keys: Vec<PublicSigningKey>| Trust {
        participants: vec![alice.clone(), bob.clone()],
        server_keys: HashMap::from([("a.example".to_owned(), keys)]),
    };
    let group = dm_group_id("a.example", Snowflake(7));
    let mut alice1 = client(&old, &alice, 1);
    let mut bob1 = client(&old, &bob, 2);
    let trust = trust_with(vec![old.public()]);
    let kp = claim(&mut bob1);
    let create = alice1.device.create_group(&group, &[kp], &trust).unwrap();
    alice1.device.merge_pending(&group).unwrap();
    bob1.device
        .join_welcome(&group, create.welcome.as_ref().unwrap(), &trust)
        .unwrap();

    // The server rotates its key. The old one stays published as retired.
    let new = Server {
        name: "a.example".into(),
        key: SigningKey::from_bytes(&[9; 32]),
    };
    let mut new_public = new.public();
    new_public.key_id = "knew".into();
    let mut retired = old.public();
    retired.retired_at = Some(50);
    let rotated = trust_with(vec![new_public.clone(), retired.clone()]);
    // Old certificates (issued before the rotation) still verify.
    let out = alice1.device.encrypt(&group, b"still fine").unwrap();
    app(bob1.device.process(&group, &out.data, &rotated).unwrap());
    // With outdated keys (missing a member's key id), processing stops
    // before the message key is used, so a retry with fresh keys works.
    let out = alice1.device.encrypt(&group, b"retry").unwrap();
    let mut stale = trust_with(vec![new_public.clone()]);
    stale.server_keys.get_mut("a.example").unwrap()[0].key_id = "kunknown".into();
    assert!(matches!(
        bob1.device.process(&group, &out.data, &stale),
        Err(rookla_e2ee::Error::UnknownServerKey(_))
    ));
    app(bob1.device.process(&group, &out.data, &rotated).unwrap());
    // A certificate claiming the retired key but issued after it is refused.
    let mut late = old.certify(&alice, 1, &alice1.device.signature_key());
    let mut payload: DeviceCertificatePayload = serde_json::from_str(&late.payload).unwrap();
    payload.issued_at = 60;
    late.payload = serde_json::to_string(&payload).unwrap();
    late.signature =
        URL_SAFE_NO_PAD.encode(old.key.sign(&cert::signing_input(&late.payload)).to_bytes());
    assert!(cert::verify(&late, &rotated.server_keys).is_err());

    // Re-certified with the new key, Alice updates her leaf in the group.
    let mut fresh = new.certify(&alice, 1, &alice1.device.signature_key());
    fresh.key_id = "knew".into();
    alice1
        .device
        .set_certificate(fresh, &rotated.server_keys)
        .unwrap();
    assert!(alice1.device.credential_outdated(&group).unwrap());
    let refresh = alice1.device.refresh_credential(&group).unwrap();
    alice1.device.merge_pending(&group).unwrap();
    assert!(!alice1.device.credential_outdated(&group).unwrap());
    assert!(matches!(
        alice1.device.refresh_credential(&group),
        Err(rookla_e2ee::Error::Nothing)
    ));

    // Even with the old key revoked, Bob accepts the update and her
    // messages: only the new certificate is checked.
    let revoked = trust_with(vec![new_public]);
    match bob1
        .device
        .process(&group, &refresh.commit, &revoked)
        .unwrap()
    {
        Processed::Commit { sender, added, .. } => {
            assert_eq!(sender, Some(alice1.me.clone()));
            assert!(added.is_empty());
        }
        other => panic!("expected commit, got {other:?}"),
    }
    let out = alice1.device.encrypt(&group, b"new cert").unwrap();
    // Bob's own leaf still names the revoked key; only the sender's counts.
    let (sender, text) = app(bob1.device.process(&group, &out.data, &revoked).unwrap());
    assert_eq!(
        (sender, text.as_slice()),
        (alice1.me.clone(), &b"new cert"[..])
    );
    // Bob still has the revoked certificate: his messages are refused
    // until he updates too.
    let out = bob1.device.encrypt(&group, b"old cert").unwrap();
    assert!(alice1.device.process(&group, &out.data, &revoked).is_err());
}

/// The app may stop between storing a commit and hearing the server's
/// answer. The stored state still knows the commit: if the server took it,
/// it comes back in the channel log and is applied; if not, the client
/// sees the server's epoch unchanged and discards it.
#[test]
fn pending_commit_survives_a_restart() {
    let a = Server::new("a.example", 1);
    let alice: UserId = "@alice:a.example".parse().unwrap();
    let bob: UserId = "@bob:a.example".parse().unwrap();
    let trust = Trust {
        participants: vec![alice.clone(), bob.clone()],
        server_keys: keys(&[&a]),
    };
    let group = dm_group_id("a.example", Snowflake(9));
    let mut alice1 = client(&a, &alice, 1);
    let mut bob1 = client(&a, &bob, 2);
    let kp = claim(&mut bob1);
    let create = alice1.device.create_group(&group, &[kp], &trust).unwrap();
    alice1.device.merge_pending(&group).unwrap();
    bob1.device
        .join_welcome(&group, create.welcome.as_ref().unwrap(), &trust)
        .unwrap();
    let restart = |c: &mut Client| {
        c.device = Device::import_state(&c.device.export_state()).unwrap();
    };

    // Accepted: the commit comes back in the log after the restart.
    let mut bob2 = client(&a, &bob, 3);
    let kp = claim(&mut bob2);
    let add = alice1.device.add_members(&group, &[kp], &trust).unwrap();
    restart(&mut alice1);
    assert!(alice1.device.has_pending_commit(&group).unwrap());
    assert!(alice1.device.encrypt(&group, b"blocked").is_err());
    match alice1.device.process(&group, &add.commit, &trust).unwrap() {
        Processed::Commit { epoch, .. } => assert_eq!(epoch, 2),
        other => panic!("expected own commit, got {other:?}"),
    }
    assert!(!alice1.device.has_pending_commit(&group).unwrap());
    deliver(&mut [&mut bob1], &group, &add, &trust);

    // Not accepted: the epoch didn't move, so the commit is discarded and
    // the group works as before.
    let mut bob3 = client(&a, &bob, 4);
    let kp = claim(&mut bob3);
    let _lost = alice1.device.add_members(&group, &[kp], &trust).unwrap();
    restart(&mut alice1);
    assert!(alice1.device.has_pending_commit(&group).unwrap());
    assert_eq!(alice1.device.epoch(&group).unwrap(), 2);
    alice1.device.discard_pending(&group).unwrap();
    assert!(!alice1.device.has_pending_commit(&group).unwrap());
    let out = alice1.device.encrypt(&group, b"after restart").unwrap();
    app(bob1.device.process(&group, &out.data, &trust).unwrap());
}

/// The largest allowed group, with the longest names, fits the server's
/// size limits: key packages, and the commit, welcome and group info that
/// create it and add one more device.
#[test]
fn largest_group_fits_the_size_limits() {
    use rookla_proto::e2ee::{channel_group_id, limits};
    use rookla_proto::user_id::{MAX_LOCALPART_LEN, MAX_SERVER_NAME_LEN};

    let label = "x".repeat(63);
    let mut name = format!("{label}.{label}.{label}.");
    name.push_str(&"y".repeat(MAX_SERVER_NAME_LEN - name.len()));
    let server = Server::new(&name, 7);
    let user =
        |i: usize| -> UserId { format!("@{i:0>MAX_LOCALPART_LEN$}:{name}").parse().unwrap() };
    let device_id = |i: usize| u64::MAX / 2 - i as u64;

    let n = limits::CHANNEL_DEVICES_MAX;
    let mut creator = client(&server, &user(0), device_id(0));
    let mut claimed = Vec::new();
    for i in 1..n - 1 {
        let mut c = client(&server, &user(i), device_id(i));
        let package = claim(&mut c);
        assert!(package.key_package.len() <= limits::KEY_PACKAGE_BYTES_MAX);
        claimed.push(package);
    }
    let trust = Trust {
        participants: (0..n).map(user).collect(),
        server_keys: keys(&[&server]),
    };
    let group = channel_group_id(&name, Snowflake(u64::MAX / 2));
    let check = |out: &CommitOutput| {
        let welcome = out.welcome.as_deref().unwrap();
        for part in [&out.commit, &out.group_info, welcome] {
            assert!(
                part.len() <= limits::MLS_HANDSHAKE_BYTES_MAX,
                "{} > {}",
                part.len(),
                limits::MLS_HANDSHAKE_BYTES_MAX
            );
        }
        let request = out.commit.len() + out.group_info.len() + welcome.len();
        assert!(request + 4 * 1024 <= limits::COMMIT_REQUEST_BYTES_MAX);
    };

    // Everyone but one device at once.
    let created = creator
        .device
        .create_group(&group, &claimed, &trust)
        .unwrap();
    check(&created);
    creator.device.merge_pending(&group).unwrap();

    // The last device joins the full group.
    let mut last = client(&server, &user(n - 1), device_id(n - 1));
    let added = creator
        .device
        .add_members(&group, &[claim(&mut last)], &trust)
        .unwrap();
    check(&added);
    let started = std::time::Instant::now();
    rookla_e2ee::verify::commit(&created.group_info, &added.commit, &added.group_info).unwrap();
    println!("checking the commit took {:?}", started.elapsed());
    creator.device.merge_pending(&group).unwrap();
    assert_eq!(creator.device.members(&group).unwrap().len(), n);
}

/// Group infos of the old classical ciphersuite are refused, so servers
/// don't accept groups that a client with an outdated build creates.
#[test]
fn group_infos_of_other_ciphersuites_are_refused() {
    use openmls::prelude::tls_codec::Serialize as _;
    use openmls::prelude::*;
    use openmls_basic_credential::SignatureKeyPair;
    use openmls_rust_crypto::OpenMlsRustCrypto;

    let provider = OpenMlsRustCrypto::default();
    let export = |suite: Ciphersuite| {
        let signer = SignatureKeyPair::new(suite.signature_algorithm()).unwrap();
        signer.store(provider.storage()).unwrap();
        let credential = CredentialWithKey {
            credential: BasicCredential::new(b"someone".to_vec()).into(),
            signature_key: signer.public().into(),
        };
        let config = MlsGroupCreateConfig::builder()
            .ciphersuite(suite)
            .capabilities(Capabilities::new(None, Some(&[suite]), None, None, None))
            .use_ratchet_tree_extension(true)
            .build();
        let group = MlsGroup::new(&provider, &signer, &config, credential).unwrap();
        let info = group
            .export_group_info(provider.crypto(), &signer, true)
            .unwrap();
        URL_SAFE_NO_PAD.encode(info.tls_serialize_detached().unwrap())
    };
    let classic = export(Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519);
    assert!(inspect::group_info(&classic).is_none());
    assert!(inspect::group_info(&export(rookla_e2ee::CIPHERSUITE)).is_some());
}

/// Bob is away while Carol (of another server) is added, writes and leaves.
/// Back online, the log adds someone who is no participant any more. That
/// must not cost him the group and the messages in between.
#[test]
fn members_who_joined_and_left_meanwhile_dont_break_the_group() {
    let a = Server::new("a.example", 1);
    let c = Server::new("c.example", 3);
    let alice: UserId = "@alice:a.example".parse().unwrap();
    let bob: UserId = "@bob:a.example".parse().unwrap();
    let carol: UserId = "@carol:c.example".parse().unwrap();
    let all = Trust {
        participants: vec![alice.clone(), bob.clone(), carol.clone()],
        server_keys: keys(&[&a, &c]),
    };
    // Without Carol, nobody asks for her server's keys either.
    let two = Trust {
        participants: vec![alice.clone(), bob.clone()],
        server_keys: keys(&[&a]),
    };
    let group = dm_group_id("a.example", Snowflake(1));
    let mut alice1 = client(&a, &alice, 1);
    let mut bob1 = client(&a, &bob, 2);
    let mut carol1 = client(&c, &carol, 3);
    let kp = claim(&mut bob1);
    let create = alice1.device.create_group(&group, &[kp], &two).unwrap();
    alice1.device.merge_pending(&group).unwrap();
    bob1.device
        .join_welcome(&group, create.welcome.as_ref().unwrap(), &two)
        .unwrap();

    let kp = claim(&mut carol1);
    let add = alice1.device.add_members(&group, &[kp], &all).unwrap();
    alice1.device.merge_pending(&group).unwrap();
    carol1
        .device
        .join_welcome(&group, add.welcome.as_ref().unwrap(), &all)
        .unwrap();
    let from_alice = alice1.device.encrypt(&group, b"welcome carol").unwrap();
    let from_carol = carol1.device.encrypt(&group, b"hi all").unwrap();
    let remove = alice1
        .device
        .remove_members(&group, std::slice::from_ref(&carol1.me))
        .unwrap();
    alice1.device.merge_pending(&group).unwrap();

    deliver(&mut [&mut bob1], &group, &add, &two);
    // Her key is visible, whatever the server's device list says.
    let present = bob1.device.member_keys(&group).unwrap();
    assert_eq!(present.len(), 3);
    assert!(present.contains(&(carol1.me.clone(), carol1.device.signature_key())));
    // While she is in the group, Bob knows that he must not write to it.
    // That survives a restart.
    let outsiders = |d: &Device| d.outsiders(&group, &two).unwrap();
    assert_eq!(outsiders(&bob1.device), vec![carol1.me.clone()]);
    bob1.device = Device::import_state(&bob1.device.export_state()).unwrap();
    assert_eq!(outsiders(&bob1.device), vec![carol1.me.clone()]);

    let (_, text) = app(bob1.device.process(&group, &from_alice.data, &two).unwrap());
    assert_eq!(text, b"welcome carol");
    // Carol's own message needs her server's keys, and can wait for them.
    match bob1.device.process(&group, &from_carol.data, &two) {
        Err(rookla_e2ee::Error::UnknownServerKey(server)) => assert_eq!(server, "c.example"),
        other => panic!("unexpected {other:?}"),
    }
    let mut with_keys = two.clone();
    with_keys.server_keys = keys(&[&a, &c]);
    let (sender, text) = app(bob1
        .device
        .process(&group, &from_carol.data, &with_keys)
        .unwrap());
    assert_eq!(
        (sender, text.as_slice()),
        (carol1.me.clone(), &b"hi all"[..])
    );

    // A new device can join while she is still in the tree.
    let mut bob2 = client(&a, &bob, 4);
    bob2.device
        .join_external(&group, &add.group_info, &two)
        .unwrap();
    assert_eq!(outsiders(&bob2.device), vec![carol1.me.clone()]);

    deliver(&mut [&mut bob1], &group, &remove, &two);
    assert!(outsiders(&bob1.device).is_empty());
    let out = alice1.device.encrypt(&group, b"bye carol").unwrap();
    app(bob1.device.process(&group, &out.data, &two).unwrap());
}

/// A leaf let in unchecked because its user wasn't a participant must not
/// become trusted just because the server later says that the user is one.
#[test]
fn unchecked_leaves_stay_outsiders_until_verified() {
    let a = Server::new("a.example", 1);
    let evil = Server {
        name: "a.example".into(),
        key: SigningKey::from_bytes(&[66; 32]),
    };
    let alice: UserId = "@alice:a.example".parse().unwrap();
    let bob: UserId = "@bob:a.example".parse().unwrap();
    let dave: UserId = "@dave:a.example".parse().unwrap();
    let without = Trust {
        participants: vec![alice.clone(), bob.clone()],
        server_keys: keys(&[&a]),
    };
    let with = Trust {
        participants: vec![alice.clone(), bob.clone(), dave.clone()],
        server_keys: keys(&[&a]),
    };
    // Mallory's build of Alice's client accepts the forged certificate.
    let fooled = Trust {
        participants: with.participants.clone(),
        server_keys: keys(&[&evil]),
    };
    for (server, verifies) in [(&evil, false), (&a, true)] {
        let group = dm_group_id("a.example", Snowflake(1));
        let mut alice1 = client(&a, &alice, 1);
        let mut bob1 = client(&a, &bob, 2);
        let mut dave1 = client(server, &dave, 3);
        let kp = claim(&mut bob1);
        let create = alice1.device.create_group(&group, &[kp], &without).unwrap();
        alice1.device.merge_pending(&group).unwrap();
        bob1.device
            .join_welcome(&group, create.welcome.as_ref().unwrap(), &without)
            .unwrap();
        let kp = claim(&mut dave1);
        let trust = if verifies { &with } else { &fooled };
        let add = alice1.device.add_members(&group, &[kp], trust).unwrap();
        if !verifies {
            // As a participant, he is checked and refused right away...
            assert!(bob1.device.process(&group, &add.commit, &with).is_err());
        }
        // ...as an outsider he gets in, but is marked.
        deliver(&mut [&mut bob1], &group, &add, &without);
        assert_eq!(bob1.device.outsiders(&group, &without).unwrap().len(), 1);
        let left = bob1.device.outsiders(&group, &with).unwrap();
        assert_eq!(left.is_empty(), verifies);
    }
}

/// Checking a commit can fail for a missing server key; the commit must
/// still be usable once the keys are there.
#[test]
fn failed_commits_and_joins_leave_the_state_unchanged() {
    let a = Server::new("a.example", 1);
    let c = Server::new("c.example", 3);
    let alice: UserId = "@alice:a.example".parse().unwrap();
    let carol: UserId = "@carol:c.example".parse().unwrap();
    let trust = |servers: &[&Server]| Trust {
        participants: vec![alice.clone(), carol.clone()],
        server_keys: keys(servers),
    };
    let (some, full) = (trust(&[&a]), trust(&[&a, &c]));
    let group = dm_group_id("a.example", Snowflake(1));
    let mut alice1 = client(&a, &alice, 1);
    let mut alice2 = client(&a, &alice, 2);
    let mut carol1 = client(&c, &carol, 3);
    let mut carol2 = client(&c, &carol, 4);
    let kp = claim(&mut alice2);
    let create = alice1.device.create_group(&group, &[kp], &full).unwrap();
    alice1.device.merge_pending(&group).unwrap();
    alice2
        .device
        .join_welcome(&group, create.welcome.as_ref().unwrap(), &some)
        .unwrap();

    let kp = claim(&mut carol1);
    let add = alice1.device.add_members(&group, &[kp], &full).unwrap();
    alice1.device.merge_pending(&group).unwrap();
    let before = alice2.device.export_state();
    let err = alice2
        .device
        .process(&group, &add.commit, &some)
        .unwrap_err();
    assert_eq!(err.code(), "unknown_server_key");
    assert_eq!(alice2.device.export_state(), before);
    deliver(&mut [&mut alice2], &group, &add, &full);

    // A welcome isn't used up either.
    let welcome = add.welcome.as_ref().unwrap();
    assert!(carol1.device.join_welcome(&group, welcome, &some).is_err());
    carol1.device.join_welcome(&group, welcome, &full).unwrap();

    // A failed external join keeps the group the device had.
    let before = carol1.device.export_state();
    assert!(carol1
        .device
        .join_external(&group, &add.group_info, &some)
        .is_err());
    assert_eq!(carol1.device.export_state(), before);

    // Joining externally works again afterwards.
    let join = carol2
        .device
        .join_external(&group, &add.group_info, &full)
        .unwrap();
    carol2.device.merge_pending(&group).unwrap();
    deliver(
        &mut [&mut alice1, &mut alice2, &mut carol1],
        &group,
        &join,
        &full,
    );
}

/// The server took a commit whose answer got lost. Kept pending, it is
/// applied when it comes back in the log. Dropped, the device can't follow
/// the group: it must notice, not carry on in its old epoch.
#[test]
fn accepted_commits_must_not_be_dropped() {
    let a = Server::new("a.example", 1);
    let alice: UserId = "@alice:a.example".parse().unwrap();
    let bob: UserId = "@bob:a.example".parse().unwrap();
    let trust = Trust {
        participants: vec![alice.clone(), bob.clone()],
        server_keys: keys(&[&a]),
    };
    let group = dm_group_id("a.example", Snowflake(1));
    for dropped in [false, true] {
        let mut alice1 = client(&a, &alice, 1);
        let mut bob1 = client(&a, &bob, 2);
        let mut bob2 = client(&a, &bob, 3);
        let kp = claim(&mut bob1);
        let create = alice1.device.create_group(&group, &[kp], &trust).unwrap();
        alice1.device.merge_pending(&group).unwrap();
        bob1.device
            .join_welcome(&group, create.welcome.as_ref().unwrap(), &trust)
            .unwrap();
        let kp = claim(&mut bob2);
        let add = alice1.device.add_members(&group, &[kp], &trust).unwrap();
        if dropped {
            alice1.device.discard_pending(&group).unwrap();
            assert!(alice1.device.process(&group, &add.commit, &trust).is_err());
            continue;
        }
        deliver(&mut [&mut alice1, &mut bob1], &group, &add, &trust);
        let out = bob1.device.encrypt(&group, b"hi").unwrap();
        app(alice1.device.process(&group, &out.data, &trust).unwrap());

        // Someone else's commit won: the pending one goes away with it.
        let bob2_ref = std::slice::from_ref(&bob2.me);
        alice1.device.remove_members(&group, bob2_ref).unwrap();
        let win = bob1.device.remove_members(&group, bob2_ref).unwrap();
        bob1.device.merge_pending(&group).unwrap();
        deliver(&mut [&mut alice1], &group, &win, &trust);
        assert!(!alice1.device.has_pending_commit(&group).unwrap());
    }
}
