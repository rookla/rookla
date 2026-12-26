//! Federation between two in-process servers, A and B, each with its own
//! database.

mod common;

use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use rookla_proto::api::{Channel, GuildDetail, Invite, Member, Message, TokenResponse};
use rookla_proto::federation::{headers, s2s_signing_input, FederationTokenResponse, RemoteDm};
use rookla_server::federation::FederationMode;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::Message as Ws;

use common::{second_database, spawn, spawn_with, Session, TestServer};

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
            let event: Value = serde_json::from_str(&text).unwrap();
            // Presence changes interleave with everything; tests that
            // care use their own reader.
            if event["t"] != "PRESENCE_UPDATE" {
                return event;
            }
        }
    }
}

/// Asks `home` for a federation token for `target`.
async fn federation_token(home: &TestServer, user: &Session, target: &TestServer) -> String {
    let res: FederationTokenResponse = home
        .ok(
            Method::POST,
            "/federation/token",
            &user.token,
            Some(json!({ "audience": target.server_name })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(res.audience, target.server_name);
    res.token
}

/// Full login of `user` (from `home`) at `target`.
async fn remote_session(home: &TestServer, user: &Session, target: &TestServer) -> Session {
    let token = federation_token(home, user, target).await;
    let (status, body) = target
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(json!({ "token": token })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tokens: TokenResponse = serde_json::from_value(body).unwrap();
    assert_eq!(
        tokens.user.handle.to_string(),
        user.handle,
        "handle keeps the home server"
    );
    Session {
        token: tokens.access_token,
        refresh: tokens.refresh_token,
        id: tokens.user.id.to_string(),
        handle: tokens.user.handle.to_string(),
    }
}

async fn pair(db: PgPool) -> (TestServer, TestServer) {
    let db_b = second_database(&db, "b").await;
    (spawn(db).await, spawn(db_b).await)
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn remote_user_joins_guild_and_chats(db: PgPool) {
    let (a, b) = pair(db).await;
    let alice = a.register("alice").await;
    let bob = b.register("bob").await;

    // Bob hosts a guild on B.
    let guild: GuildDetail = b
        .ok(
            Method::POST,
            "/guilds",
            &bob.token,
            Some(json!({"name":"B Guild"})),
            StatusCode::CREATED,
        )
        .await;
    let general = guild.channels[0].id;
    let invite: Invite = b
        .ok(
            Method::POST,
            &format!("/guilds/{}/invites", guild.guild.id),
            &bob.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;

    // Alice (home A) opens a session at B and joins with the invite.
    let alice_at_b = remote_session(&a, &alice, &b).await;
    let (mut bob_ws, _) = connect(&b, &bob.token).await;
    let joined: GuildDetail = b
        .ok(
            Method::POST,
            &format!("/invites/{}", invite.code),
            &alice_at_b.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(joined.guild.id, guild.guild.id);
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "MEMBER_ADD");
    assert_eq!(ev["d"]["member"]["user"]["handle"], alice.handle);
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["d"]["kind"], "member_join");
    assert_eq!(ev["d"]["author"]["handle"], alice.handle);

    // Alice's gateway at B gets Bob's messages; Bob gets hers.
    let (mut alice_ws, ready) = connect(&b, &alice_at_b.token).await;
    assert_eq!(ready["d"]["guilds"].as_array().unwrap().len(), 1);
    let _: Message = b
        .ok(
            Method::POST,
            &format!("/channels/{general}/messages"),
            &bob.token,
            Some(json!({"content":"welcome"})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(next_event(&mut alice_ws).await["d"]["content"], "welcome");
    // Bob sees his own message too.
    assert_eq!(next_event(&mut bob_ws).await["d"]["content"], "welcome");
    let sent: Message = b
        .ok(
            Method::POST,
            &format!("/channels/{general}/messages"),
            &alice_at_b.token,
            Some(json!({"content":"hi from A"})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(sent.author.handle.to_string(), alice.handle);
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(
        (ev["t"].as_str(), ev["d"]["content"].as_str()),
        (Some("MESSAGE_CREATE"), Some("hi from A"))
    );

    let members: Vec<Member> = b
        .ok(
            Method::GET,
            &format!("/guilds/{}/members", guild.guild.id),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(members
        .iter()
        .any(|m| m.user.handle.to_string() == alice.handle));

    // The remote account has no password at B, and refresh works.
    let (s, _) = b
        .call(
            Method::POST,
            "/auth/login",
            None,
            Some(json!({"username":"alice","password":"hunter2hunter2"})),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = b
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(json!({"refresh_token": alice_at_b.refresh})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);

    // A second session reuses the same remote user record.
    let again = remote_session(&a, &alice, &b).await;
    assert_eq!(again.id, alice_at_b.id);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn token_misuse_is_rejected(db: PgPool) {
    let (a, b) = pair(db).await;
    let alice = a.register("alice").await;

    // Replay: a token works exactly once.
    let token = federation_token(&a, &alice, &b).await;
    let session = |t: &str| json!({ "token": t });
    let (s, _) = b
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(session(&token)),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, body) = b
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(session(&token)),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{body}");

    // Wrong audience: a token for another server is useless at B.
    let other: FederationTokenResponse = a
        .ok(
            Method::POST,
            "/federation/token",
            &alice.token,
            Some(json!({"audience":"elsewhere.example"})),
            StatusCode::OK,
        )
        .await;
    let (s, _) = b
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(session(&other.token)),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // An access token is not a federation token...
    let (s, _) = b
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(session(&alice.token)),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // ...and a federation token is not an access token, at either server.
    let fresh = federation_token(&a, &alice, &b).await;
    let (s, _) = a.call(Method::GET, "/users/@me", Some(&fresh), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = b.call(Method::GET, "/users/@me", Some(&fresh), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Garbage and tokens issued for oneself.
    let (s, _) = b
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(session("v4.public.x")),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = a
        .call(
            Method::POST,
            "/federation/token",
            Some(&alice.token),
            Some(json!({"audience": a.server_name})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Remote users cannot mint federation tokens at the server they visit.
    let alice_at_b = remote_session(&a, &alice, &b).await;
    let (s, body) = b
        .call(
            Method::POST,
            "/federation/token",
            Some(&alice_at_b.token),
            Some(json!({"audience": a.server_name})),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("remote_user"))
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn federation_policy_is_enforced(db: PgPool) {
    let db_b = second_database(&db, "b").await;
    let db_c = second_database(&db, "c").await;
    let a = spawn(db).await;
    let a_name = a.server_name.clone();
    let b = spawn_with(db_b, |c| {
        c.federation.blocklist.insert(a_name.clone());
    })
    .await;
    let alice = a.register("alice").await;

    // B blocks A: sessions are refused.
    let token = federation_token(&a, &alice, &b).await;
    let (s, body) = b
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(json!({ "token": token })),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("federation_denied"))
    );

    // A server with federation closed issues no tokens and opens no DMs.
    let c = spawn_with(db_c, |c| c.federation.mode = FederationMode::Closed).await;
    let carol = c.register("carol").await;
    let (s, _) = c
        .call(
            Method::POST,
            "/federation/token",
            Some(&carol.token),
            Some(json!({"audience": a.server_name})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = c
        .call(
            Method::POST,
            "/users/@me/channels",
            Some(&carol.token),
            Some(json!({"recipient": alice.handle})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn federated_direct_messages(db: PgPool) {
    let (a, b) = pair(db).await;
    let alice = a.register_open("alice").await;
    let bob = b.register_open("bob").await;
    let (mut bob_ws, ready) = connect(&b, &bob.token).await;
    assert_eq!(ready["d"]["remote_dms"].as_array().unwrap().len(), 0);

    // Unknown users on B are reported as not found.
    let (s, _) = a
        .call(
            Method::POST,
            "/users/@me/channels",
            Some(&alice.token),
            Some(json!({"recipient": format!("@nobody:{}", b.server_name)})),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Alice opens a DM with Bob; it is hosted on A.
    let dm: Channel = a
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle, "encrypted": false})),
            StatusCode::OK,
        )
        .await;
    assert!(dm
        .recipients
        .iter()
        .any(|u| u.handle.to_string() == bob.handle));

    // B tells Bob's clients where it lives.
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "REMOTE_DM_CREATE");
    let link: RemoteDm = serde_json::from_value(ev["d"].clone()).unwrap();
    assert_eq!(link.server, a.server_name);
    assert_eq!(link.channel_id, dm.id);
    assert_eq!(link.with.to_string(), alice.handle);
    let listed: Vec<RemoteDm> = b
        .ok(
            Method::GET,
            "/users/@me/remote-dms",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(listed, vec![link]);

    // Opening it again does not create a second channel.
    let again: Channel = a
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(again.id, dm.id);

    // Bob joins the conversation at A with a federated session.
    let bob_at_a = remote_session(&b, &bob, &a).await;
    let path = format!("/channels/{}/messages", dm.id);
    let _: Message = a
        .ok(
            Method::POST,
            &path,
            &alice.token,
            Some(json!({"content":"hallo bob"})),
            StatusCode::CREATED,
        )
        .await;
    let msgs: Vec<Message> = a
        .ok(Method::GET, &path, &bob_at_a.token, None, StatusCode::OK)
        .await;
    assert_eq!(msgs[0].content, "hallo bob");
    let _: Message = a
        .ok(
            Method::POST,
            &path,
            &bob_at_a.token,
            Some(json!({"content":"hi alice"})),
            StatusCode::CREATED,
        )
        .await;
    let dms: Vec<Channel> = a
        .ok(
            Method::GET,
            "/users/@me/channels",
            &bob_at_a.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(dms.len(), 1);

    // Bob can't open a second DM with Alice hosted on his own server.
    let (s, body) = b
        .call(
            Method::POST,
            "/users/@me/channels",
            Some(&bob.token),
            Some(json!({"recipient": alice.handle})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "dm_hosted_elsewhere");
}

/// Builds the headers of a signed S2S request.
fn signed_headers(
    key: &SigningKey,
    key_id: &str,
    origin: &str,
    destination: &str,
    timestamp: i64,
    request_id: &str,
    signed_body: &[u8],
) -> Vec<(&'static str, String)> {
    let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(signed_body));
    let input = s2s_signing_input(
        "POST",
        "/api/v0/s2s/dm",
        origin,
        destination,
        timestamp,
        request_id,
        &digest,
    );
    let sig = key.sign(input.as_bytes());
    vec![
        (headers::ORIGIN, origin.to_owned()),
        (headers::DESTINATION, destination.to_owned()),
        (headers::TIMESTAMP, timestamp.to_string()),
        (headers::REQUEST_ID, request_id.to_owned()),
        (headers::KEY_ID, key_id.to_owned()),
        (headers::SIGNATURE, URL_SAFE_NO_PAD.encode(sig.to_bytes())),
    ]
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn s2s_signatures_are_verified(db: PgPool) {
    let (a, b) = pair(db).await;
    let _bob = b.register_open("bob").await;
    let key_id = format!(
        "ed25519:{}",
        &URL_SAFE_NO_PAD.encode(a.signing_key.verifying_key().as_bytes())[..8]
    );
    let body = json!({
        "channel_id": "123",
        "from": format!("@alice:{}", a.server_name),
        "from_display_name": "Alice",
        "to": format!("@bob:{}", b.server_name),
    })
    .to_string();
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let client = reqwest::Client::new();
    let send = |hdrs: Vec<(&'static str, String)>, body: String| {
        let mut req = client
            .post(format!("http://{}/api/v0/s2s/dm", b.addr))
            .header("content-type", "application/json")
            .body(body);
        for (k, v) in hdrs {
            req = req.header(k, v);
        }
        async move { req.send().await.unwrap().status() }
    };

    // A correctly signed request is accepted exactly once.
    let ok = signed_headers(
        &a.signing_key,
        &key_id,
        &a.server_name,
        &b.server_name,
        now,
        "r1",
        body.as_bytes(),
    );
    assert_eq!(send(ok.clone(), body.clone()).await, StatusCode::OK);
    assert_eq!(
        send(ok, body.clone()).await,
        StatusCode::UNAUTHORIZED,
        "replay"
    );

    // Tampered body.
    let hdrs = signed_headers(
        &a.signing_key,
        &key_id,
        &a.server_name,
        &b.server_name,
        now,
        "r2",
        body.as_bytes(),
    );
    let tampered = body.replace("Alice", "Mallory");
    assert_eq!(send(hdrs, tampered).await, StatusCode::UNAUTHORIZED);

    // Signed with a key that is not A's.
    let forged = SigningKey::from_bytes(&[7u8; 32]);
    let hdrs = signed_headers(
        &forged,
        &key_id,
        &a.server_name,
        &b.server_name,
        now,
        "r3",
        body.as_bytes(),
    );
    assert_eq!(send(hdrs, body.clone()).await, StatusCode::UNAUTHORIZED);

    // Too old.
    let hdrs = signed_headers(
        &a.signing_key,
        &key_id,
        &a.server_name,
        &b.server_name,
        now - 3600,
        "r4",
        body.as_bytes(),
    );
    assert_eq!(send(hdrs, body.clone()).await, StatusCode::UNAUTHORIZED);

    // Addressed to another server.
    let hdrs = signed_headers(
        &a.signing_key,
        &key_id,
        &a.server_name,
        "elsewhere.example",
        now,
        "r5",
        body.as_bytes(),
    );
    assert_eq!(send(hdrs, body.clone()).await, StatusCode::UNAUTHORIZED);

    // A may not speak for users of other servers.
    let spoof = body.replace(&format!("@alice:{}", a.server_name), "@alice:third.example");
    let hdrs = signed_headers(
        &a.signing_key,
        &key_id,
        &a.server_name,
        &b.server_name,
        now,
        "r6",
        spoof.as_bytes(),
    );
    assert_eq!(send(hdrs, spoof).await, StatusCode::FORBIDDEN);

    // The same pair again with another channel: replaces the first.
    let again = body.replace("\"123\"", "\"124\"");
    let hdrs = signed_headers(
        &a.signing_key,
        &key_id,
        &a.server_name,
        &b.server_name,
        now,
        "r7",
        again.as_bytes(),
    );
    assert_eq!(send(hdrs, again).await, StatusCode::OK);
    let channels: Vec<i64> = sqlx::query_scalar("SELECT channel_id FROM remote_dms")
        .fetch_all(&b.state.db)
        .await
        .unwrap();
    assert_eq!(channels, [124]);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn moderation_applies_to_remote_users(db: PgPool) {
    let (a, b) = pair(db).await;
    let owner = b.register("admin").await; // operator on B
    let alice = a.register("alice").await;
    let remote = remote_session(&a, &alice, &b).await;

    // Profile and password are managed at the home server.
    let (s, body) = b
        .call(
            Method::POST,
            "/users/@me/password",
            Some(&remote.token),
            Some(json!({"current_password":"x","new_password":"long-enough-1"})),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("remote_user"))
    );
    let (s, _) = b
        .call(
            Method::PATCH,
            "/users/@me",
            Some(&remote.token),
            Some(json!({"display_name":"x"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // A ban on B keeps the remote user out of B's guild.
    let guild: Value = b
        .ok(
            Method::POST,
            "/guilds",
            &owner.token,
            Some(json!({"name":"G"})),
            StatusCode::CREATED,
        )
        .await;
    let gid = guild["id"].as_str().unwrap();
    let invite: Value = b
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/invites"),
            &owner.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;
    let code = invite["code"].as_str().unwrap();
    let _: Value = b
        .ok(
            Method::POST,
            &format!("/invites/{code}"),
            &remote.token,
            None,
            StatusCode::OK,
        )
        .await;
    let (s, _) = b
        .call(
            Method::PUT,
            &format!("/guilds/{gid}/bans/{}", remote.id),
            Some(&owner.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, body) = b
        .call(
            Method::POST,
            &format!("/invites/{code}"),
            Some(&remote.token),
            None,
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("banned"))
    );

    // Suspending the remote user on B revokes the session and blocks new ones.
    let (s, _) = b
        .call(
            Method::PUT,
            &format!("/admin/users/{}/suspension", remote.id),
            Some(&owner.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = b
        .call(Method::GET, "/users/@me", Some(&remote.token), None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let token = federation_token(&a, &alice, &b).await;
    let (s, body) = b
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(json!({ "token": token })),
        )
        .await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("account_suspended"))
    );
    // Alice's home account on A is unaffected.
    let (s, _) = a
        .call(Method::GET, "/users/@me", Some(&alice.token), None)
        .await;
    assert_eq!(s, StatusCode::OK);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn concurrent_remote_dm_requests_create_one_channel(db: PgPool) {
    let (a, b) = pair(db).await;
    let alice = a.register_open("alice").await;
    let bob = b.register_open("bob").await;
    let open = || {
        a.call(
            Method::POST,
            "/users/@me/channels",
            Some(&alice.token),
            Some(json!({"recipient": bob.handle, "encrypted": false})),
        )
    };
    let results = futures_util::future::join_all((0..4).map(|_| open())).await;
    let ids: Vec<String> = results
        .iter()
        .map(|(s, v)| {
            assert_eq!(*s, StatusCode::OK, "{v}");
            v["id"].as_str().unwrap().to_owned()
        })
        .collect();
    assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
    // Bob's server knows exactly that one channel.
    let links: Vec<i64> = sqlx::query_scalar("SELECT channel_id FROM remote_dms")
        .fetch_all(&b.state.db)
        .await
        .unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].to_string(), ids[0]);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn discovery_follows_one_delegation(db: PgPool) {
    // "example.org" (the delegator) only serves a delegation document; the
    // real server A runs elsewhere but uses the delegator's name.
    let delegator = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let name = format!("127.0.0.1:{}", delegator.local_addr().unwrap().port());
    let db_b = second_database(&db, "b").await;
    let a_name = name.clone();
    let a = spawn_with(db, move |c| c.server_name = a_name).await;
    let b = spawn(db_b).await;
    let doc = json!({"server_name": name, "delegate_to": a.addr.to_string()});
    let app = axum::Router::new().route(
        "/.well-known/rookla",
        axum::routing::get(move || {
            let doc = doc.clone();
            async move { axum::Json(doc) }
        }),
    );
    tokio::spawn(async move { axum::serve(delegator, app).await.unwrap() });

    let alice = a.register_open("alice").await;
    assert!(alice.handle.ends_with(&format!(":{name}")));
    // B verifies Alice's federation token with A's keys, found via delegation.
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
    assert_eq!(body["user"]["handle"], alice.handle);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn home_server_lists_federated_servers(db: PgPool) {
    let (a, b) = pair(db).await;
    let alice = a.register_open("alice").await;
    let list = || {
        a.call(
            Method::GET,
            "/users/@me/federated-servers",
            Some(&alice.token),
            None,
        )
    };
    assert_eq!(list().await.1, json!([]));
    remote_session(&a, &alice, &b).await;
    assert_eq!(list().await.1, json!([b.server_name]));
    // A server that doesn't answer isn't remembered.
    let _: FederationTokenResponse = a
        .ok(
            Method::POST,
            "/federation/token",
            &alice.token,
            Some(json!({ "audience": "127.0.0.1:1" })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(list().await.1, json!([b.server_name]));

    let path = format!("/users/@me/federated-servers/{}", b.server_name);
    let (s, _) = a
        .call(Method::DELETE, &path, Some(&alice.token), None)
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list().await.1, json!([]));
    // A new session there lists it again.
    federation_token(&a, &alice, &b).await;
    assert_eq!(list().await.1, json!([b.server_name]));
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn account_deletion_reaches_other_servers(db: PgPool) {
    let db_b = second_database(&db, "b").await;
    let pool_b = db_b.clone();
    let a = spawn(db).await;
    let b = spawn(db_b).await;
    let alice = a.register("alice").await;
    let bob = b.register("bob").await;
    let carol = b.register("carol").await;
    let dave = b.register("dave").await;
    let alice_at_b = remote_session(&a, &alice, &b).await;

    // Three guilds on B: Bob's (Alice chats there), one Alice gets with
    // Carol and Dave in it (Dave has a role), one Alice gets alone.
    let mut guilds = Vec::new();
    for name in ["Bob's", "Shared", "Lonely"] {
        let g: GuildDetail = b
            .ok(
                Method::POST,
                "/guilds",
                &bob.token,
                Some(json!({ "name": name })),
                StatusCode::CREATED,
            )
            .await;
        let invite: Invite = b
            .ok(
                Method::POST,
                &format!("/guilds/{}/invites", g.guild.id),
                &bob.token,
                Some(json!({})),
                StatusCode::CREATED,
            )
            .await;
        let mut joiners = vec![&alice_at_b];
        if name == "Shared" {
            joiners.extend([&carol, &dave]);
        }
        for s in joiners {
            let _: GuildDetail = b
                .ok(
                    Method::POST,
                    &format!("/invites/{}", invite.code),
                    &s.token,
                    None,
                    StatusCode::OK,
                )
                .await;
        }
        guilds.push(g);
    }
    let (bobs, shared, lonely) = (&guilds[0], &guilds[1], &guilds[2]);
    let role: Value = b
        .ok(
            Method::POST,
            &format!("/guilds/{}/roles", shared.guild.id),
            &bob.token,
            Some(json!({ "name": "helper" })),
            StatusCode::CREATED,
        )
        .await;
    let (s, _) = b
        .call(
            Method::PUT,
            &format!(
                "/guilds/{}/members/{}/roles/{}",
                shared.guild.id,
                dave.id,
                role["id"].as_str().unwrap()
            ),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    for g in [shared, lonely] {
        let _: Value = b
            .ok(
                Method::PATCH,
                &format!("/guilds/{}", g.guild.id),
                &bob.token,
                Some(json!({ "owner_id": alice_at_b.id })),
                StatusCode::OK,
            )
            .await;
    }
    let (s, _) = b
        .call(
            Method::DELETE,
            &format!("/guilds/{}/members/@me", lonely.guild.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let general = bobs.channels[0].id;
    let sent: Message = b
        .ok(
            Method::POST,
            &format!("/channels/{general}/messages"),
            &alice_at_b.token,
            Some(json!({ "content": "bye soon" })),
            StatusCode::CREATED,
        )
        .await;

    // Alice deletes her account at home, messages included.
    let (s, body) = a
        .call(
            Method::DELETE,
            "/users/@me",
            Some(&alice.token),
            Some(json!({ "password": "hunter2hunter2", "delete_messages": true })),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{body}");

    // B erases its copy of her.
    let mut deleted = false;
    for _ in 0..50 {
        let at: Option<Option<time::OffsetDateTime>> = sqlx::query_scalar(
            "SELECT deleted_at FROM users WHERE username = 'alice' AND home_server = $1",
        )
        .bind(&a.server_name)
        .fetch_optional(&pool_b)
        .await
        .unwrap();
        if at.flatten().is_some() {
            deleted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(deleted, "B never heard about the deletion");
    let (s, _) = b
        .call(Method::GET, "/users/@me", Some(&alice_at_b.token), None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let members: i64 = sqlx::query_scalar("SELECT count(*) FROM members WHERE user_id = $1")
        .bind(alice_at_b.id.parse::<i64>().unwrap())
        .fetch_one(&pool_b)
        .await
        .unwrap();
    assert_eq!(members, 0);
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM messages WHERE id = $1")
        .bind(sent.id.0 as i64)
        .fetch_one(&pool_b)
        .await
        .unwrap();
    assert_eq!(kept, 0);
    // Dave (highest role) owns the shared guild; the lonely one is gone.
    let owner: i64 = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = $1")
        .bind(shared.guild.id.0 as i64)
        .fetch_one(&pool_b)
        .await
        .unwrap();
    assert_eq!(owner.to_string(), dave.id);
    let lonely_left: i64 = sqlx::query_scalar("SELECT count(*) FROM guilds WHERE id = $1")
        .bind(lonely.guild.id.0 as i64)
        .fetch_one(&pool_b)
        .await
        .unwrap();
    assert_eq!(lonely_left, 0);
    let name: String = sqlx::query_scalar(
        "SELECT display_name FROM users WHERE username = 'alice' AND home_server = $1",
    )
    .bind(&a.server_name)
    .fetch_one(&pool_b)
    .await
    .unwrap();
    assert_eq!(name, rookla_server::api::data::DELETED_NAME);
}

/// The channel exists before the other server hears of it, and a retry
/// after a lost answer announces the same one.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn a_remote_dm_exists_before_it_is_announced(db: PgPool) {
    use std::sync::{Arc, Mutex};

    let a = spawn(db).await;
    let alice = a.register_open("alice").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let name = listener.local_addr().unwrap().to_string();
    // The answers of the other server, and the channels it was told.
    let answers = Arc::new(Mutex::new(vec![200, 500, 404]));
    let told: Arc<Mutex<Vec<i64>>> = Arc::default();
    let doc = json!({
        "server_name": name,
        "api_base_url": format!("http://{name}/api/v0"),
        "protocol_version": "0",
        "signing_keys": [],
    });
    let (pool, script, log) = (a.state.db.clone(), answers.clone(), told.clone());
    let app = axum::Router::new()
        .route(
            "/.well-known/rookla",
            axum::routing::get(move || {
                let doc = doc.clone();
                async move { axum::Json(doc) }
            }),
        )
        .route(
            "/api/v0/s2s/dm",
            axum::routing::post(move |axum::Json(note): axum::Json<serde_json::Value>| {
                let (pool, script, log) = (pool.clone(), script.clone(), log.clone());
                async move {
                    let id: i64 = note["channel_id"].as_str().unwrap().parse().unwrap();
                    let exists: bool = sqlx::query_scalar(
                        "SELECT EXISTS (SELECT 1 FROM dm_participants WHERE channel_id = $1)",
                    )
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                    assert!(exists);
                    log.lock().unwrap().push(id);
                    let status = script.lock().unwrap().pop().unwrap();
                    (
                        StatusCode::from_u16(status).unwrap(),
                        axum::Json(json!({ "display_name": "Bob" })),
                    )
                }
            }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let open = || {
        a.call(
            Method::POST,
            "/users/@me/channels",
            Some(&alice.token),
            Some(json!({"recipient": format!("@bob:{name}"), "encrypted": false})),
        )
    };
    let listed = || async {
        let (_, dms) = a
            .call(Method::GET, "/users/@me/channels", Some(&alice.token), None)
            .await;
        dms.as_array().unwrap().len()
    };
    // Refused: nothing stays.
    assert_eq!(open().await.0, StatusCode::NOT_FOUND);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM channels")
        .fetch_one(&a.state.db)
        .await
        .unwrap();
    assert_eq!(left, 0);
    // No clear answer: kept, but not shown yet.
    assert_eq!(open().await.0, StatusCode::BAD_GATEWAY);
    assert_eq!(listed().await, 0);
    let (s, dm) = open().await;
    assert_eq!(s, StatusCode::OK, "{dm}");
    assert_eq!(listed().await, 1);
    let told = told.lock().unwrap().clone();
    assert_eq!(told.len(), 3);
    assert_eq!(told[1], told[2]);
    assert_eq!(dm["id"], told[2].to_string());
    // Announced once: opening it again asks nobody.
    assert_eq!(open().await.0, StatusCode::OK);
}

/// After a restart with a server on the blocklist, its users' sessions end.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn sessions_of_blocked_servers_end(db: PgPool) {
    let (a, b) = pair(db).await;
    let alice = a.register("alice").await;
    let bob = b.register("bob").await;
    let remote = remote_session(&a, &alice, &b).await;

    let (name, key, blocked) = (
        b.server_name.clone(),
        b.signing_key.clone(),
        a.server_name.clone(),
    );
    let restarted = common::spawn_full(
        b.state.db.clone(),
        |c| {
            c.server_name = name;
            c.federation.blocklist.insert(blocked);
        },
        |_| rookla_server::keys::ServerKey::from_signing_key(key),
    )
    .await;
    let ended = rookla_server::federation::end_denied_sessions(&restarted.state)
        .await
        .unwrap();
    assert_eq!(ended, 1);
    rookla_server::load_guard(&restarted.state).await.unwrap();
    for (user, expected) in [(&remote, StatusCode::UNAUTHORIZED), (&bob, StatusCode::OK)] {
        let (s, _) = restarted
            .call(Method::GET, "/users/@me", Some(&user.token), None)
            .await;
        assert_eq!(s, expected);
        let (s, _) = restarted
            .call(
                Method::POST,
                "/auth/refresh",
                None,
                Some(json!({ "refresh_token": user.refresh })),
            )
            .await;
        assert_eq!(s, expected);
    }
}

/// Notifications that arrive late don't undo newer ones.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn outdated_notifications_are_ignored(db: PgPool) {
    use rookla_proto::federation::{DmBlockNotification, Empty, ProfileUpdate};
    use rookla_server::federation::s2s;

    let (a, b) = pair(db).await;
    let alice = a.register_open("alice").await;
    let bob = b.register_open("bob").await;
    let dm: Channel = a
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle, "encrypted": false})),
            StatusCode::OK,
        )
        .await;

    // B knows Alice only from this DM.
    let (mut ws, _) = connect(&b, &bob.token).await;
    let rename = |name: &str, revision: u64| ProfileUpdate {
        user: alice.handle.parse().unwrap(),
        display_name: name.to_owned(),
        avatar: None,
        frame: None,
        nameplate: None,
        revision: Some(rookla_proto::Snowflake(revision)),
    };
    for (name, revision) in [("New", 20), ("Old", 10)] {
        let _: Empty = s2s::post(
            &a.state,
            &b.server_name,
            "/s2s/profile",
            &rename(name, revision),
        )
        .await
        .unwrap();
    }
    let event = next_event(&mut ws).await;
    assert_eq!(event["t"], "REMOTE_DM_CREATE", "{event}");
    assert_eq!(event["d"]["with_display_name"], "New");
    let dms: Vec<RemoteDm> = b
        .ok(
            Method::GET,
            "/users/@me/remote-dms",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(dms[0].with_display_name, "New");

    // The same with a record of her.
    let there = remote_session(&a, &alice, &b).await;
    for (name, revision) in [("Newer", 40), ("Old", 30)] {
        let _: Empty = s2s::post(
            &a.state,
            &b.server_name,
            "/s2s/profile",
            &rename(name, revision),
        )
        .await
        .unwrap();
    }
    let me: Value = b
        .ok(
            Method::GET,
            "/users/@me",
            &there.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(me["display_name"], "Newer");

    // Blocked, then unblocked; the block arrives last.
    for (blocked, revision) in [(false, 20), (true, 10)] {
        let note = DmBlockNotification {
            channel_id: dm.id,
            user: bob.handle.parse().unwrap(),
            blocked,
            revision: Some(rookla_proto::Snowflake(revision)),
        };
        let _: Empty = s2s::post(&b.state, &a.server_name, "/s2s/dm/block", &note)
            .await
            .unwrap();
    }
    let _: Message = a
        .ok(
            Method::POST,
            &format!("/channels/{}/messages", dm.id),
            &alice.token,
            Some(json!({ "content": "hi" })),
            StatusCode::CREATED,
        )
        .await;
}

/// A token issued before the account was deleted opens no session, even
/// where the user wasn't known.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn deleted_users_open_no_session(db: PgPool) {
    use rookla_proto::federation::{AccountDeleted, Empty};

    let (a, b) = pair(db).await;
    let alice = a.register("alice").await;
    let token = federation_token(&a, &alice, &b).await;
    let _: Empty = rookla_server::federation::s2s::post(
        &a.state,
        &b.server_name,
        "/s2s/account-deleted",
        &AccountDeleted {
            user: alice.handle.parse().unwrap(),
            delete_messages: false,
        },
    )
    .await
    .unwrap();
    let (s, _) = b
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(json!({ "token": token })),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let known: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&b.state.db)
        .await
        .unwrap();
    assert_eq!(known, 0);
}
