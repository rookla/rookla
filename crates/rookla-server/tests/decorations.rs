//! Decorations: uploading, wearing, the gallery and its review.

mod common;

use std::time::Duration;

use reqwest::{Method, StatusCode};
use rookla_proto::api::{
    limits, Decoration, DecorationKind, DecorationReviewQueue, DecorationStatus, MyDecorations,
    TokenResponse, User, UserProfile,
};
use rookla_proto::federation::FederationTokenResponse;
use rookla_proto::moderation::OpenReviews;
use serde_json::{json, Value};
use sqlx::PgPool;

use common::{second_database, spawn, Session, TestServer};

/// A 1x1 image whose content (and so its hash) depends on `color`.
fn png(color: u8) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([color, 0, 0, 255]))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

async fn try_upload(
    srv: &TestServer,
    user: &Session,
    kind: &str,
    name: &str,
    data: Vec<u8>,
) -> (StatusCode, Value) {
    let res = srv
        .http
        .post(srv.url(&format!("/api/v0/decorations?kind={kind}&name={name}")))
        .bearer_auth(&user.token)
        .body(data)
        .send()
        .await
        .unwrap();
    (res.status(), res.json().await.unwrap())
}

async fn upload(srv: &TestServer, user: &Session, kind: &str, color: u8) -> Decoration {
    let (status, body) = try_upload(srv, user, kind, "Mine", png(color)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    serde_json::from_value(body).unwrap()
}

async fn status_of(
    srv: &TestServer,
    user: &Session,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> StatusCode {
    srv.call(method, path, Some(&user.token), body).await.0
}

async fn wear(srv: &TestServer, user: &Session, body: Value) -> StatusCode {
    let path = "/users/@me/decorations";
    status_of(srv, user, Method::PUT, path, Some(body)).await
}

async fn me(srv: &TestServer, user: &Session) -> User {
    srv.ok(Method::GET, "/users/@me", &user.token, None, StatusCode::OK)
        .await
}

async fn gallery(srv: &TestServer, user: &Session, query: &str) -> Vec<Decoration> {
    let path = format!("/decorations{query}");
    srv.ok(Method::GET, &path, &user.token, None, StatusCode::OK)
        .await
}

async fn image_status(srv: &TestServer, hash: &str) -> StatusCode {
    srv.http
        .get(srv.url(&format!("/api/v0/decorations/images/{hash}")))
        .send()
        .await
        .unwrap()
        .status()
}

/// Submits a decoration and has the operator accept it.
async fn publish(srv: &TestServer, owner: &Session, admin: &Session, d: &Decoration) {
    let path = format!("/decorations/{}/submission", d.id);
    assert_eq!(
        status_of(srv, owner, Method::PUT, &path, None).await,
        StatusCode::OK
    );
    let path = format!("/decorations/{}/review", d.id);
    assert_eq!(
        status_of(
            srv,
            admin,
            Method::POST,
            &path,
            Some(json!({"approve": true}))
        )
        .await,
        StatusCode::NO_CONTENT
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn own_decorations_are_worn_until_replaced(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let frame = upload(&srv, &alice, "frame", 1).await;
    let banner = upload(&srv, &alice, "banner", 2).await;
    assert_eq!(frame.status, DecorationStatus::Private);

    // Not published: nobody else may wear it, and it has to fit the slot.
    assert_eq!(
        wear(&srv, &bob, json!({"frame": frame.hash})).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        wear(&srv, &alice, json!({"nameplate": frame.hash})).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        wear(
            &srv,
            &alice,
            json!({"frame": frame.hash, "banner": banner.hash})
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(me(&srv, &alice).await.frame.as_deref(), Some(&*frame.hash));
    let path = format!("/profiles?handle=%40alice%3A{}", srv.server_name);
    let profile: UserProfile = srv
        .ok(Method::GET, &path, &bob.token, None, StatusCode::OK)
        .await;
    assert_eq!(profile.banner.as_deref(), Some(&*banner.hash));

    // Deleted but still worn: the image stays until it is taken off.
    let path = format!("/decorations/{}", frame.id);
    assert_eq!(
        status_of(&srv, &bob, Method::DELETE, &path, None).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status_of(&srv, &alice, Method::DELETE, &path, None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(image_status(&srv, &frame.hash).await, StatusCode::OK);
    assert_eq!(
        wear(&srv, &alice, json!({"frame": ""})).await,
        StatusCode::OK
    );
    assert_eq!(me(&srv, &alice).await.frame, None);
    assert_eq!(image_status(&srv, &frame.hash).await, StatusCode::NOT_FOUND);
    assert_eq!(image_status(&srv, &banner.hash).await, StatusCode::OK);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn uploads_are_checked(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let (status, _) = try_upload(&srv, &alice, "frame", "x", b"<svg/>".to_vec()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = try_upload(&srv, &alice, "hat", "x", png(1)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = try_upload(&srv, &alice, "frame", "", png(1)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let mut big = png(1);
    big.resize(DecorationKind::Frame.max_bytes() + 1, 0);
    let (status, _) = try_upload(&srv, &alice, "frame", "x", big).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let mut wide = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(limits::DECORATION_SIDE_MAX + 1, 1)
        .write_to(&mut wide, image::ImageFormat::Png)
        .unwrap();
    let (status, _) = try_upload(&srv, &alice, "banner", "x", wide.into_inner()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    sqlx::query(
        "INSERT INTO decorations (id, creator_id, kind, name, hash)
         SELECT n, $1, 'frame', 'x', 'x' FROM generate_series(1, $2) n",
    )
    .bind(alice.id.parse::<i64>().unwrap())
    .bind(limits::DECORATIONS_PER_USER)
    .execute(&srv.state.db)
    .await
    .unwrap();
    let (status, body) = try_upload(&srv, &alice, "frame", "x", png(1)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "too_many_decorations");
}

/// Two images with the same (short) hash can be constructed: the second must
/// not replace the first, which may already be approved and worn.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn a_hash_collision_does_not_replace_the_image(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let first = upload(&srv, &alice, "frame", 1).await;
    // Pretend the stored image is a different one with this hash.
    let key = format!("decorations/{}", first.hash);
    let other = png(2);
    srv.state
        .storage
        .put(&key, other.clone().into(), "application/octet-stream")
        .await
        .unwrap();
    let (status, body) = try_upload(&srv, &alice, "frame", "x", png(1)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "invalid_image");
    let stored = srv.state.storage.get_bytes(&key, 10_000).await.unwrap();
    assert_eq!(stored, other);

    // The same image again is fine, also if its file got lost.
    srv.state.storage.delete(&key).await.unwrap();
    for _ in 0..2 {
        let (status, _) = try_upload(&srv, &alice, "frame", "x", png(1)).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(image_status(&srv, &first.hash).await, StatusCode::OK);
    }
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn gallery_review_and_withdrawal(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let carol = srv.register("carol").await;
    let d = upload(&srv, &alice, "nameplate", 1).await;
    let submission = format!("/decorations/{}/submission", d.id);
    let review = format!("/decorations/{}/review", d.id);
    let reviewer_bob = "/decorations/reviewers/bob";

    // Only reviewers decide, and only operators appoint them.
    for (method, path, body) in [
        (Method::GET, "/decorations/review", None),
        (
            Method::POST,
            review.as_str(),
            Some(json!({"approve": true})),
        ),
        (Method::GET, "/decorations/reviewers", None),
        (Method::PUT, reviewer_bob, None),
        (Method::DELETE, reviewer_bob, None),
        (Method::DELETE, "/decorations/images/0123456789abcdef", None),
        (
            Method::DELETE,
            "/decorations/images/0123456789abcdef/reports",
            None,
        ),
    ] {
        assert_eq!(
            status_of(&srv, &bob, method, path, body).await,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    assert_eq!(
        status_of(&srv, &bob, Method::PUT, &submission, None).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status_of(&srv, &admin, Method::PUT, reviewer_bob, None).await,
        StatusCode::OK
    );
    // Reviewers can't appoint others.
    assert_eq!(
        status_of(
            &srv,
            &bob,
            Method::PUT,
            "/decorations/reviewers/carol",
            None
        )
        .await,
        StatusCode::FORBIDDEN
    );

    // Rejected with a reason, submitted again, accepted.
    assert_eq!(
        status_of(&srv, &alice, Method::PUT, &submission, None).await,
        StatusCode::OK
    );
    let mine: MyDecorations = srv
        .ok(
            Method::GET,
            "/users/@me/decorations",
            &bob.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(mine.can_review && !mine.can_manage_reviewers);
    assert_eq!(mine.open_reviews, 1);
    let no = json!({"approve": false, "note": "too bright"});
    assert_eq!(
        status_of(&srv, &bob, Method::POST, &review, Some(no)).await,
        StatusCode::NO_CONTENT
    );
    let mine: MyDecorations = srv
        .ok(
            Method::GET,
            "/users/@me/decorations",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(mine.items[0].status, DecorationStatus::Rejected);
    assert_eq!(mine.items[0].review_note.as_deref(), Some("too bright"));
    assert!(gallery(&srv, &carol, "").await.is_empty());
    status_of(&srv, &alice, Method::PUT, &submission, None).await;
    let yes = json!({"approve": true});
    assert_eq!(
        status_of(&srv, &bob, Method::POST, &review, Some(yes.clone())).await,
        StatusCode::NO_CONTENT
    );
    // Decided already.
    assert_eq!(
        status_of(&srv, &bob, Method::POST, &review, Some(yes.clone())).await,
        StatusCode::NOT_FOUND
    );

    assert_eq!(
        gallery(&srv, &carol, "?kind=nameplate&q=MIN").await.len(),
        1
    );
    assert_eq!(gallery(&srv, &carol, "?q=alice").await.len(), 1);
    assert!(gallery(&srv, &carol, "?kind=frame").await.is_empty());
    assert_eq!(
        wear(&srv, &carol, json!({"nameplate": d.hash})).await,
        StatusCode::OK
    );
    assert_eq!(gallery(&srv, &carol, "").await[0].users, 1);

    // Withdrawn and deleted: Carol keeps it, nobody else can take it.
    assert_eq!(
        status_of(&srv, &alice, Method::DELETE, &submission, None).await,
        StatusCode::OK
    );
    assert!(gallery(&srv, &carol, "").await.is_empty());
    assert_eq!(
        wear(&srv, &bob, json!({"nameplate": d.hash})).await,
        StatusCode::NOT_FOUND
    );
    status_of(
        &srv,
        &alice,
        Method::DELETE,
        &format!("/decorations/{}", d.id),
        None,
    )
    .await;
    assert_eq!(me(&srv, &carol).await.nameplate.as_deref(), Some(&*d.hash));
    assert_eq!(image_status(&srv, &d.hash).await, StatusCode::OK);

    // Reviewers don't decide about their own; operators may.
    let own = upload(&srv, &bob, "frame", 9).await;
    status_of(
        &srv,
        &bob,
        Method::PUT,
        &format!("/decorations/{}/submission", own.id),
        None,
    )
    .await;
    let review = format!("/decorations/{}/review", own.id);
    let (status, body) = srv
        .call(Method::POST, &review, Some(&bob.token), Some(yes.clone()))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "own_decoration");
    assert_eq!(
        status_of(&srv, &admin, Method::DELETE, reviewer_bob, None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        status_of(&srv, &bob, Method::GET, "/decorations/review", None).await,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn reported_images_are_removed_everywhere(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let d = upload(&srv, &alice, "frame", 1).await;
    publish(&srv, &alice, &admin, &d).await;
    wear(&srv, &alice, json!({"frame": d.hash})).await;
    wear(&srv, &bob, json!({"frame": d.hash})).await;

    let image = format!("/decorations/images/{}", d.hash);
    let report = format!("{image}/report");
    for reason in ["bad", "really bad"] {
        assert_eq!(
            status_of(
                &srv,
                &bob,
                Method::POST,
                &report,
                Some(json!({"reason": reason}))
            )
            .await,
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(
        status_of(
            &srv,
            &bob,
            Method::POST,
            "/decorations/images/0123456789abcdef/report",
            Some(json!({}))
        )
        .await,
        StatusCode::NOT_FOUND
    );
    let queue: DecorationReviewQueue = srv
        .ok(
            Method::GET,
            "/decorations/review",
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(queue.reported.len(), 1);
    assert_eq!(queue.reported[0].reasons, ["really bad"]);
    assert_eq!(queue.reported[0].users, 2);
    assert_eq!(queue.reported[0].kind, DecorationKind::Frame);

    assert_eq!(
        status_of(&srv, &admin, Method::DELETE, &image, None).await,
        StatusCode::NO_CONTENT
    );
    for user in [&alice, &bob] {
        assert_eq!(me(&srv, user).await.frame, None);
    }
    assert!(gallery(&srv, &bob, "").await.is_empty());
    assert_eq!(image_status(&srv, &d.hash).await, StatusCode::NOT_FOUND);
    let reports: i64 = sqlx::query_scalar("SELECT count(*) FROM decoration_reports")
        .fetch_one(&srv.state.db)
        .await
        .unwrap();
    assert_eq!(reports, 0);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn deleting_the_account_leaves_worn_decorations(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let shared = upload(&srv, &alice, "frame", 1).await;
    let private = upload(&srv, &alice, "nameplate", 2).await;
    publish(&srv, &alice, &admin, &shared).await;
    wear(&srv, &bob, json!({"frame": shared.hash})).await;
    wear(&srv, &alice, json!({"nameplate": private.hash})).await;

    let body = json!({"password": "hunter2hunter2", "delete_messages": false});
    assert_eq!(
        status_of(&srv, &alice, Method::DELETE, "/users/@me", Some(body)).await,
        StatusCode::NO_CONTENT
    );
    assert!(gallery(&srv, &bob, "").await.is_empty());
    assert_eq!(me(&srv, &bob).await.frame.as_deref(), Some(&*shared.hash));
    assert_eq!(image_status(&srv, &shared.hash).await, StatusCode::OK);
    assert_eq!(
        image_status(&srv, &private.hash).await,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn built_in_decorations_are_added_once(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    rookla_server::api::decorations::seed(&srv.state)
        .await
        .unwrap();
    let all = gallery(&srv, &admin, "").await;
    assert!(all.len() >= 10);
    assert!(all
        .iter()
        .all(|d| d.builtin.is_some() && d.creator.is_none()));
    for d in &all {
        assert_eq!(image_status(&srv, &d.hash).await, StatusCode::OK);
    }
    // Found by a translated name, which the client resolves to the id.
    let found = gallery(&srv, &admin, "?q=burgmauer&builtin=frame_castle,nope").await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].builtin.as_deref(), Some("frame_castle"));

    // One that reviewers removed doesn't come back.
    let path = format!("/decorations/images/{}", all[0].hash);
    assert_eq!(
        status_of(&srv, &admin, Method::DELETE, &path, None).await,
        StatusCode::NO_CONTENT
    );
    rookla_server::api::decorations::seed(&srv.state)
        .await
        .unwrap();
    assert_eq!(gallery(&srv, &admin, "").await.len(), all.len() - 1);
}

/// The frame server `b` has stored for its remote user alice.
async fn frame_at(b: &TestServer) -> Option<String> {
    sqlx::query_scalar("SELECT frame_hash FROM users WHERE username = 'alice'")
        .fetch_one(&b.state.db)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn decorations_reach_other_servers(db: PgPool) {
    let db_b = second_database(&db, "b").await;
    let a = spawn(db).await;
    let b = spawn(db_b).await;
    let alice = a.register("alice").await;
    let carol = b.register("carol").await;
    let first = upload(&a, &alice, "frame", 1).await;
    let second = upload(&a, &alice, "frame", 2).await;
    wear(&a, &alice, json!({"frame": first.hash})).await;

    // With the federation token ...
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
    let at_b: TokenResponse = serde_json::from_value(body).unwrap();
    assert_eq!(at_b.user.frame.as_deref(), Some(&*first.hash));
    // ... and later changes, including taking it off.
    for (hash, expected) in [(&*second.hash, Some(second.hash.clone())), ("", None)] {
        wear(&a, &alice, json!({ "frame": hash })).await;
        for _ in 0..100 {
            if frame_at(&b).await == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(frame_at(&b).await, expected);
    }

    // Carol's server fetches the image for her; Alice has no session
    // for that at B, whose gallery is for its own users.
    let proxied = |token: String| {
        let url = b.url(&format!(
            "/api/v0/decoration-proxy?server={}&hash={}",
            a.server_name, second.hash
        ));
        b.http.get(url).bearer_auth(token).send()
    };
    let res = proxied(carol.token.clone()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.bytes().await.unwrap().to_vec(), png(2));
    let res = proxied(at_b.access_token.clone()).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let (status, _) = b
        .call(Method::GET, "/decorations", Some(&at_b.access_token), None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// Reviewers see how many decorations wait for them, without their own
/// submissions, which someone else has to review.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn open_reviews_count_what_the_reviewer_can_decide(db: PgPool) {
    let srv = spawn(db).await;
    let admin = srv.register("admin").await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let path = "/decorations/reviewers/alice";
    assert_eq!(
        status_of(&srv, &admin, Method::PUT, path, None).await,
        StatusCode::OK
    );
    let own = upload(&srv, &alice, "frame", 1).await;
    let other = upload(&srv, &bob, "frame", 2).await;
    for (user, d) in [(&alice, &own), (&bob, &other)] {
        let path = format!("/decorations/{}/submission", d.id);
        assert_eq!(
            status_of(&srv, user, Method::PUT, &path, None).await,
            StatusCode::OK
        );
    }
    let count = |who: &Session| {
        let (srv, token) = (&srv, who.token.clone());
        async move {
            let open: OpenReviews = srv
                .ok(
                    Method::GET,
                    "/users/@me/reviews",
                    &token,
                    None,
                    StatusCode::OK,
                )
                .await;
            open.decorations
        }
    };
    assert_eq!(count(&admin).await, 2);
    assert_eq!(count(&alice).await, 1);
    assert_eq!(count(&bob).await, 0);
    let path = format!("/decorations/{}/review", other.id);
    let approve = Some(json!({"approve": true}));
    assert_eq!(
        status_of(&srv, &alice, Method::POST, &path, approve).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(count(&admin).await, 1);
    assert_eq!(count(&alice).await, 0);
}
