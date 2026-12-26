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
            let event: Value = serde_json::from_str(&text).unwrap();
            // Presence changes interleave with everything; tests that
            // care use their own reader.
            if event["t"] != "PRESENCE_UPDATE" {
                return event;
            }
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
    no_announcements(srv, alice, &guild).await;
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

/// Turns join announcements off, so they don't count as messages here.
async fn no_announcements(srv: &TestServer, owner: &Session, guild: &GuildDetail) {
    let (status, body) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{}", guild.guild.id),
            Some(&owner.token),
            Some(json!({ "system_channel_id": null })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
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
    let state = read_state(&srv, &bob, &general).await;
    assert_eq!(state["mention_count"], 1);
    assert_eq!(state["mention_ids"], json!([third.id]));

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

async fn mention_count(srv: &TestServer, user: &Session, channel: &str) -> Value {
    read_state(srv, user, channel).await["mention_count"].clone()
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn everyone_here_and_role_mentions(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let (guild, general) = guild_with_bob(&srv, &alice, &bob).await;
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
            &carol.token,
            None,
            StatusCode::OK,
        )
        .await;

    // Without MENTION_EVERYONE, @everyone is plain text.
    let plain = send(&srv, &bob, &general, "@everyone hello").await;
    assert!(!plain.mention_everyone);
    assert_eq!(mention_count(&srv, &carol, &general).await, 0);

    // The owner has every permission.
    let all = send(&srv, &alice, &general, "@everyone hello").await;
    assert!(all.mention_everyone);
    assert_eq!(mention_count(&srv, &bob, &general).await, 1);
    assert_eq!(mention_count(&srv, &carol, &general).await, 1);
    assert_eq!(mention_count(&srv, &alice, &general).await, 0);

    // @here reaches only members connected right now (Bob).
    let (_bob_ws, _) = connect(&srv, &bob.token).await;
    let here = send(&srv, &alice, &general, "@here quick").await;
    assert!(here.mention_here && !here.mention_everyone);
    assert_eq!(mention_count(&srv, &bob, &general).await, 2);
    assert_eq!(mention_count(&srv, &carol, &general).await, 1);

    // Role mentions: only mentionable roles for regular members.
    let role: Value = srv
        .ok(
            Method::POST,
            &format!("/guilds/{}/roles", guild.guild.id),
            &alice.token,
            Some(json!({"name": "team"})),
            StatusCode::CREATED,
        )
        .await;
    let role_id = role["id"].as_str().unwrap().to_owned();
    assert_eq!(role["mentionable"], false);
    let (status, _) = srv
        .call(
            Method::PUT,
            &format!(
                "/guilds/{}/members/{}/roles/{role_id}",
                guild.guild.id, carol.id
            ),
            Some(&alice.token),
            None,
        )
        .await;
    assert!(status.is_success(), "{status}");
    let denied = send(&srv, &bob, &general, &format!("<@&{role_id}> hi")).await;
    assert!(denied.mention_roles.is_empty());
    assert_eq!(mention_count(&srv, &carol, &general).await, 1);
    let _: Value = srv
        .ok(
            Method::PATCH,
            &format!("/guilds/{}/roles/{role_id}", guild.guild.id),
            &alice.token,
            Some(json!({"mentionable": true})),
            StatusCode::OK,
        )
        .await;
    let allowed = send(&srv, &bob, &general, &format!("<@&{role_id}> hi")).await;
    assert_eq!(allowed.mention_roles.len(), 1);
    assert_eq!(mention_count(&srv, &carol, &general).await, 2);
    // Carol's guild detail lists her roles.
    let (_, ready) = connect(&srv, &carol.token).await;
    assert_eq!(ready["d"]["guilds"][0]["my_roles"][0], role_id);

    // Members who can't see the channel get no mention record, so it
    // doesn't show up once the channel becomes visible.
    let hide = format!("/channels/{general}/overwrites/{}", carol.id);
    let view = rookla_proto::Permissions::VIEW_CHANNELS.to_string();
    let (status, _) = srv
        .call(
            Method::PUT,
            &hide,
            Some(&alice.token),
            Some(json!({"kind": "member", "deny": view})),
        )
        .await;
    assert!(status.is_success(), "{status}");
    send(&srv, &alice, &general, "@everyone secret").await;
    send(&srv, &alice, &general, &format!("<@&{role_id}> secret")).await;
    let (status, _) = srv
        .call(Method::DELETE, &hide, Some(&alice.token), None)
        .await;
    assert!(status.is_success(), "{status}");
    assert_eq!(mention_count(&srv, &carol, &general).await, 2);
    // Bob read up to his own last message; only "@everyone secret" counts.
    assert_eq!(mention_count(&srv, &bob, &general).await, 1);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn joining_marks_history_read(db: PgPool) {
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
    let general = guild.channels[0].id.to_string();
    let last = send(&srv, &alice, &general, "@everyone old news").await;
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
    let state = read_state(&srv, &bob, &general).await;
    // Read up to the notice that Bob joined, which came after.
    assert_eq!(state["last_read_id"], state["last_message_id"]);
    assert!(
        state["last_read_id"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            > last.id.0
    );
    assert_eq!(state["mention_count"], 0);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn encrypted_edits_are_not_unread(db: PgPool) {
    let srv = spawn(db.clone()).await;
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
    let text = send(&srv, &alice, &dm, "one").await;
    // Stored MLS messages (the MLS framing itself is covered in e2ee.rs).
    for (id, edit) in [(text.id.0 + 10, false), (text.id.0 + 20, true)] {
        sqlx::query(
            "INSERT INTO messages (id, channel_id, author_id, content, mls_kind, mls_data,
                                   mls_epoch, sender_device, mls_edit)
             VALUES ($1, $2, $3, '', 1, 'x', 0, 1, $4)",
        )
        .bind(id as i64)
        .bind(dm.parse::<i64>().unwrap())
        .bind(alice.id.parse::<i64>().unwrap())
        .bind(edit)
        .execute(&db)
        .await
        .unwrap();
    }
    let state = read_state(&srv, &bob, &dm).await;
    assert_eq!(state["mention_count"], 2);
    assert_eq!(state["last_message_id"], (text.id.0 + 10).to_string());
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn notification_settings_sync(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let (guild, general) = guild_with_bob(&srv, &alice, &bob).await;
    let guild_id = guild.guild.id.to_string();

    let (mut ws, _) = connect(&srv, &bob.token).await;
    let set: Value = srv
        .ok(
            Method::PUT,
            &format!("/users/@me/notification-settings/{guild_id}"),
            &bob.token,
            Some(json!({"level": "nothing", "muted": true})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(set["level"], "nothing");
    let ev = next_event(&mut ws).await;
    assert_eq!(ev["t"], "NOTIFICATION_SETTING_UPDATE", "{ev}");
    assert_eq!(ev["d"]["muted"], true);
    let _: Value = srv
        .ok(
            Method::PUT,
            &format!("/users/@me/notification-settings/{general}"),
            &bob.token,
            Some(json!({"level": "all"})),
            StatusCode::OK,
        )
        .await;

    let (_, ready) = connect(&srv, &bob.token).await;
    let settings = ready["d"]["notification_settings"].as_array().unwrap();
    assert_eq!(settings.len(), 2, "{settings:?}");
    let channel = settings.iter().find(|s| s["target_id"] == general).unwrap();
    assert_eq!(channel["level"], "all");
    assert_eq!(channel["muted"], false);

    // Back to the default removes the setting.
    let _: Value = srv
        .ok(
            Method::PUT,
            &format!("/users/@me/notification-settings/{general}"),
            &bob.token,
            Some(json!({})),
            StatusCode::OK,
        )
        .await;
    let (_, ready) = connect(&srv, &bob.token).await;
    assert_eq!(
        ready["d"]["notification_settings"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Guilds and channels the user can't see don't exist.
    let mallory = srv.register("mallory").await;
    for target in [&guild_id, &general] {
        let (status, _) = srv
            .call(
                Method::PUT,
                &format!("/users/@me/notification-settings/{target}"),
                Some(&mallory.token),
                Some(json!({"muted": true})),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

/// An ack can't reach beyond the newest message.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn future_messages_stay_unread(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register_open("alice").await;
    let bob = srv.register_open("bob").await;
    let dm: Channel = srv
        .ok(
            Method::POST,
            "/users/@me/channels",
            &alice.token,
            Some(json!({"recipient": bob.handle, "encrypted": false})),
            StatusCode::OK,
        )
        .await;
    let dm = dm.id.to_string();
    let first = send(&srv, &alice, &dm, "one").await;
    let far = i64::MAX.to_string();
    assert_eq!(ack(&srv, &bob, &dm, &far).await, StatusCode::NO_CONTENT);
    let state = read_state(&srv, &bob, &dm).await;
    assert_eq!(state["last_read_id"], first.id.to_string());
    send(&srv, &alice, &dm, "two").await;
    assert_eq!(read_state(&srv, &bob, &dm).await["mention_count"], 1);
}
