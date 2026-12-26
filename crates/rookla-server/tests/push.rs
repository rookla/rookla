//! Push notifications: device registration, who gets notified, delivery
//! through a (fake) push gateway and UnifiedPush endpoint, federation.

mod common;

use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use common::{second_database, spawn_with, Session, TestServer};
use reqwest::{Method, StatusCode};
use ring::agreement::{EphemeralPrivateKey, ECDH_P256};
use ring::rand::SystemRandom;
use rookla_proto::api::{Channel, GuildDetail, Invite};
use rookla_proto::push::{
    GatewayPushRequest, PushDevice, PushEvent, PushNotification, PushUrgency,
};
use rookla_server::config::Config;
use rookla_server::push::PushConfig;
use serde_json::json;
use sqlx::PgPool;

type Shared = (Arc<Mutex<Vec<Recorded>>>, Arc<AtomicU16>);

#[derive(Clone, Debug)]
struct Recorded {
    path: String,
    headers: HeaderMap,
    body: Vec<u8>,
}

/// A fake push gateway (`/v1/push`) and UnifiedPush distributor
/// (`/up/...`) that records requests and answers with `status`.
#[derive(Clone)]
struct PushService {
    url: String,
    seen: Arc<Mutex<Vec<Recorded>>>,
    status: Arc<AtomicU16>,
}

impl PushService {
    async fn start() -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let status = Arc::new(AtomicU16::new(200));
        let shared = (seen.clone(), status.clone());
        async fn record(
            State((seen, status)): State<Shared>,
            uri: axum::http::Uri,
            headers: HeaderMap,
            body: Bytes,
        ) -> StatusCode {
            seen.lock().unwrap().push(Recorded {
                path: uri.path().to_owned(),
                headers,
                body: body.to_vec(),
            });
            StatusCode::from_u16(status.load(Ordering::SeqCst)).unwrap()
        }
        let app = axum::Router::new()
            .route("/v1/push", post(record))
            .route("/up/{id}", post(record))
            .with_state(shared);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, seen, status }
    }

    fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    /// Waits until request number `n` (1-based) arrived and returns it.
    async fn nth(&self, n: usize) -> Recorded {
        for _ in 0..100 {
            if let Some(r) = self.seen.lock().unwrap().get(n - 1) {
                return r.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("push {n} never arrived");
    }

    /// Asserts that nothing beyond the first `n` requests arrives.
    async fn assert_quiet(&self, n: usize) {
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(self.count(), n, "unexpected push");
    }
}

/// A device's private key and auth secret.
struct DeviceKeys {
    private: EphemeralPrivateKey,
    auth: [u8; 16],
}

impl DeviceKeys {
    fn decrypt(self, body: &[u8]) -> PushNotification {
        let plain = rookla_server::push::webpush::decrypt(self.private, &self.auth, body).unwrap();
        serde_json::from_slice(&plain).unwrap()
    }
}

/// Registers a device and returns its keys (one decryption each).
async fn register_device(
    srv: &TestServer,
    user: &Session,
    kind: &str,
    endpoint: &str,
) -> (PushDevice, DeviceKeys) {
    let private = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new()).unwrap();
    let public = private.compute_public_key().unwrap();
    let auth: [u8; 16] = rand_bytes();
    let (status, body) = srv
        .call(
            Method::POST,
            "/users/@me/push-devices",
            Some(&user.token),
            Some(json!({
                "kind": kind,
                "endpoint": endpoint,
                "p256dh": URL_SAFE_NO_PAD.encode(public.as_ref()),
                "auth": URL_SAFE_NO_PAD.encode(auth),
            })),
        )
        .await;
    assert!(status.is_success(), "{body}");
    (
        serde_json::from_value(body).unwrap(),
        DeviceKeys { private, auth },
    )
}

fn rand_bytes() -> [u8; 16] {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).unwrap();
    b
}

fn with_push(service: &PushService) -> impl FnOnce(&mut Config) + '_ {
    move |c: &mut Config| {
        c.push = PushConfig {
            gateway: Some(service.url.clone()),
            unifiedpush: true,
        }
    }
}

