mod common;

use reqwest::{Method, StatusCode};
use rookla_proto::api::{GuildDetail, Invite, Message};
use serde_json::{json, Value};
use sqlx::PgPool;

use common::{spawn, Session, TestServer};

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

async fn join(srv: &TestServer, owner: &Session, guild: &str, user: &Session) {
    let invite: Invite = srv
        .ok(
            Method::POST,
            &format!("/guilds/{guild}/invites"),
            &owner.token,
            Some(json!({})),
            StatusCode::CREATED,
        )
        .await;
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

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn export_transfer_and_delete(db: PgPool) {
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
    let gid = guild.guild.id.to_string();
    let general = guild.channels[0].id.to_string();
    join(&srv, &alice, &gid, &bob).await;
    join(&srv, &alice, &gid, &carol).await;
    send(&srv, &alice, &general, "hello from alice").await;
    send(&srv, &carol, &general, "hello from carol").await;

    // Export: ids as strings, own messages with content.
    let export: Value = srv
        .ok(
            Method::GET,
            "/users/@me/export",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(export["format"], "rookla-export/1");
    assert_eq!(export["account"]["username"], "alice");
    assert_eq!(export["account"]["id"], alice.id);
    assert_eq!(export["guilds"][0]["id"], gid);
    assert_eq!(export["guilds"][0]["owner"], true);
    let messages = export["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["content"], "hello from alice");
    assert_eq!(messages[0]["channel_id"], general);

    // Owners can't leave everything behind: wrong password first, then 409.
    let (status, _) = srv
        .call(
            Method::DELETE,
            "/users/@me",
            Some(&alice.token),
            Some(json!({"password": "wrong-password"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = srv
        .call(
            Method::DELETE,
            "/users/@me",
            Some(&alice.token),
            Some(json!({"password": "hunter2hunter2"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "owns_guilds");

    // Only the owner can hand the guild over, and only to members.
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{gid}"),
            Some(&bob.token),
            Some(json!({"owner_id": bob.id})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let stranger = srv.register("dave").await;
    let (status, _) = srv
        .call(
            Method::PATCH,
            &format!("/guilds/{gid}"),
            Some(&alice.token),
            Some(json!({"owner_id": stranger.id})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let updated: Value = srv
        .ok(
            Method::PATCH,
            &format!("/guilds/{gid}"),
            &alice.token,
            Some(json!({"owner_id": bob.id})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(updated["owner_id"], bob.id);

    // Alice deletes her account and her messages.
    let (status, body) = srv
        .call(
            Method::DELETE,
            "/users/@me",
            Some(&alice.token),
            Some(json!({"password": "hunter2hunter2", "delete_messages": true})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let left: Vec<String> = history(&srv, &bob, &general)
        .await
        .into_iter()
        .map(|m| m.content)
        .collect();
    assert_eq!(left, ["hello from carol"]);
    // Her tokens and password are gone; the name stays taken.
    let (status, _) = srv
        .call(Method::GET, "/users/@me", Some(&alice.token), None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = srv
        .call(
            Method::POST,
            "/auth/login",
            None,
            Some(json!({"username":"alice","password":"hunter2hunter2"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = srv
        .call(
            Method::POST,
            "/auth/register",
            None,
            Some(json!({"username":"alice","password":"hunter2hunter2"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let members: Value = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}/members"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(!members.to_string().contains(&alice.id));

    // Carol keeps her messages; they show a deleted author.
    let (status, _) = srv
        .call(
            Method::DELETE,
            "/users/@me",
            Some(&carol.token),
            Some(json!({"password": "hunter2hunter2"})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let kept = history(&srv, &bob, &general).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].author.display_name, "Deleted user");
    assert_eq!(kept[0].author.avatar, None);
}
