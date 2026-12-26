//! DM privacy settings and blocking, locally and across two servers.

mod common;

use reqwest::{Method, StatusCode};
use rookla_proto::api::{Channel, GuildDetail, Invite, Message, TokenResponse};
use rookla_proto::federation::FederationTokenResponse;
use rookla_proto::moderation::{DmPolicy, PrivacySettings};
use rookla_server::federation::outbox::{self, MAX_ATTEMPTS};
use serde_json::{json, Value};
use sqlx::PgPool;

use common::{second_database, spawn, Session, TestServer};

async fn open_dm(srv: &TestServer, from: &Session, to: &Session) -> (StatusCode, Value) {
    srv.call(
        Method::POST,
        "/users/@me/channels",
        Some(&from.token),
        Some(json!({ "recipient": to.handle, "encrypted": false })),
    )
    .await
}

async fn say(srv: &TestServer, user: &Session, channel: &str) -> (StatusCode, Value) {
    srv.call(
        Method::POST,
        &format!("/channels/{channel}/messages"),
        Some(&user.token),
        Some(json!({ "content": "hi" })),
    )
    .await
}

/// Creates a guild owned by `owner` and returns an invite code.
async fn guild_with_invite(srv: &TestServer, owner: &Session) -> String {
    let guild: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &owner.token,
            Some(json!({"name":"Shared"})),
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
    invite.code
}

async fn join(srv: &TestServer, user: &Session, code: &str) {
    let _: GuildDetail = srv
        .ok(
            Method::POST,
            &format!("/invites/{code}"),
            &user.token,
            None,
            StatusCode::OK,
        )
        .await;
}

