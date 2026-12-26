//! Closing DMs, and forgetting users of other servers that have nothing
//! left on a server.

mod common;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use rookla_proto::api::{Channel, GuildDetail, Invite, Message, TokenResponse};
use rookla_proto::federation::FederationTokenResponse;
use rookla_server::federation::cleanup::{run_once, Outcome};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::Message as Ws;

use common::{second_database, spawn, Session, TestServer};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(srv: &TestServer, token: &str) -> Socket {
    connect_ready(srv, token).await.0
}

async fn connect_ready(srv: &TestServer, token: &str) -> (Socket, Value) {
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

/// A muted DM stays muted when a message brings it back.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn closed_dm_keeps_its_notification_setting(db: PgPool) {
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
    let _: Value = srv
        .ok(
            Method::PUT,
            &format!("/users/@me/notification-settings/{}", dm.id),
            &alice.token,
            Some(json!({ "level": null, "muted": true })),
            StatusCode::OK,
        )
        .await;
    let path = format!("/users/@me/channels/{}", dm.id);
    let (status, _) = srv
        .call(Method::DELETE, &path, Some(&alice.token), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_ws, ready) = connect_ready(&srv, &alice.token).await;
    assert_eq!(ready["d"]["dm_channels"], json!([]));
    let settings = &ready["d"]["notification_settings"];
    assert_eq!(settings[0]["target_id"], dm.id.to_string());
    assert_eq!(settings[0]["muted"], true);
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
            if !matches!(
                event["t"].as_str(),
                Some("PRESENCE_UPDATE" | "TYPING_START" | "MESSAGE_ACK")
            ) {
                return event;
            }
        }
    }
}

