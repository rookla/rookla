//! End-to-end encrypted DMs (M5): devices, key packages, the MLS delivery
//! service, welcomes, backups and federation. Clients are simulated with
//! the real `rookla-e2ee` crate.

mod common;

use std::collections::HashMap;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use rookla_e2ee::{Device as Mls, Processed, Trust};
use rookla_proto::api::{Channel, Message, TokenResponse};
use rookla_proto::e2ee::{
    channel_group_id, dm_group_id, BackupEntry, BackupInfo, ClaimedKeyPackage, CommitResponse,
    Device, EncryptedKind, GroupState, KeysClaimResponse, KeysQueryResponse, PendingWelcome,
    Tombstone,
};
use rookla_proto::moderation::Report;
use rookla_proto::{Snowflake, UserId, WellKnown};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::Message as Ws;

use common::{second_database, spawn, spawn_with, Session, TestServer};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(srv: &TestServer, token: &str) -> Socket {
    let (mut ws, _) = tokio_tungstenite::connect_async(srv.ws_url())
        .await
        .unwrap();
    ws.send(Ws::text(
        json!({"op":"identify","d":{"token":token}}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(next_event(&mut ws).await["t"], "READY");
    ws
}

async fn next_event(ws: &mut Socket) -> Value {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timed out waiting for event")
            .unwrap()
            .unwrap();
        if let Ws::Text(text) = msg {
            let event: Value = serde_json::from_str(&text).unwrap();
            // Presence changes interleave with everything; tests that
            // care use their own reader.
            if event["t"] != "PRESENCE_UPDATE" {
                return event;
            }
        }
    }
}

async fn server_keys(servers: &[&TestServer]) -> rookla_e2ee::ServerKeys {
    let mut keys = HashMap::new();
    for srv in servers {
        let doc: WellKnown = reqwest::get(srv.url("/.well-known/rookla"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        keys.insert(doc.server_name, doc.signing_keys);
    }
    keys
}

/// A simulated client device.
struct Client {
    mls: Mls,
    device: Device,
    me: rookla_proto::e2ee::DeviceRef,
}

/// Registers a device at the user's home server and uploads key packages.
async fn device(home: &TestServer, user: &Session, name: &str) -> Client {
    let mut mls = Mls::generate().unwrap();
    let device: Device = home
        .ok(
            Method::POST,
            "/users/@me/devices",
            &user.token,
            Some(json!({"name": name, "signature_key": mls.signature_key()})),
            StatusCode::CREATED,
        )
        .await;
    let me = mls
        .set_certificate(device.certificate.clone(), &server_keys(&[home]).await)
        .unwrap();
    let packages = mls.key_packages(3, false, 0).unwrap();
    let last = mls.key_packages(1, true, 0).unwrap().remove(0);
    let device: Device = home
        .ok(
            Method::POST,
            &format!("/users/@me/devices/{}/key-packages", device.id),
            &user.token,
            Some(json!({"key_packages": packages, "last_resort": last})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(device.key_packages, 3);
    Client { mls, device, me }
}

fn trust(handles: &[&str], keys: &rookla_e2ee::ServerKeys) -> Trust {
    Trust {
        participants: handles.iter().map(|h| h.parse().unwrap()).collect(),
        server_keys: keys.clone(),
    }
}

/// Submits a commit produced by `client`.
async fn submit(
    srv: &TestServer,
    token: &str,
    channel: Snowflake,
    client: &Client,
    out: &rookla_e2ee::CommitOutput,
) -> (StatusCode, Value) {
    srv.call(
        Method::POST,
        &format!("/channels/{channel}/mls/commit"),
        Some(token),
        Some(json!({
            "commit": out.commit,
            "group_info": out.group_info,
            "welcome": out.welcome,
            "welcome_recipients": out.welcome_recipients,
            "device_id": client.device.id,
        })),
    )
    .await
}

/// Franking key used by the tests (any 32 bytes, base64url).
const FRANKING_KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

fn franking_tag(body: &str) -> String {
    rookla_e2ee::franking::tag(FRANKING_KEY, body).unwrap()
}

async fn send(
    srv: &TestServer,
    token: &str,
    channel: Snowflake,
    client: &mut Client,
    group: &[u8],
    text: &str,
) -> Message {
    let out = client.mls.encrypt(group, text.as_bytes()).unwrap();
    srv.ok(
        Method::POST,
        &format!("/channels/{channel}/messages"),
        token,
        Some(json!({"encrypted": {
            "data": out.data,
            "device_id": client.device.id,
            "franking_tag": franking_tag(text),
        }})),
        StatusCode::CREATED,
    )
    .await
}

fn decrypt(client: &mut Client, group: &[u8], message: &Message, trust: &Trust) -> Processed {
    let enc = message.encrypted.as_ref().expect("encrypted message");
    client.mls.process(group, &enc.data, trust).unwrap()
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn encrypted_dm_lifecycle(db: PgPool) {
    let pool = db.clone();
    let srv = spawn_with(db, |c| {
        c.limits.messages = rookla_server::ratelimit::Rule::new(100, 60);
    })
    .await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let keys = server_keys(&[&srv]).await;
    let mut alice1 = device(&srv, &alice, "Alice laptop").await;
    let mut bob1 = device(&srv, &bob, "Bob phone").await;
    let trust = trust(&[&alice.handle, &bob.handle], &keys);

    // Device management.
    let mine: Vec<Device> = srv
        .ok(
            Method::GET,
            "/users/@me/devices",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].name, "Alice laptop");
    // Key packages must belong to the device they are uploaded for.
    let foreign = bob1.mls.key_packages(1, false, 0).unwrap();
    let (s, body) = srv
        .call(
            Method::POST,
            &format!("/users/@me/devices/{}/key-packages", alice1.device.id),
            Some(&alice.token),
            Some(json!({ "key_packages": foreign })),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_key_package"))
    );
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/users/@me/devices/{}", alice1.device.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // New DMs are encrypted by default and refuse plaintext.
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle})),
            StatusCode::OK,
        )
        .await;
    assert!(dm.encrypted);
    let messages = format!("/channels/{}/messages", dm.id);
    let (s, body) = srv
        .call(
            Method::POST,
            &messages,
            Some(&alice.token),
            Some(json!({"content": "plain"})),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("encryption_required"))
    );
    let state: GroupState = srv
        .ok(
            Method::GET,
            &format!("/channels/{}/mls", dm.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(state.epoch, None);
    let group = dm_group_id(&srv.server_name, dm.id);
    assert_eq!(state.group_id, URL_SAFE_NO_PAD.encode(&group));

    // Alice claims Bob's key package and creates the group.
    let mut bob_ws = connect(&srv, &bob.token).await;
    let claim: KeysClaimResponse = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/mls/claim", dm.id),
            &alice.token,
            Some(json!({"users": [], "exclude_device": alice1.me})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(claim.key_packages.len(), 1);
    assert_eq!(claim.key_packages[0].device_id, bob1.device.id);
    let create = alice1
        .mls
        .create_group(&group, &claim.key_packages, &trust)
        .unwrap();
    let (s, body) = submit(&srv, &alice.token, dm.id, &alice1, &create).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let accepted: CommitResponse = serde_json::from_value(body).unwrap();
    assert_eq!(accepted.epoch, 1);
    alice1.mls.merge_pending(&group).unwrap();
    // The same epoch can't be committed twice.
    let (s, body) = submit(&srv, &alice.token, dm.id, &alice1, &create).await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("stale_epoch"))
    );

    // Bob is told about the commit and his welcome.
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "MESSAGE_CREATE");
    assert_eq!(ev["d"]["encrypted"]["kind"], "commit");
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "MLS_WELCOME");
    let welcomes: Vec<PendingWelcome> = srv
        .ok(
            Method::GET,
            "/users/@me/mls/welcomes",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(welcomes.len(), 1);
    assert_eq!(welcomes[0].device_id, bob1.device.id);
    assert_eq!(welcomes[0].commit_message_id, accepted.message_id);
    bob1.mls
        .join_welcome(&group, &welcomes[0].welcome, &trust)
        .unwrap();
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/users/@me/mls/welcomes/{}", welcomes[0].id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // Encrypted messages: the server stores only ciphertext.
    let sent = send(&srv, &alice.token, dm.id, &mut alice1, &group, "hallo bob").await;
    assert_eq!(sent.content, "");
    let enc = sent.encrypted.as_ref().unwrap();
    assert_eq!((enc.kind, enc.epoch), (EncryptedKind::Application, 1));
    assert_eq!(enc.device_id, alice1.device.id);
    let (stored, data): (String, String) =
        sqlx::query_as("SELECT content, mls_data FROM messages WHERE id = $1")
            .bind(sent.id.0 as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, "");
    assert!(!data.contains("hallo"));
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "MESSAGE_CREATE");
    // Bob catches up from the commit he joined with, oldest first.
    let log: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("{messages}?after={}", accepted.message_id),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(log.len(), 1);
    match decrypt(&mut bob1, &group, &log[0], &trust) {
        Processed::Application {
            sender, plaintext, ..
        } => {
            assert_eq!(sender, alice1.me);
            assert_eq!(plaintext, b"hallo bob");
        }
        other => panic!("unexpected {other:?}"),
    }

    // Garbage and plaintext edits are refused; commits can't be deleted.
    let (s, _) = srv
        .call(
            Method::POST,
            &messages,
            Some(&alice.token),
            Some(json!({"encrypted": {"data": "AAAA", "device_id": alice1.device.id}})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let out = alice1.mls.encrypt(&group, b"x").unwrap();
    let (s, _) = srv
        .call(
            Method::POST,
            &messages,
            Some(&alice.token),
            Some(json!({"encrypted": {"data": out.data, "device_id": bob1.device.id}})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "foreign device id");
    // Every message must commit to its body.
    let out = alice1.mls.encrypt(&group, b"x").unwrap();
    for (tag, code) in [
        (None, "franking_required"),
        (Some("short"), "invalid_franking"),
    ] {
        let (s, body) = srv
            .call(
                Method::POST,
                &messages,
                Some(&alice.token),
                Some(json!({"encrypted": {"data": out.data, "device_id": alice1.device.id, "franking_tag": tag}})),
            )
            .await;
        assert_eq!(
            (s, body["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some(code))
        );
    }
    // Edits are declared as such and don't make the DM unread.
    let before_edit = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM messages")
        .fetch_one(&pool)
        .await
        .unwrap();
    let out = alice1.mls.encrypt(&group, b"{\"edit\":1}").unwrap();
    let edit: Message = srv
        .ok(
            Method::POST,
            &messages,
            &alice.token,
            Some(json!({"encrypted": {"data": out.data, "device_id": alice1.device.id, "edit": true, "franking_tag": franking_tag("edited")}})),
            StatusCode::CREATED,
        )
        .await;
    assert!(edit.encrypted.as_ref().unwrap().edit);
    let after_edit = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM messages")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(after_edit, before_edit + 1);
    let unread_edits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM messages WHERE id = $1 AND mls_edit")
            .bind(edit.id.0 as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(unread_edits, 1);

    // Attachments in encrypted channels must be uploaded as ciphertext.
    let upload = |encrypted: bool| {
        srv.http
            .post(srv.url(&format!(
                "/api/v0/channels/{}/attachments?filename=x&encrypted={encrypted}",
                dm.id
            )))
            .bearer_auth(&alice.token)
            .body("ciphertext")
            .send()
    };
    assert_eq!(
        upload(false).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let res = upload(true).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let file: rookla_proto::api::Attachment = res.json().await.unwrap();
    assert!(file.encrypted);
    assert_eq!(file.content_type, "application/octet-stream");
    let out = alice1.mls.encrypt(&group, b"{\"file\":1}").unwrap();
    let with_file: Message = srv
        .ok(
            Method::POST,
            &messages,
            &alice.token,
            Some(json!({"encrypted": {"data": out.data, "device_id": alice1.device.id, "attachments": [file.id], "franking_tag": franking_tag("")}})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(with_file.attachments.len(), 1);
    assert!(with_file.attachments[0].encrypted);
    let (s, _) = srv
        .call(
            Method::PATCH,
            &format!("{messages}/{}", sent.id),
            Some(&alice.token),
            Some(json!({"content": "edited"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("{messages}/{}", accepted.message_id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Reports of encrypted messages need the decrypted content.
    let report_path = format!("{messages}/{}/report", sent.id);
    let (s, body) = srv
        .call(
            Method::POST,
            &report_path,
            Some(&bob.token),
            Some(json!({"category": "spam"})),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("content_required"))
    );
    let report: Report = srv
        .ok(
            Method::POST,
            &report_path,
            &bob.token,
            Some(json!({"category": "spam", "content": "hallo bob"})),
            StatusCode::CREATED,
        )
        .await;
    assert!(report.content_unverified);
    assert_eq!(report.message_content, "hallo bob");

    // With the franking key the server verifies the reported content,
    // also when it comes from a later edit by the author.
    let franked = send(&srv, &alice.token, dm.id, &mut alice1, &group, " franked ").await;
    let franked_path = format!("{messages}/{}/report", franked.id);
    for (content, source) in [
        ("franked", franked.id),
        (" franked ", sent.id),
        ("edited", franked.id),
    ] {
        let (s, body) = srv
            .call(
                Method::POST,
                &franked_path,
                Some(&bob.token),
                Some(json!({
                    "category": "spam",
                    "content": content,
                    "franking_key": FRANKING_KEY,
                    "franking_message": source,
                })),
            )
            .await;
        assert_eq!(
            (s, body["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_franking")),
            "{content:?} from {source}"
        );
    }
    let report: Report = srv
        .ok(
            Method::POST,
            &franked_path,
            &bob.token,
            Some(json!({"category": "spam", "content": " franked ", "franking_key": FRANKING_KEY})),
            StatusCode::CREATED,
        )
        .await;
    assert!(!report.content_unverified);
    assert_eq!(report.message_content, " franked ");
    // A report of an edited message verifies against the edit.
    let first = send(&srv, &alice.token, dm.id, &mut alice1, &group, "before").await;
    let out = alice1.mls.encrypt(&group, b"after").unwrap();
    let edit2: Message = srv
        .ok(
            Method::POST,
            &messages,
            &alice.token,
            Some(json!({"encrypted": {"data": out.data, "device_id": alice1.device.id, "edit": true, "franking_tag": franking_tag("after")}})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(
        edit2.encrypted.as_ref().unwrap().franking_tag.as_deref(),
        Some(franking_tag("after").as_str())
    );
    let report: Report = srv
        .ok(
            Method::POST,
            &format!("{messages}/{}/report", first.id),
            &bob.token,
            Some(json!({
                "category": "spam",
                "content": "after",
                "franking_key": FRANKING_KEY,
                "franking_message": edit2.id,
            })),
            StatusCode::CREATED,
        )
        .await;
    assert!(!report.content_unverified);

    // Bob's second device joins on its own via external commit.
    let mut bob2 = device(&srv, &bob, "Bob laptop").await;
    let state: GroupState = srv
        .ok(
            Method::GET,
            &format!("/channels/{}/mls", dm.id),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(state.epoch, Some(1));
    let join = bob2
        .mls
        .join_external(&group, state.group_info.as_ref().unwrap(), &trust)
        .unwrap();
    let (s, body) = submit(&srv, &bob.token, dm.id, &bob2, &join).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    bob2.mls.merge_pending(&group).unwrap();
    let after: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("{messages}?after={}", sent.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    let commit = after
        .iter()
        .find(|m| m.encrypted.as_ref().unwrap().kind == EncryptedKind::Commit)
        .unwrap();
    for c in [&mut alice1, &mut bob1] {
        match decrypt(c, &group, commit, &trust) {
            Processed::Commit { added, .. } => assert_eq!(added, vec![bob2.me.clone()]),
            other => panic!("unexpected {other:?}"),
        }
    }
    let from_laptop = send(&srv, &bob.token, dm.id, &mut bob2, &group, "laptop").await;
    for c in [&mut alice1, &mut bob1] {
        assert!(matches!(
            decrypt(c, &group, &from_laptop, &trust),
            Processed::Application { .. }
        ));
    }
    let devices: KeysQueryResponse = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/mls/devices", dm.id),
            &alice.token,
            Some(json!({"users": []})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(devices.devices.len(), 3);

    // Outsiders see nothing.
    let carol = srv.register_open("carol").await;
    for path in ["mls", "mls/claim", "mls/devices"] {
        let method = if path == "mls" {
            Method::GET
        } else {
            Method::POST
        };
        let (s, _) = srv
            .call(
                method,
                &format!("/channels/{}/{path}", dm.id),
                Some(&carol.token),
                Some(json!({"users": []})),
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{path}");
    }
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn plaintext_dm_can_be_switched_to_encryption(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle, "encrypted": false})),
            StatusCode::OK,
        )
        .await;
    assert!(!dm.encrypted);
    let (s, body) = srv
        .call(
            Method::GET,
            &format!("/channels/{}/mls", dm.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("not_encrypted"))
    );
    let mut bob_ws = connect(&srv, &bob.token).await;
    let switched: Channel = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/encryption", dm.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(switched.encrypted);
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(
        (ev["t"].as_str(), ev["d"]["encrypted"].as_bool()),
        (Some("CHANNEL_UPDATE"), Some(true))
    );
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/channels/{}/messages", dm.id),
            Some(&bob.token),
            Some(json!({"content": "plain"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn key_backup(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let (s, _) = srv
        .call(Method::GET, "/users/@me/backup", Some(&alice.token), None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let key = rookla_e2ee::BackupKey::from_bytes([3; 32]);
    let backup: BackupInfo = srv
        .ok(
            Method::PUT,
            "/users/@me/backup",
            &alice.token,
            Some(json!({"key_check": key.key_check()})),
            StatusCode::OK,
        )
        .await;
    let aad = rookla_e2ee::EntryAad {
        server: &srv.server_name,
        channel_id: "5",
        message_id: "9",
    };
    let sealed = key.seal([1; 24], &aad, b"{\"body\":\"hi\"}").unwrap();
    let (s, _) = srv
        .call(
            Method::PUT,
            "/users/@me/backup/entries",
            Some(&alice.token),
            Some(json!({"version": backup.version, "entries": [
                {"server": srv.server_name, "channel_id": "5", "message_id": "9", "data": sealed}
            ]})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // A full batch of maximum-size entries fits the request body limit.
    let count = rookla_proto::e2ee::limits::BACKUP_ENTRIES_PER_UPLOAD;
    let big = "A".repeat(rookla_proto::e2ee::limits::BACKUP_ENTRY_BYTES_MAX);
    let full: Vec<Value> = (0..count)
        .map(|i| {
            json!({"server": srv.server_name, "channel_id": "5",
                   "message_id": (100 + i).to_string(), "data": big})
        })
        .collect();
    let (s, _) = srv
        .call(
            Method::PUT,
            "/users/@me/backup/entries",
            Some(&alice.token),
            Some(json!({"version": backup.version, "entries": full})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    let entries: Vec<BackupEntry> = srv
        .ok(
            Method::GET,
            &format!(
                "/users/@me/backup/entries?server={}&channel_id=5&limit=500&before=10",
                srv.server_name
            ),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(entries.len(), 1);
    assert_eq!(
        key.open(&aad, &entries[0].data).unwrap(),
        b"{\"body\":\"hi\"}"
    );

    // A device that doesn't know of the backup can't replace it.
    let other = rookla_e2ee::BackupKey::from_bytes([4; 32]).key_check();
    for replaces in [None, Some("1")] {
        let (s, body) = srv
            .call(
                Method::PUT,
                "/users/@me/backup",
                Some(&alice.token),
                Some(json!({"key_check": other, "replaces": replaces})),
            )
            .await;
        assert_eq!(
            (s, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("backup_exists"))
        );
    }

    // A new backup (new key) replaces the old one and its entries.
    let renewed: BackupInfo = srv
        .ok(
            Method::PUT,
            "/users/@me/backup",
            &alice.token,
            Some(json!({"key_check": other, "replaces": backup.version})),
            StatusCode::OK,
        )
        .await;
    assert_ne!(renewed.version, backup.version);
    let (s, body) = srv
        .call(
            Method::PUT,
            "/users/@me/backup/entries",
            Some(&alice.token),
            Some(json!({"version": backup.version, "entries": []})),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::CONFLICT, Some("backup_version"))
    );
    let entries: Vec<BackupEntry> = srv
        .ok(
            Method::GET,
            &format!(
                "/users/@me/backup/entries?server={}&channel_id=5",
                srv.server_name
            ),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(entries.is_empty());
}

async fn remote_session(home: &TestServer, user: &Session, target: &TestServer) -> Session {
    let res: Value = home
        .ok(
            Method::POST,
            "/federation/token",
            &user.token,
            Some(json!({ "audience": target.server_name })),
            StatusCode::OK,
        )
        .await;
    let tokens: TokenResponse = target
        .ok(
            Method::POST,
            "/federation/session",
            "",
            Some(json!({ "token": res["token"] })),
            StatusCode::OK,
        )
        .await;
    Session {
        token: tokens.access_token,
        refresh: tokens.refresh_token,
        id: tokens.user.id.to_string(),
        handle: tokens.user.handle.to_string(),
    }
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn federated_encrypted_dm(db: PgPool) {
    let db_b = second_database(&db, "e2ee").await;
    let a = spawn(db).await;
    let b = spawn(db_b).await;
    let alice = a.register_open("alice").await;
    let bob = b.register_open("bob").await;
    // Devices live at each user's home server.
    let mut alice1 = device(&a, &alice, "alice").await;
    let mut bob1 = device(&b, &bob, "bob").await;
    let keys = server_keys(&[&a, &b]).await;
    let trust = trust(&[&alice.handle, &bob.handle], &keys);

    let dm: Channel = a
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle})),
            StatusCode::OK,
        )
        .await;
    assert!(dm.encrypted);
    let group = dm_group_id(&a.server_name, dm.id);

    // A fetches Bob's devices and key package from B over S2S.
    let devices: KeysQueryResponse = a
        .ok(
            Method::POST,
            &format!("/channels/{}/mls/devices", dm.id),
            &alice.token,
            Some(json!({"users": [bob.handle]})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(devices.devices.len(), 1);
    assert_eq!(devices.devices[0].device_id, bob1.device.id);
    let claim: KeysClaimResponse = a
        .ok(
            Method::POST,
            &format!("/channels/{}/mls/claim", dm.id),
            &alice.token,
            Some(json!({"users": [], "exclude_device": alice1.me})),
            StatusCode::OK,
        )
        .await;
    let claimed: Vec<ClaimedKeyPackage> = claim.key_packages;
    assert_eq!(claimed.len(), 1);
    let bob_handle: UserId = bob.handle.parse().unwrap();
    assert_eq!(claimed[0].user, bob_handle);
    // The claim consumed one of Bob's one-time packages at B.
    let mine: Vec<Device> = b
        .ok(
            Method::GET,
            "/users/@me/devices",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(mine[0].key_packages, 2);

    let create = alice1.mls.create_group(&group, &claimed, &trust).unwrap();
    let (s, body) = submit(&a, &alice.token, dm.id, &alice1, &create).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    alice1.mls.merge_pending(&group).unwrap();

    // Bob talks to A directly with a federated session.
    let bob_at_a = remote_session(&b, &bob, &a).await;
    let (s, body) = a
        .call(
            Method::POST,
            "/users/@me/devices",
            Some(&bob_at_a.token),
            Some(json!({"name": "x", "signature_key": bob1.mls.signature_key()})),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("remote_user"))
    );
    let welcomes: Vec<PendingWelcome> = a
        .ok(
            Method::GET,
            "/users/@me/mls/welcomes",
            &bob_at_a.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(welcomes.len(), 1);
    bob1.mls
        .join_welcome(&group, &welcomes[0].welcome, &trust)
        .unwrap();

    let msg = send(&a, &bob_at_a.token, dm.id, &mut bob1, &group, "grüße von B").await;
    match decrypt(&mut alice1, &group, &msg, &trust) {
        Processed::Application {
            sender, plaintext, ..
        } => {
            assert_eq!(sender.user, bob_handle);
            assert_eq!(String::from_utf8(plaintext).unwrap(), "grüße von B");
        }
        other => panic!("unexpected {other:?}"),
    }
    let reply = send(&a, &alice.token, dm.id, &mut alice1, &group, "hi").await;
    assert!(matches!(
        decrypt(&mut bob1, &group, &reply, &trust),
        Processed::Application { .. }
    ));
}

async fn join_guild(srv: &TestServer, owner: &Session, gid: &str, user: &Session) {
    let invite: Value = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/invites"),
            &owner.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/invites/{}", invite["code"].as_str().unwrap()),
            Some(&user.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
}

async fn set_view(
    srv: &TestServer,
    owner: &Session,
    channel: &Channel,
    target: &str,
    kind: &str,
    allow: bool,
) {
    let view = rookla_proto::Permissions::VIEW_CHANNELS.to_string();
    let body = if allow {
        json!({"kind": kind, "allow": view})
    } else {
        json!({"kind": kind, "deny": view})
    };
    let _: Channel = srv
        .ok(
            Method::PUT,
            &format!("/channels/{}/overwrites/{target}", channel.id),
            &owner.token,
            Some(body),
            StatusCode::OK,
        )
        .await;
}

async fn members(srv: &TestServer, token: &str, channel: &Channel) -> Vec<String> {
    let list: Vec<String> = srv
        .ok(
            Method::GET,
            &format!("/channels/{}/mls/members", channel.id),
            token,
            None,
            StatusCode::OK,
        )
        .await;
    list
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn encrypted_guild_channel_follows_permissions(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let keys = server_keys(&[&srv]).await;
    let guild: Value = srv
        .ok(
            Method::POST,
            "/guilds",
            &alice.token,
            Some(json!({"name": "G"})),
            StatusCode::CREATED,
        )
        .await;
    let gid = guild["id"].as_str().unwrap().to_owned();
    join_guild(&srv, &alice, &gid, &bob).await;
    join_guild(&srv, &alice, &gid, &carol).await;
    // A private channel: only Alice (owner) and Bob can see it.
    let channel: Channel = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/channels"),
            &alice.token,
            Some(json!({"name": "secret"})),
            StatusCode::CREATED,
        )
        .await;
    set_view(&srv, &alice, &channel, &gid, "role", false).await;
    set_view(&srv, &alice, &channel, &bob.id, "member", true).await;

    let mut alice1 = device(&srv, &alice, "a").await;
    let mut bob1 = device(&srv, &bob, "b").await;
    let mut carol1 = device(&srv, &carol, "c").await;

    // Only managers can switch it on; voice channels can't be encrypted.
    let path = format!("/channels/{}/encryption", channel.id);
    let (s, _) = srv.call(Method::POST, &path, Some(&bob.token), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let voice: Channel = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/channels"),
            &alice.token,
            Some(json!({"name": "talk", "kind": "voice"})),
            StatusCode::CREATED,
        )
        .await;
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/channels/{}/encryption", voice.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let mut bob_ws = connect(&srv, &bob.token).await;
    let enabled: Channel = srv
        .ok(Method::POST, &path, &alice.token, None, StatusCode::OK)
        .await;
    assert!(enabled.encrypted);
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(
        (ev["t"].as_str(), ev["d"]["encrypted"].as_bool()),
        (Some("CHANNEL_UPDATE"), Some(true))
    );
    let mut expected = vec![alice.handle.clone(), bob.handle.clone()];
    expected.sort();
    let mut got = members(&srv, &alice.token, &channel).await;
    got.sort();
    assert_eq!(got, expected);

    // The group: Alice adds Bob. Carol is no participant.
    let group = channel_group_id(&srv.server_name, channel.id);
    let trust_ab = trust(&[&alice.handle, &bob.handle], &keys);
    let claim: KeysClaimResponse = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/mls/claim", channel.id),
            &alice.token,
            Some(json!({"users": [], "exclude_device": alice1.me})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(claim.key_packages.len(), 1);
    let create = alice1
        .mls
        .create_group(&group, &claim.key_packages, &trust_ab)
        .unwrap();
    // A welcome for someone who can't see the channel is refused.
    let mut forged = create.clone();
    forged.welcome_recipients = vec![carol1.me.clone()];
    let (s, _) = submit(&srv, &alice.token, channel.id, &alice1, &forged).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, body) = submit(&srv, &alice.token, channel.id, &alice1, &create).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    alice1.mls.merge_pending(&group).unwrap();
    let welcomes: Vec<PendingWelcome> = srv
        .ok(
            Method::GET,
            "/users/@me/mls/welcomes",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    bob1.mls
        .join_welcome(&group, &welcomes[0].welcome, &trust_ab)
        .unwrap();

    // Messages reach channel viewers over the guild topic.
    let sent = send(
        &srv,
        &alice.token,
        channel.id,
        &mut alice1,
        &group,
        "hi team",
    )
    .await;
    loop {
        let ev = next_event(&mut bob_ws).await;
        if ev["t"] == "MESSAGE_CREATE" && ev["d"]["id"] == sent.id.to_string() {
            break;
        }
    }
    assert!(matches!(
        decrypt(&mut bob1, &group, &sent, &trust_ab),
        Processed::Application { .. }
    ));
    let (s, _) = srv
        .call(
            Method::GET,
            &format!("/channels/{}/mls", channel.id),
            Some(&carol.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Carol gets access and joins on her own.
    set_view(&srv, &alice, &channel, &carol.id, "member", true).await;
    assert_eq!(members(&srv, &carol.token, &channel).await.len(), 3);
    let trust_all = trust(&[&alice.handle, &bob.handle, &carol.handle], &keys);
    let state: GroupState = srv
        .ok(
            Method::GET,
            &format!("/channels/{}/mls", channel.id),
            &carol.token,
            None,
            StatusCode::OK,
        )
        .await;
    let join = carol1
        .mls
        .join_external(&group, state.group_info.as_ref().unwrap(), &trust_all)
        .unwrap();
    let (s, body) = submit(&srv, &carol.token, channel.id, &carol1, &join).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    carol1.mls.merge_pending(&group).unwrap();
    let log: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/channels/{}/messages?after={}", channel.id, sent.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    for c in [&mut alice1, &mut bob1] {
        assert!(matches!(
            decrypt(c, &group, &log[0], &trust_all),
            Processed::Commit { .. }
        ));
    }

    // Bob loses access: he is no longer a participant, and Alice removes
    // his devices.
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{}/overwrites/{}", channel.id, bob.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = srv
        .call(
            Method::GET,
            &format!("/channels/{}/mls", channel.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(members(&srv, &alice.token, &channel).await.len(), 2);
    let remove = alice1
        .mls
        .remove_members(&group, std::slice::from_ref(&bob1.me))
        .unwrap();
    let (s, body) = submit(&srv, &alice.token, channel.id, &alice1, &remove).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    alice1.mls.merge_pending(&group).unwrap();
    let trust_ac = trust(&[&alice.handle, &carol.handle], &keys);
    let log: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/channels/{}/messages?after={}", channel.id, log[0].id),
            &carol.token,
            None,
            StatusCode::OK,
        )
        .await;
    match decrypt(&mut carol1, &group, &log[0], &trust_ac) {
        Processed::Commit { removed, .. } => assert_eq!(removed, vec![bob1.me.clone()]),
        other => panic!("unexpected {other:?}"),
    }
    let after = send(
        &srv,
        &alice.token,
        channel.id,
        &mut alice1,
        &group,
        "bob is gone",
    )
    .await;
    assert!(matches!(
        decrypt(&mut carol1, &group, &after, &trust_ac),
        Processed::Application { .. }
    ));
    // Bob's old device state can't read it.
    let enc = after.encrypted.as_ref().unwrap();
    assert!(bob1.mls.process(&group, &enc.data, &trust_ab).is_err());
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn old_key_packages_expire(db: PgPool) {
    let pool = db.clone();
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let alice1 = device(&srv, &alice, "Alice laptop").await;
    let mut bob1 = device(&srv, &bob, "Bob phone").await;
    assert!(bob1.device.last_resort_at.is_some());
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle})),
            StatusCode::OK,
        )
        .await;
    let claim = || async {
        let res: KeysClaimResponse = srv
            .ok(
                Method::POST,
                &format!("/channels/{}/mls/claim", dm.id),
                &alice.token,
                Some(json!({"users": [bob.handle], "exclude_device": alice1.me})),
                StatusCode::OK,
            )
            .await;
        res.key_packages
    };
    let devices = || async {
        let list: Vec<Device> = srv
            .ok(
                Method::GET,
                "/users/@me/devices",
                &bob.token,
                None,
                StatusCode::OK,
            )
            .await;
        list.into_iter().next().unwrap()
    };

    // Two months later nothing of Bob's is handed out any more.
    sqlx::query("UPDATE key_packages SET created_at = now() - interval '61 days'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(claim().await.is_empty());
    let mine = devices().await;
    assert_eq!(mine.key_packages, 0);
    assert_eq!(mine.last_resort_at, None);
    // The cleanup deletes the expired one-time packages (both users' three)
    // but keeps the last-resort ones until they are replaced.
    assert_eq!(
        rookla_server::api::e2ee::purge_expired(&srv.state)
            .await
            .unwrap(),
        6
    );

    // Rotating the last-resort package makes Bob reachable again.
    let last = bob1.mls.key_packages(1, true, 0).unwrap().remove(0);
    let _: Device = srv
        .ok(
            Method::POST,
            &format!("/users/@me/devices/{}/key-packages", bob1.device.id),
            &bob.token,
            Some(json!({"last_resort": last})),
            StatusCode::OK,
        )
        .await;
    let claimed = claim().await;
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].key_package, last);
    assert!(devices().await.last_resort_at.is_some());
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn device_lists_say_who_answered(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let _alice1 = device(&srv, &alice, "Alice laptop").await;
    let bob1 = device(&srv, &bob, "Bob phone").await;
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle})),
            StatusCode::OK,
        )
        .await;
    let query = || async {
        let res: KeysQueryResponse = srv
            .ok(
                Method::POST,
                &format!("/channels/{}/mls/devices", dm.id),
                &alice.token,
                Some(json!({"users": []})),
                StatusCode::OK,
            )
            .await;
        res
    };
    let before = query().await;
    assert_eq!(before.devices.len(), 2);
    assert_eq!(before.answered.len(), 2);

    // Bob signs out of his last device: he is still answered for, so
    // members know to remove his old device from the group.
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/users/@me/devices/{}", bob1.device.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let after = query().await;
    assert!(after
        .devices
        .iter()
        .all(|d| d.user.to_string() != bob.handle));
    assert!(after.answered.iter().any(|u| u.to_string() == bob.handle));
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn deleted_encrypted_messages_leave_tombstones(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let keys = server_keys(&[&srv]).await;
    let mut alice1 = device(&srv, &alice, "Alice laptop").await;
    let _bob1 = device(&srv, &bob, "Bob phone").await;
    let trust = trust(&[&alice.handle, &bob.handle], &keys);
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle})),
            StatusCode::OK,
        )
        .await;
    let group = dm_group_id(&srv.server_name, dm.id);
    let claim: KeysClaimResponse = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/mls/claim", dm.id),
            &alice.token,
            Some(json!({"users": [], "exclude_device": alice1.me})),
            StatusCode::OK,
        )
        .await;
    let create = alice1
        .mls
        .create_group(&group, &claim.key_packages, &trust)
        .unwrap();
    let (s, body) = submit(&srv, &alice.token, dm.id, &alice1, &create).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    alice1.mls.merge_pending(&group).unwrap();
    let first = send(&srv, &alice.token, dm.id, &mut alice1, &group, "one").await;
    let second = send(&srv, &alice.token, dm.id, &mut alice1, &group, "two").await;

    let deleted = format!("/channels/{}/mls/deleted", dm.id);
    let list = |after: i64| {
        let path = format!("{deleted}?after={after}");
        let srv = &srv;
        let token = bob.token.clone();
        async move {
            let rows: Vec<Tombstone> = srv
                .ok(Method::GET, &path, &token, None, StatusCode::OK)
                .await;
            rows
        }
    };
    assert!(list(0).await.is_empty());
    for m in [&first, &second] {
        let (s, _) = srv
            .call(
                Method::DELETE,
                &format!("/channels/{}/messages/{}", dm.id, m.id),
                Some(&alice.token),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
    }
    let rows = list(0).await;
    assert_eq!(
        rows.iter().map(|t| t.message_id).collect::<Vec<_>>(),
        vec![first.id, second.id]
    );
    // The cursor skips what a device already saw.
    assert_eq!(list(rows[0].id).await, rows[1..].to_vec());
    // Outsiders can't read them.
    let carol = srv.register_open("carol").await;
    let (s, _) = srv
        .call(Method::GET, &deleted, Some(&carol.token), None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Backed-up copies can be dropped without the backup key.
    let key = rookla_e2ee::BackupKey::from_bytes([3; 32]);
    let backup: BackupInfo = srv
        .ok(
            Method::PUT,
            "/users/@me/backup",
            &bob.token,
            Some(json!({"key_check": key.key_check()})),
            StatusCode::OK,
        )
        .await;
    let entry = |id: Snowflake| json!({"server": srv.server_name, "channel_id": dm.id, "message_id": id, "data": "AAAA"});
    let (s, _) = srv
        .call(
            Method::PUT,
            "/users/@me/backup/entries",
            Some(&bob.token),
            Some(
                json!({"version": backup.version, "entries": [entry(first.id), entry(second.id)]}),
            ),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = srv
        .call(
            Method::DELETE,
            "/users/@me/backup/entries",
            Some(&bob.token),
            Some(
                json!({"server": srv.server_name, "channel_id": dm.id, "message_ids": [first.id]}),
            ),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let entries: Vec<BackupEntry> = srv
        .ok(
            Method::GET,
            &format!(
                "/users/@me/backup/entries?server={}&channel_id={}",
                srv.server_name, dm.id
            ),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        entries.iter().map(|e| e.message_id).collect::<Vec<_>>(),
        vec![second.id]
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn key_rotation_recertifies_devices(db: PgPool) {
    use rookla_proto::e2ee::DeviceCertificate;
    use rookla_server::keys::{RetiredKey, ServerKey};

    let pool = db.clone();
    let srv = spawn(db.clone()).await;
    let alice = srv.register_open("alice").await;
    let client = device(&srv, &alice, "laptop").await;
    let old = ServerKey::from_signing_key(srv.signing_key.clone());
    let cert_of = |pool: PgPool, id: Snowflake| async move {
        let text: String = sqlx::query_scalar("SELECT certificate FROM devices WHERE id = $1")
            .bind(id.0 as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
        serde_json::from_str::<DeviceCertificate>(&text).unwrap()
    };
    let packages = |pool: PgPool| async move {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM key_packages")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert_eq!(
        cert_of(pool.clone(), client.device.id).await.key_id,
        old.key_id()
    );

    // Rotation: the same database behind a new key, the old one retired.
    let retired = RetiredKey {
        key_id: old.key_id().to_owned(),
        public_key: old.public().public_key,
        retired_at: time::OffsetDateTime::now_utc().unix_timestamp(),
    };
    let rotated = common::spawn_full(db.clone(), |_| {}, |k| k.with_retired(vec![retired])).await;
    let doc: WellKnown = reqwest::get(rotated.url("/.well-known/rookla"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(doc.signing_keys.len(), 2);
    assert!(doc.signing_keys[0].retired_at.is_none());
    assert_eq!(doc.signing_keys[1].key_id, old.key_id());
    assert!(doc.signing_keys[1].retired_at.is_some());

    let n = rookla_server::api::e2ee::recertify_devices(&rotated.state)
        .await
        .unwrap();
    assert_eq!(n, 1);
    let fresh = cert_of(pool.clone(), client.device.id).await;
    assert_eq!(fresh.key_id, rotated.state.key.key_id());
    // The new certificate verifies against the new key; the old key
    // packages stay usable because the old key is still published.
    let mut keys = HashMap::new();
    keys.insert(
        alice
            .handle
            .parse::<UserId>()
            .unwrap()
            .server_name()
            .to_owned(),
        doc.signing_keys,
    );
    let mut mls = client.mls;
    mls.set_certificate(fresh, &keys).unwrap();
    assert_eq!(packages(pool.clone()).await, 4);
    // Running it again changes nothing.
    assert_eq!(
        rookla_server::api::e2ee::recertify_devices(&rotated.state)
            .await
            .unwrap(),
        0
    );

    assert_eq!(
        rookla_server::api::e2ee::purge_unverifiable_key_packages(&rotated.state)
            .await
            .unwrap(),
        0
    );

    // Once the old key is revoked, the key packages it certified go.
    let revoked = common::spawn_full(db, |_| {}, |k| k).await;
    assert_eq!(
        rookla_server::api::e2ee::recertify_devices(&revoked.state)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        rookla_server::api::e2ee::purge_unverifiable_key_packages(&revoked.state)
            .await
            .unwrap(),
        4
    );
    assert_eq!(packages(pool).await, 0);
}

/// Commits and key package uploads grow with the group and the
/// ciphersuite, so they get larger body limits than the default 64 KiB.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn mls_endpoints_accept_large_bodies(db: PgPool) {
    let server = spawn(db).await;
    let alice = server.register("alice").await;
    let big = "A".repeat(512 * 1024);

    // Unknown channel and device: the body was read, the handler said no.
    let (status, body) = server
        .call(
            Method::POST,
            "/channels/1/mls/commit",
            Some(&alice.token),
            Some(json!({ "commit": big, "group_info": "x", "device_id": "1" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = server
        .call(
            Method::POST,
            "/users/@me/devices/1/key-packages",
            Some(&alice.token),
            Some(json!({ "key_packages": ["A".repeat(200 * 1024)] })),
        )
        .await;
    assert_ne!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");

    // Other endpoints keep the default.
    let (status, body) = server
        .call(
            Method::PATCH,
            "/users/@me",
            Some(&alice.token),
            Some(json!({ "display_name": big })),
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn parallel_registrations_respect_the_device_limit(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let max = rookla_proto::e2ee::limits::DEVICES_MAX;
    let keys: Vec<String> = (0..max + 10)
        .map(|i| URL_SAFE_NO_PAD.encode([i as u8 + 1; 32]))
        .collect();
    let results = futures_util::future::join_all(keys.iter().enumerate().map(|(i, key)| {
        srv.call(
            Method::POST,
            "/users/@me/devices",
            Some(&alice.token),
            Some(json!({"name": format!("d{i}"), "signature_key": key})),
        )
    }))
    .await;
    let created = results
        .iter()
        .filter(|(s, _)| *s == StatusCode::CREATED)
        .count();
    assert_eq!(created, max);
    let devices: Vec<Device> = srv
        .ok(
            Method::GET,
            "/users/@me/devices",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(devices.len(), max);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn unused_welcomes_are_cleaned_up(db: PgPool) {
    let pool = db.clone();
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let bob1 = device(&srv, &bob, "Bob phone").await;
    let bob2 = device(&srv, &bob, "Bob laptop").await;
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle})),
            StatusCode::OK,
        )
        .await;
    let bob_id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'bob'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let welcome = |id: i64, device: Snowflake, age_days: i32| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO mls_welcome_data (commit_message_id, channel_id, data)
                 VALUES ($1, $2, 'w')",
            )
            .bind(id)
            .bind(dm.id.0 as i64)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO mls_welcomes (id, channel_id, user_id, device_id, commit_message_id, created_at)
                 VALUES ($1, $2, $3, $4, $1, now() - make_interval(days => $5))",
            )
            .bind(id)
            .bind(dm.id.0 as i64)
            .bind(bob_id)
            .bind(device.0 as i64)
            .bind(age_days)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let left = || async {
        sqlx::query_scalar::<_, i64>("SELECT id FROM mls_welcomes ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap()
    };
    welcome(1, bob1.device.id, 0).await;
    welcome(2, bob2.device.id, 0).await;
    welcome(3, bob2.device.id, 181).await;

    // Removing a device takes its welcomes along.
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/users/@me/devices/{}", bob1.device.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(left().await, vec![2, 3]);

    // The cleanup drops old ones and those of devices that are gone.
    welcome(4, bob1.device.id, 0).await;
    rookla_server::api::e2ee::purge_expired(&srv.state)
        .await
        .unwrap();
    assert_eq!(left().await, vec![2]);
    let data: Vec<i64> = sqlx::query_scalar("SELECT commit_message_id FROM mls_welcome_data")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(data, vec![2]);
}

/// A welcome is stored once for all its devices, goes only to devices in
/// the group, and each device can ask for its own.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn welcomes_are_shared_and_filtered(db: PgPool) {
    let pool = db.clone();
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let keys = server_keys(&[&srv]).await;
    let mut alice1 = device(&srv, &alice, "laptop").await;
    let bob1 = device(&srv, &bob, "phone").await;
    let bob2 = device(&srv, &bob, "tablet").await;
    let trust = trust(&[&alice.handle, &bob.handle], &keys);
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle})),
            StatusCode::OK,
        )
        .await;
    let group = dm_group_id(&srv.server_name, dm.id);
    let claim: KeysClaimResponse = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/mls/claim", dm.id),
            &alice.token,
            Some(json!({"users": [], "exclude_device": alice1.me})),
            StatusCode::OK,
        )
        .await;
    let create = alice1
        .mls
        .create_group(&group, &claim.key_packages, &trust)
        .unwrap();

    let mut unknown = create.clone();
    unknown.welcome_recipients[0].device_id = Snowflake(12345);
    let mut padded = create.clone();
    padded.welcome = Some("A".repeat(create.group_info.len() + 25 * 1024));
    for forged in [&unknown, &padded] {
        let (s, body) = submit(&srv, &alice.token, dm.id, &alice1, forged).await;
        assert_eq!(
            (s, body["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_welcome"))
        );
    }
    // Naming a device twice doesn't store it twice.
    let mut twice = create.clone();
    twice
        .welcome_recipients
        .extend(create.welcome_recipients.clone());
    let (s, body) = submit(&srv, &alice.token, dm.id, &alice1, &twice).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let count = |table: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
                "SELECT count(*) FROM {table}"
            )))
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(count("mls_welcomes").await, 2);
    assert_eq!(count("mls_welcome_data").await, 1);

    for client in [&bob1, &bob2] {
        let path = format!("/users/@me/mls/welcomes?device_id={}", client.device.id);
        let mine: Vec<PendingWelcome> = srv
            .ok(Method::GET, &path, &bob.token, None, StatusCode::OK)
            .await;
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].device_id, client.device.id);
        assert_eq!(Some(&mine[0].welcome), create.welcome.as_ref());
        let path = format!("{path}&after={}", mine[0].id);
        let rest: Vec<PendingWelcome> = srv
            .ok(Method::GET, &path, &bob.token, None, StatusCode::OK)
            .await;
        assert!(rest.is_empty());
        let (s, _) = srv
            .call(
                Method::DELETE,
                &format!("/users/@me/mls/welcomes/{}", mine[0].id),
                Some(&bob.token),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
    }
    assert_eq!(count("mls_welcome_data").await, 0);
}

/// Without READ_HISTORY a member still gets the commits, but no messages.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn commits_need_no_history_permission(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let keys = server_keys(&[&srv]).await;
    let mut alice1 = device(&srv, &alice, "laptop").await;
    let (gid, channel) = encrypted_channel(&srv, &alice).await;
    join_guild(&srv, &alice, &gid, &bob).await;
    let _: Channel = srv
        .ok(
            Method::PUT,
            &format!("/channels/{}/overwrites/{gid}", channel.id),
            &alice.token,
            Some(json!({
                "kind": "role",
                "deny": rookla_proto::Permissions::READ_HISTORY.to_string(),
            })),
            StatusCode::OK,
        )
        .await;
    let group = channel_group_id(&srv.server_name, channel.id);
    let trust = trust(&[&alice.handle, &bob.handle], &keys);
    let create = alice1.mls.create_group(&group, &[], &trust).unwrap();
    let (s, body) = submit(&srv, &alice.token, channel.id, &alice1, &create).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    alice1.mls.merge_pending(&group).unwrap();
    send(&srv, &alice.token, channel.id, &mut alice1, &group, "hi").await;

    let (s, _) = srv
        .call(
            Method::GET,
            &format!("/channels/{}/messages?after=0", channel.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let path = format!("/channels/{}/mls/commits?after=0", channel.id);
    let commits: Vec<Message> = srv
        .ok(Method::GET, &path, &bob.token, None, StatusCode::OK)
        .await;
    assert_eq!(commits.len(), 1);
    assert_eq!(
        commits[0].encrypted.as_ref().unwrap().kind,
        EncryptedKind::Commit
    );
    for (epoch, count) in [(0, 1), (1, 0)] {
        let found: Vec<Message> = srv
            .ok(
                Method::GET,
                &format!("{path}&epoch={epoch}"),
                &bob.token,
                None,
                StatusCode::OK,
            )
            .await;
        assert_eq!(found.len(), count);
    }
    // Hidden like the channel itself.
    set_view(&srv, &alice, &channel, &gid, "role", false).await;
    let (s, _) = srv.call(Method::GET, &path, Some(&bob.token), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// Lets someone see a guild's channels at `srv` without joining through an
/// invite. Users of other servers get their local row this way.
async fn add_member(db: &PgPool, gid: &str, id: i64, name: &str, home: Option<&str>) {
    sqlx::query(
        "INSERT INTO users (id, username, home_server, display_name) VALUES ($1, $2, $3, $2)",
    )
    .bind(id)
    .bind(name)
    .bind(home)
    .execute(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO members (guild_id, user_id) VALUES ($1, $2)")
        .bind(gid.parse::<i64>().unwrap())
        .bind(id)
        .execute(db)
        .await
        .unwrap();
}

/// A guild with an encrypted channel.
async fn encrypted_channel(srv: &TestServer, owner: &Session) -> (String, Channel) {
    let guild: Value = srv
        .ok(
            Method::POST,
            "/guilds",
            &owner.token,
            Some(json!({"name": "G"})),
            StatusCode::CREATED,
        )
        .await;
    let gid = guild["id"].as_str().unwrap().to_owned();
    let channel: Channel = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/channels"),
            &owner.token,
            Some(json!({"name": "secret"})),
            StatusCode::CREATED,
        )
        .await;
    let channel: Channel = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/encryption", channel.id),
            &owner.token,
            None,
            StatusCode::OK,
        )
        .await;
    (gid, channel)
}

/// A server accepts only so many users per key request: the hosting server
/// has to split larger lists.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn many_users_of_one_remote_server(db: PgPool) {
    let db_b = second_database(&db, "many").await;
    let a = spawn(db.clone()).await;
    let b = spawn(db_b).await;
    let alice = a.register("alice").await;
    let (gid, channel) = encrypted_channel(&a, &alice).await;
    let count = rookla_proto::e2ee::limits::USERS_PER_QUERY + 2;
    for i in 0..count {
        let name = format!("user{i}");
        let user = b.register(&name).await;
        device(&b, &user, "phone").await;
        add_member(&db, &gid, 1000 + i as i64, &name, Some(&b.server_name)).await;
    }

    let queried: KeysQueryResponse = a
        .ok(
            Method::POST,
            &format!("/channels/{}/mls/devices", channel.id),
            &alice.token,
            Some(json!({"users": []})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(queried.devices.len(), count);
    // Alice has no device, but her list is complete too.
    assert_eq!(queried.answered.len(), count + 1);
    let claimed: KeysClaimResponse = a
        .ok(
            Method::POST,
            &format!("/channels/{}/mls/claim", channel.id),
            &alice.token,
            Some(json!({"users": []})),
            StatusCode::OK,
        )
        .await;
    let users: std::collections::HashSet<_> =
        claimed.key_packages.iter().map(|k| &k.user).collect();
    assert_eq!(users.len(), count);
}

/// Servers that accept connections but never answer don't add up to a
/// timeout of the whole request, and the others' devices are still listed.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn silent_servers_dont_block_key_queries(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let alice = srv.register("alice").await;
    device(&srv, &alice, "laptop").await;
    let (gid, channel) = encrypted_channel(&srv, &alice).await;
    let mut silent = Vec::new();
    for i in 0..4 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let name = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        add_member(&db, &gid, 1000 + i, "bob", Some(&name)).await;
        silent.push(listener);
    }
    let started = std::time::Instant::now();
    let res: KeysQueryResponse = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/mls/devices", channel.id),
            &alice.token,
            Some(json!({"users": []})),
            StatusCode::OK,
        )
        .await;
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    assert_eq!(res.devices.len(), 1);
    assert_eq!(res.answered.len(), 1);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn parallel_uploads_respect_the_key_package_limit(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let alice = srv.register("alice").await;
    let mut client = device(&srv, &alice, "laptop").await;
    let max = rookla_proto::e2ee::limits::KEY_PACKAGES_MAX as i64;
    // Leave room for one more upload of five.
    sqlx::query(
        "INSERT INTO key_packages (device_id, data) SELECT $1, 'x' FROM generate_series(1, $2)",
    )
    .bind(client.device.id.to_string().parse::<i64>().unwrap())
    .bind(max - 3 - 5)
    .execute(&db)
    .await
    .unwrap();
    let uploads: Vec<Value> = (0..4)
        .map(|_| {
            json!({
                "key_packages": client.mls.key_packages(5, false, 0).unwrap(),
                "last_resort": client.mls.key_packages(1, true, 0).unwrap()[0],
            })
        })
        .collect();
    let path = format!("/users/@me/devices/{}/key-packages", client.device.id);
    let results = futures_util::future::join_all(
        uploads
            .into_iter()
            .map(|body| srv.call(Method::POST, &path, Some(&alice.token), Some(body))),
    )
    .await;
    let accepted = results.iter().filter(|(s, _)| *s == StatusCode::OK).count();
    assert_eq!(accepted, 1, "{results:?}");
    assert!(results
        .iter()
        .all(|(s, _)| *s == StatusCode::OK || *s == StatusCode::BAD_REQUEST));
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM key_packages WHERE NOT last_resort")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(stored, max);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn key_backup_quota(db: PgPool) {
    let srv = spawn_with(db.clone(), |c| c.uploads.backup_quota = Some(10_000)).await;
    let alice = srv.register("alice").await;
    let (srv, alice) = (&srv, &alice);
    let start = |replaces: Option<Snowflake>| async move {
        let backup: BackupInfo = srv
            .ok(
                Method::PUT,
                "/users/@me/backup",
                &alice.token,
                Some(json!({"key_check": rookla_e2ee::BackupKey::from_bytes([3; 32]).key_check(), "replaces": replaces})),
                StatusCode::OK,
            )
            .await;
        backup.version
    };
    let version = start(None).await;
    let put = |version: Snowflake, entries: Vec<(&'static str, usize)>| {
        let entries: Vec<Value> = entries
            .into_iter()
            .map(|(id, size)| {
                json!({"server": "a.test", "channel_id": "5", "message_id": id,
                       "data": "A".repeat(size)})
            })
            .collect();
        let token = &alice.token;
        async move {
            let (status, body) = srv
                .call(
                    Method::PUT,
                    "/users/@me/backup/entries",
                    Some(token),
                    Some(json!({"version": version, "entries": entries})),
                )
                .await;
            (status, body["code"].as_str().unwrap_or("").to_owned())
        }
    };
    // The counter always matches the entries.
    let size = || async {
        let (counted, actual): (i64, i64) = sqlx::query_as(
            "SELECT b.bytes, (SELECT COALESCE(sum(octet_length(data) + octet_length(server) + 100), 0)
                              FROM backup_entries e WHERE e.user_id = b.user_id)::BIGINT
             FROM key_backups b",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(counted, actual);
        counted
    };
    let ok = (StatusCode::NO_CONTENT, String::new());
    let full = (StatusCode::CONFLICT, "backup_full".to_owned());

    assert_eq!(put(version, vec![("1", 4000), ("2", 4000)]).await, ok);
    assert_eq!(size().await, 8212);
    // Too much: nothing of the batch is stored.
    assert_eq!(put(version, vec![("3", 100), ("4", 4000)]).await, full);
    assert_eq!(size().await, 8212);
    // Replacing an entry counts the difference, also twice in one batch.
    assert_eq!(put(version, vec![("1", 4500), ("1", 5000)]).await, ok);
    assert_eq!(size().await, 9212);
    assert_eq!(put(version, vec![("1", 1000)]).await, ok);
    assert_eq!(size().await, 5212);

    // Uploads at the same time can't share the free space.
    let results = futures_util::future::join_all(
        ["5", "6", "7", "8"].map(|id| put(version, vec![(id, 4000)])),
    )
    .await;
    assert_eq!(results.iter().filter(|r| **r == ok).count(), 1);
    assert_eq!(size().await, 9318);

    // Deleting entries makes room, unknown ones don't.
    let (s, _) = srv
        .call(
            Method::DELETE,
            "/users/@me/backup/entries",
            Some(&alice.token),
            Some(json!({"server": "a.test", "channel_id": "5", "message_ids": ["2", "99"]})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(size().await, 5212);

    // So does a new backup.
    let version = start(Some(version)).await;
    assert_eq!(size().await, 0);
    assert_eq!(put(version, vec![("1", 9000)]).await, ok);
}

/// Commits that don't fit the group are refused, and a device that keeps
/// sending them is stopped.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn forged_commits_are_refused(db: PgPool) {
    let srv = spawn_with(db, |c| c.limits.enabled = true).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let keys = server_keys(&[&srv]).await;
    let mut alice1 = device(&srv, &alice, "laptop").await;
    let mut bob1 = device(&srv, &bob, "phone").await;
    let trust = trust(&[&alice.handle, &bob.handle], &keys);
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle})),
            StatusCode::OK,
        )
        .await;
    let group = dm_group_id(&srv.server_name, dm.id);
    let flip = |data: &str, from_end: usize| {
        let mut bytes = URL_SAFE_NO_PAD.decode(data).unwrap();
        let at = bytes.len() - from_end;
        bytes[at] ^= 1;
        URL_SAFE_NO_PAD.encode(bytes)
    };
    let code = |(status, body): (StatusCode, Value)| {
        (status, body["code"].as_str().unwrap_or_default().to_owned())
    };
    let invalid = (StatusCode::BAD_REQUEST, "invalid_commit".to_owned());

    let create = alice1.mls.create_group(&group, &[], &trust).unwrap();
    let mut broken = create.clone();
    broken.group_info = flip(&create.group_info, 10);
    let answer = submit(&srv, &alice.token, dm.id, &alice1, &broken).await;
    assert_eq!(code(answer), invalid);
    let (s, body) = submit(&srv, &alice.token, dm.id, &alice1, &create).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    alice1.mls.merge_pending(&group).unwrap();

    let join = bob1
        .mls
        .join_external(&group, &create.group_info, &trust)
        .unwrap();
    // An encrypted commit (as apps up to 0.1.7 send them) can't be checked.
    let mut framing = vec![0, 1, 0, 2]; // MLS 1.0, PrivateMessage
    framing.push(group.len() as u8);
    framing.extend_from_slice(&group);
    framing.extend_from_slice(&1u64.to_be_bytes());
    framing.push(3); // commit
    framing.push(0); // no authenticated data
    framing.extend_from_slice(&[4, 1, 2, 3, 4]); // sender data
    framing.extend_from_slice(&[4, 1, 2, 3, 4]); // ciphertext
    let mut encrypted = join.clone();
    encrypted.commit = URL_SAFE_NO_PAD.encode(framing);
    let answer = submit(&srv, &bob.token, dm.id, &bob1, &encrypted).await;
    assert_eq!(
        code(answer),
        (StatusCode::BAD_REQUEST, "unsigned_commit".to_owned())
    );
    // Someone else's commit, even a sound one.
    let answer = submit(&srv, &alice.token, dm.id, &alice1, &join).await;
    assert_eq!(code(answer), invalid);
    // The signature is followed by the confirmation tag (33 bytes).
    let mut broken = join.clone();
    broken.commit = flip(&join.commit, 33 + 10);
    let answer = submit(&srv, &bob.token, dm.id, &bob1, &broken).await;
    assert_eq!(code(answer), invalid);
    // A group of Bob's own with the same id, at the right epoch.
    let mut other = device(&srv, &bob, "tablet").await;
    other.mls.create_group(&group, &[], &trust).unwrap();
    other.mls.merge_pending(&group).unwrap();
    let packages = bob1.mls.key_packages(1, false, 0).unwrap();
    let claimed = rookla_proto::e2ee::ClaimedKeyPackage {
        user: bob1.me.user.clone(),
        device_id: bob1.me.device_id,
        certificate: bob1.device.certificate.clone(),
        key_package: packages[0].clone(),
    };
    let own = other.mls.add_members(&group, &[claimed], &trust).unwrap();
    for _ in 0..5 {
        let answer = submit(&srv, &bob.token, dm.id, &other, &own).await;
        assert_eq!(code(answer), invalid);
    }
    let (s, _) = submit(&srv, &bob.token, dm.id, &other, &own).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);

    // Nothing of it was stored, and Bob's other device isn't blocked.
    let state: GroupState = srv
        .ok(
            Method::GET,
            &format!("/channels/{}/mls", dm.id),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(state.epoch, Some(1));
    assert_eq!(
        state.group_info.as_deref(),
        Some(create.group_info.as_str())
    );
    let (s, body) = submit(&srv, &bob.token, dm.id, &bob1, &join).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    bob1.mls.merge_pending(&group).unwrap();
    alice1.mls.process(&group, &join.commit, &trust).unwrap();
}
