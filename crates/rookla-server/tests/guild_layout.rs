//! Guild icons, channel categories and moving channels.

mod common;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use rookla_proto::api::{Channel, ChannelCategory, Guild, GuildDetail, Invite, Role};
use rookla_proto::moderation::AuditLogEntry;
use rookla_proto::Permissions;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::Message as Ws;

use common::{spawn, Session, TestServer};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

use common::PNG;

/// Alice owns a guild that Bob and Carol have joined.
async fn setup(db: PgPool) -> (TestServer, Session, Session, Session, GuildDetail) {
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
    (srv, alice, bob, carol, guild)
}

async fn give_role(
    srv: &TestServer,
    owner: &Session,
    gid: &str,
    user: &Session,
    perms: Permissions,
) -> Role {
    let role: Role = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/roles"),
            &owner.token,
            Some(json!({"name": "staff", "permissions": perms.to_string()})),
            StatusCode::CREATED,
        )
        .await;
    let (status, body) = srv
        .call(
            Method::PUT,
            &format!("/guilds/{gid}/members/{}/roles/{}", user.id, role.id),
            Some(&owner.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    role
}

async fn put_icon(
    srv: &TestServer,
    token: &str,
    gid: &str,
    body: &'static [u8],
) -> reqwest::Response {
    srv.http
        .put(srv.url(&format!("/api/v0/guilds/{gid}/icon")))
        .bearer_auth(token)
        .body(body)
        .send()
        .await
        .unwrap()
}

async fn get_icon(srv: &TestServer, token: &str, gid: &str, hash: &str) -> reqwest::Response {
    srv.http
        .get(srv.url(&format!("/api/v0/guilds/{gid}/icon/{hash}")))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn guild_icon_lifecycle(db: PgPool) {
    let (srv, alice, bob, _carol, guild) = setup(db).await;
    let gid = guild.guild.id.to_string();
    assert_eq!(guild.guild.icon, None);
    let outsider = srv.register("dave").await;

    // Only members with MANAGE_GUILD may set it; outsiders don't see the guild.
    assert_eq!(
        put_icon(&srv, &bob.token, &gid, PNG).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        put_icon(&srv, &outsider.token, &gid, PNG).await.status(),
        StatusCode::NOT_FOUND
    );
    let res = put_icon(&srv, &alice.token, &gid, b"not an image").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = put_icon(&srv, &alice.token, &gid, PNG).await;
    assert_eq!(res.status(), StatusCode::OK);
    let updated: Guild = res.json().await.unwrap();
    let hash = updated.icon.clone().unwrap();
    let detail: GuildDetail = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(detail.guild.icon.as_deref(), Some(hash.as_str()));
    let guilds: Vec<Guild> = srv
        .ok(
            Method::GET,
            "/users/@me/guilds",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(guilds[0].icon.as_deref(), Some(hash.as_str()));

    // Members can load it, others can't.
    let res = get_icon(&srv, &bob.token, &gid, &hash).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert!(res.headers()["cache-control"]
        .to_str()
        .unwrap()
        .starts_with("private"));
    assert_eq!(
        get_icon(&srv, &outsider.token, &gid, &hash).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get_icon(&srv, &bob.token, &gid, "0123456789abcdef")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    // Removing it.
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{gid}/icon"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let cleared: Guild = srv
        .ok(
            Method::DELETE,
            &format!("/guilds/{gid}/icon"),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(cleared.icon, None);
    assert_eq!(
        get_icon(&srv, &bob.token, &gid, &hash).await.status(),
        StatusCode::NOT_FOUND
    );
    // The null is sent explicitly so clients can clear it.
    let (_, raw) = srv
        .call(
            Method::GET,
            &format!("/guilds/{gid}"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(raw["icon"], Value::Null);
    assert!(raw.as_object().unwrap().contains_key("icon"));
}

async fn create_category(srv: &TestServer, token: &str, gid: &str, name: &str) -> ChannelCategory {
    srv.ok(
        Method::POST,
        &format!("/guilds/{gid}/categories"),
        token,
        Some(json!({ "name": name })),
        StatusCode::CREATED,
    )
    .await
}

async fn create_channel(srv: &TestServer, token: &str, gid: &str, body: Value) -> Channel {
    srv.ok(
        Method::POST,
        &format!("/guilds/{gid}/channels"),
        token,
        Some(body),
        StatusCode::CREATED,
    )
    .await
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn categories_lifecycle(db: PgPool) {
    let (srv, alice, bob, _carol, guild) = setup(db).await;
    let gid = guild.guild.id.to_string();
    let general = &guild.channels[0];
    assert!(guild.categories.is_empty());
    let mut bob_ws = connect(&srv, &bob.token).await;

    // Plain members can't create categories.
    let (status, _) = srv
        .call(
            Method::POST,
            &format!("/guilds/{gid}/categories"),
            Some(&bob.token),
            Some(json!({"name":"Nope"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let talk = create_category(&srv, &alice.token, &gid, "Talk").await;
    assert_eq!(talk.position, 0);
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "CATEGORIES_UPDATE");
    assert_eq!(ev["d"]["categories"][0]["name"], "Talk");
    let games = create_category(&srv, &alice.token, &gid, "Games").await;
    assert_eq!(games.position, 1);
    assert_eq!(next_event(&mut bob_ws).await["t"], "CATEGORIES_UPDATE");

    // New channels go to the end of their category.
    let a = create_channel(
        &srv,
        &alice.token,
        &gid,
        json!({"name":"a","category_id": talk.id}),
    )
    .await;
    let b = create_channel(
        &srv,
        &alice.token,
        &gid,
        json!({"name":"b","kind":"voice","category_id": talk.id}),
    )
    .await;
    assert_eq!((a.category_id, a.position), (Some(talk.id), 0));
    assert_eq!((b.category_id, b.position), (Some(talk.id), 1));
    let (status, _) = srv
        .call(
            Method::POST,
            &format!("/guilds/{gid}/channels"),
            Some(&alice.token),
            Some(json!({"name":"x","category_id": "12345"})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The second may already be known from the first event's snapshot.
    for _ in 0..2 {
        let t = next_event(&mut bob_ws).await["t"].clone();
        assert!(t == "CHANNEL_CREATE" || t == "CHANNEL_UPDATE", "{t}");
    }

    // Rename and reorder.
    let renamed: ChannelCategory = srv
        .ok(
            Method::PATCH,
            &format!("/guilds/{gid}/categories/{}", talk.id),
            &alice.token,
            Some(json!({"name":"Chat"})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(renamed.name, "Chat");
    assert_eq!(next_event(&mut bob_ws).await["t"], "CATEGORIES_UPDATE");
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{gid}/categories"),
            Some(&alice.token),
            Some(json!({"category_ids": [games.id]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let order: Vec<ChannelCategory> = srv
        .ok(
            Method::PATCH,
            &format!("/guilds/{gid}/categories"),
            &alice.token,
            Some(json!({"category_ids": [games.id, talk.id]})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        order.iter().map(|c| (c.id, c.position)).collect::<Vec<_>>(),
        vec![(games.id, 0), (talk.id, 1)]
    );
    assert_eq!(next_event(&mut bob_ws).await["t"], "CATEGORIES_UPDATE");

    // Deleting a category leaves its channels after the uncategorized ones.
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{gid}/categories/{}", talk.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for _ in 0..2 {
        let ev = next_event(&mut bob_ws).await;
        assert_eq!(ev["t"], "CHANNEL_UPDATE");
        assert!(ev["d"].get("category_id").is_none());
    }
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "CATEGORIES_UPDATE");
    assert_eq!(ev["d"]["categories"].as_array().unwrap().len(), 1);
    assert_eq!(ev["d"]["categories"][0]["position"], 0);

    let detail: GuildDetail = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        detail.categories,
        vec![ChannelCategory {
            position: 0,
            ..games.clone()
        }]
    );
    let pos = |id| detail.channels.iter().find(|c| c.id == id).unwrap();
    assert_eq!(pos(general.id).category_id, None);
    assert!(pos(a.id).position > general.position);
    assert!(pos(b.id).position > pos(a.id).position);

    let log: Vec<AuditLogEntry> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}/audit-log"),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    let actions: Vec<&str> = log.iter().map(|e| e.action.as_str()).collect();
    assert!(actions.contains(&"category_create"));
    assert!(actions.contains(&"category_delete"));
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn category_limit(db: PgPool) {
    let (srv, alice, _bob, _carol, guild) = setup(db).await;
    let gid = guild.guild.id.to_string();
    for i in 0..rookla_proto::api::limits::CATEGORIES_MAX {
        create_category(&srv, &alice.token, &gid, &format!("c{i}")).await;
    }
    let (status, body) = srv
        .call(
            Method::POST,
            &format!("/guilds/{gid}/categories"),
            Some(&alice.token),
            Some(json!({"name":"one too many"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "too_many_categories");
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn moving_channels(db: PgPool) {
    let (srv, alice, bob, carol, guild) = setup(db).await;
    let gid = guild.guild.id.to_string();
    let general = guild.channels[0].clone();
    let cat = create_category(&srv, &alice.token, &gid, "Cat").await;
    let other = create_channel(&srv, &alice.token, &gid, json!({"name":"other"})).await;
    // A channel Bob can't see.
    let secret = create_channel(&srv, &alice.token, &gid, json!({"name":"secret"})).await;
    let (status, body) = srv
        .call(
            Method::PUT,
            &format!("/channels/{}/overwrites/{gid}", secret.id),
            Some(&alice.token),
            Some(json!({"kind":"role","allow":"0","deny": Permissions::VIEW_CHANNELS.to_string()})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Plain members can't move channels.
    let path = format!("/guilds/{gid}/channels");
    let (status, _) = srv
        .call(
            Method::PATCH,
            &path,
            Some(&carol.token),
            Some(json!([{"id": other.id, "position": 0, "category_id": cat.id}])),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Bob may manage channels, except in `general` where it's denied to him.
    let role = give_role(&srv, &alice, &gid, &bob, Permissions::MANAGE_CHANNELS).await;
    let (status, body) = srv
        .call(
            Method::PUT,
            &format!("/channels/{}/overwrites/{}", general.id, role.id),
            Some(&alice.token),
            Some(
                json!({"kind":"role","allow":"0","deny": Permissions::MANAGE_CHANNELS.to_string()}),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = srv
        .call(
            Method::PATCH,
            &path,
            Some(&bob.token),
            Some(json!([{"id": general.id, "position": 5}])),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Invisible channels are 404, even next to allowed ones.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &path,
            Some(&bob.token),
            Some(json!([
                {"id": other.id, "position": 0},
                {"id": secret.id, "position": 1}
            ])),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Unknown categories and duplicate entries are refused.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &path,
            Some(&bob.token),
            Some(json!([{"id": other.id, "position": 0, "category_id": "999"}])),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = srv
        .call(
            Method::PATCH,
            &path,
            Some(&bob.token),
            Some(json!([{"id": other.id, "position": 0}, {"id": other.id, "position": 1}])),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let mut carol_ws = connect(&srv, &carol.token).await;
    let moved: Vec<Channel> = srv
        .ok(
            Method::PATCH,
            &path,
            &bob.token,
            Some(json!([{"id": other.id, "position": 0, "category_id": cat.id}])),
            StatusCode::OK,
        )
        .await;
    assert_eq!(moved.len(), 1);
    assert_eq!((moved[0].category_id, moved[0].position), (Some(cat.id), 0));
    assert!(moved[0].my_permissions.is_some());
    let ev = next_event(&mut carol_ws).await;
    assert_eq!(ev["t"], "CHANNEL_UPDATE");
    assert_eq!(ev["d"]["category_id"], cat.id.to_string());

    // Unchanged placements are left out of the answer.
    let moved: Vec<Channel> = srv
        .ok(
            Method::PATCH,
            &path,
            &bob.token,
            Some(json!([{"id": other.id, "position": 0, "category_id": cat.id}])),
            StatusCode::OK,
        )
        .await;
    assert!(moved.is_empty());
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

/// A category disappears together with the only channel someone saw in it.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn categories_vanish_with_their_last_visible_channel(db: PgPool) {
    let (srv, alice, bob, _, guild) = setup(db).await;
    let gid = guild.guild.id.to_string();
    let hidden = create_category(&srv, &alice.token, &gid, "staff").await;
    let deny = |kind: &str, id: &str| format!("/{kind}/{id}/overwrites/{gid}");
    let overwrite = |allow: Permissions, deny: Permissions| json!({"kind": "role", "allow": allow.to_string(), "deny": deny.to_string()});
    let none = Permissions(0);
    let (s, b) = srv
        .call(
            Method::PUT,
            &format!(
                "/guilds/{gid}{}",
                deny("categories", &hidden.id.to_string())
            ),
            Some(&alice.token),
            Some(overwrite(none, Permissions::VIEW_CHANNELS)),
        )
        .await;
    assert!(s.is_success(), "{b}");
    let mut channels = Vec::new();
    for name in ["one", "two"] {
        let body = json!({"name": name, "category_id": hidden.id});
        let c = create_channel(&srv, &alice.token, &gid, body).await;
        channels.push(c.id.to_string());
    }
    let show = |id: String, visible: bool| {
        let (allow, no) = match visible {
            true => (Permissions::VIEW_CHANNELS, none),
            false => (none, Permissions::VIEW_CHANNELS),
        };
        let (path, body) = (deny("channels", &id), overwrite(allow, no));
        let (srv, token) = (&srv, alice.token.clone());
        async move {
            let (s, b) = srv.call(Method::PUT, &path, Some(&token), Some(body)).await;
            assert_eq!(s, StatusCode::OK, "{b}");
        }
    };
    show(channels[0].clone(), true).await;
    let mut ws = connect(&srv, &bob.token).await;
    let categories = |event: &Value| event["d"]["categories"].as_array().unwrap().len();

    // Hidden by an overwrite.
    show(channels[0].clone(), false).await;
    let event = next_event(&mut ws).await;
    assert_eq!(event["t"], "CHANNEL_DELETE", "{event}");
    let event = next_event(&mut ws).await;
    assert_eq!(event["t"], "CATEGORIES_UPDATE", "{event}");
    assert_eq!(categories(&event), 0);

    // Shown again, then deleted.
    show(channels[1].clone(), true).await;
    let event = next_event(&mut ws).await;
    assert_eq!(event["t"], "CATEGORIES_UPDATE", "{event}");
    assert_eq!(categories(&event), 1);
    assert_eq!(next_event(&mut ws).await["t"], "CHANNEL_CREATE");
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{}", channels[1]),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(next_event(&mut ws).await["t"], "CHANNEL_DELETE");
    let event = next_event(&mut ws).await;
    assert_eq!(event["t"], "CATEGORIES_UPDATE", "{event}");
    assert_eq!(categories(&event), 0);
}

/// An extreme position doesn't break creating further channels.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn positions_do_not_overflow(db: PgPool) {
    let (srv, alice, _, _, guild) = setup(db.clone()).await;
    let gid = guild.guild.id.to_string();
    let c = create_channel(&srv, &alice.token, &gid, json!({"name": "far"})).await;
    let (s, b) = srv
        .call(
            Method::PATCH,
            &format!("/channels/{}", c.id),
            Some(&alice.token),
            Some(json!({"position": i32::MAX})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    create_channel(&srv, &alice.token, &gid, json!({"name": "next"})).await;
    // Stored before positions were limited.
    sqlx::query("UPDATE channels SET position = 2147483647")
        .execute(&db)
        .await
        .unwrap();
    create_channel(&srv, &alice.token, &gid, json!({"name": "last"})).await;
}

/// Two icons at once: the one that ends up set can be loaded.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn simultaneous_icons_keep_the_current_file(db: PgPool) {
    let (srv, alice, _, _, guild) = setup(db).await;
    let gid = guild.guild.id.to_string();
    const OTHER: &[u8] = b"\
    \x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x02\
    \x00\x00\x00\x01\x08\x02\x00\x00\x00\x7b\x40\xe8\xdd\x00\x00\x00\x0b\x49\x44\x41\
    \x54\x78\x9c\x63\x60\x00\x03\x00\x00\x07\x00\x01\xb2\x86\xac\xf4\x00\x00\x00\x00\
    \x49\x45\x4e\x44\xae\x42\x60\x82";
    for _ in 0..5 {
        let (a, b, c) = tokio::join!(
            put_icon(&srv, &alice.token, &gid, PNG),
            put_icon(&srv, &alice.token, &gid, OTHER),
            put_icon(&srv, &alice.token, &gid, PNG),
        );
        assert!([a, b, c].iter().all(|r| r.status() == StatusCode::OK));
        let g: Value = srv
            .ok(
                Method::GET,
                &format!("/guilds/{gid}"),
                &alice.token,
                None,
                StatusCode::OK,
            )
            .await;
        let hash = g["icon"].as_str().unwrap();
        let res = get_icon(&srv, &alice.token, &gid, hash).await;
        assert_eq!(res.status(), StatusCode::OK);
    }
}

/// The order of the guild rail follows the user to all their devices.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn guild_order_is_saved_and_synced(db: PgPool) {
    let (srv, _alice, bob, carol, guild) = setup(db.clone()).await;
    let gid = guild.guild.id.to_string();
    let path = "/users/@me/guild-order";
    let put = |body: Value| srv.call(Method::PUT, path, Some(&bob.token), Some(body));
    let mut ws = connect(&srv, &bob.token).await;
    let mut other = connect(&srv, &carol.token).await;

    // Guilds of other servers can be in it; duplicates are dropped.
    let (status, body) = put(json!({"guilds": [
        {"server": "Chat.Example.org", "id": "42"},
        {"server": "chat.example.org", "id": "42"},
        {"server": "127.0.0.1:1", "id": gid},
    ]}))
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let saved = json!([
        {"server": "chat.example.org", "id": "42"},
        {"server": "127.0.0.1:1", "id": gid},
    ]);
    assert_eq!(body["guilds"], saved);
    let ev = next_event(&mut ws).await;
    assert_eq!(ev["t"], "GUILD_ORDER_UPDATE");
    assert_eq!(ev["d"]["guilds"], saved);

    // Bad input changes nothing.
    for bad in [
        json!({"guilds": [{"server": "a b", "id": "1"}]}),
        json!({"guilds": vec![json!({"server": "a.example", "id": "1"}); 1001]}),
    ] {
        assert_eq!(put(bad).await.0, StatusCode::BAD_REQUEST);
    }

    // The next connection starts with it.
    let (mut again, _) = tokio_tungstenite::connect_async(srv.ws_url())
        .await
        .unwrap();
    again
        .send(Ws::text(
            json!({"op":"identify","d":{"token": bob.token}}).to_string(),
        ))
        .await
        .unwrap();
    let ready = next_event(&mut again).await;
    assert_eq!(ready["d"]["guild_order"], saved);

    // Nobody else is told.
    let quiet = tokio::time::timeout(Duration::from_millis(300), next_event(&mut other)).await;
    assert!(quiet.is_err(), "{quiet:?}");

    // Users of other servers keep theirs at home.
    sqlx::query("UPDATE users SET home_server = 'b.example' WHERE username = 'bob'")
        .execute(&db)
        .await
        .unwrap();
    let (status, body) = put(json!({"guilds": []})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "remote_user");
}
