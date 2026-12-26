//! Two-factor authentication of the user's own account: TOTP setup,
//! recovery codes, and the code check the login uses.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::moderation::{RecoveryCodes, TwoFactorRequest, TwoFactorSetup};
use rookla_proto::Snowflake;
use sqlx::{Postgres, Transaction};
use time::OffsetDateTime;

use super::account::{check_password, require_local};
use crate::auth::{totp, AuthSession, AuthUser};
use crate::error::{ApiError, ApiResult};
use crate::state::{db_id, sf, AppState};

pub(crate) fn invalid_code() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "invalid_two_factor_code",
        "the two-factor code is wrong or was already used",
    )
}

fn now_step() -> i64 {
    totp::step_at(OffsetDateTime::now_utc().unix_timestamp())
}

/// Wrong codes allowed before the account's codes are locked.
pub(crate) const MAX_FAILURES: i32 = 5;

/// Takes one attempt from the user's allowance before a code is checked,
/// so parallel requests can't exceed it. The attempt that uses up the
/// allowance locks further codes for 15 minutes, doubling with each
/// lockout up to a day, until a correct code resets it. Kept in the
/// database, so it holds across restarts and with rate limiting off.
///
/// Call it before the transaction that uses the code: the attempt counts
/// whatever becomes of that, and a request must not hold one connection
/// while it waits for another.
pub(crate) async fn take_attempt(state: &AppState, user: Snowflake, code: &str) -> ApiResult<()> {
    valid_length(code)?;
    let taken = sqlx::query(
        "UPDATE users SET
             two_factor_failures = CASE WHEN two_factor_failures + 1 >= $2 THEN 0
                                        ELSE two_factor_failures + 1 END,
             two_factor_lockouts = two_factor_lockouts
                 + CASE WHEN two_factor_failures + 1 >= $2 THEN 1 ELSE 0 END,
             two_factor_locked_until = CASE WHEN two_factor_failures + 1 >= $2
                 THEN now() + LEAST(interval '15 minutes'
                                    * power(2, LEAST(two_factor_lockouts, 7)),
                                    interval '24 hours')
                 ELSE two_factor_locked_until END
         WHERE id = $1
           AND (two_factor_locked_until IS NULL OR two_factor_locked_until <= now())",
    )
    .bind(db_id(user))
    .bind(MAX_FAILURES)
    .execute(&state.db)
    .await?;
    if taken.rows_affected() > 0 {
        return Ok(());
    }
    let until: Option<OffsetDateTime> =
        sqlx::query_scalar("SELECT two_factor_locked_until FROM users WHERE id = $1")
            .bind(db_id(user))
            .fetch_optional(&state.db)
            .await?
            .flatten();
    let wait = until
        .map(|u| (u - OffsetDateTime::now_utc()).whole_seconds().max(1))
        .unwrap_or(1);
    Err(ApiError::rate_limited(std::time::Duration::from_secs(
        wait.unsigned_abs(),
    )))
}