fn gateway_request(r: &Recorded) -> (GatewayPushRequest, Vec<u8>) {
    assert_eq!(r.path, "/v1/push");
    let req: GatewayPushRequest = serde_json::from_slice(&r.body).unwrap();
    let payload = URL_SAFE_NO_PAD.decode(&req.payload).unwrap();
    (req, payload)
}

async fn send(srv: &TestServer, user: &Session, channel: impl std::fmt::Display, content: &str) {
    let (status, body) = srv
        .call(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            Some(&user.token),
            Some(json!({ "content": content })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

async fn open_dm(srv: &TestServer, from: &Session, to: &Session) -> Channel {
    srv.ok(
        Method::POST,
        "/users/@me/channels",
        &from.token,
        Some(json!({"recipient": to.handle, "encrypted": false})),
        StatusCode::OK,
    )
    .await
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn devices_are_registered_per_session(db: PgPool) {
    let service = PushService::start().await;
    // Push is off by default: nothing can be registered.
    let off = common::spawn(db.clone()).await;
    let carol = off.register("carol").await;
    let (s, body) = off
        .call(
            Method::POST,
            "/users/@me/push-devices",
            Some(&carol.token),
            Some(json!({"kind":"fcm","endpoint":"t","p256dh":"AA","auth":"AA"})),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("push_unavailable"))
    );

    let db_b = second_database(&db, "b").await;
    let srv = spawn_with(db_b, with_push(&service)).await;
    let alice = srv.register("alice").await;
    let key = URL_SAFE_NO_PAD.encode([4u8; 65]);
    for (kind, endpoint, p256dh, auth, code) in [
        ("fcm", "tok", "AAAA", "AAAA", "invalid_keys"),
        (
            "fcm",
            "",
            key.as_str(),
            "AAAAAAAAAAAAAAAAAAAAAA",
            "invalid_endpoint",
        ),
        (
            "unifiedpush",
            "ftp://x.example/up",
            key.as_str(),
            "AAAAAAAAAAAAAAAAAAAAAA",
            "invalid_endpoint",
        ),
    ] {
        let (s, body) = srv
            .call(
                Method::POST,
                "/users/@me/push-devices",
                Some(&alice.token),
                Some(json!({"kind":kind,"endpoint":endpoint,"p256dh":p256dh,"auth":auth})),
            )
            .await;
        assert_eq!(
            (s, body["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some(code))
        );
    }

    let (first, _) = register_device(&srv, &alice, "fcm", "token-1").await;
    // The same endpoint again is the same device with new keys.
    let (again, _) = register_device(&srv, &alice, "fcm", "token-1").await;
    assert_eq!(first.id, again.id);
    let up = format!("{}/up/alice", service.url);
    let (second, _) = register_device(&srv, &alice, "unifiedpush", &up).await;
    let listed: Vec<PushDevice> = srv
        .ok(
            Method::GET,
            "/users/@me/push-devices",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|d| d.current));

    // An endpoint moves with the account that registered it last.
    let bob = srv.register("bob").await;
    register_device(&srv, &bob, "fcm", "token-1").await;
    let listed: Vec<PushDevice> = srv
        .ok(
            Method::GET,
            "/users/@me/push-devices",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        listed.iter().map(|d| d.id).collect::<Vec<_>>(),
        vec![second.id]
    );

    // Others can't delete it; the owner can.
    let path = format!("/users/@me/push-devices/{}", second.id);
    let (s, _) = srv
        .call(Method::DELETE, &path, Some(&bob.token), None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = srv
        .call(Method::DELETE, &path, Some(&alice.token), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // At most ten devices per user.
    for i in 0..rookla_server::push::DEVICES_MAX {
        register_device(&srv, &alice, "fcm", &format!("many-{i}")).await;
    }
    let (s, body) = srv
        .call(
            Method::POST,
            "/users/@me/push-devices",
            Some(&alice.token),
            Some(json!({"kind":"fcm","endpoint":"one-more","p256dh":key,"auth":"AAAAAAAAAAAAAAAAAAAAAA"})),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("too_many_devices"))
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn devices_move_their_endpoint_without_a_session(db: PgPool) {
    let service = PushService::start().await;
    let srv = spawn_with(db, with_push(&service)).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let (device, old) = register_device(&srv, &bob, "fcm", "old-token").await;
    let private = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new()).unwrap();
    let public = private.compute_public_key().unwrap();
    let auth = rand_bytes();
    let request = |secret: &[u8], endpoint: &str| {
        json!({
            "endpoint": "old-token",
            "auth": URL_SAFE_NO_PAD.encode(secret),
            "new": {
                "kind": "fcm",
                "endpoint": endpoint,
                "p256dh": URL_SAFE_NO_PAD.encode(public.as_ref()),
                "auth": URL_SAFE_NO_PAD.encode(auth),
            },
        })
    };
    let put = |body| srv.call(Method::PUT, "/push-devices/endpoint", None, Some(body));

    // Knowing the endpoint (as the push gateway does) isn't enough.
    let (s, _) = put(request(&[0; 16], "new-token")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, body) = put(request(&old.auth, "")).await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_endpoint"))
    );
    let (s, _) = put(request(&old.auth, "new-token")).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = put(request(&old.auth, "newer-token")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let list: Vec<PushDevice> = srv
        .ok(
            Method::GET,
            "/users/@me/push-devices",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(list.iter().map(|d| d.id).collect::<Vec<_>>(), [device.id]);
    let dm = open_dm(&srv, &alice, &bob).await;
    send(&srv, &alice, dm.id, "still there?").await;
    let (req, payload) = gateway_request(&service.nth(1).await);
    assert_eq!(req.token, "new-token");
    let n = DeviceKeys { private, auth }.decrypt(&payload);
    assert_eq!(n.body.as_deref(), Some("still there?"));
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn dm_messages_go_through_the_gateway(db: PgPool) {
    let service = PushService::start().await;
    let srv = spawn_with(db, with_push(&service)).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let (_, keys) = register_device(&srv, &bob, "fcm", "bob-phone").await;
    let dm = open_dm(&srv, &alice, &bob).await;

    send(&srv, &alice, dm.id, &format!("hi <@{}>!", bob.id)).await;
    let (req, payload) = gateway_request(&service.nth(1).await);
    assert_eq!(req.token, "bob-phone");
    assert_eq!(req.urgency, PushUrgency::High);
    let n = keys.decrypt(&payload);
    assert_eq!(n.event, PushEvent::Message);
    assert_eq!(n.server, srv.server_name);
    assert_eq!(n.channel_id, dm.id);
    assert_eq!(n.guild_id, None);
    assert_eq!(n.author.id.to_string(), alice.handle);
    assert_eq!(n.body.as_deref(), Some("hi @bob!"));
    assert!(n.mention);

    // Nobody is notified of their own messages.
    send(&srv, &bob, dm.id, "hello").await;
    service.assert_quiet(1).await;

    // A muted DM stays silent.
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/users/@me/notification-settings/{}", dm.id),
            Some(&bob.token),
            Some(json!({"level": null, "muted": true})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    send(&srv, &alice, dm.id, "anyone?").await;
    service.assert_quiet(1).await;
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn guild_pushes_follow_notification_levels(db: PgPool) {
    let service = PushService::start().await;
    let srv = spawn_with(db, with_push(&service)).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let guild: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &alice.token,
            Some(json!({"name":"Place"})),
            StatusCode::CREATED,
        )
        .await;
    let general = guild.channels[0].id;
    let invite: Invite = srv
        .ok(
            Method::POST,
            &format!("/guilds/{}/invites", guild.guild.id),
            &alice.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;
    let _: GuildDetail = srv
        .ok(
            Method::POST,
            &format!("/invites/{}", invite.code),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    let endpoint = format!("{}/up/bob", service.url);
    let (_, keys) = register_device(&srv, &bob, "unifiedpush", &endpoint).await;

    // Default level in guilds: mentions only.
    send(&srv, &alice, general, "hello all").await;
    service.assert_quiet(0).await;
    // Only members are named, not just anyone with an account here.
    let stranger = srv.register("stranger").await;
    let text = format!("hey <@{}> <@{}>", bob.id, stranger.id);
    send(&srv, &alice, general, &text).await;
    let r = service.nth(1).await;
    assert_eq!(r.path, "/up/bob");
    assert_eq!(r.headers["content-encoding"], "aes128gcm");
    assert_eq!(r.headers["urgency"], "high");
    let n = keys.decrypt(&r.body);
    let expected = format!("hey @bob <@{}>", stranger.id);
    assert_eq!(n.body, Some(expected));
    assert_eq!(n.guild_id, Some(guild.guild.id));
    assert_eq!(n.guild_name.as_deref(), Some("Place"));
    assert!(n.channel_name.is_some());
    assert!(n.mention);

    // "All messages" on the channel: plain messages too, at normal urgency.
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/users/@me/notification-settings/{general}"),
            Some(&bob.token),
            Some(json!({"level": "all", "muted": false})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (_, keys) = register_device(&srv, &bob, "unifiedpush", &endpoint).await;
    send(&srv, &alice, general, "news").await;
    let r = service.nth(2).await;
    assert_eq!(r.headers["urgency"], "normal");
    let n = keys.decrypt(&r.body);
    assert_eq!(n.body.as_deref(), Some("news"));
    assert!(!n.mention);

    // Muting the guild silences even mentions.
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/users/@me/notification-settings/{}", guild.guild.id),
            Some(&bob.token),
            Some(json!({"level": null, "muted": true})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    send(&srv, &alice, general, &format!("<@{}> wake up", bob.id)).await;
    service.assert_quiet(2).await;

    // Blocked authors don't reach the phone.
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/users/@me/notification-settings/{}", guild.guild.id),
            Some(&bob.token),
            Some(json!({"level": null, "muted": false})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/users/@me/blocks/{}", alice.handle),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    send(&srv, &alice, general, &format!("<@{}> hello?", bob.id)).await;
    service.assert_quiet(2).await;
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn stale_devices_get_no_pushes(db: PgPool) {
    let service = PushService::start().await;
    let srv = spawn_with(db, with_push(&service)).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let dm = open_dm(&srv, &alice, &bob).await;

    // The gateway reports the token as gone: the device is forgotten.
    register_device(&srv, &bob, "fcm", "old-phone").await;
    service.status.store(410, Ordering::SeqCst);
    send(&srv, &alice, dm.id, "one").await;
    service.nth(1).await;
    service.status.store(200, Ordering::SeqCst);
    for _ in 0..50 {
        let listed: Vec<PushDevice> = srv
            .ok(
                Method::GET,
                "/users/@me/push-devices",
                &bob.token,
                None,
                StatusCode::OK,
            )
            .await;
        if listed.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    send(&srv, &alice, dm.id, "two").await;
    service.assert_quiet(1).await;

    // A device of a session that logged out gets nothing.
    let (s, body) = srv
        .call(
            Method::POST,
            "/auth/login",
            None,
            Some(json!({"username":"bob","password":"hunter2hunter2"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let session = Session {
        token: body["access_token"].as_str().unwrap().to_owned(),
        refresh: body["refresh_token"].as_str().unwrap().to_owned(),
        id: bob.id.clone(),
        handle: bob.handle.clone(),
    };
    register_device(&srv, &session, "fcm", "new-phone").await;
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/logout",
            None,
            Some(json!({"refresh_token": session.refresh})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    send(&srv, &alice, dm.id, "three").await;
    service.assert_quiet(1).await;
    assert_eq!(
        rookla_server::push::purge_stale(&srv.state.db)
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn remote_users_are_pushed_by_their_home_server(db: PgPool) {
    let service = PushService::start().await;
    let db_b = second_database(&db, "b").await;
    let a = spawn_with(db, with_push(&service)).await;
    let b = spawn_with(db_b, with_push(&service)).await;
    let alice = a.register_open("alice").await;
    let bob = b.register_open("bob").await;
    let (_, keys) = register_device(&b, &bob, "fcm", "bob-at-b").await;

    // The DM lives on A; A asks B to notify Bob.
    let dm = open_dm(&a, &alice, &bob).await;
    send(&a, &alice, dm.id, "over here").await;
    let (req, payload) = gateway_request(&service.nth(1).await);
    assert_eq!(req.token, "bob-at-b");
    let n = keys.decrypt(&payload);
    assert_eq!(n.server, a.server_name);
    assert_eq!(n.channel_id, dm.id);
    assert_eq!(n.body.as_deref(), Some("over here"));
    assert_eq!(n.author.id.to_string(), alice.handle);

    // Devices register at the home server only.
    let token: rookla_proto::federation::FederationTokenResponse = b
        .ok(
            Method::POST,
            "/federation/token",
            &bob.token,
            Some(json!({ "audience": a.server_name })),
            StatusCode::OK,
        )
        .await;
    let (s, body) = a
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(json!({ "token": token.token })),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let bob_at_a = Session {
        token: body["access_token"].as_str().unwrap().to_owned(),
        refresh: body["refresh_token"].as_str().unwrap().to_owned(),
        id: body["user"]["id"].as_str().unwrap().to_owned(),
        handle: bob.handle.clone(),
    };
    let key = URL_SAFE_NO_PAD.encode([4u8; 65]);
    let (s, body) = a
        .call(
            Method::POST,
            "/users/@me/push-devices",
            Some(&bob_at_a.token),
            Some(json!({"kind":"fcm","endpoint":"x","p256dh":key,"auth":"AAAAAAAAAAAAAAAAAAAAAA"})),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("not_home_server"))
    );

    // B can't be reached: Bob's client connected to A learns that the
    // push for this message won't come.
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as Ws;
    let (mut ws, _) = tokio_tungstenite::connect_async(a.ws_url()).await.unwrap();
    ws.send(Ws::text(
        json!({"op":"identify","d":{"token":bob_at_a.token}}).to_string(),
    ))
    .await
    .unwrap();
    sqlx::query("UPDATE users SET home_server = '127.0.0.1:1' WHERE id = $1")
        .bind(bob_at_a.id.parse::<i64>().unwrap())
        .execute(&a.state.db)
        .await
        .unwrap();
    send(&a, &alice, dm.id, "anyone?").await;
    let event = loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timed out waiting for PUSH_UNDELIVERED")
            .unwrap()
            .unwrap();
        if let Ws::Text(text) = msg {
            let event: serde_json::Value = serde_json::from_str(&text).unwrap();
            if event["t"] == "PUSH_UNDELIVERED" {
                break event["d"].clone();
            }
        }
    };
    assert_eq!(event["event"], "message");
    assert_eq!(event["channel_id"], dm.id.to_string());
    assert!(event["message_id"].is_string());
}

/// Devices of ended sessions don't count towards the limit, and a push to a
/// UnifiedPush endpoint has one content type.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn ended_sessions_leave_room_for_devices(db: PgPool) {
    let service = PushService::start().await;
    let srv = spawn_with(db, with_push(&service)).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    for i in 0..rookla_server::push::DEVICES_MAX {
        register_device(&srv, &bob, "fcm", &format!("old-{i}")).await;
    }
    sqlx::query("UPDATE push_devices SET session_id = 1")
        .execute(&srv.state.db)
        .await
        .unwrap();
    let up = format!("{}/up/bob", service.url);
    register_device(&srv, &bob, "unifiedpush", &up).await;

    let dm = open_dm(&srv, &alice, &bob).await;
    send(&srv, &alice, dm.id, "hi").await;
    let push = service.nth(1).await;
    let types: Vec<_> = push.headers.get_all("content-type").iter().collect();
    assert_eq!(types, ["application/octet-stream"]);
}
