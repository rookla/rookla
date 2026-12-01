mod common;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use rookla_proto::api::{Channel, GuildDetail, Invite, Message};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::Message as Ws;

use common::{spawn, Session, TestServer};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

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
            return serde_json::from_str(&text).unwrap();
        }
    }
}

/// The read state of `channel` in a READY payload.
async fn read_state(srv: &TestServer, user: &Session, channel: &str) -> Value {
    let (_, ready) = connect(srv, &user.token).await;
    ready["d"]["read_states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["channel_id"] == channel)
        .cloned()
        .unwrap_or_else(|| panic!("no read state for {channel}: {ready}"))
}

async fn send(srv: &TestServer, user: &Session, channel: &str, content: &str) -> Message {
    srv.ok(
        Method::POST,
        &format!("/channels/{channel}/messages"),
        &user.token,
        Some(json!({ "content": content })),
        StatusCode::CREATED,
    )
    .await
}

async fn ack(srv: &TestServer, user: &Session, channel: &str, message: &str) -> StatusCode {
    srv.call(
        Method::POST,
        &format!("/channels/{channel}/ack"),
        Some(&user.token),
        Some(json!({ "message_id": message })),
    )
    .await
    .0
}

/// Alice owns a guild, Bob joined it. Returns the guild's text channel.
async fn guild_with_bob(srv: &TestServer, alice: &Session, bob: &Session) -> (GuildDetail, String) {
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
    let general = guild.channels[0].id.to_string();
    (guild, general)
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn unread_and_mentions_in_guild_channels(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let (_, general) = guild_with_bob(&srv, &alice, &bob).await;

    let state = read_state(&srv, &bob, &general).await;
    assert_eq!(state["last_message_id"], Value::Null);
    assert_eq!(state["last_read_id"], Value::Null);
    assert_eq!(state["mention_count"], 0);

    // Self-mentions and unknown users don't count; duplicates count once.
    let first = send(
        &srv,
        &alice,
        &general,
        &format!("hi <@{}> <@{}> <@{}> <@1>", bob.id, bob.id, alice.id),
    )
    .await;
    let second = send(&srv, &alice, &general, "no mention").await;

    let state = read_state(&srv, &bob, &general).await;
    assert_eq!(state["last_message_id"], second.id.to_string());
    assert_eq!(state["last_read_id"], Value::Null);
    assert_eq!(state["mention_count"], 1);

    // Sending marks the channel read for the author.
    let state = read_state(&srv, &alice, &general).await;
    assert_eq!(state["last_read_id"], second.id.to_string());
    assert_eq!(state["mention_count"], 0);

    // Acking goes to the user's other sessions, and never moves back.
    let (mut ws, _) = connect(&srv, &bob.token).await;
    assert_eq!(
        ack(&srv, &bob, &general, &second.id.to_string()).await,
        StatusCode::NO_CONTENT
    );
    let ev = next_event(&mut ws).await;
    assert_eq!(ev["t"], "MESSAGE_ACK", "{ev}");
    assert_eq!(ev["d"]["channel_id"], general);
    assert_eq!(ev["d"]["message_id"], second.id.to_string());
    assert_eq!(
        ack(&srv, &bob, &general, &first.id.to_string()).await,
        StatusCode::NO_CONTENT
    );
    let state = read_state(&srv, &bob, &general).await;
    assert_eq!(state["last_read_id"], second.id.to_string());
    assert_eq!(state["mention_count"], 0);

    // An edit that adds a mention to an unread message counts.
    let third = send(&srv, &alice, &general, "later").await;
    let _: Message = srv
        .ok(
            Method::PATCH,
            &format!("/channels/{general}/messages/{}", third.id),
            &alice.token,
            Some(json!({ "content": format!("later <@{}>", bob.id) })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(read_state(&srv, &bob, &general).await["mention_count"], 1);

    // Deleting the message removes the mention.
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{general}/messages/{}", third.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(read_state(&srv, &bob, &general).await["mention_count"], 0);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn every_dm_message_counts(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({ "recipient": bob.handle, "encrypted": false })),
            StatusCode::OK,
        )
        .await;
    let dm = dm.id.to_string();
    send(&srv, &alice, &dm, "one").await;
    let two = send(&srv, &alice, &dm, "two").await;

    let state = read_state(&srv, &bob, &dm).await;
    assert_eq!(state["mention_count"], 2);
    assert_eq!(state["last_message_id"], two.id.to_string());
    assert_eq!(read_state(&srv, &alice, &dm).await["mention_count"], 0);

    assert_eq!(
        ack(&srv, &bob, &dm, &two.id.to_string()).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(read_state(&srv, &bob, &dm).await["mention_count"], 0);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn cannot_ack_invisible_channels(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let mallory = srv.register("mallory").await;
    let guild: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &alice.token,
            Some(json!({"name":"G"})),
            StatusCode::CREATED,
        )
        .await;
    let general = guild.channels[0].id.to_string();
    let msg = send(&srv, &alice, &general, "secret").await;
    assert_eq!(
        ack(&srv, &mallory, &general, &msg.id.to_string()).await,
        StatusCode::NOT_FOUND
    );
}