/// A correct code restores the full allowance.
async fn reset_attempts(tx: &mut Transaction<'_, Postgres>, user: Snowflake) -> ApiResult<()> {
    sqlx::query(
        "UPDATE users SET two_factor_failures = 0, two_factor_lockouts = 0,
                two_factor_locked_until = NULL
         WHERE id = $1",
    )
    .bind(db_id(user))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn valid_length(code: &str) -> ApiResult<&str> {
    let code = code.trim();
    if code.is_empty() || code.len() > 64 {
        return Err(invalid_code());
    }
    Ok(code)
}

/// Checks a TOTP or recovery code of a user with two-factor authentication
/// and uses it up. A code has only six digits, so wrong ones lock the
/// account's codes: the caller calls [`take_attempt`] first.
///
/// The code is used up in `tx`, so it stays valid if the caller's change
/// (e.g. creating the session) fails.
pub(crate) async fn verify_code(
    tx: &mut Transaction<'_, Postgres>,
    user: Snowflake,
    code: &str,
) -> ApiResult<()> {
    check_code(tx, user, valid_length(code)?).await?;
    reset_attempts(tx, user).await
}

async fn check_code(
    tx: &mut Transaction<'_, Postgres>,
    user: Snowflake,
    code: &str,
) -> ApiResult<()> {
    if totp::is_totp_format(code) {
        let row: Option<(Option<Vec<u8>>, Option<i64>)> =
            sqlx::query_as("SELECT totp_secret, totp_last_step FROM users WHERE id = $1")
                .bind(db_id(user))
                .fetch_optional(&mut **tx)
                .await?;
        let Some((Some(secret), last)) = row else {
            return Err(invalid_code());
        };
        let step = totp::verify(&secret, code, now_step(), last).ok_or_else(invalid_code)?;
        // Conditional, so two concurrent logins can't both use one code.
        let claimed = sqlx::query(
            "UPDATE users SET totp_last_step = $2
             WHERE id = $1 AND (totp_last_step IS NULL OR totp_last_step < $2)",
        )
        .bind(db_id(user))
        .bind(step)
        .execute(&mut **tx)
        .await?;
        if claimed.rows_affected() == 0 {
            return Err(invalid_code());
        }
    } else {
        let used = sqlx::query(
            "DELETE FROM recovery_codes WHERE user_id = $1 AND code_hash = $2
               AND EXISTS (SELECT 1 FROM users WHERE id = $1 AND totp_secret IS NOT NULL)",
        )
        .bind(db_id(user))
        .bind(totp::hash_recovery_code(code))
        .execute(&mut **tx)
        .await?;
        if used.rows_affected() == 0 {
            return Err(invalid_code());
        }
        tracing::info!(user_id = %user, "recovery code used");
    }
    Ok(())
}

pub(crate) async fn is_enabled(state: &AppState, user: Snowflake) -> ApiResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT totp_secret IS NOT NULL FROM users WHERE id = $1")
            .bind(db_id(user))
            .fetch_optional(&state.db)
            .await?
            .unwrap_or(false),
    )
}

