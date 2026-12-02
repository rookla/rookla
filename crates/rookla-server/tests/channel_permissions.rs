mod common;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, StatusCode};
use rookla_proto::api::{Channel, GuildDetail, Invite, Message, Role};
use rookla_proto::Permissions;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio_tungstenite::tungstenite::Message as Ws;

use common::{spawn, Session, TestServer};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Setup {
    srv: TestServer,
    alice: Session,
    bob: Session,
    gid: String,
    staff: Channel,
    moderator: Role,
}

/// Alice owns a guild with a private `staff` channel visible only to the
/// `moderator` role. Bob is a plain member.
async fn setup(db: PgPool) -> Setup {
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

    let staff: Channel = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/channels"),
            &alice.token,
            Some(json!({"name":"staff"})),
            StatusCode::CREATED,
        )
        .await;
    let moderator: Role = srv
        .ok(
            Method::POST,
            &format!("/guilds/{gid}/roles"),
            &alice.token,
            Some(json!({"name":"moderator"})),
            StatusCode::CREATED,
        )
        .await;
    let view = Permissions::VIEW_CHANNELS.to_string();
    let _: Channel = srv
        .ok(
            Method::PUT,
            &format!("/channels/{}/overwrites/{gid}", staff.id),
            &alice.token,
            Some(json!({"kind":"role","deny": view})),
            StatusCode::OK,
        )
        .await;
    let updated: Channel = srv
        .ok(
            Method::PUT,
            &format!("/channels/{}/overwrites/{}", staff.id, moderator.id),
            &alice.token,
            Some(json!({"kind":"role","allow": view})),
            StatusCode::OK,
        )
        .await;
    assert_eq!(updated.overwrites.len(), 2);
    assert_eq!(
        updated.my_permissions,
        Some(Permissions::ALL),
        "owner keeps everything"
    );

    Setup {
        srv,
        alice,
        bob,
        gid,
        staff,
        moderator,
    }
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn private_channel_is_hidden_via_rest(db: PgPool) {
    let Setup {
        srv,
        alice,
        bob,
        gid,
        staff,
        moderator,
    } = setup(db).await;

    // Bob does not see the channel at all.
    let detail: GuildDetail = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(detail.channels.iter().all(|c| c.id != staff.id));
    assert_eq!(detail.channels.len(), 1, "only #general");
    let general = &detail.channels[0];
    assert_eq!(general.my_permissions, Some(Permissions::DEFAULT_EVERYONE));
    for (method, body) in [
        (Method::GET, None),
        (Method::POST, Some(json!({"content":"hi"}))),
    ] {
        let (s, _) = srv
            .call(
                method,
                &format!("/channels/{}/messages", staff.id),
                Some(&bob.token),
                body,
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    // With the moderator role he does.
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/guilds/{gid}/members/{}/roles/{}", bob.id, moderator.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let detail: GuildDetail = srv
        .ok(
            Method::GET,
            &format!("/guilds/{gid}"),
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(detail.channels.iter().any(|c| c.id == staff.id));
    let _: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/messages", staff.id),
            &bob.token,
            Some(json!({"content":"hi"})),
            StatusCode::CREATED,
        )
        .await;

    // A personal deny beats the role allow.
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/channels/{}/overwrites/{}", staff.id, bob.id),
            Some(&alice.token),
            Some(json!({"kind":"member","deny": Permissions::SEND_MESSAGES.to_string()})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = srv
        .call(
            Method::POST,
            &format!("/channels/{}/messages", staff.id),
            Some(&bob.token),
            Some(json!({"content":"x"})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "can see but not write");

    // Deleting the role removes its overwrite and Bob's access.
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/guilds/{gid}/roles/{}", moderator.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = srv
        .call(
            Method::GET,
            &format!("/channels/{}/messages", staff.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn overwrites_cannot_escalate(db: PgPool) {
    let Setup {
        srv,
        alice,
        bob,
        gid,
        staff,
        ..
    } = setup(db).await;
    let role: Role = srv
        .ok(Method::POST, &format!("/guilds/{gid}/roles"), &alice.token,
            Some(json!({"name":"helper","permissions": (Permissions::MANAGE_ROLES | Permissions::VIEW_CHANNELS).to_string()})),
            StatusCode::CREATED)
        .await;
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/guilds/{gid}/members/{}/roles/{}", bob.id, role.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let general = {
        let d: GuildDetail = srv
            .ok(
                Method::GET,
                &format!("/guilds/{gid}"),
                &bob.token,
                None,
                StatusCode::OK,
            )
            .await;
        d.channels
            .into_iter()
            .find(|c| c.name.as_deref() == Some("general"))
            .unwrap()
    };

    // Bob may not grant himself MANAGE_MESSAGES, which he lacks.
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/channels/{}/overwrites/{}", general.id, bob.id),
            Some(&bob.token),
            Some(json!({"kind":"member","allow": Permissions::MANAGE_MESSAGES.to_string()})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Nor touch overwrites for his own (top) role.
    let (s, _) = srv
        .call(
            Method::PUT,
            &format!("/channels/{}/overwrites/{}", general.id, role.id),
            Some(&bob.token),
            Some(json!({"kind":"role","allow": Permissions::VIEW_CHANNELS.to_string()})),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // He cannot even see the private channel to modify it.
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{}/overwrites/{gid}", staff.id),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Guild-wide permissions are stripped from overwrites.
    let ch: Channel = srv
        .ok(
            Method::PUT,
            &format!("/channels/{}/overwrites/{gid}", general.id),
            &alice.token,
            Some(json!({"kind":"role","allow": Permissions::ADMINISTRATOR.to_string()})),
            StatusCode::OK,
        )
        .await;
    let everyone = ch
        .overwrites
        .iter()
        .find(|o| o.id.to_string() == gid)
        .unwrap();
    assert_eq!(everyone.allow, Permissions::NONE);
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
            // Presence changes interleave with everything; tests that
            // care use their own reader.
            if event["t"] != "PRESENCE_UPDATE" {
                return event;
            }
        }
    }
}

/// Asserts that nothing but the heartbeat ack arrives.
async fn assert_quiet(ws: &mut Socket) {
    ws.send(Ws::text(r#"{"op":"heartbeat"}"#)).await.unwrap();
    let ev = next_event(ws).await;
    assert_eq!(ev["t"], "HEARTBEAT_ACK", "unexpected event: {ev}");
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn gateway_filters_private_channels(db: PgPool) {
    let Setup {
        srv,
        alice,
        bob,
        staff,
        ..
    } = setup(db).await;
    let mut bob_ws = connect(&srv, &bob.token).await;

    // Messages in the private channel do not reach Bob.
    let _: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/messages", staff.id),
            &alice.token,
            Some(json!({"content":"secret plans"})),
            StatusCode::CREATED,
        )
        .await;
    assert_quiet(&mut bob_ws).await;

    // Allowing Bob personally makes the channel appear for him...
    let _: Channel = srv
        .ok(
            Method::PUT,
            &format!("/channels/{}/overwrites/{}", staff.id, bob.id),
            &alice.token,
            Some(json!({"kind":"member","allow": Permissions::VIEW_CHANNELS.to_string()})),
            StatusCode::OK,
        )
        .await;
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "CHANNEL_CREATE");
    assert_eq!(ev["d"]["id"], staff.id.to_string());
    assert!(ev["d"]["my_permissions"].is_string());

    // ...and he now receives its messages.
    let _: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/messages", staff.id),
            &alice.token,
            Some(json!({"content":"welcome bob"})),
            StatusCode::CREATED,
        )
        .await;
    assert_eq!(next_event(&mut bob_ws).await["t"], "MESSAGE_CREATE");

    // Revoking it hides the channel again.
    let (s, _) = srv
        .call(
            Method::DELETE,
            &format!("/channels/{}/overwrites/{}", staff.id, bob.id),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let ev = next_event(&mut bob_ws).await;
    assert_eq!(ev["t"], "CHANNEL_DELETE");
    let _: Message = srv
        .ok(
            Method::POST,
            &format!("/channels/{}/messages", staff.id),
            &alice.token,
            Some(json!({"content":"bob is gone"})),
            StatusCode::CREATED,
        )
        .await;
    assert_quiet(&mut bob_ws).await;
    bob_ws.close(None).await.unwrap();
}
