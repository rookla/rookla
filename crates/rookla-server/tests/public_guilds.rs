//! Public guilds (directory, joining without an invite) and join
//! announcements.

mod common;

use reqwest::{Method, StatusCode};
use rookla_proto::api::{Channel, Guild, GuildDetail, Invite, Message, MessageKind, PublicGuild};
use rookla_proto::moderation::PublicDirectorySettings;
use serde_json::json;
use sqlx::PgPool;

use common::{spawn, Session, TestServer};

async fn create_guild(srv: &TestServer, owner: &Session, name: &str) -> GuildDetail {
    srv.ok(
        Method::POST,
        "/guilds",
        &owner.token,
        Some(json!({ "name": name })),
        StatusCode::CREATED,
    )
    .await
}

async fn directory(srv: &TestServer, user: &Session, query: &str) -> Vec<PublicGuild> {
    srv.ok(
        Method::GET,
        &format!("/guilds/public{query}"),
        &user.token,
        None,
        StatusCode::OK,
    )
    .await
}

async fn history(srv: &TestServer, user: &Session, channel: &str) -> Vec<Message> {
    srv.ok(
        Method::GET,
        &format!("/channels/{channel}/messages"),
        &user.token,
        None,
        StatusCode::OK,
    )
    .await
}

async fn join(srv: &TestServer, user: &Session, guild: &str) -> StatusCode {
    srv.call(
        Method::PUT,
        &format!("/guilds/{guild}/members/@me"),
        Some(&user.token),
        None,
    )
    .await
    .0
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn public_directory_and_join(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let guild = create_guild(&srv, &alice, "Rust Fans").await;
    let gid = guild.guild.id.to_string();
    let general = guild.channels[0].id.to_string();
    // New guilds announce joins in their first channel.
    assert_eq!(guild.guild.system_channel_id, Some(guild.channels[0].id));
    assert!(!guild.guild.public);

    // Private guilds are neither listed nor joinable.
    assert!(directory(&srv, &bob, "").await.is_empty());
    assert_eq!(join(&srv, &bob, &gid).await, StatusCode::NOT_FOUND);

    let updated: Guild = srv
        .ok(
            Method::PATCH,
            &format!("/guilds/{gid}"),
            &alice.token,
            Some(json!({ "public": true })),
            StatusCode::OK,
        )
        .await;
    assert!(updated.public);
    // Leaving the field out keeps the system channel.
    assert_eq!(updated.system_channel_id, Some(guild.channels[0].id));

    let listed = directory(&srv, &bob, "").await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "Rust Fans");
    assert_eq!(listed[0].member_count, 1);
    assert!(!listed[0].joined);
    assert!(directory(&srv, &alice, "").await[0].joined);
    assert_eq!(directory(&srv, &bob, "?query=fans").await.len(), 1);
    assert!(directory(&srv, &bob, "?query=python").await.is_empty());

    let detail: GuildDetail = srv
        .ok(
            Method::PUT,
            &format!("/guilds/{gid}/members/@me"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(detail.guild.id, guild.guild.id);
    // Joining again changes nothing.
    assert_eq!(join(&srv, &bob, &gid).await, StatusCode::OK);
    assert_eq!(directory(&srv, &carol, "").await[0].member_count, 2);

    // One announcement, by the new member, without content.
    let messages = history(&srv, &alice, &general).await;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].kind, MessageKind::MemberJoin);
    assert_eq!(messages[0].author.id.to_string(), bob.id);
    assert!(messages[0].content.is_empty());
    // Notices can't be edited, not even by their "author".
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/channels/{general}/messages/{}", messages[0].id),
            Some(&bob.token),
            Some(json!({ "content": "hijacked" })),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Leaving and joining again isn't announced twice (within a day).
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{gid}/members/@me"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(join(&srv, &bob, &gid).await, StatusCode::OK);
    assert_eq!(history(&srv, &alice, &general).await.len(), 1);

    // Banned users don't see the guild and can't join it.
    let (status, _) = srv
        .call(
            Method::PUT,
            &format!("/guilds/{gid}/bans/{}", carol.id),
            Some(&alice.token),
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(directory(&srv, &carol, "").await.is_empty());
    assert_eq!(join(&srv, &carol, &gid).await, StatusCode::FORBIDDEN);

    // Members without MANAGE_GUILD can't change it.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{gid}"),
            Some(&bob.token),
            Some(json!({ "public": false })),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Private again: gone from the directory.
    srv.ok::<Guild>(
        Method::PATCH,
        &format!("/guilds/{gid}"),
        &alice.token,
        Some(json!({ "public": false })),
        StatusCode::OK,
    )
    .await;
    assert!(directory(&srv, &bob, "").await.is_empty());
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn system_channel_settings(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let dave = srv.register("dave").await;
    let guild = create_guild(&srv, &alice, "Club").await;
    let gid = guild.guild.id.to_string();
    let general = guild.channels[0].id.to_string();
    let other = create_guild(&srv, &bob, "Elsewhere").await;

    let voice: Channel = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/channels"),
            &alice.token,
            Some(json!({ "name": "talk", "kind": "voice" })),
            StatusCode::CREATED,
        )
        .await;
    let welcome: Channel = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/channels"),
            &alice.token,
            Some(json!({ "name": "welcome" })),
            StatusCode::CREATED,
        )
        .await;

    // Only text channels of this guild.
    for channel in [voice.id, other.channels[0].id] {
        let (status, body) = srv
            .call(
                Method::PATCH,
                &format!("/guilds/{gid}"),
                Some(&alice.token),
                Some(json!({ "system_channel_id": channel.to_string() })),
            )
            .await;
        assert!(
            status == StatusCode::BAD_REQUEST || status == StatusCode::NOT_FOUND,
            "{status} {body}"
        );
    }

    let updated: Guild = srv
        .ok(
            Method::PATCH,
            &format!("/guilds/{gid}"),
            &alice.token,
            Some(json!({ "system_channel_id": welcome.id.to_string() })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(updated.system_channel_id, Some(welcome.id));

    // Joining by invite is announced too, in the new channel.
    let code = create_invite(&srv, &alice, &gid).await;
    accept(&srv, &bob, &code).await;
    let notices = history(&srv, &alice, &welcome.id.to_string()).await;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].kind, MessageKind::MemberJoin);
    assert!(history(&srv, &alice, &general).await.is_empty());
    // Members see the setting.
    let detail: GuildDetail = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(detail.guild.system_channel_id, Some(welcome.id));

    // null turns announcements off.
    let updated: Guild = srv
        .ok(
            Method::PATCH,
            &format!("/guilds/{gid}"),
            &alice.token,
            Some(json!({ "system_channel_id": null })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(updated.system_channel_id, None);
    accept(&srv, &carol, &code).await;
    assert_eq!(
        history(&srv, &alice, &welcome.id.to_string()).await.len(),
        1
    );

    // Deleting the system channel turns them off as well.
    srv.ok::<Guild>(
        Method::PATCH,
        &format!("/guilds/{gid}"),
        &alice.token,
        Some(json!({ "system_channel_id": welcome.id.to_string() })),
        StatusCode::OK,
    )
    .await;
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{}", welcome.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    accept(&srv, &dave, &code).await;
    let detail: GuildDetail = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}"),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(detail.guild.system_channel_id, None);
}

async fn create_invite(srv: &TestServer, owner: &Session, gid: &str) -> String {
    let invite: Invite = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/invites"),
            &owner.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;
    invite.code
}

async fn accept(srv: &TestServer, user: &Session, code: &str) {
    srv.ok::<GuildDetail>(
        Method::POST,
        &format!("/invites/{code}"),
        &user.token,
        None,
        StatusCode::OK,
    )
    .await;
}

async fn patch_guild(
    srv: &TestServer,
    user: &Session,
    gid: &str,
    body: serde_json::Value,
) -> Guild {
    srv.ok(
        Method::PATCH,
        &format!("/guilds/{gid}"),
        &user.token,
        Some(body),
        StatusCode::OK,
    )
    .await
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn description_and_welcome_message(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let guild = create_guild(&srv, &alice, "Club").await;
    let gid = guild.guild.id.to_string();
    let general = guild.channels[0].id.to_string();

    let updated = patch_guild(
        &srv,
        &alice,
        &gid,
        json!({ "public": true, "description": "  We talk about trains.  " }),
    )
    .await;
    assert_eq!(
        updated.description.as_deref(),
        Some("We talk about trains.")
    );
    assert_eq!(updated.welcome_message, None);
    let listed = directory(&srv, &bob, "?query=TRAINS").await;
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].description.as_deref(),
        Some("We talk about trains.")
    );

    // Too long is refused; leaving it out keeps it.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{gid}"),
            Some(&alice.token),
            Some(json!({ "description": "x".repeat(301) })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let updated = patch_guild(&srv, &alice, &gid, json!({ "name": "Train Club" })).await;
    assert_eq!(
        updated.description.as_deref(),
        Some("We talk about trains.")
    );

    // The welcome message goes into the notice as it is at join time.
    let updated = patch_guild(
        &srv,
        &alice,
        &gid,
        json!({ "welcome_message": "All aboard, {user}!" }),
    )
    .await;
    assert_eq!(
        updated.welcome_message.as_deref(),
        Some("All aboard, {user}!")
    );
    join(&srv, &bob, &gid).await;
    patch_guild(
        &srv,
        &alice,
        &gid,
        json!({ "welcome_message": "Hi {user}" }),
    )
    .await;
    let notices = history(&srv, &alice, &general).await;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].kind, MessageKind::MemberJoin);
    assert_eq!(notices[0].content, "All aboard, {user}!");

    // Notices aren't search results.
    let found: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}/messages/search?q=aboard"),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(found.is_empty());

    // Empty restores the default (empty content), and clears the description.
    let updated = patch_guild(
        &srv,
        &alice,
        &gid,
        json!({ "welcome_message": " ", "description": "" }),
    )
    .await;
    assert_eq!(updated.welcome_message, None);
    assert_eq!(updated.description, None);
    join(&srv, &carol, &gid).await;
    let notices = history(&srv, &alice, &general).await;
    assert_eq!(notices.len(), 2);
    assert!(notices[0].content.is_empty() || notices[1].content.is_empty());

    // Only with MANAGE_GUILD.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{gid}"),
            Some(&bob.token),
            Some(json!({ "welcome_message": "pwned {user}" })),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn operators_turn_the_directory_off(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let guild = create_guild(&srv, &alice, "Club").await;
    let gid = guild.guild.id.to_string();
    patch_guild(&srv, &alice, &gid, json!({ "public": true })).await;
    let other = create_guild(&srv, &alice, "Other").await;
    let other_id = other.guild.id.to_string();

    // Operators only.
    let (status, _) = srv
        .call(
            Method::PUT,
            "/admin/public-directory",
            Some(&alice.token),
            Some(json!({ "enabled": false })),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let settings: PublicDirectorySettings = srv
        .ok(
            Method::GET,
            "/admin/public-directory",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(settings.enabled);
    let settings: PublicDirectorySettings = srv
        .ok(
            Method::PUT,
            "/admin/public-directory",
            &admin.token,
            Some(json!({ "enabled": false })),
            StatusCode::OK,
        )
        .await;
    assert!(!settings.enabled);

    // No directory, no joining without an invite, no new public guilds.
    let (status, body) = srv
        .call(Method::GET, "/guilds/public", Some(&bob.token), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "directory_disabled");
    assert_eq!(join(&srv, &bob, &gid).await, StatusCode::NOT_FOUND);
    let (status, body) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{other_id}"),
            Some(&alice.token),
            Some(json!({ "public": true })),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "directory_disabled");
    // Members can still re-join (a no-op) and guilds can still go private.
    assert_eq!(join(&srv, &alice, &gid).await, StatusCode::OK);
    patch_guild(&srv, &alice, &other_id, json!({ "public": false })).await;

    // Back on: the guild that stayed public is listed again.
    srv.ok::<PublicDirectorySettings>(
        Method::PUT,
        "/admin/public-directory",
        &admin.token,
        Some(json!({ "enabled": true })),
        StatusCode::OK,
    )
    .await;
    let listed = directory(&srv, &bob, "").await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, guild.guild.id);
    assert_eq!(join(&srv, &bob, &gid).await, StatusCode::OK);
}
