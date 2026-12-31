mod common;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use rookla_proto::api::{GuildDetail, Invite, Message, Role, TokenResponse};
use rookla_proto::moderation::{
    AdminGuild, AdminOverview, AdminUser, AuditLogEntry, Ban, OpenReviews, Report, ReportStatus,
};
use rookla_proto::Permissions;
use rookla_server::ratelimit::Rule;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message as Ws;

use common::{spawn, spawn_with, Session, TestServer};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const PASSWORD: &str = "hunter2hunter2";

struct Guild {
    id: String,
    general: String,
    invite: String,
}

async fn guild_with_members(srv: &TestServer, owner: &Session, members: &[&Session]) -> Guild {
    let g: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &owner.token,
            Some(json!({"name":"G"})),
            StatusCode::CREATED,
        )
        .await;
    let id = g.guild.id.to_string();
    let invite: Invite = srv
        .ok(
            Method::POST,
            &format!("/guilds/{id}/invites"),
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
    Guild {
        id,
        general: g.channels[0].id.to_string(),
        invite: invite.code,
    }
}

async fn role(
    srv: &TestServer,
    owner: &Session,
    gid: &str,
    name: &str,
    perms: Permissions,
) -> Role {
    srv.ok(
        Method::POST,
        &format!("/guilds/{gid}/roles"),
        &owner.token,
        Some(json!({"name": name, "permissions": perms.to_string()})),
        StatusCode::CREATED,
    )
    .await
}

