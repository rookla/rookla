//! Voice channels against a mock LiveKit RoomService.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use rookla_proto::api::{Channel, ChannelKind, GuildDetail, Invite};
use rookla_proto::voice::VoiceJoinResponse;
use rookla_server::voice::livekit::{sign, verify};
use rookla_server::voice::VoiceConfig;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::Message as Ws;

use common::{spawn, spawn_with, Session, TestServer};

const KEY: &str = "devkey";
const SECRET: &str = "a-test-secret-that-is-long-enough-for-livekit";

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

type Answers = std::collections::HashMap<(String, String), Vec<Value>>;

/// Records every RoomService call as (method, body).
#[derive(Clone, Default)]
struct Mock {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    /// Answers to list calls other than "nobody", by method and room; each
    /// is used once, the last one for good.
    lists: Arc<Mutex<Answers>>,
}

impl Mock {
    fn answer(&self, method: &str, room: &str, answers: &[Value]) {
        self.lists
            .lock()
            .unwrap()
            .insert((method.to_owned(), room.to_owned()), answers.to_vec());
    }

    async fn spawn() -> (Self, String) {
        let mock = Self::default();
        let app = Router::new()
            .route("/twirp/livekit.RoomService/{method}", post(handle))
            .with_state(mock.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (mock, format!("http://{addr}"))
    }

    /// Waits until a call matching `pred` was recorded.
    async fn wait_for(&self, method: &str, pred: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..100 {
            if let Some((_, body)) = self
                .calls
                .lock()
                .unwrap()
                .iter()
                .find(|(m, b)| m == method && pred(b))
            {
                return body.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no {method} call: {:?}", self.calls.lock().unwrap());
    }
}

async fn handle(
    State(mock): State<Mock>,
    Path(method): Path<String>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    let auth = headers["authorization"].to_str().unwrap();
    let claims = verify(SECRET, auth.strip_prefix("Bearer ").unwrap()).expect("valid admin token");
    assert_eq!(claims["iss"], KEY);
    let room = body["room"].as_str().unwrap_or_default().to_owned();
    mock.calls.lock().unwrap().push((method.clone(), body));
    if let Some(answers) = mock.lists.lock().unwrap().get_mut(&(method.clone(), room)) {
        return Json(if answers.len() > 1 {
            answers.remove(0)
        } else {
            answers[0].clone()
        });
    }
    Json(match method.as_str() {
        "ListRooms" => json!({ "rooms": [] }),
        "ListParticipants" => json!({ "participants": [] }),
        _ => json!({}),
    })
}

async fn spawn_voice(db: PgPool) -> (TestServer, Mock) {
    let (mock, api_url) = Mock::spawn().await;
    let srv = spawn_with(db, |c| {
        c.voice = Some(VoiceConfig {
            url: "ws://livekit.test".into(),
            api_url,
            api_key: KEY.into(),
            api_secret: SECRET.into(),
        });
    })
    .await;
    (srv, mock)
}

struct Setup {
    guild: String,
    text: String,
    voice: String,
}

async fn setup(srv: &TestServer, owner: &Session, members: &[&Session]) -> Setup {
    let g: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &owner.token,
            Some(json!({"name":"G"})),
            StatusCode::CREATED,
        )
        .await;
    let guild = g.guild.id.to_string();
    let voice: Channel = srv
        .ok(
            Method::POST,
            &format!("/guilds/{guild}/channels"),
            &owner.token,
            Some(json!({"name":"Lounge", "kind":"voice"})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(voice.kind, ChannelKind::Voice);
    let invite: Invite = srv
        .ok(
            Method::POST,
            &format!("/guilds/{guild}/invites"),
            &owner.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;
    for m in members {
        let _: GuildDetail = srv
            .ok(
                Method::POST,
                &format!("/invites/{}", invite.code),
                &m.token,
                None,
                StatusCode::OK,
            )
            .await;
    }
    Setup {
        guild,
        text: g.channels[0].id.to_string(),
        voice: voice.id.to_string(),
    }
}

/// Sends a signed LiveKit webhook.
async fn webhook(srv: &TestServer, secret: &str, body: Value) -> StatusCode {
    let body = body.to_string();
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 60;
    let auth = sign(
        secret,
        &json!({
            "iss": KEY,
            "exp": exp,
            "sha256": STANDARD.encode(Sha256::digest(body.as_bytes())),
        }),
    );
    reqwest::Client::new()
        .post(srv.url("/api/v0/voice/webhook"))
        .header("authorization", auth)
        .header("content-type", "application/webhook+json")
        .body(body)
        .send()
        .await
        .unwrap()
        .status()
}

fn room(srv: &TestServer, channel: &str) -> String {
    format!("{}/{channel}", srv.server_name)
}

async fn joined(srv: &TestServer, channel: &str, user: &str, sid: &str) {
    let status = webhook(
        srv,
        SECRET,
        json!({"event":"participant_joined","room":{"name":room(srv, channel)},
               "participant":{"sid":sid,"identity":user}}),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

async fn connect(srv: &TestServer, token: &str) -> (Socket, Value) {
    let (mut ws, _) = tokio_tungstenite::connect_async(srv.ws_url())
        .await
        .unwrap();
    ws.send(Ws::text(
        json!({"op":"identify","d":{"token":token}}).to_string(),
    ))
    .await
    .unwrap();
    let ready = next_event(&mut ws).await;
    assert_eq!(ready["t"], "READY");
    (ws, ready)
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

async fn next_of(ws: &mut Socket, t: &str) -> Value {
    loop {
        let ev = next_event(ws).await;
        if ev["t"] == t {
            return ev["d"].clone();
        }
    }
}

async fn voice_states(srv: &TestServer, s: &Session, guild: &str) -> Vec<Value> {
    let g: Value = srv
        .ok(
            Method::GET,
            &format!("/guilds/{guild}"),
            &s.token,
            None,
            StatusCode::OK,
        )
        .await;
    g["voice_states"].as_array().unwrap().clone()
}

/// Waits until nobody is in voice in the guild. Removals triggered by
/// events (kicks, permission changes) run in the background: LiveKit is
/// told first, then the state is deleted.
async fn wait_voice_empty(srv: &TestServer, s: &Session, guild: &str) {
    for _ in 0..50 {
        if voice_states(srv, s, guild).await.is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!(
        "voice states not cleared: {:?}",
        voice_states(srv, s, guild).await
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn disabled_without_livekit(db: PgPool) {
    let srv = spawn(db).await;
    let owner = srv.register("owner").await;
    let s = setup(&srv, &owner, &[]).await;
    let (status, body) = srv
        .call(
            Method::POST,
            &format!("/channels/{}/voice", s.voice),
            Some(&owner.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["code"], "voice_unavailable");
    // Clients learn it up front and hide call buttons.
    let (_, ready) = connect(&srv, &owner.token).await;
    assert_eq!(ready["d"]["voice_available"], false);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn join_token_and_webhooks(db: PgPool) {
    let (srv, _mock) = spawn_voice(db).await;
    let owner = srv.register("owner").await;
    let bob = srv.register("bob").await;
    let s = setup(&srv, &owner, &[&bob]).await;

    let join: VoiceJoinResponse = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/voice", s.voice),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(join.url, "ws://livekit.test");
    assert!(join.can_speak && join.can_video && join.can_share_screen);
    let claims = verify(SECRET, &join.token).unwrap();
    assert_eq!(claims["sub"], bob.id);
    assert_eq!(claims["video"]["room"], room(&srv, &s.voice));
    assert_eq!(
        claims["video"]["canPublishSources"],
        json!(["microphone", "camera", "screen_share", "screen_share_audio"])
    );

    // Text channels are not joinable; voice channels have no messages.
    let (status, body) = srv
        .call(
            Method::POST,
            &format!("/channels/{}/voice", s.text),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_channel"))
    );
    let (status, _) = srv
        .call(
            Method::POST,
            &format!("/channels/{}/messages", s.voice),
            Some(&bob.token),
            Some(json!({"content":"hi"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Webhooks must be signed with the API secret.
    let forged = webhook(
        &srv,
        "some-other-secret-that-is-long-enough",
        json!({"event":"participant_joined","room":{"name":room(&srv, &s.voice)},
               "participant":{"sid":"PA_1","identity":bob.id}}),
    )
    .await;
    assert_eq!(forged, StatusCode::UNAUTHORIZED);
    assert!(voice_states(&srv, &owner, &s.guild).await.is_empty());

    let (mut ws, _) = connect(&srv, &owner.token).await;
    joined(&srv, &s.voice, &bob.id, "PA_1").await;
    let ev = next_of(&mut ws, "VOICE_STATE_UPDATE").await;
    assert_eq!(ev["user"]["id"], bob.id);
    assert_eq!(ev["channel_id"], s.voice);
    assert_eq!(ev["server_muted"], false);
    let states = voice_states(&srv, &owner, &s.guild).await;
    assert_eq!(states.len(), 1);

    // A late "left" of an older connection does not remove the state.
    let left = |sid: &str| {
        json!({"event":"participant_left","room":{"name":room(&srv, &s.voice)},
               "participant":{"sid":sid,"identity":bob.id}})
    };
    webhook(&srv, SECRET, left("PA_0")).await;
    assert_eq!(voice_states(&srv, &owner, &s.guild).await.len(), 1);
    webhook(&srv, SECRET, left("PA_1")).await;
    let ev = next_of(&mut ws, "VOICE_STATE_REMOVE").await;
    assert_eq!(ev["user_id"], bob.id);
    assert!(voice_states(&srv, &owner, &s.guild).await.is_empty());
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn permission_changes_are_enforced(db: PgPool) {
    let (srv, mock) = spawn_voice(db).await;
    let owner = srv.register("owner").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let s = setup(&srv, &owner, &[&bob, &carol]).await;
    joined(&srv, &s.voice, &bob.id, "PA_b").await;

    // Without MUTE_MEMBERS / MOVE_MEMBERS others cannot act on bob.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{}/members/{}/voice", s.guild, bob.id),
            Some(&carol.token),
            Some(json!({"muted": true})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{}/voice/{}", s.voice, bob.id),
            Some(&carol.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Server mute: the microphone and screen sharing (which could carry
    // audio) are taken away now and on the next join; the camera stays.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{}/members/{}/voice", s.guild, bob.id),
            Some(&owner.token),
            Some(json!({"muted": true})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    mock.wait_for("UpdateParticipant", |b| {
        b["identity"] == bob.id.as_str()
            && b["permission"]["canPublishSources"] == json!(["CAMERA"])
    })
    .await;
    let join: VoiceJoinResponse = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/voice", s.voice),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(!join.can_speak && join.can_video && !join.can_share_screen);
    assert_eq!(
        verify(SECRET, &join.token).unwrap()["video"]["canPublishSources"],
        json!(["camera"])
    );
    assert_eq!(
        voice_states(&srv, &owner, &s.guild).await[0]["server_muted"],
        true
    );

    // Denying CONNECT to @everyone removes bob from the room.
    let _: Channel = srv
        .ok(
            Method::PUT,
            &format!("/channels/{}/overwrites/{}", s.voice, s.guild),
            &owner.token,
            Some(json!({"kind":"role","deny":"1024"})),
            StatusCode::OK,
        )
        .await;
    mock.wait_for("RemoveParticipant", |b| {
        b["identity"] == bob.id.as_str() && b["room"] == room(&srv, &s.voice).as_str()
    })
    .await;
    wait_voice_empty(&srv, &owner, &s.guild).await;
    let (status, _) = srv
        .call(
            Method::POST,
            &format!("/channels/{}/voice", s.voice),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Deleting the channel deletes the room.
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{}/overwrites/{}", s.voice, s.guild),
            Some(&owner.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    joined(&srv, &s.voice, &carol.id, "PA_c").await;
    assert_eq!(voice_states(&srv, &owner, &s.guild).await.len(), 1);
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{}", s.voice),
            Some(&owner.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    mock.wait_for("DeleteRoom", |b| b["room"] == room(&srv, &s.voice).as_str())
        .await;
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn disconnect_and_kick(db: PgPool) {
    let (srv, mock) = spawn_voice(db).await;
    let owner = srv.register("owner").await;
    let bob = srv.register("bob").await;
    let s = setup(&srv, &owner, &[&bob]).await;

    joined(&srv, &s.voice, &bob.id, "PA_1").await;
    // Users can disconnect themselves.
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{}/voice/{}", s.voice, bob.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(voice_states(&srv, &owner, &s.guild).await.is_empty());

    // Kicked members are removed from voice.
    joined(&srv, &s.voice, &bob.id, "PA_2").await;
    mock.calls.lock().unwrap().clear();
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{}/members/{}", s.guild, bob.id),
            Some(&owner.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    mock.wait_for("RemoveParticipant", |b| b["identity"] == bob.id.as_str())
        .await;
    wait_voice_empty(&srv, &owner, &s.guild).await;

    // Joins of non-members (old token) are rejected on the webhook.
    mock.calls.lock().unwrap().clear();
    joined(&srv, &s.voice, &bob.id, "PA_3").await;
    mock.wait_for("RemoveParticipant", |b| b["identity"] == bob.id.as_str())
        .await;
    wait_voice_empty(&srv, &owner, &s.guild).await;
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn newly_visible_channel_brings_its_voice_states(db: PgPool) {
    let (srv, _mock) = spawn_voice(db).await;
    let owner = srv.register("owner").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let s = setup(&srv, &owner, &[&bob, &carol]).await;
    let view = rookla_proto::Permissions::VIEW_CHANNELS.to_string();
    let hide = format!("/channels/{}/overwrites/{}", s.voice, carol.id);
    let _: Channel = srv
        .ok(
            Method::PUT,
            &hide,
            &owner.token,
            Some(json!({"kind":"member","deny": view})),
            StatusCode::OK,
        )
        .await;
    joined(&srv, &s.voice, &bob.id, "PA_b").await;

    let (mut ws, _) = connect(&srv, &carol.token).await;
    let (status, _) = srv
        .call(Method::DELETE, &hide, Some(&owner.token), None)
        .await;
    assert!(status.is_success(), "{status}");
    let created = next_of(&mut ws, "CHANNEL_CREATE").await;
    assert_eq!(created["id"], s.voice);
    let state = next_of(&mut ws, "VOICE_STATE_UPDATE").await;
    assert_eq!(state["channel_id"], s.voice);
    assert_eq!(state["user"]["id"], bob.id);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn self_state_is_shared(db: PgPool) {
    let (srv, _mock) = spawn_voice(db).await;
    let owner = srv.register("owner").await;
    let bob = srv.register("bob").await;
    let s = setup(&srv, &owner, &[&bob]).await;
    let path = format!("/channels/{}/voice/@me", s.voice);

    // Not connected yet.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &path,
            Some(&bob.token),
            Some(json!({"self_mute": true})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    joined(&srv, &s.voice, &bob.id, "PA_1").await;
    let (mut ws, _) = connect(&srv, &owner.token).await;
    let (status, _) = srv
        .call(
            Method::PATCH,
            &path,
            Some(&bob.token),
            Some(json!({"self_mute": true, "self_video": true})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let vs = next_of(&mut ws, "VOICE_STATE_UPDATE").await;
    assert_eq!(vs["self_mute"], true);
    assert_eq!(vs["self_video"], true);
    assert_eq!(vs["self_deaf"], false);
    // Omitted fields stay.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &path,
            Some(&bob.token),
            Some(json!({"self_deaf": true})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let states = voice_states(&srv, &owner, &s.guild).await;
    assert_eq!(states[0]["self_mute"], true);
    assert_eq!(states[0]["self_deaf"], true);

    // A new connection starts clean.
    joined(&srv, &s.voice, &bob.id, "PA_2").await;
    let states = voice_states(&srv, &owner, &s.guild).await;
    assert_eq!(states[0]["self_mute"], false);
    assert_eq!(states[0]["self_video"], false);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn dm_calls(db: PgPool) {
    let (srv, _mock) = spawn_voice(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let carol = srv.register_open("carol").await;
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle, "encrypted": false})),
            StatusCode::OK,
        )
        .await;
    let dm_id = dm.id.to_string();

    // Both participants may join with full rights; others don't see it.
    let join: VoiceJoinResponse = srv
        .ok(
            Method::POST,
            &format!("/channels/{dm_id}/voice"),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(join.can_speak && join.can_video && join.can_share_screen);
    assert_eq!(
        verify(SECRET, &join.token).unwrap()["video"]["room"],
        room(&srv, &dm_id)
    );
    let (status, _) = srv
        .call(
            Method::POST,
            &format!("/channels/{dm_id}/voice"),
            Some(&carol.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Bob is told when Alice is in the call (that's the ring).
    let (mut ws, _) = connect(&srv, &bob.token).await;
    joined(&srv, &dm_id, &alice.id, "PA_A").await;
    let vs = next_of(&mut ws, "VOICE_STATE_UPDATE").await;
    assert_eq!(vs["channel_id"], dm_id);
    assert_eq!(vs["user"]["id"], alice.id);
    assert!(vs["guild_id"].is_null());
    let (_, ready) = connect(&srv, &bob.token).await;
    assert_eq!(ready["d"]["dm_voice_states"][0]["user"]["id"], alice.id);
    assert_eq!(ready["d"]["voice_available"], true);
    let (_, ready) = connect(&srv, &carol.token).await;
    assert_eq!(ready["d"]["dm_voice_states"], json!([]));

    // Bob declines: both sides hear it; outsiders can't see the DM.
    let (mut alice_ws, _) = connect(&srv, &alice.token).await;
    let decline = format!("/channels/{dm_id}/voice/decline");
    let (status, _) = srv
        .call(Method::POST, &decline, Some(&carol.token), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = srv
        .call(Method::POST, &decline, Some(&bob.token), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for ws in [&mut ws, &mut alice_ws] {
        let d = next_of(ws, "CALL_DECLINE").await;
        assert_eq!(d["channel_id"], dm_id);
        assert_eq!(d["user_id"], bob.id);
    }

    // Self state works in DMs too.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/channels/{dm_id}/voice/@me"),
            Some(&alice.token),
            Some(json!({"self_mute": true})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        next_of(&mut ws, "VOICE_STATE_UPDATE").await["self_mute"],
        true
    );

    // Nobody hangs up for someone else in a DM.
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{dm_id}/voice/{}", alice.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Blocking ends the call and closes it.
    let encoded = bob.handle.replace('@', "%40").replace(':', "%3A");
    let (status, _) = srv
        .call(
            Method::PUT,
            &format!("/users/@me/blocks/{encoded}"),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let gone = next_of(&mut ws, "VOICE_STATE_REMOVE").await;
    assert_eq!(gone["user_id"], alice.id);
    let (status, body) = srv
        .call(
            Method::POST,
            &format!("/channels/{dm_id}/voice"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "dm_blocked");
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn user_limit(db: PgPool) {
    let (srv, mock) = spawn_voice(db).await;
    let owner = srv.register("owner").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let s = setup(&srv, &owner, &[&bob, &carol]).await;
    let channels = format!("/guilds/{}/channels", s.guild);

    // Only voice channels have limits, and only up to 99.
    for body in [
        json!({"name":"t", "user_limit": 2}),
        json!({"name":"v", "kind":"voice", "user_limit": 100}),
    ] {
        let (status, _) = srv
            .call(Method::POST, &channels, Some(&owner.token), Some(body))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/channels/{}", s.text),
            Some(&owner.token),
            Some(json!({"user_limit": 3})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let small: Channel = srv
        .ok(
            Method::POST,
            &channels,
            &owner.token,
            Some(json!({"name":"Duo", "kind":"voice", "user_limit": 1})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(small.user_limit, Some(1));
    let join = format!("/channels/{}/voice", small.id);

    joined(&srv, &small.id.to_string(), &bob.id, "PA_b").await;
    // Bob may reconnect; Carol finds it full; the owner (MOVE_MEMBERS) may join.
    let (status, _) = srv.call(Method::POST, &join, Some(&bob.token), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = srv
        .call(Method::POST, &join, Some(&carol.token), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "voice_channel_full");
    let (status, _) = srv
        .call(Method::POST, &join, Some(&owner.token), None)
        .await;
    assert_eq!(status, StatusCode::OK);

    // Even above a limit that was lowered meanwhile.
    joined(&srv, &small.id.to_string(), &owner.id, "PA_o").await;
    let (status, _) = srv.call(Method::POST, &join, Some(&bob.token), None).await;
    assert_eq!(status, StatusCode::OK);
    let left = json!({"event":"participant_left","room":{"name":room(&srv, &small.id.to_string())},
                      "participant":{"sid":"PA_o","identity":owner.id}});
    assert_eq!(webhook(&srv, SECRET, left).await, StatusCode::NO_CONTENT);

    // Carol got her token before Bob's join was recorded: her join is the
    // one too many and leaves again.
    joined(&srv, &small.id.to_string(), &carol.id, "PA_c").await;
    mock.wait_for("RemoveParticipant", |b| b["identity"] == carol.id.as_str())
        .await;
    let states = voice_states(&srv, &owner, &s.guild).await;
    assert_eq!(states.len(), 1);
    assert_eq!(states[0]["user"]["id"], bob.id.as_str());

    // Removing the limit lets Carol in.
    let open: Channel = srv
        .ok(
            Method::PATCH,
            &format!("/channels/{}", small.id),
            &owner.token,
            Some(json!({"user_limit": 0})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(open.user_limit, None);
    let (status, _) = srv
        .call(Method::POST, &join, Some(&carol.token), None)
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn bitrate(db: PgPool) {
    let (srv, _mock) = spawn_voice(db).await;
    let owner = srv.register("owner").await;
    let bob = srv.register("bob").await;
    let s = setup(&srv, &owner, &[&bob]).await;
    let channels = format!("/guilds/{}/channels", s.guild);

    // Only voice channels have a bitrate, and only from 8 to 128 kbps.
    for body in [
        json!({"name":"t", "bitrate": 64}),
        json!({"name":"v", "kind":"voice", "bitrate": 4}),
        json!({"name":"v", "kind":"voice", "bitrate": 129}),
    ] {
        let (status, _) = srv
            .call(Method::POST, &channels, Some(&owner.token), Some(body))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/channels/{}", s.text),
            Some(&owner.token),
            Some(json!({"bitrate": 64})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let music: Channel = srv
        .ok(
            Method::POST,
            &channels,
            &owner.token,
            Some(json!({"name":"Music", "kind":"voice", "bitrate": 128})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(music.bitrate, Some(128));
    let path = format!("/channels/{}", music.id);

    // Members without MANAGE_CHANNELS can't change it.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &path,
            Some(&bob.token),
            Some(json!({"bitrate": 8})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Other edits keep it; 0 returns to the client default.
    let renamed: Channel = srv
        .ok(
            Method::PATCH,
            &path,
            &owner.token,
            Some(json!({"name":"Jam"})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(renamed.bitrate, Some(128));
    let default: Channel = srv
        .ok(
            Method::PATCH,
            &path,
            &owner.token,
            Some(json!({"bitrate": 0})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(default.bitrate, None);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn move_members(db: PgPool) {
    let (srv, _mock) = spawn_voice(db).await;
    let owner = srv.register("owner").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let s = setup(&srv, &owner, &[&bob, &carol]).await;
    let other: Channel = srv
        .ok(
            Method::POST,
            &format!("/guilds/{}/channels", s.guild),
            &owner.token,
            Some(json!({"name":"Stage", "kind":"voice", "user_limit": 1})),
            StatusCode::CREATED,
        )
        .await;
    let other_id = other.id.to_string();
    joined(&srv, &other_id, &carol.id, "PA_c").await;
    let move_bob = format!("/guilds/{}/members/{}/voice/move", s.guild, bob.id);

    // Not connected yet.
    let (status, _) = srv
        .call(
            Method::POST,
            &move_bob,
            Some(&owner.token),
            Some(json!({"channel_id": other_id})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    joined(&srv, &s.voice, &bob.id, "PA_b").await;
    // Without MOVE_MEMBERS: forbidden.
    let move_carol = format!("/guilds/{}/members/{}/voice/move", s.guild, carol.id);
    let (status, _) = srv
        .call(
            Method::POST,
            &move_carol,
            Some(&bob.token),
            Some(json!({"channel_id": s.voice})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Text channels are not a target.
    let (status, _) = srv
        .call(
            Method::POST,
            &move_bob,
            Some(&owner.token),
            Some(json!({"channel_id": s.text})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The owner moves Bob into the full channel: Bob's client gets a token.
    let (mut ws, _) = connect(&srv, &bob.token).await;
    let (status, _) = srv
        .call(
            Method::POST,
            &move_bob,
            Some(&owner.token),
            Some(json!({"channel_id": other_id})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let ev = next_of(&mut ws, "VOICE_MOVE").await;
    assert_eq!(ev["from_channel_id"], s.voice);
    assert_eq!(ev["channel_id"], other_id);
    let grant: VoiceJoinResponse = serde_json::from_value(ev["voice"].clone()).unwrap();
    let claims = verify(SECRET, &grant.token).unwrap();
    assert_eq!(claims["sub"], bob.id.as_str());
    assert_eq!(claims["video"]["room"], room(&srv, &other_id));

    // Joining the new room ends the old connection.
    joined(&srv, &other_id, &bob.id, "PA_b2").await;
    let states = voice_states(&srv, &owner, &s.guild).await;
    assert_eq!(states.len(), 2);
    assert!(states.iter().all(|v| v["channel_id"] == other_id));

    // The move is audited.
    let log: Value = srv
        .ok(
            Method::GET,
            &format!("/guilds/{}/audit-log", s.guild),
            &owner.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(log.to_string().contains("voice_move"), "{log}");
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn dm_calls_ring_phones(db: PgPool) {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use ring::agreement::{EphemeralPrivateKey, ECDH_P256};
    use rookla_proto::push::{GatewayPushRequest, PushEvent, PushNotification};

    // A fake push gateway that hands every request to the test.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<GatewayPushRequest>();
    let gateway = Router::new().route(
        "/v1/push",
        post(move |Json(req): Json<GatewayPushRequest>| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(req);
                StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, gateway).await.unwrap() });

    let (_mock, api_url) = Mock::spawn().await;
    let srv = spawn_with(db, |c| {
        c.voice = Some(VoiceConfig {
            url: "ws://livekit.test".into(),
            api_url,
            api_key: KEY.into(),
            api_secret: SECRET.into(),
        });
        c.push = rookla_server::push::PushConfig {
            gateway: Some(gateway_url),
            unifiedpush: false,
        };
    })
    .await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let (_, ready) = connect(&srv, &bob.token).await;
    assert_eq!(ready["d"]["push_kinds"], json!(["fcm"]));

    let private =
        EphemeralPrivateKey::generate(&ECDH_P256, &ring::rand::SystemRandom::new()).unwrap();
    let public = private.compute_public_key().unwrap();
    let auth = [3u8; 16];
    let (status, body) = srv
        .call(
            Method::POST,
            "/users/@me/push-devices",
            Some(&bob.token),
            Some(json!({
                "kind": "fcm",
                "endpoint": "bob-phone",
                "p256dh": URL_SAFE_NO_PAD.encode(public.as_ref()),
                "auth": URL_SAFE_NO_PAD.encode(auth),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle, "encrypted": false})),
            StatusCode::OK,
        )
        .await;
    let dm_id = dm.id.to_string();

    // Alice starts the call: Bob's phone rings.
    joined(&srv, &dm_id, &alice.id, "PA_A").await;
    let req = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("no call push")
        .unwrap();
    assert_eq!(req.token, "bob-phone");
    assert_eq!(req.ttl, 30);
    let payload = URL_SAFE_NO_PAD.decode(&req.payload).unwrap();
    let plain = rookla_server::push::webpush::decrypt(private, &auth, &payload).unwrap();
    let n: PushNotification = serde_json::from_slice(&plain).unwrap();
    assert_eq!(n.event, PushEvent::Call);
    assert_eq!(n.channel_id, dm.id);
    assert_eq!(n.author.id.to_string(), alice.handle);

    // Reconnecting to a running call doesn't ring again.
    joined(&srv, &dm_id, &alice.id, "PA_B").await;
    assert!(
        tokio::time::timeout(Duration::from_millis(400), rx.recv())
            .await
            .is_err(),
        "rang twice"
    );
}

/// The rights count from when somebody joins, not from when their token was
/// issued.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn joining_applies_the_current_rights(db: PgPool) {
    let (srv, mock) = spawn_voice(db).await;
    let owner = srv.register("owner").await;
    let bob = srv.register("bob").await;
    let s = setup(&srv, &owner, &[&bob]).await;
    let (status, body) = srv
        .call(
            Method::POST,
            &format!("/channels/{}/voice", s.voice),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["can_speak"], true);
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{}/members/{}/voice", s.guild, bob.id),
            Some(&owner.token),
            Some(json!({"muted": true})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    joined(&srv, &s.voice, &bob.id, "PA_b").await;
    let update = mock
        .wait_for("UpdateParticipant", |b| b["identity"] == bob.id.as_str())
        .await;
    assert_eq!(update["permission"]["canPublishSources"], json!(["CAMERA"]));
}

/// The permission checks go on after the listener missed events.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn checks_go_on_after_an_overflow(db: PgPool) {
    use rookla_proto::gateway::ServerEvent;
    use rookla_proto::Snowflake;
    use rookla_server::events::Topic;

    let (srv, _mock) = spawn_voice(db).await;
    let owner = srv.register("owner").await;
    let bob = srv.register("bob").await;
    let s = setup(&srv, &owner, &[&bob]).await;
    joined(&srv, &s.voice, &bob.id, "PA_b").await;
    // Without giving the listener a chance to run.
    for _ in 0..100_000 {
        srv.state.bus.publish(
            Topic::User(Snowflake(1)),
            ServerEvent::GuildDelete { id: Snowflake(1) },
        );
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{}/members/{}", s.guild, bob.id),
            Some(&owner.token),
            None,
        )
        .await;
    assert!(status.is_success());
    wait_voice_empty(&srv, &owner, &s.guild).await;
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn reconcile_follows_livekit(db: PgPool) {
    use rookla_server::voice::reconcile;

    let (srv, mock) = spawn_voice(db).await;
    let owner = srv.register("owner").await;
    let bob = srv.register("bob").await;
    let s = setup(&srv, &owner, &[&bob]).await;
    let here = room(&srv, &s.voice);
    let bob_as = |sid: &str| json!({"participants": [{"sid": sid, "identity": bob.id}]});
    let nobody = json!({"participants": []});
    joined(&srv, &s.voice, &bob.id, "PA_1").await;

    // An answer that can't be read changes nothing.
    mock.answer("ListRooms", "", &[json!({"rooms": "?"})]);
    assert!(reconcile(&srv.state).await.is_err());
    assert_eq!(voice_states(&srv, &owner, &s.guild).await.len(), 1);

    // Bob reconnected and the webhook got lost: his new connection counts.
    mock.answer("ListRooms", "", &[json!({"rooms": [{"name": here}]})]);
    mock.answer("ListParticipants", &here, &[bob_as("PA_2")]);
    reconcile(&srv.state).await.unwrap();
    let sid: String = sqlx::query_scalar("SELECT participant_sid FROM voice_states")
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(sid, "PA_2");

    // Gone.
    mock.answer("ListParticipants", &here, std::slice::from_ref(&nobody));
    reconcile(&srv.state).await.unwrap();
    assert!(voice_states(&srv, &owner, &s.guild).await.is_empty());

    // Seen in the list, but gone when asked again: not added.
    mock.answer("ListParticipants", &here, &[bob_as("PA_3"), nobody]);
    reconcile(&srv.state).await.unwrap();
    assert!(voice_states(&srv, &owner, &s.guild).await.is_empty());

    // A lost join is made up for.
    mock.answer("ListParticipants", &here, &[bob_as("PA_4")]);
    reconcile(&srv.state).await.unwrap();
    assert_eq!(voice_states(&srv, &owner, &s.guild).await.len(), 1);
}
