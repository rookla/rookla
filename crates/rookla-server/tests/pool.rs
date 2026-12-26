//! A burst of requests must not block other users: no request may hold a
//! database connection while it waits for another one or for the network.

mod common;

use std::time::{Duration, Instant};

use reqwest::{Method, StatusCode};
use rookla_proto::api::{GuildDetail, Invite};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

use common::{spawn, Session, TestServer};

/// A server whose pool is smaller than the bursts below.
async fn spawn_small(db: &PgPool) -> TestServer {
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect_with((*db.connect_options()).clone())
        .await
        .unwrap();
    spawn(pool).await
}

async fn create_guild(srv: &TestServer, owner: &Session) -> GuildDetail {
    srv.ok(
        Method::POST,
        "/guilds",
        &owner.token,
        Some(json!({"name": "g"})),
        StatusCode::CREATED,
    )
    .await
}

fn fire(
    srv: &TestServer,
    method: Method,
    path: &str,
    user: &Session,
    body: Option<Value>,
) -> tokio::task::JoinHandle<Option<StatusCode>> {
    let mut req = srv
        .http
        .request(method, srv.url(&format!("/api/v0{path}")))
        .bearer_auth(&user.token);
    if let Some(b) = body {
        req = req.json(&b);
    }
    tokio::spawn(async move { req.send().await.ok().map(|r| r.status()) })
}

/// Someone else's request goes through while the burst is running.
async fn assert_responsive(srv: &TestServer, bystander: &Session) {
    tokio::time::sleep(Duration::from_millis(200)).await;
    let start = Instant::now();
    let (status, body) = srv
        .call(Method::GET, "/users/@me", Some(&bystander.token), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        start.elapsed() < Duration::from_secs(8),
        "waited {:?}",
        start.elapsed()
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn joining_a_public_guild(db: PgPool) {
    let srv = spawn_small(&db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let guild = create_guild(&srv, &alice).await.guild.id;
    let (s, b) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{guild}"),
            Some(&alice.token),
            Some(json!({"public": true})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let path = format!("/guilds/{guild}/members/@me");
    let burst: Vec<_> = (0..40)
        .map(|_| fire(&srv, Method::PUT, &path, &bob, None))
        .collect();
    assert_responsive(&srv, &carol).await;
    for request in burst {
        assert_eq!(request.await.unwrap(), Some(StatusCode::OK));
    }
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn mentioning_someone(db: PgPool) {
    let srv = spawn_small(&db).await;
    let alice = srv.register("alice").await;
    let carol = srv.register("carol").await;
    let guild = create_guild(&srv, &alice).await;
    let channel = guild.channels[0].id;
    let invite: Invite = srv
        .ok(
            Method::POST,
            &format!("/guilds/{}/invites", guild.guild.id),
            &alice.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;
    let mut burst = Vec::new();
    let mut members = Vec::new();
    for i in 0..4 {
        let user = srv.register(&format!("user{i}")).await;
        let _: GuildDetail = srv
            .ok(
                Method::POST,
                &format!("/invites/{}", invite.code),
                &user.token,
                None,
                StatusCode::OK,
            )
            .await;
        members.push(user);
    }
    for user in &members {
        for _ in 0..8 {
            burst.push(fire(
                &srv,
                Method::POST,
                &format!("/channels/{channel}/messages"),
                user,
                Some(json!({"content": format!("hi <@{}>", alice.id)})),
            ));
        }
    }
    assert_responsive(&srv, &carol).await;
    let mut sent = 0;
    for request in burst {
        let status = request.await.unwrap().unwrap();
        assert!(
            status == StatusCode::CREATED || status == StatusCode::TOO_MANY_REQUESTS,
            "{status}"
        );
        sent += usize::from(status == StatusCode::CREATED);
    }
    assert!(sent >= 8, "only {sent} messages went through");
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn dms_with_a_server_that_never_answers(db: PgPool) {
    let srv = spawn_small(&db).await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let slow = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let name = slow.local_addr().unwrap();
    tokio::spawn(async move {
        let mut open = Vec::new();
        loop {
            open.push(slow.accept().await.unwrap());
        }
    });
    let burst: Vec<_> = (0..10)
        .map(|i| {
            fire(
                &srv,
                Method::POST,
                "/users/@me/channels",
                &bob,
                Some(json!({"recipient": format!("@u{i}:{name}")})),
            )
        })
        .collect();
    assert_responsive(&srv, &carol).await;
    for request in burst {
        assert!(!request.await.unwrap().unwrap().is_success());
    }
    // Nothing is left behind for a server that can't even be discovered.
    let channels: i64 = sqlx::query_scalar("SELECT count(*) FROM channels")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(channels, 0);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn signing_in_with_a_second_factor(db: PgPool) {
    let srv = spawn_small(&db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    sqlx::query("UPDATE users SET totp_secret = 'secret' WHERE username = 'alice'")
        .execute(&db)
        .await
        .unwrap();
    let body = json!({"username": "alice", "password": "hunter2hunter2", "two_factor_code": "x-x"});
    let burst: Vec<_> = (0..40)
        .map(|_| {
            fire(
                &srv,
                Method::POST,
                "/auth/login",
                &alice,
                Some(body.clone()),
            )
        })
        .collect();
    assert_responsive(&srv, &bob).await;
    for request in burst {
        let status = request.await.unwrap().unwrap();
        assert!(status.is_client_error(), "{status}");
    }
}
