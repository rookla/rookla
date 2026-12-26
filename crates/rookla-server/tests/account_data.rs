mod common;

use reqwest::{Method, StatusCode};
use rookla_proto::api::{GuildDetail, Invite, Message, MessageKind};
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
    // Join notices aside.
    let left: Vec<String> = history(&srv, &bob, &general)
        .await
        .into_iter()
        .filter(|m| m.kind == MessageKind::Default)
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
    let kept: Vec<Message> = history(&srv, &bob, &general)
        .await
        .into_iter()
        .filter(|m| m.kind == MessageKind::Default)
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].author.display_name, "Deleted user");
    assert_eq!(kept[0].author.avatar, None);
}

/// A guild created (or handed over) after the deletion request checked for
/// owned guilds must still stop the deletion, not end up without an owner.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn deletion_rechecks_owned_guilds(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let bob = srv.register("bob").await;
    let bob_id: rookla_proto::Snowflake = bob.id.parse().unwrap();
    sqlx::query("INSERT INTO guilds (id, name, owner_id) VALUES (4242, 'late', $1)")
        .bind(bob_id.0 as i64)
        .execute(&db)
        .await
        .unwrap();
    let err = rookla_server::api::data::erase(&srv.state, bob_id, false, true)
        .await
        .unwrap_err();
    assert_eq!(err.code, "owns_guilds");
    let active: i64 =
        sqlx::query_scalar("SELECT count(*) FROM users WHERE id = $1 AND deleted_at IS NULL")
            .bind(bob_id.0 as i64)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(active, 1, "the account stays");

    // A deleted account can't be handed a guild.
    sqlx::query("DELETE FROM guilds WHERE id = 4242")
        .execute(&db)
        .await
        .unwrap();
    rookla_server::api::data::erase(&srv.state, bob_id, false, true)
        .await
        .unwrap();
    let alice = srv.register("alice").await;
    let guild: GuildDetail = srv
        .ok(
            Method::POST,
            "/guilds",
            &alice.token,
            Some(json!({"name": "g"})),
            StatusCode::CREATED,
        )
        .await;
    sqlx::query("INSERT INTO members (guild_id, user_id) VALUES ($1, $2)")
        .bind(guild.guild.id.0 as i64)
        .bind(bob_id.0 as i64)
        .execute(&db)
        .await
        .unwrap();
    let err = rookla_server::api::guilds::set_owner(
        &srv.state,
        guild.guild.id,
        alice.id.parse().unwrap(),
        bob_id,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "not_found");
}

/// Invites are exported, and an erased account leaves none behind.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn invites_and_reports_go_with_the_account(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let bob = srv.register("bob").await;
    let id: i64 = bob.id.parse().unwrap();
    for sql in [
        "INSERT INTO registration_invites (code, created_by, max_uses, by_member)
         VALUES ('mine', $1, 1, true)",
        "INSERT INTO registration_invites (code, created_by) VALUES ('servers', $1)",
        "INSERT INTO decoration_reports (hash, reporter_id, reason) VALUES ('ab', $1, 'x')",
    ] {
        sqlx::query(sql).bind(id).execute(&db).await.unwrap();
    }
    let (s, export) = srv
        .call(Method::GET, "/users/@me/export", Some(&bob.token), None)
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(export["registration_invites"].as_array().unwrap().len(), 2);
    assert_eq!(export["guild_invites"], json!([]));
    rookla_server::api::data::erase(&srv.state, bob.id.parse().unwrap(), false, false)
        .await
        .unwrap();
    let left: Vec<(String, Option<i64>)> =
        sqlx::query_as("SELECT code, created_by FROM registration_invites")
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(left, [("servers".to_owned(), None)]);
    let reports: i64 = sqlx::query_scalar("SELECT count(*) FROM decoration_reports")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(reports, 0);
}

/// The name goes from guilds the user had left too, and the avatar's file is
/// deleted once the storage works again.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn deletion_reaches_old_guilds_and_retries_files(db: PgPool) {
    use rookla_proto::gateway::ServerEvent;
    use rookla_server::api::unused_files::delete_queued;
    use rookla_server::storage::StorageConfig;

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
    join(&srv, &alice, &gid, &bob).await;
    send(&srv, &bob, &guild.channels[0].id.to_string(), "hi").await;
    let export: Value = srv
        .ok(
            Method::GET,
            "/users/@me/export",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(export["messages"].as_array().unwrap().len(), 1);
    assert_eq!(export["join_notices"].as_array().unwrap().len(), 1);
    assert_eq!(export["sessions"].as_array().unwrap().len(), 1);
    let year = &export["sessions"][0]["signed_in_at"].as_str().unwrap()[..4];
    assert_eq!(
        year,
        &export["account"]["exported_at"].as_str().unwrap()[..4]
    );

    let (status, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{gid}/members/@me"),
            Some(&bob.token),
            None,
        )
        .await;
    assert!(status.is_success(), "{status}");

    // Can't be deleted: a directory where the file should be.
    let hash = "0123456789abcdef";
    let StorageConfig::Local { dir } = &srv.state.config.storage else {
        panic!("local storage expected");
    };
    let file = dir.join(format!("avatars/{}/{hash}", bob.id));
    std::fs::create_dir_all(file.join("x")).unwrap();
    sqlx::query("UPDATE users SET avatar_hash = $1 WHERE username = 'bob'")
        .bind(hash)
        .execute(&srv.state.db)
        .await
        .unwrap();

    let mut events = srv.state.bus.subscribe_all();
    let (status, _) = srv
        .call(
            Method::DELETE,
            "/users/@me",
            Some(&bob.token),
            Some(json!({"password": "hunter2hunter2"})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    loop {
        let envelope = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
            .await
            .expect("the guild hears about the new name")
            .unwrap();
        let topic = rookla_server::events::Topic::Guild(guild.guild.id);
        if let (ServerEvent::UserUpdate(user), true) = (&envelope.event, envelope.topic == topic) {
            assert_eq!(user.display_name, "Deleted user");
            break;
        }
    }

    delete_queued(&srv.state).await.unwrap();
    let waiting = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM unused_files")
            .fetch_one(&srv.state.db)
            .await
            .unwrap()
    };
    assert_eq!(waiting().await, 1);
    std::fs::remove_dir_all(&file).unwrap();
    std::fs::write(&file, b"image").unwrap();
    delete_queued(&srv.state).await.unwrap();
    assert_eq!(waiting().await, 0);
    assert!(!file.exists());
}