/// Turns two-factor authentication off and forgets its secrets.
pub(crate) async fn clear(tx: &mut Transaction<'_, Postgres>, user: Snowflake) -> ApiResult<()> {
    sqlx::query(
        "UPDATE users SET totp_secret = NULL, totp_pending_secret = NULL, totp_last_step = NULL,
                two_factor_failures = 0, two_factor_lockouts = 0,
                two_factor_locked_until = NULL
         WHERE id = $1",
    )
    .bind(db_id(user))
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1")
        .bind(db_id(user))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Replaces the user's recovery codes and returns the new ones.
async fn new_recovery_codes(
    tx: &mut Transaction<'_, Postgres>,
    user: Snowflake,
) -> ApiResult<RecoveryCodes> {
    let codes = totp::generate_recovery_codes()?;
    sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1")
        .bind(db_id(user))
        .execute(&mut **tx)
        .await?;
    let hashes: Vec<Vec<u8>> = codes.iter().map(|c| totp::hash_recovery_code(c)).collect();
    sqlx::query(
        "INSERT INTO recovery_codes (user_id, code_hash)
         SELECT $1, h FROM unnest($2::BYTEA[]) AS h ON CONFLICT DO NOTHING",
    )
    .bind(db_id(user))
    .bind(&hashes)
    .execute(&mut **tx)
    .await?;
    Ok(RecoveryCodes { codes })
}

fn already_enabled() -> ApiError {
    ApiError::conflict(
        "two_factor_enabled",
        "two-factor authentication is already on",
    )
}

fn not_enabled() -> ApiError {
    ApiError::bad_request("two_factor_disabled", "two-factor authentication is off")
}

/// `POST /users/@me/two-factor/setup`: a new secret to scan; it becomes
/// active with `enable`.
pub async fn setup(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<TwoFactorSetup>> {
    require_local(&state, me).await?;
    if is_enabled(&state, me).await? {
        return Err(already_enabled());
    }
    let secret = totp::generate_secret()?;
    let username: String = sqlx::query_scalar(
        "UPDATE users SET totp_pending_secret = $2 WHERE id = $1 RETURNING username",
    )
    .bind(db_id(me))
    .bind(&secret)
    .fetch_one(&state.db)
    .await?;
    let server = &state.config.server_name;
    Ok(Json(TwoFactorSetup {
        secret: totp::base32(&secret),
        uri: totp::uri(server, &format!("{username}@{server}"), &secret),
    }))
}

/// `POST /users/@me/two-factor/enable`: activates the secret from `setup`
/// after a code from it proves the app has it, and signs out every other
/// session.
pub async fn enable(
    State(state): State<Arc<AppState>>,
    session: AuthSession,
    Json(req): Json<TwoFactorRequest>,
) -> ApiResult<Json<RecoveryCodes>> {
    let me = session.user;
    require_local(&state, me).await?;
    check_password(&state, me, req.password).await?;
    state.rate_limit(&format!("2fa:{me}"), state.config.limits.auth)?;
    let (active, pending): (Option<Vec<u8>>, Option<Vec<u8>>) =
        sqlx::query_as("SELECT totp_secret, totp_pending_secret FROM users WHERE id = $1")
            .bind(db_id(me))
            .fetch_one(&state.db)
            .await?;
    if active.is_some() {
        return Err(already_enabled());
    }
    let Some(secret) = pending else {
        return Err(ApiError::bad_request(
            "two_factor_setup_missing",
            "start the two-factor setup first",
        ));
    };
    let step = totp::verify(&secret, &req.code, now_step(), None).ok_or_else(invalid_code)?;

    let mut tx = state.db.begin().await?;
    let updated = sqlx::query(
        "UPDATE users SET totp_secret = totp_pending_secret, totp_pending_secret = NULL,
                totp_last_step = $2
         WHERE id = $1 AND totp_secret IS NULL AND totp_pending_secret = $3",
    )
    .bind(db_id(me))
    .bind(step)
    .bind(&secret)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(already_enabled());
    }
    let codes = new_recovery_codes(&mut tx, me).await?;
    let revoked = super::account::delete_other_sessions(&mut tx, me, session.session).await?;
    tx.commit().await?;
    state
        .guard
        .revoke_sessions(me, revoked.into_iter().map(sf), session.session);
    tracing::info!(user_id = %me, "two-factor authentication enabled");
    Ok(Json(codes))
}

/// `POST /users/@me/two-factor/disable`
pub async fn disable(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<TwoFactorRequest>,
) -> ApiResult<StatusCode> {
    require_local(&state, me).await?;
    check_password(&state, me, req.password).await?;
    if !is_enabled(&state, me).await? {
        return Err(not_enabled());
    }
    take_attempt(&state, me, &req.code).await?;
    let mut tx = state.db.begin().await?;
    verify_code(&mut tx, me, &req.code).await?;
    clear(&mut tx, me).await?;
    tx.commit().await?;
    tracing::info!(user_id = %me, "two-factor authentication disabled");
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /users/@me/two-factor/recovery-codes`: replaces all recovery codes.
pub async fn regenerate_recovery_codes(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<TwoFactorRequest>,
) -> ApiResult<Json<RecoveryCodes>> {
    require_local(&state, me).await?;
    check_password(&state, me, req.password).await?;
    if !is_enabled(&state, me).await? {
        return Err(not_enabled());
    }
    take_attempt(&state, me, &req.code).await?;
    let mut tx = state.db.begin().await?;
    verify_code(&mut tx, me, &req.code).await?;
    let codes = new_recovery_codes(&mut tx, me).await?;
    tx.commit().await?;
    Ok(Json(codes))
}