fn blocks_path(handle: &str) -> String {
    format!("/users/@me/blocks/{}", urlencode(handle))
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn dm_policy_is_enforced(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;

    let settings: PrivacySettings = srv
        .ok(
            Method::GET,
            "/users/@me/privacy",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(settings.dm_policy, DmPolicy::SharedGuilds);
    assert!(settings.blocked.is_empty());

    // Default: strangers can't open a DM.
    let (s, body) = open_dm(&srv, &alice, &bob).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "dm_not_allowed");

    // Sharing a guild is enough.
    let code = guild_with_invite(&srv, &bob).await;
    join(&srv, &alice, &code).await;
    let (s, body) = open_dm(&srv, &alice, &bob).await;
    assert_eq!(s, StatusCode::OK, "{body}");

    // "nobody" refuses new DMs even with a shared guild ...
    let carol = srv.register("carol").await;
    join(&srv, &carol, &code).await;
    srv.set_dm_policy(&bob, "nobody").await;
    let (s, _) = open_dm(&srv, &carol, &bob).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // ... but existing DMs stay usable.
    let dm: Channel = serde_json::from_value(body).unwrap();
    let (s, _) = say(&srv, &alice, &dm.id.to_string()).await;
    assert_eq!(s, StatusCode::CREATED);

    // "everyone" lets anyone in.
    let dave = srv.register("dave").await;
    srv.set_dm_policy(&bob, "everyone").await;
    let (s, _) = open_dm(&srv, &dave, &bob).await;
    assert_eq!(s, StatusCode::OK);

    // The policy belongs to the recipient, not the sender.
    let (s, _) = open_dm(&srv, &bob, &carol).await;
    assert_eq!(s, StatusCode::OK, "carol shares a guild with bob");
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn blocking_closes_dms(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;

    let (_, body) = open_dm(&srv, &alice, &bob).await;
    let dm: Channel = serde_json::from_value(body).unwrap();
    let dm_id = dm.id.to_string();

    let (s, _) = srv
        .call(
            Method::PUT,
            &blocks_path(&bob.handle),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "cannot block yourself");

    let settings: PrivacySettings = srv
        .ok(
            Method::PUT,
            &blocks_path(&alice.handle),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(settings.blocked.len(), 1);
    assert_eq!(settings.blocked[0].to_string(), alice.handle);

    // Nobody can send in the DM, in either direction.
    for user in [&alice, &bob] {
        let (s, body) = say(&srv, user, &dm_id).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "dm_blocked");
    }
    // History stays readable.
    let msgs: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/channels/{dm_id}/messages"),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(msgs.is_empty());

    // A new DM can't be opened despite "everyone" (the existing one is
    // returned, but stays closed).
    let carol = srv.register_open("carol").await;
    let _: PrivacySettings = srv
        .ok(
            Method::PUT,
            &blocks_path(&carol.handle),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    let (s, body) = open_dm(&srv, &carol, &bob).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");

    // Unblocking reopens the DM.
    let settings: PrivacySettings = srv
        .ok(
            Method::DELETE,
            &blocks_path(&alice.handle),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(settings.blocked.len(), 1);
    let (s, _) = say(&srv, &alice, &dm_id).await;
    assert_eq!(s, StatusCode::CREATED);
}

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
    let tokens: TokenResponse = target
        .ok(
            Method::POST,
            "/federation/session",
            "unused",
            Some(json!({ "token": res.token })),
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
async fn federated_privacy_and_blocking(db: PgPool) {
    let db_b = second_database(&db, "b").await;
    let (a, b) = (spawn(db).await, spawn(db_b).await);
    let alice = a.register("alice").await;
    let bob = b.register("bob").await;

    // Bob (home B) does not accept DMs from strangers: B refuses over S2S
    // and A passes the reason on.
    let (s, body) = open_dm(&a, &alice, &bob).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "dm_not_allowed");

    // After bob joins alice's guild on A, A vouches for the shared guild.
    let code = guild_with_invite(&a, &alice).await;
    let bob_at_a = remote_session(&b, &bob, &a).await;
    join(&a, &bob_at_a, &code).await;
    let (s, body) = open_dm(&a, &alice, &bob).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let dm: Channel = serde_json::from_value(body).unwrap();
    let dm_id = dm.id.to_string();
    let (s, _) = say(&a, &alice, &dm_id).await;
    assert_eq!(s, StatusCode::CREATED);

    // Bob blocks alice at his home server; B tells A, which hosts the DM.
    let _: PrivacySettings = b
        .ok(
            Method::PUT,
            &blocks_path(&alice.handle),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    let (s, body) = say(&a, &alice, &dm_id).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "dm_blocked");
    let (s, _) = say(&a, &bob_at_a, &dm_id).await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // Unblocking is forwarded the same way.
    let (s, _) = b
        .call(
            Method::DELETE,
            &blocks_path(&alice.handle),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = say(&a, &alice, &dm_id).await;
    assert_eq!(s, StatusCode::CREATED, "unblock reopens the DM");
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM federation_outbox")
        .fetch_one(&b.state.db)
        .await
        .unwrap();
    assert_eq!(queued, 0, "delivered notifications leave no queue entry");

    // Privacy settings live at the home server only.
    let (s, _) = a
        .call(
            Method::GET,
            "/users/@me/privacy",
            Some(&bob_at_a.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn dm_blocks_are_retried(db: PgPool) {
    let db_b = second_database(&db, "b").await;
    let (a, b) = (spawn(db).await, spawn(db_b).await);
    let alice = a.register("alice").await;
    let bob = b.register_open("bob").await;

    // Alice (A) hosts a DM with bob (B).
    let (s, body) = open_dm(&a, &alice, &bob).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let dm: Channel = serde_json::from_value(body).unwrap();
    let dm_id = dm.id.to_string();

    // A is "down": point B's link to the DM at an address nobody listens on.
    let dead = "127.0.0.1:1";
    sqlx::query("UPDATE remote_dms SET server = $1")
        .bind(dead)
        .execute(&b.state.db)
        .await
        .unwrap();
    let path = blocks_path(&alice.handle);
    let block = |method| b.call(method, &path, Some(&bob.token), None);
    let (s, _) = block(Method::PUT).await;
    assert_eq!(s, StatusCode::OK, "blocking works while the host is down");
    let queued: Vec<(String, i32)> =
        sqlx::query_as("SELECT body, attempts FROM federation_outbox WHERE destination = $1")
            .bind(dead)
            .fetch_all(&b.state.db)
            .await
            .unwrap();
    assert_eq!(queued.len(), 1);
    assert!(queued[0].0.contains("\"blocked\":true"));

    // Unblock and block again while down: still one entry, the latest.
    block(Method::DELETE).await;
    block(Method::PUT).await;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM federation_outbox")
        .fetch_one(&b.state.db)
        .await
        .unwrap();
    assert_eq!(count, 1);

    // While a worker sends the queued row, a newer state is queued behind
    // it instead of racing it.
    sqlx::query("UPDATE federation_outbox SET claimed_until = now() + interval '5 minutes'")
        .execute(&b.state.db)
        .await
        .unwrap();
    block(Method::DELETE).await;
    let (body, due): (String, bool) = sqlx::query_as(
        "SELECT body, next_attempt_at <= now() AND claimed_until > now() FROM federation_outbox",
    )
    .fetch_one(&b.state.db)
    .await
    .unwrap();
    assert!(body.contains("\"blocked\":false"), "{body}");
    assert!(due, "goes out right after the in-flight one");
    // The same holds when the claim holder is another direct send: the
    // claim is not taken over, so nothing goes out in parallel.
    block(Method::PUT).await;
    let (body, still_claimed): (String, bool) = sqlx::query_as(
        "SELECT body, claimed_until > now() + interval '4 minutes' FROM federation_outbox",
    )
    .fetch_one(&b.state.db)
    .await
    .unwrap();
    assert!(body.contains("\"blocked\":true"), "{body}");
    assert!(still_claimed);
    block(Method::DELETE).await;
    sqlx::query("UPDATE federation_outbox SET claimed_until = NULL")
        .execute(&b.state.db)
        .await
        .unwrap();
    block(Method::PUT).await;

    // Failed retries back off.
    sqlx::query("UPDATE federation_outbox SET next_attempt_at = now()")
        .execute(&b.state.db)
        .await
        .unwrap();
    assert_eq!(
        rookla_server::federation::outbox::flush(&b.state)
            .await
            .unwrap(),
        0
    );
    let (attempts, later): (i32, bool) = sqlx::query_as(
        "SELECT attempts, next_attempt_at > now() + interval '90 seconds' FROM federation_outbox",
    )
    .fetch_one(&b.state.db)
    .await
    .unwrap();
    assert_eq!((attempts, later), (2, true));

    // At the attempt limit the row is parked, not dropped: retried daily.
    sqlx::query("UPDATE federation_outbox SET attempts = $1, next_attempt_at = now()")
        .bind(MAX_ATTEMPTS - 1)
        .execute(&b.state.db)
        .await
        .unwrap();
    assert_eq!(outbox::flush(&b.state).await.unwrap(), 0);
    let (attempts, parked): (i32, bool) = sqlx::query_as(
        "SELECT attempts, next_attempt_at > now() + interval '23 hours' FROM federation_outbox",
    )
    .fetch_one(&b.state.db)
    .await
    .unwrap();
    assert_eq!((attempts, parked), (MAX_ATTEMPTS, true));

    // A is back: once it answers, the parked block is due again and the
    // next run delivers it and empties the queue.
    sqlx::query("UPDATE federation_outbox SET destination = $1")
        .bind(&a.server_name)
        .execute(&b.state.db)
        .await
        .unwrap();
    let (s, _) = say(&a, &alice, &dm_id).await;
    assert_eq!(s, StatusCode::CREATED, "not delivered yet");
    assert_eq!(outbox::flush(&b.state).await.unwrap(), 0, "still parked");
    outbox::wake(&b.state, &a.server_name).await.unwrap();
    assert_eq!(outbox::flush(&b.state).await.unwrap(), 1);
    let (s, body) = say(&a, &alice, &dm_id).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "dm_blocked");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM federation_outbox")
        .fetch_one(&b.state.db)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn a_dm_with_someone_i_block_starts_closed(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let block = |method: Method| {
        let path = blocks_path(&alice.handle);
        let token = bob.token.clone();
        let srv = &srv;
        async move { srv.call(method, &path, Some(&token), None).await.0 }
    };
    assert_eq!(block(Method::PUT).await, StatusCode::OK);
    let (s, body) = open_dm(&srv, &bob, &alice).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let dm = body["id"].as_str().unwrap().to_owned();
    let (s, body) = say(&srv, &alice, &dm).await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("dm_blocked"))
    );
    assert_eq!(block(Method::DELETE).await, StatusCode::OK);
    assert_eq!(say(&srv, &alice, &dm).await.0, StatusCode::CREATED);

    // DMs that older versions left open are closed on start.
    assert_eq!(block(Method::PUT).await, StatusCode::OK);
    sqlx::query("UPDATE dm_participants SET blocked = false")
        .execute(&srv.state.db)
        .await
        .unwrap();
    let repair = || rookla_server::api::privacy::repair_dm_blocks(&srv.state);
    assert_eq!(repair().await.unwrap(), 1);
    assert_eq!(repair().await.unwrap(), 0);
    assert_eq!(say(&srv, &alice, &dm).await.0, StatusCode::FORBIDDEN);
}

/// Every DM opened at the same moment as the block is refused or closed.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn blocking_while_the_dm_is_opened(db: PgPool) {
    let srv = spawn(db).await;
    let bob = srv.register_open("bob").await;
    for i in 0..8 {
        let alice = srv.register_open(&format!("alice{i}")).await;
        let path = blocks_path(&alice.handle);
        let ((opened, body), (blocked, _)) = tokio::join!(
            open_dm(&srv, &alice, &bob),
            srv.call(Method::PUT, &path, Some(&bob.token), None)
        );
        assert_eq!(blocked, StatusCode::OK);
        if opened == StatusCode::OK {
            let (s, _) = say(&srv, &alice, body["id"].as_str().unwrap()).await;
            assert_eq!(s, StatusCode::FORBIDDEN);
        }
    }
}
