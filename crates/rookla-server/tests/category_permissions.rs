//! Permission overwrites of categories and what channels inherit from them.

mod common;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use rookla_proto::api::{Channel, ChannelCategory, GuildDetail, Invite, Role};
use rookla_proto::{Permissions, Snowflake};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::Message as Ws;

use common::{spawn, Session, TestServer};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const VIEW: Permissions = Permissions::VIEW_CHANNELS;
const SEND: Permissions = Permissions::SEND_MESSAGES;
const NONE: Permissions = Permissions::NONE;

/// Alice owns a guild that Bob and Carol have joined. It has a category
/// with the channels `one` and `two`.
struct Setup {
    srv: TestServer,
    alice: Session,
    bob: Session,
    carol: Session,
    gid: Snowflake,
    general: Channel,
    cat: ChannelCategory,
    one: Channel,
    two: Channel,
}

async fn setup(db: PgPool) -> Setup {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let guild: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &alice.token,
            Some(json!({"name":"G"})),
            StatusCode::CREATED,
        )
        .await;
    let gid = guild.guild.id;
    let invite: Invite = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/invites"),
            &alice.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;
    for user in [&bob, &carol] {
        let _: GuildDetail = srv
            .ok(
                Method::POST,
                &format!("/invites/{}", invite.code),
                &user.token,
                None,
                StatusCode::OK,
            )
            .await;
    }
    let cat: ChannelCategory = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/categories"),
            &alice.token,
            Some(json!({"name":"Staff"})),
            StatusCode::CREATED,
        )
        .await;
    let mut channels = Vec::new();
    for name in ["one", "two"] {
        let c: Channel = srv
            .ok(
                Method::POST,
                &format!("/guilds/{gid}/channels"),
                &alice.token,
                Some(json!({"name": name, "category_id": cat.id})),
                StatusCode::CREATED,
            )
            .await;
        channels.push(c);
    }
    let two = channels.pop().unwrap();
    let one = channels.pop().unwrap();
    Setup {
        general: guild.channels[0].clone(),
        srv,
        alice,
        bob,
        carol,
        gid,
        cat,
        one,
        two,
    }
}

impl Setup {
    fn cat_path(&self, target: impl std::fmt::Display) -> String {
        format!(
            "/guilds/{}/categories/{}/overwrites/{target}",
            self.gid, self.cat.id
        )
    }

    async fn status(&self, who: &Session, m: Method, path: &str, body: Option<Value>) -> u16 {
        self.srv
            .call(m, path, Some(&who.token), body)
            .await
            .0
            .as_u16()
    }

    async fn code(&self, who: &Session, m: Method, path: &str, body: Option<Value>) -> String {
        let (_, body) = self.srv.call(m, path, Some(&who.token), body).await;
        body["code"].as_str().unwrap_or_default().to_owned()
    }

