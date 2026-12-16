mod common;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use rookla_proto::api::{GuildDetail, Invite, Message};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message as Ws;

use common::spawn;

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(url: &str, token: &str) -> (Socket, Value) {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    ws.send(Ws::text(
        json!({"op":"identify","d":{"token":token}}).to_string(),
    ))
    .await
    .unwrap();
    let ready = next_event(&mut ws).await;
    assert_eq!(ready["t"], "READY", "{ready}");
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

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn rejects_invalid_token(db: PgPool) {
    let srv = spawn(db).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(srv.ws_url())
        .await
        .unwrap();
    ws.send(Ws::text(r#"{"op":"identify","d":{"token":"nope"}}"#))
        .await
        .unwrap();
    match ws.next().await.unwrap().unwrap() {
        Ws::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::from(4004)),
        other => panic!("expected close, got {other:?}"),
    }
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn delivers_guild_and_dm_events(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;

    let guild: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &alice.token,
            Some(json!({"name":"G"})),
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

    // Bob connects before joining: READY has no guilds.
    let (mut bob_ws, ready) = connect(&srv.ws_url(), &bob.token).await;
    assert_eq!(ready["d"]["guilds"].as_array().unwrap().len(), 0);

    // Joining pushes GUILD_CREATE and subscribes Bob to the guild.
    let _: GuildDetail = srv
        .ok(
            Method::POST,
            &format!("/invites/{}", invite.code),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "GUILD_CREATE");
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "MEMBER_ADD");
    // The join is announced in the guild's first channel.
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "MESSAGE_CREATE");
    assert_eq!(ev["d"]["kind"], "member_join");
    assert_eq!(ev["d"]["channel_id"], general.to_string());
    assert_eq!(ev["d"]["author"]["handle"], bob.handle);

    // Accepting again resends GUILD_CREATE (in case the first was lost),
    // but no second MEMBER_ADD.
    let _: GuildDetail = srv
        .ok(
            Method::POST,
            &format!("/invites/{}", invite.code),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "GUILD_CREATE");

    // Alice's message reaches Bob, with her nonce echoed.
    let sent: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{general}/messages"),
            &alice.token,
            Some(json!({"content":"hello bob","nonce":"n1"})),
            StatusCode::CREATED,
        )
        .await;
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "MESSAGE_CREATE");
    assert_eq!(ev["d"]["id"], sent.id.to_string());
    assert_eq!(ev["d"]["content"], "hello bob");
    assert_eq!(ev["d"]["nonce"], "n1");

    // Typing is forwarded once per few seconds.
    let typing = format!("/channels/{general}/typing");
    for _ in 0..2 {
        let (s, _) = srv
            .call(Method::POST, &typing, Some(&alice.token), None)
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
    }
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "TYPING_START");
    assert_eq!(ev["d"]["channel_id"], general.to_string());
    assert_eq!(ev["d"]["user"]["handle"], alice.handle);

    // Heartbeat is acknowledged.
    bob_ws
        .send(Ws::text(r#"{"op":"heartbeat"}"#))
        .await
        .unwrap();
    assert_eq!(next_event(&mut bob_ws).await["t"], "HEARTBEAT_ACK");

    // DMs go only to participants.
    let carol = srv.register("carol").await;
    let (mut carol_ws, _) = connect(&srv.ws_url(), &carol.token).await;
    let dm: Value = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle, "encrypted": false})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(next_event(&mut bob_ws).await["t"], "CHANNEL_CREATE");
    let _: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/messages", dm["id"].as_str().unwrap()),
            &alice.token,
            Some(json!({"content":"secret"})),
            StatusCode::CREATED,
        )
        .await;
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(
        (ev["t"].as_str(), ev["d"]["content"].as_str()),
        (Some("MESSAGE_CREATE"), Some("secret"))
    );

    // Carol receives nothing: the next thing she sees is her heartbeat ack.
    carol_ws
        .send(Ws::text(r#"{"op":"heartbeat"}"#))
        .await
        .unwrap();
    assert_eq!(next_event(&mut carol_ws).await["t"], "HEARTBEAT_ACK");

    // After leaving, Bob no longer gets guild messages.
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{}/members/@me", guild.guild.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let first = next_event(&mut bob_ws).await;
    let second = next_event(&mut bob_ws).await;
    let kinds = [first["t"].as_str().unwrap(), second["t"].as_str().unwrap()];
    assert!(
        kinds.contains(&"MEMBER_REMOVE") && kinds.contains(&"GUILD_DELETE"),
        "{kinds:?}"
    );
    let _: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{general}/messages"),
            &alice.token,
            Some(json!({"content":"after leave"})),
            StatusCode::CREATED,
        )
        .await;
    bob_ws
        .send(Ws::text(r#"{"op":"heartbeat"}"#))
        .await
        .unwrap();
    assert_eq!(next_event(&mut bob_ws).await["t"], "HEARTBEAT_ACK");
}

/// Next event of the given type, skipping others (incl. presence).
async fn next_of(ws: &mut Socket, t: &str) -> Value {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timed out waiting for event")
            .unwrap()
            .unwrap();
        if let Ws::Text(text) = msg {
            let event: Value = serde_json::from_str(&text).unwrap();
            if event["t"] == t {
                return event;
            }
        }
    }
}

/// Next presence change of one user.
async fn presence_of(ws: &mut Socket, user_id: &str) -> Value {
    loop {
        let ev = next_of(ws, "PRESENCE_UPDATE").await;
        if ev["d"]["user_id"] == user_id {
            return ev;
        }
    }
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn presence_follows_connections(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let guild: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &alice.token,
            Some(json!({"name":"G"})),
            StatusCode::CREATED,
        )
        .await;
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

    let (mut a, ready) = connect(&srv.ws_url(), &alice.token).await;
    // Alice sees herself online; Bob is offline and left out.
    assert_eq!(
        ready["d"]["guilds"][0]["presences"],
        json!([{"user_id": alice.id, "status": "online"}])
    );

    // Bob connects invisibly: nobody is told.
    let (mut ws, _) = tokio_tungstenite::connect_async(srv.ws_url())
        .await
        .unwrap();
    ws.send(Ws::text(
        json!({"op":"identify","d":{"token":bob.token,"status":"invisible"}}).to_string(),
    ))
    .await
    .unwrap();
    let ready = next_event(&mut ws).await;
    assert_eq!(ready["t"], "READY");
    let mut b = ws;

    // Going online, dnd, then offline is seen by Alice.
    for (op, seen) in [
        ("online", "online"),
        ("dnd", "dnd"),
        ("invisible", "offline"),
    ] {
        b.send(Ws::text(
            json!({"op":"presence","d":{"status":op}}).to_string(),
        ))
        .await
        .unwrap();
        let ev = presence_of(&mut a, &bob.id).await;
        assert_eq!(ev["d"], json!({"user_id": bob.id, "status": seen}));
    }
    b.send(Ws::text(
        json!({"op":"presence","d":{"status":"idle"}}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(presence_of(&mut a, &bob.id).await["d"]["status"], "idle");
    // A new connection sees Bob idle in the guild snapshot.
    let (_a2, ready) = connect(&srv.ws_url(), &alice.token).await;
    let presences = ready["d"]["guilds"][0]["presences"]
        .as_array()
        .unwrap()
        .clone();
    assert!(presences.contains(&json!({"user_id": bob.id, "status": "idle"})));

    // Disconnecting makes him offline.
    b.close(None).await.unwrap();
    let ev = presence_of(&mut a, &bob.id).await;
    assert_eq!(ev["d"], json!({"user_id": bob.id, "status": "offline"}));
}
