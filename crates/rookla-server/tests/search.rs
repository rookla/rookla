mod common;

use reqwest::{Method, StatusCode};
use rookla_proto::api::{Channel, GuildDetail, Invite, Message};
use rookla_proto::Permissions;
use serde_json::json;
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

async fn search(srv: &TestServer, user: &Session, guild: &str, query: &str) -> Vec<String> {
    let found: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{guild}/messages/search?{query}"),
            &user.token,
            None,
            StatusCode::OK,
        )
        .await;
    found.into_iter().map(|m| m.content).collect()
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn search_respects_visibility_and_filters(db: PgPool) {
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
    let general = guild.channels[0].id.to_string();
    let secret: Channel = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/channels"),
            &alice.token,
            Some(json!({"name":"secret"})),
            StatusCode::CREATED,
        )
        .await;
    let secret = secret.id.to_string();
    // Hide #secret from @everyone.
    let (status, body) = srv
        .call(
            Method::PUT,
            &format!("/channels/{secret}/overwrites/{gid}"),
            Some(&alice.token),
            Some(json!({"kind":"role","deny": Permissions::VIEW_CHANNELS.to_string()})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    send(&srv, &alice, &general, "The Quick brown fox").await;
    send(&srv, &bob, &general, "a quick reply").await;
    send(&srv, &alice, &secret, "quick secret plans").await;
    send(&srv, &alice, &general, "100% done").await;

    // Case-insensitive, newest first; Bob can't see #secret.
    assert_eq!(
        search(&srv, &bob, &gid, "q=QUICK").await,
        ["a quick reply", "The Quick brown fox"]
    );
    assert_eq!(
        search(&srv, &alice, &gid, "q=quick").await,
        ["quick secret plans", "a quick reply", "The Quick brown fox"]
    );
    // All words must match; phrases keep their order.
    assert_eq!(
        search(&srv, &alice, &gid, "q=fox%20quick").await,
        ["The Quick brown fox"]
    );
    assert!(search(&srv, &alice, &gid, "q=%22fox%20quick%22")
        .await
        .is_empty());
    // LIKE wildcards are literal.
    assert_eq!(search(&srv, &alice, &gid, "q=%25").await, ["100% done"]);
    assert!(search(&srv, &alice, &gid, "q=_").await.is_empty());
    // Filters.
    assert_eq!(
        search(&srv, &alice, &gid, &format!("q=quick&author_id={}", bob.id)).await,
        ["a quick reply"]
    );
    assert_eq!(
        search(&srv, &alice, &gid, &format!("q=quick&channel_id={secret}")).await,
        ["quick secret plans"]
    );
    assert!(
        search(&srv, &bob, &gid, &format!("q=quick&channel_id={secret}"))
            .await
            .is_empty()
    );
    // Paging.
    let first: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}/messages/search?q=quick&limit=1"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(
        search(&srv, &bob, &gid, &format!("q=quick&before={}", first[0].id)).await,
        ["The Quick brown fox"]
    );

    // Empty queries are rejected, non-members get 404.
    let (status, _) = srv
        .call(
            Method::GET,
            &format!("/guilds/{gid}/messages/search?q=%20"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let carol = srv.register("carol").await;
    let (status, _) = srv
        .call(
            Method::GET,
            &format!("/guilds/{gid}/messages/search?q=quick"),
            Some(&carol.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
