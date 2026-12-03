//! Live profile updates (`USER_UPDATE`), locally and across servers.

mod common;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use rookla_proto::api::{GuildDetail, Invite, TokenResponse, User, UserProfile};
use rookla_proto::federation::FederationTokenResponse;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::Message as Ws;

use common::{second_database, spawn, Session, TestServer};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0";

async fn connect(srv: &TestServer, token: &str) -> Socket {
    let (mut ws, _) = tokio_tungstenite::connect_async(srv.ws_url())
        .await
        .unwrap();
    ws.send(Ws::text(
        json!({"op":"identify","d":{"token":token}}).to_string(),
    ))
    .await
    .unwrap();
    let ready = next_of(&mut ws, "READY").await;
    assert_eq!(ready["t"], "READY");
    ws
}

/// The next event of type `t` (others are skipped).
async fn next_of(ws: &mut Socket, t: &str) -> Value {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {t}"))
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

async fn guild_with(srv: &TestServer, owner: &Session, joiner_token: &str) -> GuildDetail {
    let guild: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &owner.token,
            Some(json!({"name":"G"})),
            StatusCode::CREATED,
        )
        .await;
    let invite: Invite = srv
        .ok(
            Method::POST,
            &format!("/guilds/{}/invites", guild.guild.id),
            &owner.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;
    let _: GuildDetail = srv
        .ok(
            Method::POST,
            &format!("/invites/{}", invite.code),
            joiner_token,
            None,
            StatusCode::OK,
        )
        .await;
    guild
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn local_profile_changes_are_live(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    guild_with(&srv, &alice, &bob.token).await;
    let mut bob_ws = connect(&srv, &bob.token).await;
    let mut alice_ws = connect(&srv, &alice.token).await;

    let _: User = srv
        .ok(
            Method::PATCH,
            "/users/@me",
            &alice.token,
            Some(json!({"display_name":"Alice Liddell"})),
            StatusCode::OK,
        )
        .await;
    for ws in [&mut bob_ws, &mut alice_ws] {
        let event = next_of(ws, "USER_UPDATE").await;
        assert_eq!(event["d"]["id"], alice.id.as_str());
        assert_eq!(event["d"]["display_name"], "Alice Liddell");
    }

    let res = srv
        .http
        .put(srv.url("/api/v0/users/@me/avatar"))
        .bearer_auth(&alice.token)
        .body(PNG)
        .send()
        .await
        .unwrap();
    let me: User = res.json().await.unwrap();
    let event = next_of(&mut bob_ws, "USER_UPDATE").await;
    assert_eq!(event["d"]["avatar"], me.avatar.unwrap().as_str());
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn profile_changes_reach_other_servers(db: PgPool) {
    let db_b = second_database(&db, "b").await;
    let a = spawn(db).await;
    let b = spawn(db_b).await;
    let alice = a.register("alice").await;
    let carol = b.register("carol").await;

    // Alice joins Carol's guild on B with a federated session.
    let token: FederationTokenResponse = a
        .ok(
            Method::POST,
            "/federation/token",
            &alice.token,
            Some(json!({ "audience": b.server_name })),
            StatusCode::OK,
        )
        .await;
    let (status, body) = b
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(json!({ "token": token.token })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let at_b: TokenResponse = serde_json::from_value(body).unwrap();
    guild_with(&b, &carol, &at_b.access_token).await;
    let mut carol_ws = connect(&b, &carol.token).await;

    // A renames Alice and forwards it to B.
    let _: User = a
        .ok(
            Method::PATCH,
            "/users/@me",
            &alice.token,
            Some(json!({"display_name":"Alice from A"})),
            StatusCode::OK,
        )
        .await;
    let event = next_of(&mut carol_ws, "USER_UPDATE").await;
    assert_eq!(event["d"]["handle"], alice.handle.as_str());
    assert_eq!(event["d"]["display_name"], "Alice from A");

    let res = a
        .http
        .put(a.url("/api/v0/users/@me/avatar"))
        .bearer_auth(&alice.token)
        .body(PNG)
        .send()
        .await
        .unwrap();
    let me: User = res.json().await.unwrap();
    let event = next_of(&mut carol_ws, "USER_UPDATE").await;
    assert_eq!(event["d"]["avatar"], me.avatar.unwrap().as_str());

    // Only the user's own server may change them.
    let (status, _) = b
        .call(
            Method::POST,
            "/s2s/profile",
            None,
            Some(json!({"user": alice.handle, "display_name": "Mallory", "avatar": null})),
        )
        .await;
    assert!(status.is_client_error());
    let name: String =
        sqlx::query_scalar("SELECT display_name FROM users WHERE username = 'alice'")
            .fetch_one(&b.state.db)
            .await
            .unwrap();
    assert_eq!(name, "Alice from A");
}

fn profile_path(handle: &str) -> String {
    let encoded: String = handle
        .bytes()
        .map(|b| match b {
            b'@' => "%40".to_owned(),
            b':' => "%3A".to_owned(),
            _ => (b as char).to_string(),
        })
        .collect();
    format!("/profiles?handle={encoded}")
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn self_written_profiles(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;

    let empty: UserProfile = srv
        .ok(
            Method::GET,
            "/users/@me/profile",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(empty, UserProfile::default());

    let saved: UserProfile = srv
        .ok(
            Method::PATCH,
            "/users/@me/profile",
            &alice.token,
            Some(json!({"bio":"  Hello **world**\nline two ","pronouns":"she/her","accent_color":"#AABBCC"})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(saved.bio, "Hello **world**\nline two");
    assert_eq!(saved.accent_color.as_deref(), Some("#aabbcc"));
    assert_eq!(saved.banner_color, None);

    // Absent fields stay, empty strings clear.
    let saved: UserProfile = srv
        .ok(
            Method::PATCH,
            "/users/@me/profile",
            &alice.token,
            Some(json!({"accent_color":"","banner_color":"#102030"})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(saved.pronouns, "she/her");
    assert_eq!(saved.accent_color, None);
    assert_eq!(saved.banner_color.as_deref(), Some("#102030"));

    for bad in [
        json!({"accent_color":"red"}),
        json!({"banner_color":"#12345"}),
        json!({"pronouns":"a\nb"}),
        json!({"bio":"x".repeat(501)}),
    ] {
        let (status, body) = srv
            .call(
                Method::PATCH,
                "/users/@me/profile",
                Some(&alice.token),
                Some(bad),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }

    let seen: UserProfile = srv
        .ok(
            Method::GET,
            &profile_path(&alice.handle),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(seen, saved);
    let (status, _) = srv
        .call(
            Method::GET,
            &profile_path(&format!("@nobody:{}", srv.server_name)),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn profiles_of_other_servers_are_fetched_from_home(db: PgPool) {
    let db_b = second_database(&db, "b").await;
    let a = spawn(db).await;
    let b = spawn(db_b).await;
    let alice = a.register("alice").await;
    let carol = b.register("carol").await;

    let _: UserProfile = b
        .ok(
            Method::PATCH,
            "/users/@me/profile",
            &carol.token,
            Some(json!({"bio":"from B","banner_color":"#000000"})),
            StatusCode::OK,
        )
        .await;
    let seen: UserProfile = a
        .ok(
            Method::GET,
            &profile_path(&carol.handle),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(seen.bio, "from B");
    assert_eq!(seen.banner_color.as_deref(), Some("#000000"));

    let (status, _) = a
        .call(
            Method::GET,
            &profile_path(&format!("@ghost:{}", b.server_name)),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
