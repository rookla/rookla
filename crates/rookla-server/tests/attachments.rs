mod common;

use reqwest::{Method, StatusCode};
use rookla_proto::api::{Attachment, GuildDetail, Invite, Message, TokenResponse, User};
use rookla_proto::federation::FederationTokenResponse;
use serde_json::{json, Value};
use sqlx::PgPool;

use common::{second_database, spawn, spawn_with, Session, TestServer};

use common::PNG;

async fn upload_raw(
    srv: &TestServer,
    token: &str,
    channel: &str,
    query: &str,
    body: &'static [u8],
    content_type: &str,
) -> reqwest::Response {
    srv.http
        .post(srv.url(&format!("/api/v0/channels/{channel}/attachments?{query}")))
        .bearer_auth(token)
        .header("content-type", content_type)
        .body(body)
        .send()
        .await
        .unwrap()
}

async fn upload(
    srv: &TestServer,
    token: &str,
    channel: &str,
    name: &str,
    body: &'static [u8],
) -> Attachment {
    let res = upload_raw(
        srv,
        token,
        channel,
        &format!("filename={name}"),
        body,
        "text/plain",
    )
    .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    res.json().await.unwrap()
}

async fn download(srv: &TestServer, token: &str, id: impl std::fmt::Display) -> reqwest::Response {
    srv.http
        .get(srv.url(&format!("/api/v0/attachments/{id}")))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

/// Alice owns a guild that Bob joined; returns its text channel.
async fn setup(srv: &TestServer) -> (Session, Session, GuildDetail, String) {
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
    let channel = guild.channels[0].id.to_string();
    (alice, bob, guild, channel)
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn upload_send_and_download(db: PgPool) {
    let srv = spawn(db).await;
    let (alice, bob, _, channel) = setup(&srv).await;
    let mallory = srv.register("mallory").await;

    let image = upload(&srv, &alice.token, &channel, "pic.png", PNG).await;
    assert_eq!(image.content_type, "image/png", "detected from the bytes");
    assert_eq!(image.size, PNG.len() as u64);
    let page = upload(
        &srv,
        &alice.token,
        &channel,
        "..%2Fevil%E2%80%AE.html",
        b"<script>alert(1)</script>",
    )
    .await;
    assert_eq!(page.filename, "_evil.html");
    // Claimed image types are not trusted.
    let res = upload_raw(
        &srv,
        &alice.token,
        &channel,
        "filename=x.svg",
        b"<svg/>",
        "image/svg+xml",
    )
    .await;
    let fake: Attachment = res.json().await.unwrap();
    assert_eq!(fake.content_type, "application/octet-stream");

    // Before sending, only the uploader can fetch the file.
    assert_eq!(
        download(&srv, &alice.token, image.id).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        download(&srv, &bob.token, image.id).await.status(),
        StatusCode::NOT_FOUND
    );

    // A message may be only attachments.
    let message: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            &alice.token,
            Some(json!({"content": "", "attachments": [image.id, page.id]})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(message.attachments.len(), 2);
    let history: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/channels/{channel}/messages"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(history[0].attachments[0].filename, "pic.png");

    // Images are served as images, everything else as a download.
    let res = download(&srv, &bob.token, image.id).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    assert_eq!(res.bytes().await.unwrap().as_ref(), PNG);
    let res = download(&srv, &bob.token, page.id).await;
    assert_eq!(res.headers()["content-type"], "application/octet-stream");
    assert!(res.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .starts_with("attachment"));
    assert!(res.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("sandbox"));

    // Outsiders can't; attachments can't be reused or taken from others.
    assert_eq!(
        download(&srv, &mallory.token, image.id).await.status(),
        StatusCode::NOT_FOUND
    );
    let (status, body) = srv
        .call(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            Some(&alice.token),
            Some(json!({"content": "again", "attachments": [image.id]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "invalid_attachment");
    let (status, _) = srv
        .call(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            Some(&bob.token),
            Some(json!({"content": "mine", "attachments": [fake.id]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Plain channels refuse "encrypted" uploads; empty bodies are refused.
    let res = upload_raw(
        &srv,
        &alice.token,
        &channel,
        "filename=x&encrypted=true",
        b"x",
        "text/plain",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = upload_raw(
        &srv,
        &alice.token,
        &channel,
        "filename=x",
        b"",
        "text/plain",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = upload_raw(
        &srv,
        &mallory.token,
        &channel,
        "filename=x",
        b"x",
        "text/plain",
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn permission_and_size_limits(db: PgPool) {
    let srv = spawn_with(db, |c| c.uploads.max_bytes = 16).await;
    let (alice, bob, guild, channel) = setup(&srv).await;

    let res = upload_raw(
        &srv,
        &bob.token,
        &channel,
        "filename=big",
        b"0123456789abcdefXYZ",
        "text/plain",
    )
    .await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["code"], "file_too_large");

    // Without ATTACH_FILES on @everyone, Bob may not upload.
    let everyone = guild.roles.iter().find(|r| r.id == guild.guild.id).unwrap();
    let without = everyone.permissions.0 & !rookla_proto::Permissions::ATTACH_FILES.0;
    let _: Value = srv
        .ok(
            Method::PATCH,
            &format!("/guilds/{}/roles/{}", guild.guild.id, everyone.id),
            &alice.token,
            Some(json!({"permissions": without.to_string()})),
            StatusCode::OK,
        )
        .await;
    let res = upload_raw(&srv, &bob.token, &channel, "filename=x", b"x", "text/plain").await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn expiry_and_cleanup(db: PgPool) {
    let srv = spawn_with(db.clone(), |c| {
        c.uploads.max_age = Some(std::time::Duration::from_secs(86_400));
    })
    .await;
    let (alice, bob, _, channel) = setup(&srv).await;

    // The operator's maximum applies by default and caps longer requests.
    let a = upload(&srv, &alice.token, &channel, "a.txt", b"a").await;
    let day = time::OffsetDateTime::now_utc() + time::Duration::days(1);
    assert!(a.expires_at.unwrap() <= day);
    let res = upload_raw(
        &srv,
        &alice.token,
        &channel,
        "filename=b.txt&expires_in=3600",
        b"b",
        "text/plain",
    )
    .await;
    let b: Attachment = res.json().await.unwrap();
    assert!(b.expires_at.unwrap() <= time::OffsetDateTime::now_utc() + time::Duration::hours(1));
    let unsent = upload(&srv, &alice.token, &channel, "c.txt", b"c").await;
    let deleted = upload(&srv, &alice.token, &channel, "d.txt", b"d").await;

    let message: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            &alice.token,
            Some(json!({"content": "files", "attachments": [a.id, b.id]})),
            StatusCode::CREATED,
        )
        .await;
    let gone: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            &alice.token,
            Some(json!({"content": "to delete", "attachments": [deleted.id]})),
            StatusCode::CREATED,
        )
        .await;
    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{channel}/messages/{}", gone.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Time passes: one attachment expires, the unsent upload gets old.
    sqlx::query("UPDATE attachments SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(b.id.0 as i64)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("UPDATE attachments SET created_at = now() - interval '2 hours' WHERE id = $1")
        .bind(unsent.id.0 as i64)
        .execute(&db)
        .await
        .unwrap();
    let res = download(&srv, &bob.token, b.id).await;
    assert_eq!(res.status(), StatusCode::GONE);

    let removed = rookla_server::api::attachments::cleanup_once(&srv.state)
        .await
        .unwrap();
    assert_eq!(
        removed, 3,
        "expired, unsent and deleted-message attachments"
    );
    let left: Vec<(i64, bool)> = sqlx::query_as("SELECT id, deleted FROM attachments ORDER BY id")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(left, vec![(a.id.0 as i64, false), (b.id.0 as i64, true)]);

    let history: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/channels/{channel}/messages"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    let files = &history
        .iter()
        .find(|m| m.id == message.id)
        .unwrap()
        .attachments;
    assert!(!files[0].expired);
    assert!(files[1].expired);
    assert_eq!(
        download(&srv, &bob.token, a.id).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        download(&srv, &bob.token, b.id).await.status(),
        StatusCode::GONE
    );
}

async fn set_avatar(srv: &TestServer, token: &str, body: &'static [u8]) -> reqwest::Response {
    srv.http
        .put(srv.url("/api/v0/users/@me/avatar"))
        .bearer_auth(token)
        .body(body)
        .send()
        .await
        .unwrap()
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn avatars_local_and_federated(db: PgPool) {
    let db_b = second_database(&db, "b").await;
    let a = spawn(db).await;
    let b = spawn(db_b).await;
    let alice = a.register("alice").await;
    let bob = b.register("bob").await;

    let res = set_avatar(&a, &alice.token, b"not an image").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    // A small file that takes a lot of memory to show.
    let mut wide: Vec<u8> = PNG.to_vec();
    wide[16..20].copy_from_slice(&30_000u32.to_be_bytes());
    let res = set_avatar(&a, &alice.token, wide.leak()).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = set_avatar(&a, &alice.token, PNG).await;
    assert_eq!(res.status(), StatusCode::OK);
    let me: User = res.json().await.unwrap();
    let hash = me.avatar.clone().unwrap();

    // Public, cacheable, only for the current hash.
    let res = a
        .http
        .get(a.url(&format!("/api/v0/avatars/alice/{hash}")))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert!(res.headers()["cache-control"]
        .to_str()
        .unwrap()
        .contains("immutable"));
    let res = a
        .http
        .get(a.url("/api/v0/avatars/alice/0000000000000000"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // Alice's federated session at B carries her avatar.
    let token: FederationTokenResponse = a
        .ok(
            Method::POST,
            "/federation/token",
            &alice.token,
            Some(json!({ "audience": b.server_name })),
            StatusCode::OK,
        )
        .await;
    let (status, body) = b
        .call(
            Method::POST,
            "/federation/session",
            None,
            Some(json!({ "token": token.token })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let session: TokenResponse = serde_json::from_value(body).unwrap();
    assert_eq!(session.user.avatar.as_deref(), Some(hash.as_str()));

    // Bob loads it through his own server's proxy (cached afterwards).
    let proxy = format!(
        "/api/v0/avatar-proxy?handle={}&hash={hash}",
        alice.handle.replace(':', "%3A").replace('@', "%40")
    );
    for _ in 0..2 {
        let res = b
            .http
            .get(b.url(&proxy))
            .bearer_auth(&bob.token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.bytes().await.unwrap().as_ref(), PNG);
    }
    let res = b.http.get(b.url(&proxy)).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let cached: Vec<i64> = sqlx::query_scalar("SELECT size FROM cached_images")
        .fetch_all(&b.state.db)
        .await
        .unwrap();
    assert_eq!(cached.len(), 1);

    // An image that doesn't match its hash is neither shown nor kept.
    sqlx::query("DELETE FROM cached_images")
        .execute(&b.state.db)
        .await
        .unwrap();
    let other = "0123456789abcdef";
    a.state
        .storage
        .put(
            &format!("avatars/{}/{other}", alice.id),
            PNG.into(),
            "image/png",
        )
        .await
        .unwrap();
    sqlx::query("UPDATE users SET avatar_hash = $1 WHERE username = 'alice'")
        .bind(other)
        .execute(&a.state.db)
        .await
        .unwrap();
    let res = b
        .http
        .get(b.url(&proxy.replace(&hash, other)))
        .bearer_auth(&bob.token)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let cached: i64 = sqlx::query_scalar("SELECT count(*) FROM cached_images")
        .fetch_one(&b.state.db)
        .await
        .unwrap();
    assert_eq!(cached, 0);

    // Removing the avatar.
    let res = a
        .http
        .delete(a.url("/api/v0/users/@me/avatar"))
        .bearer_auth(&alice.token)
        .send()
        .await
        .unwrap();
    let me: User = res.json().await.unwrap();
    assert!(me.avatar.is_none());
}

async fn upload_bytes(
    srv: &TestServer,
    token: &str,
    channel: &str,
    body: Vec<u8>,
) -> reqwest::Response {
    srv.http
        .post(srv.url(&format!(
            "/api/v0/channels/{channel}/attachments?filename=f.bin"
        )))
        .bearer_auth(token)
        .body(body)
        .send()
        .await
        .unwrap()
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn user_and_server_quotas(db: PgPool) {
    let srv = spawn_with(db, |c| {
        c.uploads.user_quota = Some(40);
        c.uploads.total_quota = Some(60);
    })
    .await;
    let (alice, bob, _, channel) = setup(&srv).await;

    let res = upload_bytes(&srv, &alice.token, &channel, vec![1; 25]).await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let limits: Value = srv
        .ok(
            Method::GET,
            "/attachments/limits",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(limits["quota_bytes"], 40);
    assert_eq!(limits["used_bytes"], 25);

    // Alice's own quota.
    let res = upload_bytes(&srv, &alice.token, &channel, vec![1; 25]).await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let err: Value = res.json().await.unwrap();
    assert_eq!(err["code"], "quota_exceeded");

    // The server's total.
    let res = upload_bytes(&srv, &bob.token, &channel, vec![1; 30]).await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let res = upload_bytes(&srv, &bob.token, &channel, vec![1; 10]).await;
    assert_eq!(res.status(), StatusCode::INSUFFICIENT_STORAGE);
    let err: Value = res.json().await.unwrap();
    assert_eq!(err["code"], "storage_full");

    // Freed storage counts again (unsent uploads are cleaned up).
    sqlx::query("UPDATE attachments SET created_at = now() - interval '2 hours'")
        .execute(&srv.state.db)
        .await
        .unwrap();
    rookla_server::api::attachments::cleanup_once(&srv.state)
        .await
        .unwrap();
    let res = upload_bytes(&srv, &alice.token, &channel, vec![1; 35]).await;
    assert_eq!(res.status(), StatusCode::CREATED);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn concurrent_uploads_respect_quotas(db: PgPool) {
    let srv = spawn_with(db, |c| {
        c.uploads.user_quota = Some(40);
        c.uploads.total_quota = Some(60);
    })
    .await;
    let (alice, bob, _, channel) = setup(&srv).await;

    // Each upload fits alone, but only one of each user's fits the quota,
    // and only two in all fit the server's.
    let uploads = (0..6).map(|i| {
        let token = if i % 2 == 0 { &alice.token } else { &bob.token };
        upload_bytes(&srv, token, &channel, vec![1; 25])
    });
    let results = futures_util::future::join_all(uploads).await;
    let created = results
        .iter()
        .filter(|r| r.status() == StatusCode::CREATED)
        .count();
    assert_eq!(created, 2);

    let total: i64 = sqlx::query_scalar("SELECT coalesce(sum(size), 0)::BIGINT FROM attachments")
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(total, 50);
}

fn big_png() -> Vec<u8> {
    let img = image::RgbImage::from_fn(1600, 1200, |x, y| image::Rgb([x as u8, y as u8, 99]));
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn image_dimensions_and_thumbnails(db: PgPool) {
    let srv = spawn(db).await;
    let (alice, bob, _, channel) = setup(&srv).await;
    let mallory = srv.register("mallory").await;

    let res = upload_bytes(&srv, &alice.token, &channel, big_png()).await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let big: Attachment = res.json().await.unwrap();
    assert_eq!(big.content_type, "image/png");
    assert_eq!((big.width, big.height), (Some(1600), Some(1200)));
    assert!(big.thumbnail);

    // Tiny images are shown as they are.
    let small = upload(&srv, &alice.token, &channel, "dot.png", PNG).await;
    assert!(!small.thumbnail);
    // Not every file is an image.
    let text = upload(&srv, &alice.token, &channel, "a.txt", b"hello").await;
    assert!(text.width.is_none() && !text.thumbnail);

    let _: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            &alice.token,
            Some(json!({"content":"", "attachments":[big.id, small.id]})),
            StatusCode::CREATED,
        )
        .await;
    let thumb = |token: String, id| {
        let srv = &srv;
        async move {
            srv.http
                .get(srv.url(&format!("/api/v0/attachments/{id}/thumbnail")))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
        }
    };
    let res = thumb(bob.token.clone(), big.id).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/jpeg");
    let bytes = res.bytes().await.unwrap();
    let img = image::load_from_memory(&bytes).unwrap();
    assert_eq!((img.width(), img.height()), (640, 480));
    assert_eq!(
        thumb(mallory.token.clone(), big.id).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        thumb(bob.token.clone(), small.id).await.status(),
        StatusCode::NOT_FOUND
    );

    // Expired files lose their thumbnail too.
    sqlx::query("UPDATE attachments SET expires_at = now() - interval '1 second'")
        .execute(&srv.state.db)
        .await
        .unwrap();
    rookla_server::api::attachments::cleanup_once(&srv.state)
        .await
        .unwrap();
    assert_eq!(
        thumb(bob.token.clone(), big.id).await.status(),
        StatusCode::GONE
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn list_and_delete_own_files(db: PgPool) {
    let srv = spawn(db).await;
    let (alice, bob, guild, channel) = setup(&srv).await;
    let sent = upload(&srv, &alice.token, &channel, "sent.txt", b"hello").await;
    let unsent = upload(&srv, &alice.token, &channel, "draft.txt", b"draft").await;
    let message: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            &alice.token,
            Some(json!({"content":"file","attachments":[sent.id.to_string()]})),
            StatusCode::CREATED,
        )
        .await;
    let bobs = upload(&srv, &bob.token, &channel, "bob.txt", b"bob").await;

    // Newest first, only the caller's files, with where they were sent.
    let list: Vec<Value> = srv
        .ok(
            Method::GET,
            "/users/@me/attachments",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["attachment"]["id"], unsent.id.to_string());
    assert!(list[0]["message_id"].is_null());
    assert_eq!(list[1]["attachment"]["filename"], "sent.txt");
    assert_eq!(list[1]["message_id"], message.id.to_string());
    assert_eq!(list[1]["guild_id"], guild.guild.id.to_string());
    assert_eq!(list[1]["channel_id"], channel);
    let page: Vec<Value> = srv
        .ok(
            Method::GET,
            &format!("/users/@me/attachments?before={}", unsent.id),
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(page.len(), 1);

    // Only the uploader may delete a file.
    let res = srv
        .call(
            Method::DELETE,
            &format!("/attachments/{}", bobs.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(res.0, StatusCode::NOT_FOUND);

    // Deleting a sent file tells the channel and keeps it listed as gone.
    let mut events = srv.state.bus.subscribe_all();
    let res = srv
        .call(
            Method::DELETE,
            &format!("/attachments/{}", sent.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(res.0, StatusCode::NO_CONTENT);
    let envelope = events.recv().await.unwrap();
    let event: Value = serde_json::from_str(&envelope.json).unwrap();
    assert_eq!(event["t"], "ATTACHMENT_DELETE");
    assert_eq!(event["d"]["id"], sent.id.to_string());
    assert_eq!(event["d"]["message_id"], message.id.to_string());
    assert_eq!(
        download(&srv, &bob.token, sent.id).await.status(),
        StatusCode::GONE
    );
    let history: Vec<Message> = srv
        .ok(
            Method::GET,
            &format!("/channels/{channel}/messages"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(history[0].attachments[0].expired);
    let res = srv
        .call(
            Method::DELETE,
            &format!("/attachments/{}", sent.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(res.0, StatusCode::NOT_FOUND);

    // An unsent upload disappears completely.
    let res = srv
        .call(
            Method::DELETE,
            &format!("/attachments/{}", unsent.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(res.0, StatusCode::NO_CONTENT);
    let list: Vec<Value> = srv
        .ok(
            Method::GET,
            "/users/@me/attachments",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(list.is_empty());
    let limits: Value = srv
        .ok(
            Method::GET,
            "/attachments/limits",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(limits["used_bytes"], 0);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn operator_quota_overrides(db: PgPool) {
    let srv = spawn_with(db, |c| c.uploads.user_quota = Some(10)).await;
    let (alice, _bob, _, channel) = setup(&srv).await;
    let admin = srv.register("admin").await;
    let alice_id: Value = srv
        .ok(
            Method::GET,
            "/users/@me",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    let path = format!("/admin/users/{}/quota", alice_id["id"].as_str().unwrap());

    let res = upload_bytes(&srv, &alice.token, &channel, vec![1; 20]).await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // Only operators may change quotas.
    let res = srv
        .call(
            Method::PUT,
            &path,
            Some(&alice.token),
            Some(json!({"quota_bytes": null})),
        )
        .await;
    assert_eq!(res.0, StatusCode::FORBIDDEN);

    let user: Value = srv
        .ok(
            Method::PUT,
            &path,
            &admin.token,
            Some(json!({"quota_bytes": 30})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(user["quota_bytes"], 30);
    assert_eq!(user["quota_override"], true);
    let res = upload_bytes(&srv, &alice.token, &channel, vec![1; 20]).await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let limits: Value = srv
        .ok(
            Method::GET,
            "/attachments/limits",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(limits["quota_bytes"], 30);

    // No limit.
    let user: Value = srv
        .ok(
            Method::PUT,
            &path,
            &admin.token,
            Some(json!({"quota_bytes": null})),
            StatusCode::OK,
        )
        .await;
    assert!(user["quota_bytes"].is_null());
    assert_eq!(user["storage_used_bytes"], 20);
    let res = upload_bytes(&srv, &alice.token, &channel, vec![1; 50]).await;
    assert_eq!(res.status(), StatusCode::CREATED);

    // Back to the server default.
    let user: Value = srv
        .ok(Method::DELETE, &path, &admin.token, None, StatusCode::OK)
        .await;
    assert_eq!(user["quota_bytes"], 10);
    assert_eq!(user["quota_override"], false);
    let res = upload_bytes(&srv, &alice.token, &channel, vec![1; 1]).await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn range_requests_and_media_urls(db: PgPool) {
    let srv = spawn(db).await;
    let (alice, bob, _, channel) = setup(&srv).await;
    let mallory = srv.register("mallory").await;
    let res = upload_raw(
        &srv,
        &alice.token,
        &channel,
        "filename=clip.mp4",
        b"0123456789",
        "video/mp4",
    )
    .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let clip: Attachment = res.json().await.unwrap();
    assert_eq!(clip.content_type, "video/mp4");
    let _: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            &alice.token,
            Some(json!({"content":"clip","attachments":[clip.id.to_string()]})),
            StatusCode::CREATED,
        )
        .await;

    let ranged = |range: &'static str| {
        srv.http
            .get(srv.url(&format!("/api/v0/attachments/{}", clip.id)))
            .bearer_auth(&bob.token)
            .header("range", range)
            .send()
    };
    let res = ranged("bytes=2-5").await.unwrap();
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.headers()["content-range"], "bytes 2-5/10");
    assert_eq!(res.headers()["accept-ranges"], "bytes");
    assert_eq!(res.headers()["content-type"], "video/mp4");
    assert_eq!(res.bytes().await.unwrap().as_ref(), b"2345");
    let res = ranged("bytes=-3").await.unwrap();
    assert_eq!(res.bytes().await.unwrap().as_ref(), b"789");
    let res = ranged("bytes=10-").await.unwrap();
    assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(res.headers()["content-range"], "bytes */10");
    let res = download(&srv, &bob.token, clip.id).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.bytes().await.unwrap().as_ref(), b"0123456789");

    // A media URL works without a header, for this file only.
    let media: Value = srv
        .ok(
            Method::POST,
            &format!("/attachments/{}/stream", clip.id),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    let path = media["path"].as_str().unwrap().to_owned();
    let res = srv
        .http
        .get(srv.url(&format!("/api/v0{path}")))
        .header("range", "bytes=8-")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.bytes().await.unwrap().as_ref(), b"89");
    let other = upload(&srv, &alice.token, &channel, "other.txt", b"secret").await;
    let token = path.split("token=").nth(1).unwrap();
    let res = srv
        .http
        .get(srv.url(&format!(
            "/api/v0/attachments/{}/stream?token={token}",
            other.id
        )))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    // An access token is not a media token.
    let res = srv
        .http
        .get(srv.url(&format!(
            "/api/v0/attachments/{}/stream?token={}",
            clip.id, bob.token
        )))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    // Outsiders get no URL.
    let res = srv
        .call(
            Method::POST,
            &format!("/attachments/{}/stream", clip.id),
            Some(&mallory.token),
            None,
        )
        .await;
    assert_eq!(res.0, StatusCode::NOT_FOUND);
    // Access is checked on every request: Bob leaves the guild.
    let guilds: Vec<Value> = srv
        .ok(
            Method::GET,
            "/users/@me/guilds",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    let gid = guilds[0]["id"].as_str().unwrap();
    let res = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{gid}/members/@me"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(res.0, StatusCode::NO_CONTENT);
    let res = srv
        .http
        .get(srv.url(&format!("/api/v0{path}")))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

/// A 40x20 JPEG with EXIF (orientation 6 = rotate 90°, plus a GPS marker).
fn photo_with_exif() -> Vec<u8> {
    let img = image::RgbImage::from_fn(40, 20, |x, y| image::Rgb([x as u8 * 6, y as u8 * 12, 50]));
    let mut plain = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut plain),
        image::ImageFormat::Jpeg,
    )
    .unwrap();
    let mut exif = b"Exif\0\0II\x2a\x00\x08\x00\x00\x00\x01\x00".to_vec();
    exif.extend_from_slice(&[0x12, 0x01, 0x03, 0x00, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]);
    exif.extend_from_slice(b"GPS 52.5N 13.4E");
    let mut out = plain[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&exif);
    out.extend_from_slice(&plain[2..]);
    out
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn strips_image_metadata(db: PgPool) {
    let srv = spawn(db).await;
    let (alice, _bob, _, channel) = setup(&srv).await;
    let photo = photo_with_exif();
    let res = srv
        .http
        .post(srv.url(&format!(
            "/api/v0/channels/{channel}/attachments?filename=p.jpg"
        )))
        .bearer_auth(&alice.token)
        .body(photo.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let att: Attachment = res.json().await.unwrap();
    // Orientation still applies: shown as 20x40.
    assert_eq!((att.width, att.height), (Some(20), Some(40)));
    assert!(att.size < photo.len() as u64);
    let bytes = download(&srv, &alice.token, att.id)
        .await
        .bytes()
        .await
        .unwrap();
    assert_eq!(bytes.len() as u64, att.size);
    assert!(!bytes.windows(3).any(|w| w == b"GPS"));
    assert!(image::load_from_memory(&bytes).is_ok());

    // Avatars too.
    let res = srv
        .http
        .put(srv.url("/api/v0/users/@me/avatar"))
        .bearer_auth(&alice.token)
        .body(photo)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let me: User = res.json().await.unwrap();
    let hash = me.avatar.unwrap();
    let res = srv
        .http
        .get(srv.url(&format!("/api/v0/avatars/alice/{hash}")))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.bytes().await.unwrap();
    assert!(!bytes.windows(3).any(|w| w == b"GPS"));
}

/// The cleanup selects an old unsent upload while a send links it: the
/// send wins and the attachment stays.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn cleanup_spares_an_upload_linked_meanwhile(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let (alice, _bob, _, channel) = setup(&srv).await;
    let late = upload(&srv, &alice.token, &channel, "late.txt", b"late").await;
    sqlx::query("UPDATE attachments SET created_at = now() - interval '2 hours' WHERE id = $1")
        .bind(late.id.0 as i64)
        .execute(&db)
        .await
        .unwrap();
    let message: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            &alice.token,
            Some(json!({"content": "carrier"})),
            StatusCode::CREATED,
        )
        .await;

    // A send's transaction has linked the upload but not committed yet.
    let mut send = db.begin().await.unwrap();
    rookla_server::api::attachments::link(&mut send, message.id, &[late.id])
        .await
        .unwrap();
    let state = srv.state.clone();
    let cleanup = tokio::spawn(async move {
        rookla_server::api::attachments::cleanup_once(&state)
            .await
            .unwrap()
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    send.commit().await.unwrap();
    assert_eq!(cleanup.await.unwrap(), 0);

    let row: (Option<i64>, bool) =
        sqlx::query_as("SELECT message_id, deleted FROM attachments WHERE id = $1")
            .bind(late.id.0 as i64)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(row, (Some(message.id.0 as i64), false));
    let res = download(&srv, &alice.token, late.id).await;
    assert_eq!(res.status(), StatusCode::OK);
}

/// A cleanup that claimed an upload but didn't remove its blobs (a failed
/// deletion, a crash) leaves it unsendable, and the next run finishes it.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn cleanup_retries_a_claimed_upload_without_reopening_it(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let (alice, _bob, _, channel) = setup(&srv).await;
    let stuck = upload(&srv, &alice.token, &channel, "stuck.txt", b"stuck").await;
    sqlx::query("UPDATE attachments SET deleted = true WHERE id = $1")
        .bind(stuck.id.0 as i64)
        .execute(&db)
        .await
        .unwrap();
    let (status, body) = srv
        .call(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            Some(&alice.token),
            Some(json!({"content": "late", "attachments": [stuck.id]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "invalid_attachment");

    let removed = rookla_server::api::attachments::cleanup_once(&srv.state)
        .await
        .unwrap();
    assert_eq!(removed, 1);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM attachments WHERE id = $1")
        .bind(stuck.id.0 as i64)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

/// Repeating a message with files whose answer got lost returns it.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn a_message_with_files_can_be_repeated(db: PgPool) {
    let srv = spawn(db).await;
    let (alice, _, _, channel) = setup(&srv).await;
    let file = upload(&srv, &alice.token, &channel, "a.txt", b"a").await;
    let path = format!("/channels/{channel}/messages");
    let body = json!({ "content": "", "attachments": [file.id], "nonce": "n1" });
    let first: Message = srv
        .ok(
            Method::POST,
            &path,
            &alice.token,
            Some(body.clone()),
            StatusCode::CREATED,
        )
        .await;
    let again: Message = srv
        .ok(
            Method::POST,
            &path,
            &alice.token,
            Some(body),
            StatusCode::OK,
        )
        .await;
    assert_eq!(first.id, again.id);
    assert_eq!(again.attachments.len(), 1);
}
