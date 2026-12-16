mod common;

use reqwest::{Method, StatusCode};
use rookla_proto::api::{
    Channel, GuildDetail, Invite, Member, Message, MessageKind, Role, TokenResponse,
};
use rookla_proto::{Permissions, WellKnown};
use serde_json::{json, Value};
use sqlx::PgPool;

use common::spawn;

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn discovery_and_health(db: PgPool) {
    let srv = spawn(db).await;
    let doc: WellKnown = reqwest::get(srv.url("/.well-known/rookla"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(doc.server_name, srv.server_name);
    assert_eq!(doc.signing_keys.len(), 1);

    let res = reqwest::get(srv.url("/health")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn auth_lifecycle(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    assert_eq!(alice.handle, format!("@alice:{}", srv.server_name));

    // Duplicate username, invalid username, short password.
    let reg = |u: &str, p: &str| json!({ "username": u, "password": p });
    let (s, b) = srv
        .call(
            Method::POST,
            "/auth/register",
            None,
            Some(reg("alice", "longenough1")),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("username_taken"))
    );
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/register",
            None,
            Some(reg("Alice!", "longenough1")),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/register",
            None,
            Some(reg("bob", "short")),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Login: wrong password and unknown user look the same.
    let (s1, b1) = srv
        .call(
            Method::POST,
            "/auth/login",
            None,
            Some(json!({"username":"alice","password":"wrongwrong"})),
        )
        .await;
    let (s2, b2) = srv
        .call(
            Method::POST,
            "/auth/login",
            None,
            Some(json!({"username":"nobody","password":"wrongwrong"})),
        )
        .await;
    assert_eq!(s1, StatusCode::UNAUTHORIZED);
    assert_eq!((s1, &b1), (s2, &b2));
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/login",
            None,
            Some(json!({"username":"alice","password":"hunter2hunter2"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);

    // Protected endpoint.
    let (s, _) = srv.call(Method::GET, "/users/@me", None, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = srv
        .call(Method::GET, "/users/@me", Some("v4.public.bogus"), None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let me: Value = srv
        .ok(
            Method::GET,
            "/users/@me",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(me["id"], alice.id.as_str());

    // Refresh rotation and reuse detection.
    let refresh = |t: &str| json!({ "refresh_token": t });
    let (s, b) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(refresh(&alice.refresh)),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let rotated: TokenResponse = serde_json::from_value(b).unwrap();
    // Reusing the old token fails and revokes the family...
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(refresh(&alice.refresh)),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // ...so the newly rotated token is dead too.
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(refresh(&rotated.refresh_token)),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // An expired rotated token is inert: presenting it must not revoke the
    // live session, and cleanup removes it.
    let carol = srv.register("carol").await;
    let (s, b) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(refresh(&carol.refresh)),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let live: TokenResponse = serde_json::from_value(b).unwrap();
    sqlx::query("UPDATE refresh_tokens SET expires_at = now() - interval '1 second' WHERE used_at IS NOT NULL")
        .execute(&srv.state.db)
        .await
        .unwrap();
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(refresh(&carol.refresh)),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(refresh(&live.refresh_token)),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let removed = rookla_server::api::auth::purge_expired(&srv.state)
        .await
        .unwrap();
    assert!(removed >= 1);

    // Logout revokes the refresh token.
    let bob = srv.register("bob").await;
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/logout",
            None,
            Some(refresh(&bob.refresh)),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(refresh(&bob.refresh)),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn revocation_survives_restart(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/logout",
            None,
            Some(json!({ "refresh_token": bob.refresh })),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // The same server (name and signing key) started again on the database.
    let name = srv.server_name.clone();
    let key = srv.signing_key.clone();
    let restarted = common::spawn_full(
        db,
        |c| c.server_name = name,
        |_| rookla_server::keys::ServerKey::from_signing_key(key),
    )
    .await;
    rookla_server::load_guard(&restarted.state).await.unwrap();
    let (s, _) = restarted
        .call(Method::GET, "/users/@me", Some(&alice.token), None)
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = restarted
        .call(Method::GET, "/users/@me", Some(&bob.token), None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn guild_invite_and_messages(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;

    let guild: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &alice.token,
            Some(json!({"name":"Rustaceans"})),
            StatusCode::CREATED,
        )
        .await;
    let gid = guild.guild.id.to_string();
    assert_eq!(guild.channels.len(), 1);
    assert_eq!(guild.channels[0].name.as_deref(), Some("general"));
    assert_eq!(guild.my_permissions, Permissions::ALL);
    let general = guild.channels[0].id.to_string();

    // Non-members cannot see the guild or its channel.
    let (s, _) = srv
        .call(
            Method::GET,
            &format!("/guilds/{gid}"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = srv
        .call(
            Method::GET,
            &format!("/channels/{general}/messages"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Invite with one use.
    let invite: Invite = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/invites"),
            &alice.token,
            Some(json!({"max_uses":1})),
            StatusCode::CREATED,
        )
        .await;
    let joined: GuildDetail = srv
        .ok(
            Method::POST,
            &format!("/invites/{}", invite.code),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(joined.my_permissions, Permissions::DEFAULT_EVERYONE);
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/invites/{}", invite.code),
            Some(&carol.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "used-up invite must not work");

    // Messages and pagination.
    for i in 0..5 {
        let _: Message = srv
            .ok(
                Method::POST,
                &format!("/channels/{general}/messages"),
                &bob.token,
                Some(json!({"content": format!("msg {i}")})),
                StatusCode::CREATED,
            )
            .await;
    }
    let page: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/channels/{general}/messages?limit=3"),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        page.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
        ["msg 4", "msg 3", "msg 2"]
    );
    let older: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/channels/{general}/messages?before={}", page[2].id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    // msg 1, msg 0 and the notice that Bob joined.
    assert_eq!(older.len(), 3);
    assert_eq!(older[2].kind, MessageKind::MemberJoin);

    // Empty and oversized messages are rejected.
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/channels/{general}/messages"),
            Some(&bob.token),
            Some(json!({"content":"   "})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/channels/{general}/messages"),
            Some(&bob.token),
            Some(json!({"content":"x".repeat(4001)})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Only the author edits; others may delete only with MANAGE_MESSAGES.
    let bob_msg = &page[0];
    let path = format!("/channels/{general}/messages/{}", bob_msg.id);
    let (s, _) = srv
        .call(
            Method::PATCH,
            &path,
            Some(&alice.token),
            Some(json!({"content":"hacked"})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let edited: Message = srv
        .ok(
            Method::PATCH,
            &path,
            &bob.token,
            Some(json!({"content":"edited"})),
            StatusCode::OK,
        )
        .await;
    assert!(edited.edited_at.is_some());
    let alice_msg: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{general}/messages"),
            &alice.token,
            Some(json!({"content":"mine"})),
            StatusCode::CREATED,
        )
        .await;
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{general}/messages/{}", alice_msg.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = srv
        .call(Method::DELETE, &path, Some(&alice.token), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "owner can moderate");

    // Members list.
    let members: Vec<Member> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}/members"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(members.len(), 2);

    // Leaving removes access; the owner cannot leave.
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{gid}/members/@me"),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{gid}/members/@me"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = srv
        .call(
            Method::GET,
            &format!("/guilds/{gid}"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn roles_and_permissions(db: PgPool) {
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
    let gid = guild.guild.id.to_string();
    let invite: Invite = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/invites"),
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

    // Bob cannot manage channels or roles yet.
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/guilds/{gid}/channels"),
            Some(&bob.token),
            Some(json!({"name":"x"})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/guilds/{gid}/roles"),
            Some(&bob.token),
            Some(json!({"name":"x"})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // Alice makes two roles: "admin-ish" above "mod".
    let manage = Permissions::MANAGE_CHANNELS | Permissions::MANAGE_ROLES;
    let moder: Role = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/roles"),
            &alice.token,
            Some(json!({"name":"mod","permissions": manage.to_string()})),
            StatusCode::CREATED,
        )
        .await;
    let low: Role = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/roles"),
            &alice.token,
            Some(json!({"name":"low"})),
            StatusCode::CREATED,
        )
        .await;
    // "low" was inserted at the bottom, so "mod" moved up.
    assert_eq!(low.position, 1);
    let detail: GuildDetail = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}"),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    let mod_pos = detail
        .roles
        .iter()
        .find(|r| r.id == moder.id)
        .unwrap()
        .position;
    assert_eq!(mod_pos, 2);

    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/guilds/{gid}/members/{}/roles/{}", bob.id, moder.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // Now Bob can create channels...
    let channel: Channel = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/channels"),
            &bob.token,
            Some(json!({"name":"Off Topic"})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(channel.name.as_deref(), Some("off-topic"));

    // ...and manage roles below his own, but cannot escalate.
    let (s, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{gid}/roles/{}", low.id),
            Some(&bob.token),
            Some(json!({"name":"renamed"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{gid}/roles/{}", low.id),
            Some(&bob.token),
            Some(json!({"permissions": Permissions::ADMINISTRATOR.to_string()})),
        )
        .await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "cannot grant permissions he lacks"
    );
    let (s, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{gid}/roles/{}", moder.id),
            Some(&bob.token),
            Some(json!({"name":"x"})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "cannot edit his own top role");

    // Colours: set, reject out-of-range values, clear with 0.
    let colored: Role = srv
        .ok(
            Method::PATCH,
            &format!("/guilds/{gid}/roles/{}", low.id),
            &bob.token,
            Some(json!({"color": 0x3366cc})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(colored.color, 0x3366cc);
    let (s, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{gid}/roles/{}", low.id),
            Some(&bob.token),
            Some(json!({"color": 0x1000000})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Reordering: a third role, then the full order bottom to top.
    let third: Role = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/roles"),
            &alice.token,
            Some(json!({"name":"third"})),
            StatusCode::CREATED,
        )
        .await;
    let order = |ids: [&Role; 3]| json!({"role_ids": ids.map(|r| r.id.to_string())});
    let reorder = format!("/guilds/{gid}/roles");
    // Bob may swap the two roles below his own...
    let (s, body) = srv
        .call(
            Method::PATCH,
            &reorder,
            Some(&bob.token),
            Some(order([&low, &third, &moder])),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    // ...but not move anything above his top role.
    let (s, _) = srv
        .call(
            Method::PATCH,
            &reorder,
            Some(&bob.token),
            Some(order([&low, &moder, &third])),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Incomplete lists are rejected.
    let (s, _) = srv
        .call(
            Method::PATCH,
            &reorder,
            Some(&alice.token),
            Some(json!({"role_ids": [low.id.to_string()]})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let _: Vec<Role> = srv
        .ok(
            Method::PATCH,
            &reorder,
            &alice.token,
            Some(order([&moder, &third, &low])),
            StatusCode::OK,
        )
        .await;
    let detail: GuildDetail = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}"),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    let pos = |r: &Role| detail.roles.iter().find(|x| x.id == r.id).unwrap().position;
    assert_eq!((pos(&moder), pos(&third), pos(&low)), (1, 2, 3));
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{gid}"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "only the owner deletes a guild");

    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{gid}"),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn direct_messages(db: PgPool) {
    let srv = spawn(db).await;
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
    assert_eq!(dm.recipients.len(), 2);
    // Opening again (from either side) returns the same channel.
    let again: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &bob.token,
            Some(json!({"recipient": alice.handle})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(dm.id, again.id);

    let path = format!("/channels/{}/messages", dm.id);
    let _: Message = srv
        .ok(
            Method::POST,
            &path,
            &bob.token,
            Some(json!({"content":"hi"})),
            StatusCode::CREATED,
        )
        .await;
    let msgs: Vec<Message> = srv
        .ok(Method::GET, &path, &alice.token, None, StatusCode::OK)
        .await;
    assert_eq!(msgs.len(), 1);

    let (s, _) = srv.call(Method::GET, &path, Some(&carol.token), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let (s, _) = srv
        .call(
            Method::POST,
            "/users/@me/channels",
            Some(&alice.token),
            Some(json!({"recipient": alice.handle})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let list: Vec<Channel> = srv
        .ok(
            Method::GET,
            "/users/@me/channels",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(list.len(), 1);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn names_lose_bidi_overrides(db: PgPool) {
    let srv = spawn(db).await;
    let (status, body) = srv
        .call(
            Method::POST,
            "/auth/register",
            None,
            Some(json!({
                "username": "mallory",
                "password": "hunter2hunter2",
                "display_name": "Admin\u{202E}txt.exe"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["user"]["display_name"], "Admintxt.exe");
    let token = body["access_token"].as_str().unwrap().to_owned();

    let guild: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &token,
            Some(json!({"name": "\u{2067}Guild\u{2069}"})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(guild.guild.name, "Guild");
    // Only bidi controls is no name at all.
    let (status, _) = srv
        .call(
            Method::POST,
            "/guilds",
            Some(&token),
            Some(json!({"name": "\u{202E}\u{202C}"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn member_search_and_lookup(db: PgPool) {
    let srv = spawn(db).await;
    let owner = srv.register("owner").await;
    let guild: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &owner.token,
            Some(json!({"name":"Big"})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(guild.member_count, 1);
    let gid = guild.guild.id;
    let invite: Invite = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/invites"),
            &owner.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;
    let mut ids = Vec::new();
    for name in ["anna", "andreas", "bert", "an_na"] {
        let s = srv.register(name).await;
        let _: GuildDetail = srv
            .ok(
                Method::POST,
                &format!("/invites/{}", invite.code),
                &s.token,
                None,
                StatusCode::OK,
            )
            .await;
        ids.push(s.id);
    }
    let outsider = srv.register("anton").await;
    let detail: GuildDetail = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}"),
            &owner.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(detail.member_count, 5);

    let names = |list: Vec<Member>| -> Vec<String> {
        list.into_iter()
            .map(|m| m.user.handle.localpart().to_owned())
            .collect()
    };
    // Prefix, case-insensitive, members only; `_` is no wildcard.
    let found: Vec<Member> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}/members?query=AN"),
            &owner.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(names(found), vec!["an_na", "andreas", "anna"]);
    let found: Vec<Member> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}/members?query=an_"),
            &owner.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(names(found), vec!["an_na"]);

    // Lookup by id leaves non-members out.
    let found: Vec<Member> = srv
        .ok(
            Method::GET,
            &format!(
                "/guilds/{gid}/members?ids={},{},{}",
                ids[0], ids[2], outsider.id
            ),
            &owner.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(names(found), vec!["anna", "bert"]);
    let too_many = vec![ids[0].clone(); 101].join(",");
    let (s, body) = srv
        .call(
            Method::GET,
            &format!("/guilds/{gid}/members?ids={too_many}"),
            Some(&owner.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "invalid_ids");
    // Outsiders can't search.
    let (s, _) = srv
        .call(
            Method::GET,
            &format!("/guilds/{gid}/members?query=a"),
            Some(&outsider.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}
