//! Two-factor authentication and operator password resets.

mod common;

use reqwest::{Method, StatusCode};
use rookla_proto::api::TokenResponse;
use rookla_proto::moderation::{
    Account, AdminUser, PasswordResetToken, RecoveryCodes, ResetPasswordResponse, TwoFactorSetup,
};
use rookla_server::auth::totp;
use serde_json::{json, Value};
use sqlx::PgPool;

use common::{spawn, spawn_with, Session, TestServer};

const PASSWORD: &str = "hunter2hunter2";

fn now_step() -> i64 {
    totp::step_at(time::OffsetDateTime::now_utc().unix_timestamp())
}

fn code(secret: &[u8], step: i64) -> String {
    format!("{:06}", totp::code_at(secret, step))
}

async fn login(srv: &TestServer, body: Value) -> (StatusCode, Value) {
    srv.call(Method::POST, "/auth/login", None, Some(body))
        .await
}

fn code_of(body: &Value) -> Option<&str> {
    body["code"].as_str()
}

async fn secret_of(db: &PgPool, user: &Session, column: &str) -> Vec<u8> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {column} FROM users WHERE id = $1"
    )))
    .bind(user.id.parse::<i64>().unwrap())
    .fetch_one(db)
    .await
    .unwrap()
}

/// Turns on two-factor authentication and returns secret and recovery codes.
async fn enable(srv: &TestServer, db: &PgPool, user: &Session) -> (Vec<u8>, Vec<String>) {
    let setup: TwoFactorSetup = srv
        .ok(
            Method::POST,
            "/users/@me/two-factor/setup",
            &user.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(setup.uri.starts_with("otpauth://totp/"));
    let secret = secret_of(db, user, "totp_pending_secret").await;
    assert_eq!(totp::base32(&secret), setup.secret);
    let codes: RecoveryCodes = srv
        .ok(
            Method::POST,
            "/users/@me/two-factor/enable",
            &user.token,
            Some(json!({ "password": PASSWORD, "code": code(&secret, now_step()) })),
            StatusCode::OK,
        )
        .await;
    assert_eq!(codes.codes.len(), totp::RECOVERY_CODE_COUNT);
    (secret, codes.codes)
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn totp_login(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let alice = srv.register("alice").await;
    let other = login(&srv, json!({ "username": "alice", "password": PASSWORD })).await;
    let other: TokenResponse = serde_json::from_value(other.1).unwrap();

    // Enabling needs the password and a code from the pending secret.
    let (s, b) = srv
        .call(
            Method::POST,
            "/users/@me/two-factor/enable",
            Some(&alice.token),
            Some(json!({ "password": PASSWORD, "code": "123456" })),
        )
        .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::BAD_REQUEST, Some("two_factor_setup_missing"))
    );
    let (secret, recovery) = enable(&srv, &db, &alice).await;
    let account: Account = srv
        .ok(
            Method::GET,
            "/users/@me/account",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(account.two_factor);
    assert_eq!(account.recovery_codes_left, 10);

    // The other session was signed out, this one kept.
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(json!({ "refresh_token": other.refresh_token })),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(json!({ "refresh_token": alice.refresh })),
        )
        .await;
    assert_eq!(s, StatusCode::OK);

    // A second setup is refused while it is on.
    let (s, b) = srv
        .call(
            Method::POST,
            "/users/@me/two-factor/setup",
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::CONFLICT, Some("two_factor_enabled"))
    );

    // Password alone is not enough; a wrong password doesn't reveal 2FA.
    let (s, b) = login(&srv, json!({ "username": "alice", "password": PASSWORD })).await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::UNAUTHORIZED, Some("two_factor_required"))
    );
    let (s, b) = login(
        &srv,
        json!({ "username": "alice", "password": "wrongwrong", "two_factor_code": "000000" }),
    )
    .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::UNAUTHORIZED, Some("invalid_credentials"))
    );
    let wrong = format!(
        "{:06}",
        (totp::code_at(&secret, now_step() + 1) + 1) % 1_000_000
    );
    let (s, b) = login(
        &srv,
        json!({ "username": "alice", "password": PASSWORD, "two_factor_code": wrong }),
    )
    .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::UNAUTHORIZED, Some("invalid_two_factor_code"))
    );

    // The enabling code can't be replayed; the next step's code works once.
    let last: i64 = sqlx::query_scalar("SELECT totp_last_step FROM users WHERE username = 'alice'")
        .fetch_one(&db)
        .await
        .unwrap();
    let used = code(&secret, last);
    let (s, _) = login(
        &srv,
        json!({ "username": "alice", "password": PASSWORD, "two_factor_code": used }),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let next = code(&secret, now_step() + 1);
    let (s, b) = login(
        &srv,
        json!({ "username": "alice", "password": PASSWORD, "two_factor_code": next }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _) = login(
        &srv,
        json!({ "username": "alice", "password": PASSWORD, "two_factor_code": next }),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Recovery codes work once, in any case and spacing.
    let typed = recovery[0].to_uppercase().replace('-', " ");
    let (s, b) = login(
        &srv,
        json!({ "username": "alice", "password": PASSWORD, "two_factor_code": typed }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _) = login(
        &srv,
        json!({ "username": "alice", "password": PASSWORD, "two_factor_code": recovery[0] }),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let account: Account = srv
        .ok(
            Method::GET,
            "/users/@me/account",
            &alice.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(account.recovery_codes_left, 9);

    // New recovery codes replace the old ones.
    let fresh: RecoveryCodes = srv
        .ok(
            Method::POST,
            "/users/@me/two-factor/recovery-codes",
            &alice.token,
            Some(json!({ "password": PASSWORD, "code": recovery[1] })),
            StatusCode::OK,
        )
        .await;
    let (s, _) = login(
        &srv,
        json!({ "username": "alice", "password": PASSWORD, "two_factor_code": recovery[2] }),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Disabling needs password and a code.
    let (s, _) = srv
        .call(
            Method::POST,
            "/users/@me/two-factor/disable",
            Some(&alice.token),
            Some(json!({ "password": "wrongwrong", "code": fresh.codes[0] })),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = srv
        .call(
            Method::POST,
            "/users/@me/two-factor/disable",
            Some(&alice.token),
            Some(json!({ "password": PASSWORD, "code": fresh.codes[0] })),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, b) = login(&srv, json!({ "username": "alice", "password": PASSWORD })).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM recovery_codes")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn operator_reset_link(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let admin = srv.register("admin").await;
    let alice = srv.register("alice").await;
    let bob = srv.register("bob").await;
    let path = |user: &Session| format!("/admin/users/{}/password-reset", user.id);

    // Operators only, and not for their own account.
    let (s, _) = srv
        .call(Method::POST, &path(&alice), Some(&bob.token), None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, b) = srv
        .call(Method::POST, &path(&admin), Some(&admin.token), None)
        .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::BAD_REQUEST, Some("invalid_target"))
    );

    // A newer link replaces the older one.
    let first: PasswordResetToken = srv
        .ok(
            Method::POST,
            &path(&alice),
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    let link: PasswordResetToken = srv
        .ok(
            Method::POST,
            &path(&alice),
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    let reset = |token: &str, password: &str| json!({ "token": token, "new_password": password });
    let (s, b) = srv
        .call(
            Method::POST,
            "/auth/password-reset",
            None,
            Some(reset(&first.token, "newpassword1")),
        )
        .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::BAD_REQUEST, Some("invalid_reset_token"))
    );

    // Too short a password doesn't use the link up.
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/password-reset",
            None,
            Some(reset(&link.token, "short")),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let done: ResetPasswordResponse = serde_json::from_value(
        srv.call(
            Method::POST,
            "/auth/password-reset",
            None,
            Some(reset(&link.token, "newpassword1")),
        )
        .await
        .1,
    )
    .unwrap();
    assert_eq!(done.username, "alice");

    // Single use; old sessions and password are gone.
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/password-reset",
            None,
            Some(reset(&link.token, "newpassword2")),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/refresh",
            None,
            Some(json!({ "refresh_token": alice.refresh })),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = login(&srv, json!({ "username": "alice", "password": PASSWORD })).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = login(
        &srv,
        json!({ "username": "alice", "password": "newpassword1" }),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // Expired links don't work.
    let link: PasswordResetToken = srv
        .ok(
            Method::POST,
            &path(&bob),
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    sqlx::query("UPDATE password_resets SET expires_at = now() - interval '1 minute'")
        .execute(&db)
        .await
        .unwrap();
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/password-reset",
            None,
            Some(reset(&link.token, "newpassword1")),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (_, log) = srv
        .call(Method::GET, "/admin/audit-log", Some(&admin.token), None)
        .await;
    assert!(log.to_string().contains("password_reset_link"), "{log}");
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn operator_temporary_password_and_2fa(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let admin = srv.register("admin").await;
    let alice = srv.register("alice").await;
    let (secret, _) = enable(&srv, &db, &alice).await;
    let link: PasswordResetToken = srv
        .ok(
            Method::POST,
            &format!("/admin/users/{}/password-reset", alice.id),
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;

    let updated: AdminUser = srv
        .ok(
            Method::PUT,
            &format!("/admin/users/{}/password", alice.id),
            &admin.token,
            Some(json!({ "password": "temporary1" })),
            StatusCode::OK,
        )
        .await;
    assert!(updated.must_change_password && updated.two_factor);
    // Sessions and the open reset link are gone.
    let (s, _) = srv
        .call(Method::GET, "/users/@me", Some(&alice.token), None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = srv
        .call(
            Method::POST,
            "/auth/password-reset",
            None,
            Some(json!({ "token": link.token, "new_password": "newpassword1" })),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // The password change is asked for before the code, which isn't spent.
    let next = code(&secret, now_step() + 1);
    let (s, b) = login(
        &srv,
        json!({ "username": "alice", "password": "temporary1", "two_factor_code": next }),
    )
    .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::FORBIDDEN, Some("password_change_required"))
    );
    let (s, b) = login(&srv, json!({ "username": "alice", "password": "temporary1", "new_password": "temporary1", "two_factor_code": next })).await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::BAD_REQUEST, Some("password_unchanged"))
    );
    let (s, b) = login(
        &srv,
        json!({ "username": "alice", "password": "temporary1", "new_password": "mypassword1" }),
    )
    .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::UNAUTHORIZED, Some("two_factor_required"))
    );
    let (s, b) = login(&srv, json!({ "username": "alice", "password": "temporary1", "new_password": "mypassword1", "two_factor_code": next })).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _) = login(
        &srv,
        json!({ "username": "alice", "password": "temporary1" }),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // Operators can turn 2FA off for a user who lost the authenticator.
    let updated: AdminUser = srv
        .ok(
            Method::DELETE,
            &format!("/admin/users/{}/two-factor", alice.id),
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(!updated.two_factor && !updated.must_change_password);
    let (s, b) = login(
        &srv,
        json!({ "username": "alice", "password": "mypassword1" }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = srv
        .call(
            Method::DELETE,
            &format!("/admin/users/{}/two-factor", alice.id),
            Some(&admin.token),
            None,
        )
        .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::BAD_REQUEST, Some("two_factor_disabled"))
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn command_line_recovery(db: PgPool) {
    use rookla_server::api::admin::recover_account;
    let srv = spawn(db.clone()).await;
    let admin = srv.register("admin").await;
    enable(&srv, &db, &admin).await;

    let err = recover_account(&db, &srv.state.ids, "nobody", true)
        .await
        .unwrap_err();
    assert_eq!(err.code, "not_found");

    // Without the flag 2FA stays on.
    let recovery = recover_account(&db, &srv.state.ids, "admin", false)
        .await
        .unwrap();
    assert!(!recovery.two_factor_disabled);
    let recovery = recover_account(&db, &srv.state.ids, "admin", true)
        .await
        .unwrap();
    assert!(recovery.two_factor_disabled);
    let (s, b) = srv
        .call(
            Method::POST,
            "/auth/password-reset",
            None,
            Some(json!({ "token": recovery.reset.token, "new_password": "recovered1" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = login(
        &srv,
        json!({ "username": "admin", "password": "recovered1" }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let tokens: TokenResponse = serde_json::from_value(b).unwrap();

    // Logged without an actor.
    let (_, log) = srv
        .call(
            Method::GET,
            "/admin/audit-log",
            Some(&tokens.access_token),
            None,
        )
        .await;
    let entries = log.as_array().unwrap();
    assert_eq!(entries.len(), 3, "{log}");
    assert!(entries
        .iter()
        .all(|e| e["actor"].is_null() && e["details"]["via"] == "command line"));
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn wrong_codes_lock_two_factor(db: PgPool) {
    // The lockout lives in the database, so it holds with rate limiting off.
    let srv = spawn_with(db.clone(), |c| c.limits.enabled = false).await;
    let alice = srv.register("alice").await;
    let (secret, _) = enable(&srv, &db, &alice).await;
    let wrong = format!(
        "{:06}",
        (totp::code_at(&secret, now_step() + 1) + 1) % 1_000_000
    );
    let attempt = |code: String| {
        login(
            &srv,
            json!({ "username": "alice", "password": PASSWORD, "two_factor_code": code }),
        )
    };
    for _ in 0..5 {
        let (s, b) = attempt(wrong.clone()).await;
        assert_eq!(
            (s, code_of(&b)),
            (StatusCode::UNAUTHORIZED, Some("invalid_two_factor_code"))
        );
    }
    // Locked now: even the right code is refused, for about 15 minutes.
    let (s, b) = attempt(code(&secret, now_step() + 1)).await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited"))
    );
    let wait: i64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM two_factor_locked_until - now())::BIGINT
         FROM users WHERE username = 'alice'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert!((14 * 60..=15 * 60).contains(&wait), "{wait}");
    // A recovery code doesn't get around it either.
    let (s, _) = attempt("aaaaa-aaaaa".to_owned()).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);

    // Once it ran out, five more tries lock for twice as long.
    let expire = "UPDATE users SET two_factor_locked_until = now() WHERE username = 'alice'";
    sqlx::query(expire).execute(&db).await.unwrap();
    for _ in 0..5 {
        attempt(wrong.clone()).await;
    }
    let wait: i64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM two_factor_locked_until - now())::BIGINT
         FROM users WHERE username = 'alice'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert!((29 * 60..=30 * 60).contains(&wait), "{wait}");

    // A correct code after the lock resets the count.
    sqlx::query(expire).execute(&db).await.unwrap();
    let (s, b) = attempt(code(&secret, now_step() + 1)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (failures, lockouts): (i32, i32) = sqlx::query_as(
        "SELECT two_factor_failures, two_factor_lockouts FROM users WHERE username = 'alice'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!((failures, lockouts), (0, 0));
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn login_is_limited_per_account(db: PgPool) {
    let srv = spawn_with(db, |c| {
        c.limits.login = rookla_server::ratelimit::Rule::new(3, 600);
    })
    .await;
    srv.register("alice").await;
    srv.register("bob").await;
    let attempt = |user: &'static str, password: &'static str| {
        login(&srv, json!({ "username": user, "password": password }))
    };
    for _ in 0..3 {
        let (s, _) = attempt("alice", "wrongwrong").await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    // The limit counts every attempt, the right password included.
    let (s, b) = attempt("alice", PASSWORD).await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited"))
    );
    // Other accounts aren't affected.
    let (s, _) = attempt("bob", PASSWORD).await;
    assert_eq!(s, StatusCode::OK);
    // Unknown names are limited the same way, so the limit reveals nothing.
    for _ in 0..3 {
        let (s, _) = attempt("nobody", "wrongwrong").await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let (s, _) = attempt("nobody", "wrongwrong").await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
}

/// Strangers trying a password don't keep the owner from signing in where
/// they are signed in already.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn known_addresses_have_their_own_login_limit(db: PgPool) {
    let srv = spawn_with(db, |c| {
        c.limits.login = rookla_server::ratelimit::Rule::new(2, 600);
        c.trusted_proxy = Some("127.0.0.1".parse().unwrap());
    })
    .await;
    srv.register("alice").await;
    let attempt_as = |name: &'static str, ip: &'static str, password: &'static str| {
        let req = srv
            .http
            .post(srv.url("/api/v0/auth/login"))
            .header("x-forwarded-for", ip)
            .json(&json!({ "username": name, "password": password }));
        async move { req.send().await.unwrap().status() }
    };
    let attempt = |ip, password| attempt_as("alice", ip, password);
    assert_eq!(attempt("192.0.2.1", PASSWORD).await, StatusCode::OK);
    // From elsewhere: one shared limit for all addresses.
    assert_eq!(
        attempt("192.0.2.7", "wrongwrong").await,
        StatusCode::UNAUTHORIZED
    );
    for ip in ["192.0.2.8", "192.0.2.9"] {
        assert_eq!(attempt(ip, PASSWORD).await, StatusCode::TOO_MANY_REQUESTS);
    }
    // Nor does a made-up username that looks like it means her at home.
    for _ in 0..3 {
        attempt_as("alice@192.0.2.1", "192.0.2.7", "wrongwrong").await;
    }
    // At home: limited too, but separately.
    assert_eq!(attempt("192.0.2.1", PASSWORD).await, StatusCode::OK);
    assert_eq!(
        attempt("192.0.2.1", "wrongwrong").await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        attempt("192.0.2.1", PASSWORD).await,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn a_password_change_ends_open_reset_links(db: PgPool) {
    let srv = spawn(db.clone()).await;
    let admin = srv.register("admin").await;
    let alice = srv.register("alice").await;
    let link: PasswordResetToken = srv
        .ok(
            Method::POST,
            &format!("/admin/users/{}/password-reset", alice.id),
            &admin.token,
            None,
            StatusCode::OK,
        )
        .await;
    let (s, _) = srv
        .call(
            Method::POST,
            "/users/@me/password",
            Some(&alice.token),
            Some(json!({ "current_password": PASSWORD, "new_password": "newpassword1" })),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, b) = srv
        .call(
            Method::POST,
            "/auth/password-reset",
            None,
            Some(json!({ "token": link.token, "new_password": "newpassword2" })),
        )
        .await;
    assert_eq!(
        (s, code_of(&b)),
        (StatusCode::BAD_REQUEST, Some("invalid_reset_token"))
    );
}

/// Two changes checked against the same old password: the second doesn't
/// overwrite the first.
#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn only_one_of_two_password_changes_wins(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let change = |new: &'static str| {
        srv.call(
            Method::POST,
            "/users/@me/password",
            Some(&alice.token),
            Some(json!({ "current_password": PASSWORD, "new_password": new })),
        )
    };
    let ((a, _), (b, _)) = tokio::join!(change("newpassword1"), change("newpassword2"));
    let mut both = [a, b];
    both.sort();
    assert_eq!(both, [StatusCode::NO_CONTENT, StatusCode::FORBIDDEN]);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn operators_cannot_reset_other_operators(db: PgPool) {
    let srv = spawn_with(db.clone(), |c| {
        c.admins = vec!["admin".to_owned(), "admin2".to_owned()];
    })
    .await;
    let admin = srv.register("admin").await;
    let other = srv.register("admin2").await;
    enable(&srv, &db, &other).await;
    let id = &other.id;
    for (method, path, body) in [
        (
            Method::POST,
            format!("/admin/users/{id}/password-reset"),
            None,
        ),
        (
            Method::PUT,
            format!("/admin/users/{id}/password"),
            Some(json!({ "password": "temporary1" })),
        ),
        (
            Method::DELETE,
            format!("/admin/users/{id}/two-factor"),
            None,
        ),
    ] {
        let (s, b) = srv.call(method, &path, Some(&admin.token), body).await;
        assert_eq!(
            (s, code_of(&b)),
            (StatusCode::BAD_REQUEST, Some("invalid_target")),
            "{path}"
        );
    }
    // Their session and two-factor authentication are untouched.
    let account: Account = srv
        .ok(
            Method::GET,
            "/users/@me/account",
            &other.token,
            None,
            StatusCode::OK,
        )
        .await;
    assert!(account.two_factor);
}