    /// Alice sets an overwrite for a role.
    async fn set(&self, path: &str, allow: Permissions, deny: Permissions) {
        let (status, body) = self
            .srv
            .call(
                Method::PUT,
                path,
                Some(&self.alice.token),
                Some(overwrite("role", allow, deny)),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    async fn role(&self, name: &str, perms: Permissions, members: &[&Session]) -> Role {
        let role: Role = self
            .srv
            .ok(
                Method::POST,
                &format!("/guilds/{}/roles", self.gid),
                &self.alice.token,
                Some(json!({"name": name, "permissions": perms.to_string()})),
                StatusCode::CREATED,
            )
            .await;
        for user in members {
            let path = format!("/guilds/{}/members/{}/roles/{}", self.gid, user.id, role.id);
            assert_eq!(
                self.status(&self.alice, Method::PUT, &path, None).await,
                204
            );
        }
        role
    }

    /// Puts the roles in this order, lowest first.
    async fn order(&self, roles: &[&Role]) {
        let ids: Vec<_> = roles.iter().map(|r| r.id).collect();
        let path = format!("/guilds/{}/roles", self.gid);
        let body = json!({ "role_ids": ids });
        assert_eq!(
            self.status(&self.alice, Method::PATCH, &path, Some(body))
                .await,
            200
        );
    }

    async fn detail(&self, who: &Session) -> GuildDetail {
        self.srv
            .ok(
                Method::GET,
                &format!("/guilds/{}", self.gid),
                &who.token,
                None,
                StatusCode::OK,
            )
            .await
    }

    async fn perms(&self, who: &Session, channel: &Channel) -> Option<Permissions> {
        self.detail(who)
            .await
            .channels
            .iter()
            .find(|c| c.id == channel.id)
            .and_then(|c| c.my_permissions)
    }

    async fn move_to(&self, who: &Session, channel: &Channel, category: Option<Snowflake>) -> u16 {
        let path = format!("/guilds/{}/channels", self.gid);
        let body = json!([{"id": channel.id, "position": 9, "category_id": category}]);
        self.status(who, Method::PATCH, &path, Some(body)).await
    }
}

fn overwrite(kind: &str, allow: Permissions, deny: Permissions) -> Value {
    json!({"kind": kind, "allow": allow.to_string(), "deny": deny.to_string()})
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn channels_inherit_and_override(db: PgPool) {
    let s = setup(db).await;
    let staff = s.role("staff", NONE, &[&s.carol]).await;
    s.set(&s.cat_path(s.gid), NONE, VIEW).await;
    s.set(&s.cat_path(staff.id), VIEW, NONE).await;

    // Hidden from Bob, with its name; Carol sees both and the overwrites.
    let bob = s.detail(&s.bob).await;
    assert_eq!(bob.channels.len(), 1);
    assert!(bob.categories.is_empty());
    let carol = s.detail(&s.carol).await;
    assert_eq!(carol.channels.len(), 3);
    assert_eq!(carol.categories[0].overwrites.len(), 2);
    let one = carol.channels.iter().find(|c| c.id == s.one.id).unwrap();
    assert!(one.overwrites.is_empty(), "inherited ones aren't its own");

    // Single-channel access uses the same rules.
    let messages = format!("/channels/{}/messages", s.one.id);
    assert_eq!(s.status(&s.bob, Method::GET, &messages, None).await, 404);
    assert_eq!(s.status(&s.carol, Method::GET, &messages, None).await, 200);

    // A new channel is hidden from the start.
    let path = format!("/guilds/{}/channels", s.gid);
    let body = json!({"name":"three","category_id": s.cat.id});
    assert_eq!(
        s.status(&s.alice, Method::POST, &path, Some(body)).await,
        201
    );
    assert_eq!(s.detail(&s.bob).await.channels.len(), 1);

    // One channel opens itself to everyone, read-only by the category.
    s.set(&s.cat_path(s.gid), NONE, VIEW | SEND).await;
    s.set(
        &format!("/channels/{}/overwrites/{}", s.one.id, s.gid),
        VIEW,
        NONE,
    )
    .await;
    let p = s.perms(&s.bob, &s.one).await.unwrap();
    assert!(p.has(VIEW) && !p.has(SEND));
    assert_eq!(s.perms(&s.bob, &s.two).await, None);
    assert_eq!(s.detail(&s.bob).await.categories.len(), 1);

    // Without the category's overwrite everything is open again.
    let path = s.cat_path(s.gid);
    assert_eq!(s.status(&s.alice, Method::DELETE, &path, None).await, 200);
    assert!(s.perms(&s.bob, &s.two).await.unwrap().has(VIEW | SEND));
    assert_eq!(s.status(&s.alice, Method::DELETE, &path, None).await, 404);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn gateway_shows_and_hides_all_channels_of_a_category(db: PgPool) {
    let s = setup(db).await;
    let mut ws = connect(&s.srv, &s.bob.token).await;
    let ids = |events: &[Value]| {
        let mut ids: Vec<String> = events
            .iter()
            .map(|e| e["d"]["id"].as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        ids
    };
    let mut both = vec![s.one.id.to_string(), s.two.id.to_string()];
    both.sort();

    s.set(&s.cat_path(s.gid), NONE, VIEW).await;
    let ev = next_event(&mut ws).await;
    assert_eq!(ev["t"], "CATEGORIES_UPDATE");
    assert_eq!(ev["d"]["categories"], json!([]));
    let gone = [next_event(&mut ws).await, next_event(&mut ws).await];
    assert!(gone.iter().all(|e| e["t"] == "CHANNEL_DELETE"));
    assert_eq!(ids(&gone), both);

    // A channel with its own allow appears, and its category with it.
    s.set(
        &format!("/channels/{}/overwrites/{}", s.one.id, s.gid),
        VIEW,
        NONE,
    )
    .await;
    let ev = next_event(&mut ws).await;
    assert_eq!(ev["t"], "CATEGORIES_UPDATE");
    assert_eq!(ev["d"]["categories"][0]["name"], "Staff");
    let ev = next_event(&mut ws).await;
    assert_eq!(ev["t"], "CHANNEL_CREATE");
    assert_eq!(ev["d"]["id"], s.one.id.to_string());

    // Other permissions arrive as an update; the other channel appears.
    s.set(&s.cat_path(s.gid), NONE, SEND).await;
    assert_eq!(next_event(&mut ws).await["t"], "CATEGORIES_UPDATE");
    let ev = next_event(&mut ws).await;
    assert_eq!(ev["t"], "CHANNEL_UPDATE");
    assert_eq!(ev["d"]["id"], s.one.id.to_string());
    let p: Permissions = serde_json::from_value(ev["d"]["my_permissions"].clone()).unwrap();
    assert!(p.has(VIEW) && !p.has(SEND));
    let ev = next_event(&mut ws).await;
    assert_eq!(ev["t"], "CHANNEL_CREATE");
    assert_eq!(ev["d"]["id"], s.two.id.to_string());
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn overwrite_edits_follow_hierarchy_and_dont_escalate(db: PgPool) {
    let s = setup(db).await;
    let low = s.role("low", NONE, &[&s.bob]).await;
    let mods = s.role("mods", Permissions::MANAGE_ROLES, &[&s.bob]).await;
    let high = s.role("high", NONE, &[&s.carol]).await;
    s.order(&[&low, &mods, &high]).await;
    let put = |kind: &str, allow, deny| Some(overwrite(kind, allow, deny));

    // Without MANAGE_ROLES nobody edits; unknown categories are 404.
    let path = s.cat_path(low.id);
    assert_eq!(
        s.status(&s.carol, Method::PUT, &path, put("role", SEND, NONE))
            .await,
        403
    );
    let unknown = format!("/guilds/{}/categories/1/overwrites/{}", s.gid, low.id);
    assert_eq!(
        s.status(&s.bob, Method::PUT, &unknown, put("role", SEND, NONE))
            .await,
        404
    );

    // Only targets below Bob's top role, to set and to remove.
    assert_eq!(
        s.status(&s.bob, Method::PUT, &path, put("role", SEND, NONE))
            .await,
        200
    );
    for (kind, target) in [
        ("role", mods.id.to_string()),
        ("role", high.id.to_string()),
        ("member", s.carol.id.to_string()),
        ("member", s.bob.id.to_string()),
        ("member", s.alice.id.to_string()),
    ] {
        let path = s.cat_path(target);
        assert_eq!(
            s.status(&s.bob, Method::PUT, &path, put(kind, SEND, NONE))
                .await,
            403
        );
    }
    let above = s.cat_path(high.id);
    s.set(&above, SEND, NONE).await;
    assert_eq!(s.status(&s.bob, Method::DELETE, &above, None).await, 403);

    // Bits Bob lacks: neither granted, replaced nor removed.
    let manage = Permissions::MANAGE_MESSAGES;
    assert_eq!(
        s.status(&s.bob, Method::PUT, &path, put("role", manage, NONE))
            .await,
        403
    );
    s.set(&path, NONE, manage).await;
    assert_eq!(
        s.status(&s.bob, Method::PUT, &path, put("role", NONE, NONE))
            .await,
        403
    );
    assert_eq!(s.status(&s.bob, Method::DELETE, &path, None).await, 403);
    s.set(&path, NONE, NONE).await;

    // Bob may send in the category but not in `one`: he can't give `low`
    // (his own role too) SEND there through the category.
    s.set(
        &format!("/channels/{}/overwrites/{}", s.one.id, mods.id),
        NONE,
        SEND,
    )
    .await;
    assert_eq!(
        s.code(&s.bob, Method::PUT, &path, put("role", SEND, NONE))
            .await,
        "category_changes_channels"
    );
    // Unless the channel sets the bit for that role itself.
    s.set(
        &format!("/channels/{}/overwrites/{}", s.one.id, low.id),
        NONE,
        SEND,
    )
    .await;
    assert_eq!(
        s.status(&s.bob, Method::PUT, &path, put("role", SEND, NONE))
            .await,
        200
    );
    assert!(!s.perms(&s.bob, &s.one).await.unwrap().has(SEND));
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn role_assignment_counts_inherited_permissions(db: PgPool) {
    let s = setup(db).await;
    let staff = s.role("staff", NONE, &[]).await;
    let mods = s.role("mods", Permissions::MANAGE_ROLES, &[&s.bob]).await;
    s.order(&[&staff, &mods]).await;
    s.set(&s.cat_path(s.gid), NONE, VIEW).await;
    s.set(&s.cat_path(staff.id), VIEW, NONE).await;
    // Bob doesn't see the category, so he can't let others in either.
    for user in [&s.bob, &s.carol] {
        let path = format!("/guilds/{}/members/{}/roles/{}", s.gid, user.id, staff.id);
        assert_eq!(
            s.code(&s.bob, Method::PUT, &path, None).await,
            "role_grants_channel_permissions"
        );
    }
    let path = s.cat_path(staff.id);
    assert_eq!(s.status(&s.bob, Method::DELETE, &path, None).await, 404);

    // Deleting the role removes its overwrite.
    let path = format!("/guilds/{}/roles/{}", s.gid, staff.id);
    assert_eq!(s.status(&s.alice, Method::DELETE, &path, None).await, 204);
    assert_eq!(
        s.detail(&s.alice).await.categories[0].overwrites.len(),
        1,
        "only @everyone is left"
    );
}

/// Deleting a role that denies something gives it back to its members, so
/// a lower-ranked MANAGE_ROLES member may only do it where they have it too.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn deleting_a_role_does_not_escalate(db: PgPool) {
    let s = setup(db).await;
    let muted = s.role("muted", NONE, &[&s.carol]).await;
    let other = s.role("other", NONE, &[]).await;
    let mods = s.role("mods", Permissions::MANAGE_ROLES, &[&s.bob]).await;
    s.order(&[&muted, &other, &mods]).await;
    for role in [&muted, &other, &mods] {
        s.set(&s.cat_path(role.id), NONE, SEND).await;
    }
    let role_path = |role: &Role| format!("/guilds/{}/roles/{}", s.gid, role.id);

    let (status, body) = s
        .srv
        .call(Method::DELETE, &role_path(&muted), Some(&s.bob.token), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "role_deletion_grants_channel_permissions");
    assert!(!s.perms(&s.carol, &s.one).await.unwrap().has(SEND));

    // Nobody has this one, so nobody gains anything.
    assert_eq!(
        s.status(&s.bob, Method::DELETE, &role_path(&other), None)
            .await,
        204
    );

    // The same with the deny on a single channel.
    s.set(&s.cat_path(muted.id), NONE, NONE).await;
    s.set(&s.cat_path(mods.id), NONE, NONE).await;
    let in_one = |role: &Role| format!("/channels/{}/overwrites/{}", s.one.id, role.id);
    s.set(&in_one(&muted), NONE, SEND).await;
    s.set(&in_one(&mods), NONE, SEND).await;
    assert_eq!(
        s.status(&s.bob, Method::DELETE, &role_path(&muted), None)
            .await,
        403
    );

    // Bob may send there himself: fine.
    s.set(&in_one(&mods), NONE, NONE).await;
    assert_eq!(
        s.status(&s.bob, Method::DELETE, &role_path(&muted), None)
            .await,
        204
    );
    assert!(s.perms(&s.carol, &s.one).await.unwrap().has(SEND));
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn moving_channels_changes_what_they_inherit(db: PgPool) {
    let s = setup(db).await;
    let movers = s
        .role("movers", Permissions::MANAGE_CHANNELS, &[&s.bob])
        .await;
    s.set(&s.cat_path(s.gid), NONE, SEND).await;

    // Bob may move channels but not change permissions that way.
    assert_eq!(s.move_to(&s.bob, &s.one, None).await, 403);
    assert_eq!(s.move_to(&s.bob, &s.general, Some(s.cat.id)).await, 403);
    let path = format!("/guilds/{}/channels", s.gid);
    let body = json!([{"id": s.one.id, "position": 9}]);
    assert_eq!(
        s.code(&s.bob, Method::PATCH, &path, Some(body)).await,
        "move_changes_permissions"
    );
    // Within the category it's fine.
    assert_eq!(s.move_to(&s.bob, &s.one, Some(s.cat.id)).await, 200);

    // With MANAGE_ROLES too, but not for bits he lacks in the channel.
    let path = format!("/guilds/{}/roles/{}", s.gid, movers.id);
    let both = Permissions::MANAGE_CHANNELS | Permissions::MANAGE_ROLES;
    let body = json!({"permissions": both.to_string()});
    assert_eq!(
        s.status(&s.alice, Method::PATCH, &path, Some(body)).await,
        200
    );
    assert_eq!(s.move_to(&s.bob, &s.one, None).await, 403);
    assert_eq!(s.move_to(&s.bob, &s.general, Some(s.cat.id)).await, 200);
    assert!(!s.perms(&s.carol, &s.general).await.unwrap().has(SEND));

    // The owner moves one into a hidden category: gone for the others.
    s.set(&s.cat_path(s.gid), NONE, VIEW).await;
    assert_eq!(s.move_to(&s.alice, &s.one, None).await, 200);
    assert!(s.perms(&s.carol, &s.one).await.unwrap().has(VIEW | SEND));
    assert_eq!(s.move_to(&s.alice, &s.one, Some(s.cat.id)).await, 200);
    assert_eq!(s.perms(&s.carol, &s.one).await, None);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn hidden_categories_stay_hidden(db: PgPool) {
    let s = setup(db).await;
    s.role("movers", Permissions::MANAGE_CHANNELS, &[&s.bob])
        .await;
    let mut extra: Vec<ChannelCategory> = Vec::new();
    for name in ["A", "B"] {
        extra.push(
            s.srv
                .ok(
                    Method::POST,
                    &format!("/guilds/{}/categories", s.gid),
                    &s.alice.token,
                    Some(json!({ "name": name })),
                    StatusCode::CREATED,
                )
                .await,
        );
    }
    s.set(&s.cat_path(s.gid), NONE, VIEW).await;

    // Bob manages channels but doesn't see this category: 404 throughout.
    let path = format!("/guilds/{}/categories/{}", s.gid, s.cat.id);
    let name = Some(json!({"name":"X"}));
    assert_eq!(s.status(&s.bob, Method::PATCH, &path, name).await, 404);
    assert_eq!(s.status(&s.bob, Method::DELETE, &path, None).await, 404);
    assert_eq!(s.move_to(&s.bob, &s.general, Some(s.cat.id)).await, 404);
    let channels = format!("/guilds/{}/channels", s.gid);
    let body = json!({"name":"x","category_id": s.cat.id});
    assert_eq!(
        s.status(&s.bob, Method::POST, &channels, Some(body)).await,
        404
    );

    // He reorders the ones he sees; the hidden one keeps its place.
    let order: Vec<ChannelCategory> = s
        .srv
        .ok(
            Method::PATCH,
            &format!("/guilds/{}/categories", s.gid),
            &s.bob.token,
            Some(json!({"category_ids": [extra[1].id, extra[0].id]})),
            StatusCode::OK,
        )
        .await;
    let ids = |list: &[ChannelCategory]| list.iter().map(|c| c.id).collect::<Vec<_>>();
    assert_eq!(ids(&order), vec![extra[1].id, extra[0].id]);
    assert_eq!(
        ids(&s.detail(&s.alice).await.categories),
        vec![s.cat.id, extra[1].id, extra[0].id]
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn deleting_a_category_keeps_its_channels_hidden(db: PgPool) {
    let s = setup(db).await;
    let staff = s.role("staff", NONE, &[&s.carol]).await;
    s.set(&s.cat_path(s.gid), NONE, VIEW).await;
    s.set(&s.cat_path(staff.id), VIEW | SEND, NONE).await;
    s.set(
        &format!("/channels/{}/overwrites/{}", s.one.id, staff.id),
        NONE,
        SEND,
    )
    .await;
    let path = format!("/guilds/{}/categories/{}", s.gid, s.cat.id);
    assert_eq!(s.status(&s.alice, Method::DELETE, &path, None).await, 204);

    let detail = s.detail(&s.alice).await;
    assert!(detail.categories.is_empty());
    assert!(detail.channels.iter().all(|c| c.category_id.is_none()));
    assert_eq!(s.perms(&s.bob, &s.one).await, None);
    assert_eq!(s.perms(&s.bob, &s.two).await, None);
    let p = s.perms(&s.carol, &s.one).await.unwrap();
    assert!(p.has(VIEW) && !p.has(SEND), "its own deny still wins");
    assert!(s.perms(&s.carol, &s.two).await.unwrap().has(VIEW | SEND));
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn kicking_removes_member_overwrites_of_categories(db: PgPool) {
    let s = setup(db).await;
    let path = s.cat_path(&s.bob.id);
    let body = Some(overwrite("member", NONE, SEND));
    assert_eq!(s.status(&s.alice, Method::PUT, &path, body).await, 200);
    assert!(!s.perms(&s.bob, &s.one).await.unwrap().has(SEND));
    let path = format!("/guilds/{}/members/{}", s.gid, s.bob.id);
    assert_eq!(s.status(&s.alice, Method::DELETE, &path, None).await, 204);
    assert!(s.detail(&s.alice).await.categories[0].overwrites.is_empty());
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
    assert_eq!(next_event(&mut ws).await["t"], "READY");
    ws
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
            if event["t"] != "PRESENCE_UPDATE" {
                return event;
            }
        }
    }
}

/// `GET /channels/{id}/viewers` follows inherited overwrites and only
/// answers people who see the channel themselves.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn viewers_of_a_channel(db: PgPool) {
    let s = setup(db).await;
    let path = format!("/channels/{}/viewers", s.one.id);
    let viewers = |who: &Session| {
        let token = who.token.clone();
        let (srv, path) = (&s.srv, &path);
        async move { srv.call(Method::GET, path, Some(&token), None).await.1 }
    };
    assert_eq!(viewers(&s.bob).await, json!({"count": 3}));

    // A personal overwrite hides it from Bob alone.
    let personal = format!("/channels/{}/overwrites/{}", s.one.id, s.bob.id);
    let body = overwrite("member", NONE, VIEW);
    let status = s.status(&s.alice, Method::PUT, &personal, Some(body)).await;
    assert_eq!(status, 200);
    assert_eq!(
        viewers(&s.carol).await,
        json!({"count": 2, "except": [s.bob.id]})
    );
    assert_eq!(s.status(&s.bob, Method::GET, &path, None).await, 404);

    // The category hides it from everyone: only the owner is left. A role
    // that still sees it counts, and so does its absence.
    s.set(&s.cat_path(s.gid), NONE, VIEW).await;
    assert_eq!(
        viewers(&s.alice).await,
        json!({"count": 1, "only": [s.alice.id]})
    );
    assert_eq!(s.status(&s.carol, Method::GET, &path, None).await, 404);
    let staff = s.role("staff", NONE, &[&s.carol]).await;
    s.set(&s.cat_path(staff.id), VIEW, NONE).await;
    assert_eq!(viewers(&s.carol).await["count"], 2);

    // Everyone sees it now, but only through a role: a new member wouldn't.
    let status = s.status(&s.alice, Method::DELETE, &personal, None).await;
    assert!(status == 200 || status == 204);
    let give = format!("/guilds/{}/members/{}/roles/{}", s.gid, s.bob.id, staff.id);
    let status = s.status(&s.alice, Method::PUT, &give, None).await;
    assert!(status == 200 || status == 204);
    assert_eq!(viewers(&s.bob).await, json!({"count": 3, "except": []}));

    // The other direction: @everyone lost the permission in the guild.
    let everyone = format!("/guilds/{}/roles/{}", s.gid, s.gid);
    let body = json!({"permissions": SEND.to_string()});
    let status = s
        .status(&s.alice, Method::PATCH, &everyone, Some(body))
        .await;
    assert_eq!(status, 200);
    let path = format!("/channels/{}/viewers", s.general.id);
    let (_, general) = s
        .srv
        .call(Method::GET, &path, Some(&s.alice.token), None)
        .await;
    assert_eq!(general, json!({"count": 1, "only": [s.alice.id]}));
}