async fn assign(srv: &TestServer, owner: &Session, gid: &str, user: &Session, role: &Role) {
    let (s, b) = srv
        .call(
            Method::PUT,
            &format!("/guilds/{gid}/members/{}/roles/{}", user.id, role.id),
            Some(&owner.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
}

async fn send(srv: &TestServer, who: &Session, channel: &str, text: &str) -> Message {
    srv.ok(
        Method::POST,
        &format!("/channels/{channel}/messages"),
        &who.token,
        Some(json!({"content": text})),
        StatusCode::CREATED,
    )
    .await
}

async fn login(srv: &TestServer, username: &str, password: &str) -> (StatusCode, Value) {
    srv.call(
        Method::POST,
        "/auth/login",
        None,
        Some(json!({"username": username, "password": password})),
    )
    .await
}

async fn connect(srv: &TestServer, token: &str) -> Socket {
    let (mut ws, _) = tokio_tungstenite::connect_async(srv.ws_url())
        .await
        .unwrap();
    ws.send(Ws::text(
        json!({"op":"identify","d":{"token":token}}).to_string(),
    ))
    .await
    .unwrap();
    let first = next_frame(&mut ws).await;
    match first {
        Ws::Text(t) => assert!(t.contains("\"READY\""), "{t}"),
        other => panic!("expected READY, got {other:?}"),
    }
    ws
}

async fn next_frame(ws: &mut Socket) -> Ws {
    tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timed out")
        .unwrap()
        .unwrap()
}

/// Waits for the server to close the connection and returns the code.
async fn close_code(ws: &mut Socket) -> u16 {
    loop {
        match next_frame(ws).await {
            Ws::Close(Some(frame)) => return u16::from(frame.code),
            Ws::Close(None) => return 0,
            _ => continue,
        }
    }
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn kick_respects_hierarchy(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let dave = srv.register("dave").await;
    let g = guild_with_members(&srv, &alice, &[&bob, &carol, &dave]).await;

    // "mod" ends up above "regular" (new roles are inserted at the bottom).
    let moderator = role(&srv, &alice, &g.id, "mod", Permissions::KICK_MEMBERS).await;
    let regular = role(&srv, &alice, &g.id, "regular", Permissions::NONE).await;
    assign(&srv, &alice, &g.id, &bob, &moderator).await;
    assign(&srv, &alice, &g.id, &dave, &moderator).await;
    assign(&srv, &alice, &g.id, &carol, &regular).await;

    let kick = |by: &Session, target: &Session| {
        let path = format!("/guilds/{}/members/{}?reason=spam", g.id, target.id);
        let token = by.token.clone();
        let srv = &srv;
        async move { srv.call(Method::DELETE, &path, Some(&token), None).await.0 }
    };
    assert_eq!(
        kick(&carol, &bob).await,
        StatusCode::FORBIDDEN,
        "no permission"
    );
    assert_eq!(
        kick(&bob, &alice).await,
        StatusCode::FORBIDDEN,
        "owner is untouchable"
    );
    assert_eq!(kick(&bob, &dave).await, StatusCode::FORBIDDEN, "same rank");
    assert_eq!(kick(&bob, &bob).await, StatusCode::BAD_REQUEST, "use leave");
    assert_eq!(kick(&bob, &carol).await, StatusCode::NO_CONTENT);
    assert_eq!(
        kick(&bob, &carol).await,
        StatusCode::NOT_FOUND,
        "no longer a member"
    );

    // Kicked members can rejoin with an invite.
    let _: GuildDetail = srv
        .ok(
            Method::POST,
            &format!("/invites/{}", g.invite),
            &carol.token,
            None,
            StatusCode::OK,
        )
        .await;
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn ban_purges_blocks_rejoin_and_unban(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let g = guild_with_members(&srv, &alice, &[&bob]).await;
    send(&srv, &bob, &g.general, "spam 1").await;
    send(&srv, &bob, &g.general, "spam 2").await;
    send(&srv, &alice, &g.general, "hello").await;

    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/guilds/{}/bans/{}", g.id, bob.id),
            Some(&alice.token),
            Some(json!({"reason":"spam","delete_message_seconds": 3600})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // Removed from the guild, messages purged, others untouched.
    let (s, _) = srv
        .call(
            Method::GET,
            &format!("/guilds/{}", g.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let history: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/channels/{}/messages", g.general),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        history
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        ["hello"]
    );

    // Cannot rejoin.
    let (s, b) = srv
        .call(
            Method::POST,
            &format!("/invites/{}", g.invite),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("banned"))
    );

    // Pre-emptive ban of a non-member works too.
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/guilds/{}/bans/{}", g.id, carol.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/invites/{}", g.invite),
            Some(&carol.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    let bans: Vec<Ban> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{}/bans", g.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(bans.len(), 2);
    assert!(bans
        .iter()
        .any(|b| b.user.id.to_string() == bob.id && b.reason.as_deref() == Some("spam")));

    // Purge window is capped at 7 days.
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/guilds/{}/bans/{}", g.id, carol.id),
            Some(&alice.token),
            Some(json!({"delete_message_seconds": 8 * 24 * 3600})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Unban restores the ability to join.
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{}/bans/{}", g.id, bob.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{}/bans/{}", g.id, bob.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let _: GuildDetail = srv
        .ok(
            Method::POST,
            &format!("/invites/{}", g.invite),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn audit_log_records_and_is_protected(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let g = guild_with_members(&srv, &alice, &[&bob]).await;
    let _: Value = srv
        .ok(
            Method::POST,
            &format!("/guilds/{}/channels", g.id),
            &alice.token,
            Some(json!({"name":"news"})),
            StatusCode::CREATED,
        )
        .await;
    let msg = send(&srv, &bob, &g.general, "bad").await;
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{}/messages/{}", g.general, msg.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{}/members/{}?reason=bye", g.id, bob.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    let log: Vec<AuditLogEntry> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{}/audit-log", g.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    let actions: Vec<&str> = log.iter().map(|e| e.action.as_str()).collect();
    assert_eq!(
        actions,
        [
            "member_kick",
            "message_delete",
            "channel_create",
            "invite_create"
        ]
    );
    assert_eq!(
        log[0].details.get("reason").map(String::as_str),
        Some("bye")
    );
    assert_eq!(log[0].actor.as_ref().unwrap().id.to_string(), alice.id);

    let page: Vec<AuditLogEntry> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{}/audit-log?limit=2&before={}", g.id, log[0].id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(page.len(), 2);
    assert_eq!(page[0].action, "message_delete");

    // Requires MANAGE_GUILD.
    let _: GuildDetail = srv
        .ok(
            Method::POST,
            &format!("/invites/{}", g.invite),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    let (s, _) = srv
        .call(
            Method::GET,
            &format!("/guilds/{}/audit-log", g.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn report_flow_with_escalation(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let g = guild_with_members(&srv, &alice, &[&bob]).await;
    let bad = send(&srv, &alice, &g.general, "offensive text").await;
    let mine = send(&srv, &bob, &g.general, "my own").await;

    let report_path = |m: &Message| format!("/channels/{}/messages/{}/report", g.general, m.id);
    let report: Report = srv
        .ok(
            Method::POST,
            &report_path(&bad),
            &bob.token,
            Some(json!({"category":"harassment","reason":"rude"})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(report.message_content, "offensive text");
    assert!(!report.escalated);
    let (s, _) = srv
        .call(
            Method::POST,
            &report_path(&bad),
            Some(&bob.token),
            Some(json!({"category":"spam"})),
        )
        .await;
    assert_eq!(
        s,
        StatusCode::CONFLICT,
        "one open report per message and reporter"
    );
    let (s, _) = srv
        .call(
            Method::POST,
            &report_path(&mine),
            Some(&bob.token),
            Some(json!({"category":"spam"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "cannot report yourself");
    let (s, _) = srv
        .call(
            Method::POST,
            &report_path(&bad),
            Some(&carol.token),
            Some(json!({"category":"spam"})),
        )
        .await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "non-members cannot see the message"
    );

    // Moderators see the guild queue; plain members do not.
    let queue: Vec<Report> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{}/reports", g.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(queue.len(), 1);
    let (s, _) = srv
        .call(
            Method::GET,
            &format!("/guilds/{}/reports", g.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // Not escalated yet: operators do not see it.
    let admin_queue: Vec<Report> = srv
        .ok(
            Method::GET,
            "/admin/reports",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(admin_queue.is_empty());
    let (s, _) = srv
        .call(Method::GET, "/admin/reports", Some(&alice.token), None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "only operators");
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/admin/reports/{}/resolve", report.id),
            Some(&admin.token),
            Some(json!({"status":"dismissed"})),
        )
        .await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "operators only handle escalated reports"
    );

    let escalated: Report = srv
        .ok(
            Method::POST,
            &format!("/guilds/{}/reports/{}/escalate", g.id, report.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(escalated.escalated);
    let admin_queue: Vec<Report> = srv
        .ok(
            Method::GET,
            "/admin/reports",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(admin_queue.len(), 1);

    // The operator resolves it and deletes the message.
    let resolved: Report = srv
        .ok(
            Method::POST,
            &format!("/admin/reports/{}/resolve", report.id),
            &admin.token,
            Some(json!({"status":"resolved","resolution":"removed","delete_message":true})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(resolved.status, ReportStatus::Resolved);
    let history: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/channels/{}/messages", g.general),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(history.iter().all(|m| m.id != bad.id));
    let (s, b) = srv
        .call(
            Method::POST,
            &format!("/guilds/{}/reports/{}/resolve", g.id, report.id),
            Some(&alice.token),
            Some(json!({"status":"dismissed"})),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("already_resolved"))
    );

    // The reporter can follow the outcome.
    let my_reports: Vec<Report> = srv
        .ok(
            Method::GET,
            "/users/@me/reports",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(my_reports[0].status, ReportStatus::Resolved);
    assert_eq!(my_reports[0].resolution.as_deref(), Some("removed"));

    // "illegal" goes straight to the operators.
    let other = send(&srv, &alice, &g.general, "something illegal").await;
    let r: Report = srv
        .ok(
            Method::POST,
            &report_path(&other),
            &bob.token,
            Some(json!({"category":"illegal"})),
            StatusCode::CREATED,
        )
        .await;
    assert!(r.escalated);

    // Transparency numbers for the operator.
    let stats_path = "/admin/reports/stats?from=2000-01-01T00:00:00Z&to=2100-01-01T00:00:00Z";
    let (s, _) = srv
        .call(Method::GET, stats_path, Some(&alice.token), None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, stats) = srv
        .call(Method::GET, stats_path, Some(&admin.token), None)
        .await;
    assert_eq!(s, StatusCode::OK, "{stats}");
    assert_eq!(stats["escalated"], 2);
    assert_eq!(
        stats["categories"],
        json!([
            {"category": "harassment", "open": 0, "resolved": 1, "dismissed": 0},
            {"category": "illegal", "open": 1, "resolved": 0, "dismissed": 0},
        ])
    );
    assert!(stats["median_hours_to_decision"].is_number());
    assert_eq!(stats["operator_actions"]["report_resolve"], 1);
    assert_eq!(stats["retention_days"], 365);

    // Closed reports go away after the retention period; open ones stay.
    sqlx::query("UPDATE reports SET resolved_at = now() - interval '400 days'")
        .execute(&srv.state.db)
        .await
        .unwrap();
    let removed = rookla_server::api::admin::purge_old_reports(&srv.state)
        .await
        .unwrap();
    assert_eq!(removed, 1);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM reports")
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(left, 1);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn suspension_locks_the_account(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    let bob = srv.register("bob").await;
    let mut ws = connect(&srv, &bob.token).await;

    let found: Vec<AdminUser> = srv
        .ok(
            Method::GET,
            "/admin/users?q=bo",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(found.len(), 1);
    let (s, _) = srv
        .call(Method::GET, "/admin/users", Some(&bob.token), None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/admin/users/{}/suspension", admin.id),
            Some(&admin.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "operators cannot be suspended");

    let suspended: AdminUser = srv
        .ok(
            Method::PUT,
            &format!("/admin/users/{}/suspension", bob.id),
            &admin.token,
            Some(json!({"reason":"abuse"})),
            StatusCode::OK,
        )
        .await;
    assert!(suspended.suspended);

    assert_eq!(close_code(&mut ws).await, 4005, "gateway closed");
    let (s, _) = srv
        .call(Method::GET, "/users/@me", Some(&bob.token), None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "access token rejected");
    let (s, b) = login(&srv, "bob", PASSWORD).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("account_suspended"))
    );
    let (s, _) = login(&srv, "bob", "wrong-password").await;
    assert_eq!(
        s,
        StatusCode::UNAUTHORIZED,
        "suspension only revealed with the right password"
    );
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(json!({"refresh_token": bob.refresh})),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "refresh tokens were deleted");

    let _: AdminUser = srv
        .ok(
            Method::DELETE,
            &format!("/admin/users/{}/suspension", bob.id),
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    let (s, _) = login(&srv, "bob", PASSWORD).await;
    assert_eq!(s, StatusCode::OK);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn rate_limits_return_429(db: PgPool) {
    let srv = spawn_with(db, |c| {
        c.limits.auth = Rule::new(3, 60);
        c.limits.messages = Rule::new(2, 60);
    })
    .await;
    let alice = srv.register("alice").await; // counted apart from logins
    for _ in 0..3 {
        let (s, _) = login(&srv, "alice", "wrong-password").await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let res = reqwest::Client::new()
        .post(srv.url("/api/v0/auth/login"))
        .json(&json!({"username":"alice","password":PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = res.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=20).contains(&retry), "{retry}");
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["code"], "rate_limited");

    let g = guild_with_members(&srv, &alice, &[]).await;
    send(&srv, &alice, &g.general, "1").await;
    send(&srv, &alice, &g.general, "2").await;
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/channels/{}/messages", g.general),
            Some(&alice.token),
            Some(json!({"content":"3"})),
        )
        .await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn framework_errors_are_json_with_security_headers(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let http = reqwest::Client::new();

    let res = http
        .post(srv.url("/api/v0/auth/login"))
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["code"], "invalid_request");
    assert!(body["message"].as_str().unwrap().len() > 3);

    let res = http
        .get(srv.url("/api/v0/does-not-exist"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["code"], "not_found");

    let res = http
        .get(srv.url("/api/v0/guilds/not-a-number"))
        .bearer_auth(&alice.token)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(res.headers()["cache-control"], "no-store");
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["code"], "invalid_request");
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn logout_closes_the_gateway(db: PgPool) {
    let srv = spawn(db).await;
    let bob = srv.register("bob").await;
    let mut ws = connect(&srv, &bob.token).await;
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/logout",
            None,
            Some(json!({"refresh_token": bob.refresh})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(close_code(&mut ws).await, 4005);
    let (s, _) = srv
        .call(Method::GET, "/users/@me", Some(&bob.token), None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // A revoked session cannot reconnect.
    let (mut ws, _) = tokio_tungstenite::connect_async(srv.ws_url())
        .await
        .unwrap();
    ws.send(Ws::text(
        json!({"op":"identify","d":{"token":bob.token}}).to_string(),
    ))
    .await
    .unwrap();
    match next_frame(&mut ws).await {
        Ws::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::from(4005)),
        other => panic!("expected close, got {other:?}"),
    }
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn password_change_revokes_other_sessions(db: PgPool) {
    let srv = spawn(db).await;
    let first = srv.register("bob").await;
    let (s, b) = login(&srv, "bob", PASSWORD).await;
    assert_eq!(s, StatusCode::OK);
    let second: TokenResponse = serde_json::from_value(b).unwrap();
    let mut ws_second = connect(&srv, &second.access_token).await;

    let (s, b) = srv
        .call(
            Method::POST,
            "/users/@me/password",
            Some(&first.token),
            Some(json!({"current_password":"wrong-password","new_password":"new-password-123"})),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("invalid_credentials"))
    );
    let (s, _) = srv
        .call(
            Method::POST,
            "/users/@me/password",
            Some(&first.token),
            Some(json!({"current_password":PASSWORD,"new_password":"new-password-123"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // The other session is gone everywhere...
    assert_eq!(close_code(&mut ws_second).await, 4005);
    let (s, _) = srv
        .call(Method::GET, "/users/@me", Some(&second.access_token), None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(json!({"refresh_token": second.refresh_token})),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // ...while the current one keeps working.
    let (s, _) = srv
        .call(Method::GET, "/users/@me", Some(&first.token), None)
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(json!({"refresh_token": first.refresh})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);

    assert_eq!(
        login(&srv, "bob", PASSWORD).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        login(&srv, "bob", "new-password-123").await.0,
        StatusCode::OK
    );

    // Display name change.
    let me: Value = srv
        .ok(
            Method::PATCH,
            "/users/@me",
            &first.token,
            Some(json!({"display_name":"Bobby"})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(me["display_name"], "Bobby");
    let account: Value = srv
        .ok(
            Method::GET,
            "/users/@me/account",
            &first.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(account["is_admin"], false);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn gateway_connection_limit(db: PgPool) {
    let srv = spawn_with(db, |c| c.limits.gateway_connections = 2).await;
    let bob = srv.register("bob").await;
    let _a = connect(&srv, &bob.token).await;
    let b = connect(&srv, &bob.token).await;
    let (mut c, _) = tokio_tungstenite::connect_async(srv.ws_url())
        .await
        .unwrap();
    c.send(Ws::text(
        json!({"op":"identify","d":{"token":bob.token}}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(close_code(&mut c).await, 4008);
    // Closing one frees a slot.
    drop(b);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let _c = connect(&srv, &bob.token).await;
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn kick_and_ban_remove_member_overwrites(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let g = guild_with_members(&srv, &alice, &[&bob, &carol]).await;
    // Personal grants in #general for Bob and Carol.
    for user in [&bob, &carol] {
        let (s, _) = srv
            .call(
                Method::PUT,
                &format!("/channels/{}/overwrites/{}", g.general, user.id),
                Some(&alice.token),
                Some(json!({"kind":"member","allow": Permissions::MANAGE_MESSAGES.to_string()})),
            )
            .await;
        assert_eq!(s, StatusCode::OK);
    }
    let overwrites = |srv: &TestServer| {
        let db = srv.state.db.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM channel_overwrites WHERE target_kind = 1",
            )
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };
    assert_eq!(overwrites(&srv).await, 2);

    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{}/members/{}", g.id, bob.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(overwrites(&srv).await, 1);
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/guilds/{}/bans/{}", g.id, carol.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(overwrites(&srv).await, 0);

    // Bob rejoins without his old grant.
    let rejoined: GuildDetail = srv
        .ok(
            Method::POST,
            &format!("/invites/{}", g.invite),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    let general = rejoined
        .channels
        .iter()
        .find(|c| c.id.to_string() == g.general)
        .unwrap();
    let perms = general.my_permissions.unwrap().0;
    assert_eq!(perms & Permissions::MANAGE_MESSAGES.0, 0);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn member_and_ban_lists_page(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let mut users = Vec::new();
    for i in 0..5 {
        users.push(srv.register(&format!("user{i}")).await);
    }
    let refs: Vec<&Session> = users.iter().collect();
    let g = guild_with_members(&srv, &alice, &refs).await;

    let mut seen = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let path = match &after {
            Some(a) => format!("/guilds/{}/members?limit=2&after={a}", g.id),
            None => format!("/guilds/{}/members?limit=2", g.id),
        };
        let page: Vec<Value> = srv
            .ok(Method::GET, &path, &alice.token, None, StatusCode::OK)
            .await;
        seen.extend(
            page.iter()
                .map(|m| m["user"]["id"].as_str().unwrap().to_owned()),
        );
        if page.len() < 2 {
            break;
        }
        after = Some(seen.last().unwrap().clone());
    }
    assert_eq!(seen.len(), 6);
    assert_eq!(seen[0], alice.id, "oldest member first");
    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 6);

    let page: Vec<Value> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{}/members?limit=3", g.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    let last = &page[2];
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{}/members/@me", g.id),
            Some(&users[1].token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let time = last["joined_at"].as_str().unwrap().replace('+', "%2B");
    let next: Vec<Value> = srv
        .ok(
            Method::GET,
            &format!(
                "/guilds/{}/members?limit=3&after={}&after_time={time}",
                g.id, users[1].id
            ),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(next.len(), 3);
    assert_eq!(next[0]["user"]["id"], users[2].id);

    for u in &users {
        let (s, _) = srv
            .call(
                Method::PUT,
                &format!("/guilds/{}/bans/{}", g.id, u.id),
                Some(&alice.token),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
    }
    let first: Vec<Ban> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{}/bans?limit=3", g.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(first.len(), 3);
    assert_eq!(
        first[0].user.id.to_string(),
        users[4].id,
        "newest ban first"
    );
    let rest: Vec<Ban> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{}/bans?limit=3&after={}", g.id, first[2].user.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(rest.len(), 2);
    assert_eq!(rest[1].user.id.to_string(), users[0].id);

    // The last entry of a page may be gone when the next one is loaded.
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{}/bans/{}", g.id, first[2].user.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let time = serde_json::to_value(&first[2]).unwrap()["created_at"]
        .as_str()
        .unwrap()
        .replace('+', "%2B");
    let rest: Vec<Ban> = srv
        .ok(
            Method::GET,
            &format!(
                "/guilds/{}/bans?limit=3&after={}&after_time={time}",
                g.id, first[2].user.id
            ),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(rest.len(), 2);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn operator_overview_lists_users_and_guilds(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let g = guild_with_members(&srv, &bob, &[&carol]).await;
    send(&srv, &carol, &g.general, "hello").await;
    send(&srv, &bob, &g.general, "hi").await;

    for path in ["/admin/overview", "/admin/guilds", "/admin/users"] {
        let (s, _) = srv.call(Method::GET, path, Some(&bob.token), None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{path}");
    }

    let o: AdminOverview = srv
        .ok(
            Method::GET,
            "/admin/overview",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!((o.local_users, o.remote_users, o.guilds), (3, 0, 1));
    // Two messages and the notice that Carol joined.
    assert_eq!(o.messages, 3);

    let guilds: Vec<AdminGuild> = srv
        .ok(
            Method::GET,
            "/admin/guilds",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(guilds.len(), 1);
    let guild = &guilds[0];
    assert_eq!(guild.id.to_string(), g.id);
    assert_eq!(guild.owner.id.to_string(), bob.id);
    assert_eq!((guild.member_count, guild.message_count), (2, 3));
    assert!(guild.channel_count >= 1 && guild.last_message_at.is_some());
    let none: Vec<AdminGuild> = srv
        .ok(
            Method::GET,
            "/admin/guilds?q=nothing",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(none.is_empty());

    // Newest first, with membership counts; filters and paging.
    let all: Vec<AdminUser> = srv
        .ok(
            Method::GET,
            "/admin/users",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    let names: Vec<_> = all.iter().map(|u| u.user.handle.localpart()).collect();
    assert_eq!(names, ["carol", "bob", "admin"]);
    assert_eq!(all[0].guild_count, 1);
    let page2: Vec<AdminUser> = srv
        .ok(
            Method::GET,
            "/admin/users?offset=2",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(page2.len(), 1);
    let _: AdminUser = srv
        .ok(
            Method::PUT,
            &format!("/admin/users/{}/suspension", carol.id),
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    let suspended: Vec<AdminUser> = srv
        .ok(
            Method::GET,
            "/admin/users?filter=suspended",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(suspended.len(), 1);
    assert_eq!(suspended[0].user.handle.localpart(), "carol");
    let remote: Vec<AdminUser> = srv
        .ok(
            Method::GET,
            "/admin/users?filter=remote",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(remote.is_empty());
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn operator_actions_are_logged(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    let bob = srv.register("bob").await;
    let g = guild_with_members(&srv, &bob, &[]).await;

    for (method, path, body) in [
        (
            Method::PUT,
            format!("/admin/users/{}/suspension", bob.id),
            Some(json!({"reason":"spam"})),
        ),
        (
            Method::DELETE,
            format!("/admin/users/{}/suspension", bob.id),
            None,
        ),
        (
            Method::PUT,
            format!("/admin/users/{}/quota", bob.id),
            Some(json!({"quota_bytes": 1024})),
        ),
        (
            Method::DELETE,
            format!("/admin/users/{}/quota", bob.id),
            None,
        ),
    ] {
        let (s, _) = srv.call(method, &path, Some(&admin.token), body).await;
        assert_eq!(s, StatusCode::OK, "{path}");
    }
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/admin/guilds/{}", g.id),
            Some(&admin.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    let log: Vec<Value> = srv
        .ok(
            Method::GET,
            "/admin/audit-log",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    let actions: Vec<&str> = log.iter().map(|e| e["action"].as_str().unwrap()).collect();
    assert_eq!(
        actions,
        [
            "guild_delete",
            "quota_reset",
            "quota_set",
            "user_unsuspend",
            "user_suspend"
        ]
    );
    assert_eq!(log[0]["details"]["guild"], "G");
    assert_eq!(log[2]["details"]["quota_bytes"], "1024");
    assert_eq!(log[4]["details"]["reason"], "spam");
    assert_eq!(log[4]["details"]["user"], bob.handle);
    assert_eq!(log[4]["actor"]["handle"], admin.handle);
    let page: Vec<Value> = srv
        .ok(
            Method::GET,
            &format!(
                "/admin/audit-log?before={}&limit=2",
                log[1]["id"].as_str().unwrap()
            ),
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(page.len(), 2);
    assert_eq!(page[0]["action"], "quota_set");

    // The suspension ended Bob's sessions, lifting it doesn't revive them.
    let (s, _) = srv
        .call(Method::GET, "/admin/audit-log", Some(&bob.token), None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let carol = srv.register("carol").await;
    let (s, _) = srv
        .call(Method::GET, "/admin/audit-log", Some(&carol.token), None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn invite_only_registration(db: PgPool) {
    use rookla_proto::moderation::RegistrationMode;
    let server = common::spawn_with(db, |c| c.registration = RegistrationMode::Invite).await;
    let register = |username: &'static str, invite: Option<String>| {
        let server = &server;
        async move {
            let mut body = json!({ "username": username, "password": "hunter2hunter2" });
            if let Some(code) = invite {
                body["invite"] = json!(code);
            }
            server
                .call(Method::POST, "/auth/register", None, Some(body))
                .await
        }
    };

    let (status, info) = server
        .call(Method::GET, "/auth/registration", None, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["mode"], "invite");

    // Without or with an unknown code: refused.
    let (status, body) = register("admin", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "operator_invite_required");
    let (status, body) = register("other", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "registration_invite_required");
    let (status, body) = register("other", Some("nope".into())).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "invalid_registration_invite");

    // The server app creates the first invite directly in the database.
    sqlx::query("INSERT INTO registration_invites (code, max_uses) VALUES ('first', 1)")
        .execute(&server.state.db)
        .await
        .unwrap();
    let (status, body) = register("admin", Some("first".into())).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let admin = body["access_token"].as_str().unwrap().to_owned();
    let (status, _) = register("other", Some("first".into())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "single-use invite used up");

    // Operators create invites; others can't.
    let invite: Value = server
        .ok(
            Method::POST,
            "/admin/registration-invites",
            &admin,
            Some(json!({ "max_uses": 2, "max_age_secs": 3600 })),
            StatusCode::CREATED,
        )
        .await;
    let code = invite["code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 22);
    assert_eq!(
        invite["created_by"]["handle"]
            .as_str()
            .unwrap()
            .split(':')
            .next(),
        Some("@admin")
    );

    // A taken username doesn't use the invite up.
    let (status, _) = register("admin", Some(code.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, body) = register("alice", Some(code.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let alice = body["access_token"].as_str().unwrap().to_owned();
    let (status, _) = server
        .call(
            Method::GET,
            "/admin/registration-invites",
            Some(&alice),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let list: Vec<Value> = server
        .ok(
            Method::GET,
            "/admin/registration-invites",
            &admin,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(list.len(), 1, "the used-up invite is not listed");
    assert_eq!(list[0]["uses"], 1);

    let (status, _) = server
        .call(
            Method::DELETE,
            &format!("/admin/registration-invites/{code}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = register("bob", Some(code)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Registers `username` with `invite` on an invite-only server and returns
/// (access token, user id).
async fn register_invited(
    server: &TestServer,
    username: &str,
    invite: &str,
) -> Result<(String, String), (StatusCode, Value)> {
    let (status, body) = server
        .call(
            Method::POST,
            "/auth/register",
            None,
            Some(json!({ "username": username, "password": "hunter2hunter2", "invite": invite })),
        )
        .await;
    if status != StatusCode::CREATED {
        return Err((status, body));
    }
    Ok((
        body["access_token"].as_str().unwrap().to_owned(),
        body["user"]["id"].as_str().unwrap().to_owned(),
    ))
}

async fn member_invite(server: &TestServer, token: &str) -> String {
    let invite: Value = server
        .ok(
            Method::POST,
            "/registration-invites",
            token,
            Some(json!({ "max_age_secs": 3600 })),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(invite["max_uses"], 1);
    assert_eq!(invite["by_member"], true);
    invite["code"].as_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn member_invites_and_branch_suspension(db: PgPool) {
    use rookla_proto::moderation::RegistrationMode;
    let server = common::spawn_with(db, |c| c.registration = RegistrationMode::Invite).await;
    sqlx::query("INSERT INTO registration_invites (code, max_uses) VALUES ('first', 1)")
        .execute(&server.state.db)
        .await
        .unwrap();
    let (admin, admin_id) = register_invited(&server, "admin", "first").await.unwrap();
    let op: Value = server
        .ok(
            Method::POST,
            "/admin/registration-invites",
            &admin,
            Some(json!({ "max_uses": 1 })),
            StatusCode::CREATED,
        )
        .await;
    let (alice, alice_id) = register_invited(&server, "alice", op["code"].as_str().unwrap())
        .await
        .unwrap();

    // Off by default.
    let (_, info) = server
        .call(Method::GET, "/auth/registration", None, None)
        .await;
    assert_eq!(info["member_invites"], false);
    let (status, body) = server
        .call(Method::POST, "/registration-invites", Some(&alice), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "member_invites_disabled");

    // Only operators change the setting.
    let settings = json!({ "enabled": true, "max_open": 2 });
    let (status, _) = server
        .call(
            Method::PUT,
            "/admin/member-invites",
            Some(&alice),
            Some(settings.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call(
            Method::PUT,
            "/admin/member-invites",
            Some(&admin),
            Some(json!({ "enabled": true, "max_open": 0 })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let saved: Value = server
        .ok(
            Method::PUT,
            "/admin/member-invites",
            &admin,
            Some(settings.clone()),
            StatusCode::OK,
        )
        .await;
    assert_eq!(saved, settings);
    let (_, info) = server
        .call(Method::GET, "/auth/registration", None, None)
        .await;
    assert_eq!(info["member_invites"], true);

    // At most `max_open` open invites at once.
    let to_bob = member_invite(&server, &alice).await;
    let to_carol = member_invite(&server, &alice).await;
    let (status, body) = server
        .call(Method::POST, "/registration-invites", Some(&alice), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "invite_limit_reached");
    let (status, _) = server
        .call(
            Method::POST,
            "/registration-invites",
            Some(&alice),
            Some(json!({ "max_age_secs": 31 * 24 * 3600 })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (bob, bob_id) = register_invited(&server, "bob", &to_bob).await.unwrap();
    let (_, carol_id) = register_invited(&server, "carol", &to_carol).await.unwrap();
    let (status, _) = register_invited(&server, "mallory", &to_bob)
        .await
        .unwrap_err();
    assert_eq!(status, StatusCode::FORBIDDEN, "single-use");
    let to_dave = member_invite(&server, &bob).await;
    let (_, dave_id) = register_invited(&server, "dave", &to_dave).await.unwrap();

    // Others can't withdraw an invite; its creator can.
    let spare = member_invite(&server, &bob).await;
    let (status, _) = server
        .call(
            Method::DELETE,
            &format!("/registration-invites/{spare}"),
            Some(&alice),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = server
        .call(
            Method::DELETE,
            &format!("/registration-invites/{spare}"),
            Some(&bob),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let mine: Value = server
        .ok(
            Method::GET,
            "/registration-invites",
            &alice,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(mine["max_open"], 2);
    assert_eq!(mine["invites"].as_array().unwrap().len(), 0, "both used");
    let invited: Vec<&str> = mine["invited"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["id"].as_str().unwrap())
        .collect();
    assert_eq!(invited, [carol_id.as_str(), bob_id.as_str()]);

    // The tree, for operators only.
    let (status, _) = server
        .call(Method::GET, "/admin/invite-tree", Some(&alice), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let tree: Vec<Value> = server
        .ok(
            Method::GET,
            "/admin/invite-tree",
            &admin,
            None,
            StatusCode::OK,
        )
        .await;
    let parent = |id: &str| {
        tree.iter()
            .find(|e| e["user"]["id"] == id)
            .map(|e| e["invited_by"].clone())
            .unwrap()
    };
    assert_eq!(tree.len(), 5);
    assert_eq!(parent(&admin_id), Value::Null, "invited by the server app");
    assert_eq!(parent(&alice_id), json!(admin_id));
    assert_eq!(parent(&bob_id), json!(alice_id));
    assert_eq!(parent(&carol_id), json!(alice_id));
    assert_eq!(parent(&dave_id), json!(bob_id));
    let users: Vec<Value> = server
        .ok(
            Method::GET,
            "/admin/users?q=bob",
            &admin,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(users[0]["invited_by"]["id"], json!(alice_id));

    // Members' invites stop working while member invites are off.
    let pending = member_invite(&server, &bob).await;
    server
        .ok::<Value>(
            Method::PUT,
            "/admin/member-invites",
            &admin,
            Some(json!({ "enabled": false, "max_open": 2 })),
            StatusCode::OK,
        )
        .await;
    let (status, _) = register_invited(&server, "erin", &pending)
        .await
        .unwrap_err();
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = server
        .call(Method::GET, "/registration-invites", Some(&bob), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    server
        .ok::<Value>(
            Method::PUT,
            "/admin/member-invites",
            &admin,
            Some(settings),
            StatusCode::OK,
        )
        .await;

    // Suspending alice's branch: alice, bob, carol, dave; not the operator.
    let (status, _) = server
        .call(
            Method::PUT,
            &format!("/admin/users/{bob_id}/branch-suspension"),
            Some(&alice),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let works = |list: Value| list.to_string().contains(&pending);
    let listed: Value = server
        .ok(
            Method::GET,
            "/admin/registration-invites",
            &admin,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(works(listed));
    let count: Value = server
        .ok(
            Method::GET,
            &format!("/admin/users/{alice_id}/branch-suspension"),
            &admin,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(count["suspended"], 4);
    let result: Value = server
        .ok(
            Method::PUT,
            &format!("/admin/users/{alice_id}/branch-suspension"),
            &admin,
            Some(json!({ "reason": "spam ring" })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(result["suspended"], 4);
    let (status, _) = server
        .call(Method::GET, "/users/@me", Some(&bob), None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "bob's token is rejected");
    let (status, body) = server
        .call(
            Method::POST,
            "/auth/login",
            None,
            Some(json!({ "username": "dave", "password": "hunter2hunter2" })),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "account_suspended");
    // A suspended member's open invite doesn't work either, nor is it listed.
    let listed: Value = server
        .ok(
            Method::GET,
            "/admin/registration-invites",
            &admin,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(!works(listed));
    let (status, _) = register_invited(&server, "erin", &pending)
        .await
        .unwrap_err();
    assert_eq!(status, StatusCode::FORBIDDEN);
    server
        .ok::<Value>(Method::GET, "/users/@me", &admin, None, StatusCode::OK)
        .await;

    // Again: nothing left to suspend.
    let result: Value = server
        .ok(
            Method::PUT,
            &format!("/admin/users/{alice_id}/branch-suspension"),
            &admin,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(result["suspended"], 0);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn closed_registration(db: PgPool) {
    use rookla_proto::moderation::RegistrationMode;
    let server = common::spawn_with(db, |c| c.registration = RegistrationMode::Closed).await;
    sqlx::query("INSERT INTO registration_invites (code) VALUES ('x')")
        .execute(&server.state.db)
        .await
        .unwrap();
    let (status, body) = server
        .call(
            Method::POST,
            "/auth/register",
            None,
            Some(json!({ "username": "a", "password": "hunter2hunter2", "invite": "x" })),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "registration_closed");
}

/// Operator rights go by name: whatever the registration mode, only an
/// invite made on the server registers such a name.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn operator_names_need_a_server_invite(db: PgPool) {
    use rookla_proto::moderation::RegistrationMode;
    for mode in [
        RegistrationMode::Open,
        RegistrationMode::Invite,
        RegistrationMode::Closed,
    ] {
        sqlx::query("TRUNCATE users, registration_invites CASCADE")
            .execute(&db)
            .await
            .unwrap();
        let server = spawn_with(db.clone(), |c| {
            c.registration = mode;
            c.admins.push("second".to_owned());
        })
        .await;
        let register = |name: &'static str, invite: Option<String>| {
            let server = &server;
            async move {
                let body = json!({ "username": name, "password": PASSWORD, "invite": invite });
                let (status, body) = server
                    .call(Method::POST, "/auth/register", None, Some(body))
                    .await;
                (status, body["code"].as_str().unwrap_or_default().to_owned())
            }
        };
        let refused = (StatusCode::FORBIDDEN, "operator_invite_required".to_owned());
        assert_eq!(register("admin", None).await, refused);
        assert_eq!(register("admin", Some("nope".into())).await, refused);
        let code = server.server_invite().await;
        let (status, _) = register("admin", Some(code.clone())).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(register("second", Some(code)).await, refused, "used up");

        // Invites from the admin panel or members are handed to anyone.
        sqlx::query(
            "INSERT INTO registration_invites (code, created_by, by_member)
             SELECT 'panel', id, false FROM users UNION ALL SELECT 'member', NULL, true",
        )
        .execute(&db)
        .await
        .unwrap();
        for code in ["panel", "member"] {
            assert_eq!(register("second", Some(code.into())).await, refused);
        }
        let (status, code) = register("admin", None).await;
        assert_eq!((status, &*code), (StatusCode::CONFLICT, "username_taken"));
    }
}

/// A login that checked the old state must not create a session once a
/// concurrent change has ended all sessions.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn login_does_not_survive_a_concurrent_change(db: PgPool) {
    let srv = std::sync::Arc::new(spawn(db.clone()).await);
    for (name, change, expected) in [
        ("a", "password_hash = 'x'", "invalid_credentials"),
        ("b", "suspended_at = now()", "account_suspended"),
        ("c", "totp_secret = '\\x01'", "two_factor_required"),
    ] {
        srv.register(name).await;
        let mut tx = db.begin().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE users SET {change} WHERE username = $1"
        )))
        .bind(name)
        .execute(&mut *tx)
        .await
        .unwrap();
        let task = tokio::spawn({
            let srv = srv.clone();
            async move { login(&srv, name, PASSWORD).await }
        });
        // Until the login waits for the change (or is done without waiting).
        for _ in 0..600 {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(&db)
            .await
            .unwrap();
            if waiting || task.is_finished() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tx.commit().await.unwrap();
        let (_, body) = task.await.unwrap();
        assert_eq!(body["code"], expected, "{name}");
    }
}

/// Concurrent decisions on one report: only one wins, and the message
/// deletion and both audit entries belong to that one decision.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn concurrent_report_decisions(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let g = guild_with_members(&srv, &alice, &[&bob]).await;
    let bad = send(&srv, &alice, &g.general, "offensive text").await;
    let report: Report = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/messages/{}/report", g.general, bad.id),
            &bob.token,
            Some(json!({"category":"harassment"})),
            StatusCode::CREATED,
        )
        .await;
    let path = format!("/guilds/{}/reports/{}/resolve", g.id, report.id);
    let decide = |status: &'static str| {
        srv.call(
            Method::POST,
            &path,
            Some(&alice.token),
            Some(json!({"status": status, "delete_message": true})),
        )
    };
    let ((a, _), (b, _)) = tokio::join!(decide("resolved"), decide("dismissed"));
    let mut statuses = [a, b];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);

    let log: Vec<AuditLogEntry> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{}/audit-log", g.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    let count = |action: &str| log.iter().filter(|e| e.action == action).count();
    assert_eq!(count("report_resolve"), 1);
    assert_eq!(count("message_delete"), 1);
}

/// Moderators handle reports only for channels they moderate, and not the
/// ones about themselves.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn reports_follow_channel_permissions(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let g = guild_with_members(&srv, &alice, &[&bob, &carol]).await;
    let mods = role(&srv, &alice, &g.id, "mods", Permissions::MANAGE_MESSAGES).await;
    assign(&srv, &alice, &g.id, &bob, &mods).await;
    let private: Value = srv
        .ok(
            Method::POST,
            &format!("/guilds/{}/channels", g.id),
            &alice.token,
            Some(json!({"name": "private"})),
            StatusCode::CREATED,
        )
        .await;
    let private = private["id"].as_str().unwrap().to_owned();

    let report = |channel: String, message: Message| {
        let (srv, token) = (&srv, carol.token.clone());
        async move {
            let path = format!("/channels/{channel}/messages/{}/report", message.id);
            let body = json!({"category": "spam"});
            srv.ok::<Report>(Method::POST, &path, &token, Some(body), StatusCode::CREATED)
                .await
        }
    };
    let hidden = send(&srv, &alice, &private, "secret plans").await;
    let hidden = report(private.clone(), hidden).await;
    let about_bob = send(&srv, &bob, &g.general, "rude").await;
    let about_bob = report(g.general.clone(), about_bob).await;
    let normal = send(&srv, &alice, &g.general, "spam").await;
    let normal = report(g.general.clone(), normal).await;
    let (s, b) = srv
        .call(
            Method::PUT,
            &format!("/channels/{private}/overwrites/{}", mods.id),
            Some(&alice.token),
            Some(json!({"kind": "role", "allow": "0",
                        "deny": Permissions::VIEW_CHANNELS.to_string()})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");

    let list = format!("/guilds/{}/reports", g.id);
    let ids = |reports: Vec<Report>| reports.into_iter().map(|r| r.id).collect::<Vec<_>>();
    let seen: Vec<Report> = srv
        .ok(Method::GET, &list, &bob.token, None, StatusCode::OK)
        .await;
    assert_eq!(ids(seen), [normal.id]);
    let seen: Vec<Report> = srv
        .ok(Method::GET, &list, &alice.token, None, StatusCode::OK)
        .await;
    assert_eq!(ids(seen), [normal.id, about_bob.id, hidden.id]);
    for (id, action) in [
        (hidden.id, "resolve"),
        (about_bob.id, "resolve"),
        (about_bob.id, "escalate"),
    ] {
        let (s, _) = srv
            .call(
                Method::POST,
                &format!("{list}/{id}/{action}"),
                Some(&bob.token),
                Some(json!({"status": "dismissed"})),
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{id} {action}");
    }
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("{list}/{}/resolve", normal.id),
            Some(&bob.token),
            Some(json!({"status": "dismissed"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
}

/// A repeated request (same nonce) returns the stored message.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn repeated_sends_store_one_message(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let g = guild_with_members(&srv, &alice, &[&bob]).await;
    let path = format!("/channels/{}/messages", g.general);
    let post = |who: &Session, nonce: &str| {
        let token = who.token.clone();
        let body = json!({"content": "hi", "nonce": nonce});
        let (srv, path) = (&srv, &path);
        async move { srv.call(Method::POST, path, Some(&token), Some(body)).await }
    };
    // At the same time, as after a timeout.
    let ((a, first), (b, second)) = tokio::join!(post(&alice, "n1"), post(&alice, "n1"));
    let mut statuses = [a, b];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CREATED]);
    assert_eq!(first["id"], second["id"]);
    assert_eq!(first["nonce"], "n1");
    for (who, nonce) in [(&alice, "n2"), (&bob, "n1")] {
        assert_eq!(post(who, nonce).await.0, StatusCode::CREATED);
    }
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM messages WHERE content = 'hi'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(stored, 3);
}

/// Editing needs the same rights as writing.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn edits_need_the_right_to_write(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let g = guild_with_members(&srv, &alice, &[&bob]).await;
    let message = send(&srv, &bob, &g.general, "before").await;
    let path = format!("/channels/{}/messages/{}", g.general, message.id);
    let edit = json!({"content": "after"});
    let (s, _) = srv
        .call(Method::PATCH, &path, Some(&bob.token), Some(edit.clone()))
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = srv
        .call(
            Method::PUT,
            &format!("/channels/{}/overwrites/{}", g.general, g.id),
            Some(&alice.token),
            Some(json!({"kind": "role", "allow": "0",
                        "deny": Permissions::SEND_MESSAGES.to_string()})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _) = srv
        .call(Method::PATCH, &path, Some(&bob.token), Some(edit))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

/// Invites can be listed and withdrawn; per guild there are limits.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn guild_invites_and_limits(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let g = guild_with_members(&srv, &alice, &[&bob, &carol]).await;
    let list = format!("/guilds/{}/invites", g.id);
    let by_bob: Invite = srv
        .ok(
            Method::POST,
            &list,
            &bob.token,
            Some(json!({"max_uses": 3})),
            StatusCode::CREATED,
        )
        .await;
    let (s, _) = srv.call(Method::GET, &list, Some(&bob.token), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let all: Vec<rookla_proto::api::GuildInvite> = srv
        .ok(Method::GET, &list, &alice.token, None, StatusCode::OK)
        .await;
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].invite.code, by_bob.code);
    assert_eq!(all[0].creator.id.to_string(), bob.id);
    // Not someone else's without MANAGE_GUILD, but one's own.
    let withdraw = |who: &Session, code: &str| {
        let (srv, token, path) = (&srv, who.token.clone(), format!("/invites/{code}"));
        async move { srv.call(Method::DELETE, &path, Some(&token), None).await.0 }
    };
    assert_eq!(withdraw(&carol, &by_bob.code).await, StatusCode::NOT_FOUND);
    assert_eq!(withdraw(&bob, &by_bob.code).await, StatusCode::NO_CONTENT);
    assert_eq!(withdraw(&alice, &g.invite).await, StatusCode::NO_CONTENT);
    let dave = srv.register("dave").await;
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/invites/{}", g.invite),
            Some(&dave.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let guild: i64 = g.id.parse().unwrap();
    for sql in [
        "INSERT INTO channels (id, kind, guild_id, name, position)
         SELECT n, 0, $1, 'c', 1 FROM generate_series(1, 499) n",
        "INSERT INTO roles (id, guild_id, name, permissions, position)
         SELECT n, $1, 'r', 0, 1 FROM generate_series(1, 250) n",
        "INSERT INTO invites (code, guild_id, creator_id)
         SELECT 'code' || n, $1, (SELECT owner_id FROM guilds WHERE id = $1)
         FROM generate_series(1, 200) n",
    ] {
        sqlx::query(sql).bind(guild).execute(&db).await.unwrap();
    }
    for (what, body) in [
        ("channels", json!({"name": "x"})),
        ("roles", json!({"name": "x", "permissions": "0"})),
        ("invites", json!({})),
    ] {
        let path = format!("/guilds/{}/{what}", g.id);
        let (s, b) = srv
            .call(Method::POST, &path, Some(&alice.token), Some(body))
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{what}: {b}");
        assert_eq!(b["code"], format!("too_many_{what}"));
    }
}

/// Requests that change something are limited per user, reads aren't.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn writes_are_rate_limited(db: PgPool) {
    let srv = spawn_with(db, |c| c.limits.writes = Rule::new(3, 3600)).await;
    let alice = srv.register("alice").await;
    let rename = |n: usize| {
        let body = json!({"display_name": format!("A{n}")});
        srv.call(Method::PATCH, "/users/@me", Some(&alice.token), Some(body))
    };
    for n in 0..3 {
        assert_eq!(rename(n).await.0, StatusCode::OK);
    }
    assert_eq!(rename(3).await.0, StatusCode::TOO_MANY_REQUESTS);
    let (s, _) = srv
        .call(Method::GET, "/users/@me", Some(&alice.token), None)
        .await;
    assert_eq!(s, StatusCode::OK);
}

/// A role that has more than the editor can still be renamed, but not given
/// anything the editor lacks.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn role_edits_count_only_added_permissions(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let g = guild_with_members(&srv, &alice, &[&bob]).await;
    // Created later = higher up.
    let bouncer = role(&srv, &alice, &g.id, "bouncer", Permissions::BAN_MEMBERS).await;
    let lead = role(&srv, &alice, &g.id, "lead", Permissions::MANAGE_ROLES).await;
    // New roles start at the bottom: move bob's above.
    let (s, b) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{}/roles", g.id),
            Some(&alice.token),
            Some(json!({"role_ids": [bouncer.id, lead.id]})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assign(&srv, &alice, &g.id, &bob, &lead).await;
    let path = format!("/guilds/{}/roles/{}", g.id, bouncer.id);
    let edit = |permissions: Permissions| {
        let body = json!({"name": "door", "permissions": permissions.to_string()});
        srv.call(Method::PATCH, &path, Some(&bob.token), Some(body))
    };
    let (s, b) = edit(Permissions::BAN_MEMBERS).await;
    assert_eq!((s, b["name"].as_str()), (StatusCode::OK, Some("door")));
    let (s, _) = edit(Permissions::BAN_MEMBERS | Permissions::KICK_MEMBERS).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

/// Deleting the notice doesn't allow another one by rejoining.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn join_notices_cannot_be_repeated(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let g = guild_with_members(&srv, &alice, &[&bob]).await;
    let notices = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM messages WHERE kind = 1").fetch_one(&db)
    };
    assert_eq!(notices().await.unwrap(), 1);
    sqlx::query("DELETE FROM messages WHERE kind = 1")
        .execute(&db)
        .await
        .unwrap();
    let rejoin = || async {
        let (s, b) = srv
            .call(
                Method::DELETE,
                &format!("/guilds/{}/members/@me", g.id),
                Some(&bob.token),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
        let (s, b) = srv
            .call(
                Method::POST,
                &format!("/invites/{}", g.invite),
                Some(&bob.token),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    };
    rejoin().await;
    assert_eq!(notices().await.unwrap(), 0);
    sqlx::query("UPDATE join_notices SET created_at = now() - interval '2 days'")
        .execute(&db)
        .await
        .unwrap();
    rejoin().await;
    assert_eq!(notices().await.unwrap(), 1);
}

/// Deleted accounts can be neither suspended nor written to.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn deleted_accounts_are_out_of_reach(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    let bob = srv.register_open("bob").await;
    rookla_server::api::data::erase(&srv.state, bob.id.parse().unwrap(), false, false)
        .await
        .unwrap();
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/admin/users/{}/suspension", bob.id),
            Some(&admin.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = srv
        .call(
            Method::POST,
            "/users/@me/channels",
            Some(&admin.token),
            Some(json!({"recipient": bob.handle})),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn banning_while_joining(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let alice = srv.register("alice").await;
    let g = guild_with_members(&srv, &alice, &[]).await;
    let (invite, bans) = (format!("/invites/{}", g.invite), g.id.clone());
    for i in 0..12 {
        let bob = srv.register(&format!("bob{i}")).await;
        let ban = format!("/guilds/{bans}/bans/{}", bob.id);
        let ((_, _), (banned, _)) = tokio::join!(
            srv.call(Method::POST, &invite, Some(&bob.token), None),
            srv.call(Method::PUT, &ban, Some(&alice.token), None)
        );
        assert_eq!(banned, StatusCode::NO_CONTENT);
    }
    let members: i64 = sqlx::query_scalar("SELECT count(*) FROM members")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(members, 1, "a banned user stayed in the guild");
}

/// A guild that is being handed over isn't deleted by the old owner, and
/// is handed over only once.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn transfer_and_delete_at_once(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    for _ in 0..8 {
        let g = guild_with_members(&srv, &alice, &[&bob, &carol]).await;
        let path = format!("/guilds/{}", g.id);
        let give = |to: &Session| {
            let body = json!({ "owner_id": to.id });
            srv.call(Method::PATCH, &path, Some(&alice.token), Some(body))
        };
        let ((to_bob, _), (to_carol, _), (deleted, _)) = tokio::join!(
            give(&bob),
            give(&carol),
            srv.call(Method::DELETE, &path, Some(&alice.token), None)
        );
        let done = [to_bob, to_carol, deleted]
            .iter()
            .filter(|s| s.is_success())
            .count();
        assert_eq!(done, 1, "{to_bob} {to_carol} {deleted}");
    }
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn a_ban_keeps_commits_of_encrypted_channels(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let g = guild_with_members(&srv, &alice, &[&bob]).await;
    send(&srv, &bob, &g.general, "spam").await;
    for (id, kind) in [(1_i64, 1_i16), (2, 2)] {
        sqlx::query(
            "INSERT INTO messages (id, channel_id, author_id, content, mls_kind, mls_data, mls_epoch, sender_device)
             VALUES ($1, $2, $3, '', $4, 'x', 1, 1)",
        )
        .bind(id)
        .bind(g.general.parse::<i64>().unwrap())
        .bind(bob.id.parse::<i64>().unwrap())
        .bind(kind)
        .execute(&db)
        .await
        .unwrap();
    }
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/guilds/{}/bans/{}", g.id, bob.id),
            Some(&alice.token),
            Some(json!({ "delete_message_seconds": 3600 })),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let left: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM messages WHERE author_id = $1 AND kind = 0")
            .bind(bob.id.parse::<i64>().unwrap())
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(left, [2]);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn reporting_needs_the_right_to_read(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let g = guild_with_members(&srv, &alice, &[&bob]).await;
    let msg = send(&srv, &alice, &g.general, "old text").await;
    let (s, b) = srv
        .call(
            Method::PUT,
            &format!("/channels/{}/overwrites/{}", g.general, g.id),
            Some(&alice.token),
            Some(json!({ "kind": "role", "allow": "0",
                         "deny": Permissions::READ_HISTORY.0.to_string() })),
        )
        .await;
    assert!(s.is_success(), "{b}");
    let (s, b) = srv
        .call(
            Method::POST,
            &format!("/channels/{}/messages/{}/report", g.general, msg.id),
            Some(&bob.token),
            Some(json!({ "category": "spam", "reason": "x" })),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
}

/// How many `REVIEWS_UPDATE` a connection got before the message `until`.
async fn review_updates(ws: &mut Socket, until: &Message) -> usize {
    let mut updates = 0;
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timed out waiting for event")
            .unwrap()
            .unwrap();
        let Ws::Text(text) = msg else { continue };
        let event: Value = serde_json::from_str(&text).unwrap();
        if event["t"] == "REVIEWS_UPDATE" {
            assert!(
                event["d"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .all(|k| k == "guild_id"),
                "internal fields stay on the server: {event}"
            );
            updates += 1;
        }
        if event["t"] == "MESSAGE_CREATE" && event["d"]["id"] == until.id.to_string() {
            return updates;
        }
    }
}

/// Everyone sees how many reports wait for them and hears about changes;
/// nobody else learns that something was reported.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn open_reviews_are_counted_and_announced(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let g = guild_with_members(&srv, &alice, &[&bob, &carol, &admin]).await;
    let mods = role(&srv, &alice, &g.id, "mods", Permissions::MANAGE_MESSAGES).await;
    assign(&srv, &alice, &g.id, &bob, &mods).await;

    let counts = |who: &Session| {
        let (srv, token) = (&srv, who.token.clone());
        async move {
            let open: OpenReviews = srv
                .ok(
                    Method::GET,
                    "/users/@me/reviews",
                    &token,
                    None,
                    StatusCode::OK,
                )
                .await;
            assert_eq!(open.decorations, 0);
            (
                open.guilds.iter().map(|g| g.reports).sum::<u64>(),
                open.reports,
            )
        }
    };
    let report = |message: Message| {
        let (srv, token, channel) = (&srv, carol.token.clone(), g.general.clone());
        async move {
            let path = format!("/channels/{channel}/messages/{}/report", message.id);
            let body = json!({"category": "spam"});
            srv.ok::<Report>(Method::POST, &path, &token, Some(body), StatusCode::CREATED)
                .await
        }
    };
    let by_alice = send(&srv, &alice, &g.general, "spam").await;
    let by_bob = send(&srv, &bob, &g.general, "rude").await;
    let mut sockets = Vec::new();
    for who in [&alice, &bob, &carol, &admin] {
        sockets.push(connect(&srv, &who.token).await);
    }

    let normal = report(by_alice).await;
    let about_bob = report(by_bob).await;
    assert_eq!(counts(&alice).await, (2, 0));
    assert_eq!(counts(&bob).await, (1, 0), "not the one about himself");
    assert_eq!(counts(&carol).await, (0, 0));
    assert_eq!(counts(&admin).await, (0, 0), "not escalated");
    let mark = send(&srv, &alice, &g.general, "one").await;
    let mut updates = Vec::new();
    for ws in &mut sockets {
        updates.push(review_updates(ws, &mark).await);
    }
    assert_eq!(updates, [2, 1, 0, 0]);

    let path = |r: &Report, action: &str| format!("/guilds/{}/reports/{}/{action}", g.id, r.id);
    let _: Report = srv
        .ok(
            Method::POST,
            &path(&about_bob, "escalate"),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(counts(&admin).await, (0, 1));
    let body = json!({"status": "dismissed"});
    let _: Report = srv
        .ok(
            Method::POST,
            &path(&normal, "resolve"),
            &bob.token,
            Some(body.clone()),
            StatusCode::OK,
        )
        .await;
    let _: Report = srv
        .ok(
            Method::POST,
            &format!("/admin/reports/{}/resolve", about_bob.id),
            &admin.token,
            Some(body),
            StatusCode::OK,
        )
        .await;
    for who in [&alice, &bob, &carol, &admin] {
        assert_eq!(counts(who).await, (0, 0));
    }
    let mark = send(&srv, &alice, &g.general, "two").await;
    let mut updates = Vec::new();
    for ws in &mut sockets {
        updates.push(review_updates(ws, &mark).await);
    }
    assert_eq!(updates, [3, 1, 0, 2]);
}