async fn dm_ids(srv: &TestServer, user: &Session) -> Vec<String> {
    let dms: Vec<Channel> = srv
        .ok(
            Method::GET,
            "/users/@me/channels",
            &user.token,
            None,
            StatusCode::OK,
        )
        .await;
    dms.into_iter().map(|c| c.id.to_string()).collect()
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn closed_dm_comes_back(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let carol = srv.register_open("carol").await;
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({ "recipient": bob.handle, "encrypted": false })),
            StatusCode::OK,
        )
        .await;
    let path = format!("/users/@me/channels/{}", dm.id);

    // Only participants can close it; it leaves only my list.
    let (status, _) = srv
        .call(Method::DELETE, &path, Some(&carol.token), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let mut alice_ws = connect(&srv, &alice.token).await;
    let (status, body) = srv
        .call(Method::DELETE, &path, Some(&alice.token), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let ev = next_event(&mut alice_ws).await;
    assert_eq!(ev["t"], "CHANNEL_DELETE");
    assert_eq!(ev["d"]["id"], dm.id.to_string());
    assert_eq!(ev["d"]["guild_id"], Value::Null);
    assert!(dm_ids(&srv, &alice).await.is_empty());
    assert_eq!(dm_ids(&srv, &bob).await, vec![dm.id.to_string()]);
    // Closing twice is fine.
    let (status, _) = srv
        .call(Method::DELETE, &path, Some(&alice.token), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // A new message brings it back, announced before the message.
    let _: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/messages", dm.id),
            &bob.token,
            Some(json!({ "content": "still there?" })),
            StatusCode::CREATED,
        )
        .await;
    let ev = next_event(&mut alice_ws).await;
    assert_eq!(ev["t"], "CHANNEL_CREATE");
    assert_eq!(ev["d"]["id"], dm.id.to_string());
    let ev = next_event(&mut alice_ws).await;
    assert_eq!(ev["t"], "MESSAGE_CREATE");
    assert_eq!(dm_ids(&srv, &alice).await, vec![dm.id.to_string()]);

    // Opening it again brings it back too (only for me).
    srv.call(Method::DELETE, &path, Some(&alice.token), None)
        .await;
    srv.call(Method::DELETE, &path, Some(&bob.token), None)
        .await;
    assert_eq!(next_event(&mut alice_ws).await["t"], "CHANNEL_DELETE");
    let again: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({ "recipient": bob.handle, "encrypted": false })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(again.id, dm.id, "the same DM with its history");
    assert_eq!(next_event(&mut alice_ws).await["t"], "CHANNEL_CREATE");
    assert_eq!(dm_ids(&srv, &alice).await, vec![dm.id.to_string()]);
    assert!(dm_ids(&srv, &bob).await.is_empty());
}

/// Full login of `user` (from `home`) at `target`.
async fn remote_session(home: &TestServer, user: &Session, target: &TestServer) -> Session {
    let res: FederationTokenResponse = home
        .ok(
            Method::POST,
            "/federation/token",
            &user.token,
            Some(json!({ "audience": target.server_name })),
            StatusCode::OK,
        )
        .await;
    let (status, body) = target
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(json!({ "token": res.token })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tokens: TokenResponse = serde_json::from_value(body).unwrap();
    Session {
        token: tokens.access_token,
        refresh: tokens.refresh_token,
        id: tokens.user.id.to_string(),
        handle: tokens.user.handle.to_string(),
    }
}

/// Pretends that the marks and sessions of users of other servers are
/// older than the retention period.
async fn age_everything(srv: &TestServer) {
    sqlx::query(
        "UPDATE users SET inactive_since = now() - interval '31 days'
         WHERE inactive_since IS NOT NULL",
    )
    .execute(&srv.state.db)
    .await
    .unwrap();
    sqlx::query("UPDATE refresh_tokens SET created_at = now() - interval '2 hours'")
        .execute(&srv.state.db)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn remote_users_with_nothing_left_are_forgotten(db: PgPool) {
    let db_b = second_database(&db, "b").await;
    let (a, b) = (spawn(db).await, spawn(db_b).await);
    let bob = b.register("bob").await;
    let guild: GuildDetail = b
        .ok(
            Method::POST,
            "/guilds",
            &bob.token,
            Some(json!({"name":"B Guild"})),
            StatusCode::CREATED,
        )
        .await;
    let invite: Invite = b
        .ok(
            Method::POST,
            &format!("/guilds/{}/invites", guild.guild.id),
            &bob.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;
    // Alice writes before leaving, Carol only visits, Dave stays.
    let mut at_b = Vec::new();
    for name in ["alice", "carol", "dave"] {
        let user = a.register(name).await;
        let session = remote_session(&a, &user, &b).await;
        let _: GuildDetail = b
            .ok(
                Method::POST,
                &format!("/invites/{}", invite.code),
                &session.token,
                None,
                StatusCode::OK,
            )
            .await;
        at_b.push((user, session));
    }
    let _: Message = b
        .ok(
            Method::POST,
            &format!("/channels/{}/messages", guild.channels[0].id),
            &at_b[0].1.token,
            Some(json!({ "content": "bye" })),
            StatusCode::CREATED,
        )
        .await;
    for (_, session) in &at_b[..2] {
        let (status, body) = b
            .call(
                Method::DELETE,
                &format!("/guilds/{}/members/@me", guild.guild.id),
                Some(&session.token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }

    // First they are only marked.
    let outcome = run_once(&b.state).await.unwrap();
    assert_eq!(
        outcome,
        Outcome {
            marked: 2,
            ..Outcome::default()
        }
    );
    // A session in use (e.g. about to accept an invite) waits.
    sqlx::query("UPDATE users SET inactive_since = now() - interval '31 days'")
        .execute(&b.state.db)
        .await
        .unwrap();
    assert_eq!(run_once(&b.state).await.unwrap(), Outcome::default());

    age_everything(&b).await;
    let outcome = run_once(&b.state).await.unwrap();
    assert_eq!(
        outcome,
        Outcome {
            marked: 0,
            deleted: 1,
            pruned: 1
        }
    );
    let rows: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT username, display_name, pruned_at IS NOT NULL FROM users
         WHERE home_server IS NOT NULL ORDER BY username",
    )
    .fetch_all(&b.state.db)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            ("alice".to_owned(), "alice".to_owned(), true),
            ("dave".to_owned(), "dave".to_owned(), false),
        ],
        "Alice is kept for her message, Carol is gone, Dave is untouched"
    );
    // Their sessions ended.
    for (_, session) in &at_b[..2] {
        let (status, _) = b
            .call(Method::GET, "/users/@me", Some(&session.token), None)
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _) = b
        .call(Method::GET, "/users/@me", Some(&at_b[2].1.token), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    // Alice's old message still has its author.
    let messages: Vec<Message> = b
        .ok(
            Method::GET,
            &format!("/channels/{}/messages", guild.channels[0].id),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(messages
        .iter()
        .any(|m| m.author.handle.to_string() == at_b[0].0.handle));

    // Coming back works, with the same id for Alice and a new one for Carol.
    let alice_again = remote_session(&a, &at_b[0].0, &b).await;
    assert_eq!(alice_again.id, at_b[0].1.id);
    let carol_again = remote_session(&a, &at_b[1].0, &b).await;
    assert_ne!(carol_again.id, at_b[1].1.id);
    let pruned: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE pruned_at IS NOT NULL")
        .fetch_one(&b.state.db)
        .await
        .unwrap();
    assert_eq!(pruned, 0);
    // Pruned users aren't handled again; a guild clears the mark.
    let _: GuildDetail = b
        .ok(
            Method::POST,
            &format!("/invites/{}", invite.code),
            &carol_again.token,
            None,
            StatusCode::OK,
        )
        .await;
    let outcome = run_once(&b.state).await.unwrap();
    assert_eq!(outcome.marked, 1, "only Alice, who didn't join again");
}
