//! Registration, login and token refresh.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{limits, LoginRequest, RefreshRequest, RegisterRequest, TokenResponse};
use rookla_proto::moderation::{
    RegistrationInfo, RegistrationMode, ResetPasswordRequest, ResetPasswordResponse,
};
use rookla_proto::user_id::validate_localpart;
use rookla_proto::Snowflake;
use sqlx::{AssertSqlSafe, Postgres, Transaction};
use time::OffsetDateTime;

use super::USER_COLUMNS;
use crate::auth::tokens::{
    hash_refresh_token, new_refresh_token, ACCESS_TOKEN_TTL, REFRESH_TOKEN_TTL,
};
use crate::auth::{password, ClientIp};
use crate::error::{validate_text, ApiError, ApiResult};
use crate::state::{db_id, sf, AppState, UserRow};

fn invalid_credentials() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "invalid_credentials",
        "wrong username or password",
    )
}

fn invalid_refresh_token() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "invalid_refresh_token",
        "refresh token is invalid or expired",
    )
}

pub(crate) fn account_suspended() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "account_suspended",
        "this account has been suspended by the server operators",
    )
}

pub(crate) fn validate_password(password: &str) -> ApiResult<()> {
    let len = password.chars().count();
    if !(limits::PASSWORD_MIN..=limits::PASSWORD_MAX).contains(&len) {
        return Err(ApiError::bad_request(
            "invalid_password",
            format!(
                "password must be {}-{} characters",
                limits::PASSWORD_MIN,
                limits::PASSWORD_MAX
            ),
        ));
    }
    Ok(())
}

fn username_taken() -> ApiError {
    ApiError::conflict("username_taken", "username is already taken")
}

fn operator_invite_required() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "operator_invite_required",
        "this name belongs to an operator: register it with an unused invite \
         made on the server (rookla-server invite)",
    )
}

pub async fn register(
    State(state): State<Arc<AppState>>,
    ClientIp(ip): ClientIp,
    Json(req): Json<RegisterRequest>,
) -> ApiResult<(StatusCode, Json<TokenResponse>)> {
    state.rate_limit(&format!("auth:{ip}"), state.config.limits.auth)?;
    let username = req.username.trim().to_owned();
    // Operator rights go by name, so in every mode these names need an
    // invite made on the server itself (`rookla-server invite`): otherwise
    // whoever registers first would run the server.
    let operator = state.is_admin_username(&username, None);
    let given = req
        .invite
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty() && code.len() <= 64)
        .map(str::to_owned);
    let invite = match state.config.registration {
        _ if operator => {
            let taken: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM users WHERE username = $1 AND home_server IS NULL)",
            )
            .bind(&username)
            .fetch_one(&state.db)
            .await?;
            if taken {
                return Err(username_taken());
            }
            Some(given.ok_or_else(operator_invite_required)?)
        }
        RegistrationMode::Open => None,
        RegistrationMode::Closed => {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "registration_closed",
                "registration is disabled on this server",
            ))
        }
        RegistrationMode::Invite => Some(given.ok_or_else(|| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                "registration_invite_required",
                "registration on this server needs an invite",
            )
        })?),
    };
    validate_localpart(&username)
        .map_err(|e| ApiError::bad_request("invalid_username", e.to_string()))?;
    validate_password(&req.password)?;
    let display_name = match req.display_name.as_deref() {
        Some(name) if !name.trim().is_empty() => {
            validate_text(name, limits::DISPLAY_NAME_MAX, "display_name")?
        }
        _ => username.clone(),
    };

    let hash = password::hash(req.password).await?;
    let user_id = state.ids.next();

    let mut tx = state.db.begin().await?;
    let mut invited_by = None;
    if let Some(code) = &invite {
        // Counted in the same transaction: a taken username doesn't use it up.
        // A member's invite only works while member invites are on and its
        // creator is neither suspended nor deleted.
        let used: Option<(Option<i64>,)> = sqlx::query_as(
            "UPDATE registration_invites r SET uses = uses + 1
             WHERE code = $1
               AND (NOT $2 OR (created_by IS NULL AND NOT by_member))
               AND (expires_at IS NULL OR expires_at > now())
               AND (max_uses IS NULL OR uses < max_uses)
               AND (NOT by_member OR (
                   (SELECT member_invites FROM server_settings)
                   AND EXISTS (SELECT 1 FROM users u WHERE u.id = r.created_by
                               AND u.suspended_at IS NULL AND u.deleted_at IS NULL)))
             RETURNING created_by",
        )
        .bind(code)
        .bind(operator)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((created_by,)) = used else {
            if operator {
                return Err(operator_invite_required());
            }
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "invalid_registration_invite",
                "the invite is invalid, expired or used up",
            ));
        };
        invited_by = created_by;
    }
    let inserted = sqlx::query(
        "INSERT INTO users (id, username, display_name, password_hash, invited_by)
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
    )
    .bind(db_id(user_id))
    .bind(&username)
    .bind(&display_name)
    .bind(&hash)
    .bind(invited_by)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(username_taken());
    }
    let tokens = issue_tokens(&state, &mut tx, user_id, state.ids.next()).await?;
    tx.commit().await?;
    state.guard.remember_address(user_id, ip);
    tracing::info!(%user_id, %username, "user registered");
    Ok((StatusCode::CREATED, Json(tokens)))
}

/// `GET /auth/registration`: whether and how accounts can be created.
pub async fn registration(State(state): State<Arc<AppState>>) -> ApiResult<Json<RegistrationInfo>> {
    let member_invites = state.config.registration == RegistrationMode::Invite
        && super::member_invites::settings(&state).await?.enabled;
    Ok(Json(RegistrationInfo {
        mode: state.config.registration,
        member_invites,
    }))
}

fn two_factor_required() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "two_factor_required",
        "enter a code from your authenticator app or a recovery code",
    )
}

fn password_change_required() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "password_change_required",
        "an operator set a temporary password: choose a new one",
    )
}

const LOGIN_SELECT: &str = "SELECT id, password_hash, suspended_at IS NOT NULL AS suspended,
            totp_secret IS NOT NULL AS two_factor, must_change_password
     FROM users";

#[derive(sqlx::FromRow)]
struct LoginRow {
    id: i64,
    password_hash: Option<String>,
    suspended: bool,
    two_factor: bool,
    must_change_password: bool,
}

/// `POST /auth/login`. After the password, accounts with two-factor
/// authentication need `two_factor_code`, and a temporary password set by
/// an operator must be replaced via `new_password`. The password change is
/// asked for first, so a TOTP code isn't spent on a request that fails.
pub async fn login(
    State(state): State<Arc<AppState>>,
    ClientIp(ip): ClientIp,
    Json(req): Json<LoginRequest>,
) -> ApiResult<Json<TokenResponse>> {
    state.rate_limit(&format!("login-ip:{ip}"), state.config.limits.auth)?;
    // Also per account name, whether it exists or not (so the limit
    // doesn't reveal that), against guessing from many addresses.
    let username = req.username.trim();
    if username.is_empty() || username.len() > 64 {
        return Err(invalid_credentials());
    }
    let row: Option<LoginRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{LOGIN_SELECT} WHERE username = $1 AND home_server IS NULL"
    )))
    .bind(username)
    .fetch_optional(&state.db)
    .await?;
    // Addresses the account is in use at have a limit of their own, so
    // strangers trying its password can't keep its owner out.
    let limit = match &row {
        Some(r) if state.guard.knows_address(sf(r.id), ip) => format!("login:{username}@{ip}"),
        _ => format!("login:{username}"),
    };
    state.rate_limit(&limit, state.config.limits.login)?;

    let stored = row.as_ref().and_then(|r| r.password_hash.clone());
    // Always run the hash check, even for unknown users (timing safety).
    let ok = password::verify(req.password.clone(), stored).await?;
    let row = match (ok, row) {
        (true, Some(row)) => row,
        _ => return Err(invalid_credentials()),
    };
    let user_id = sf(row.id);
    // Only revealed after a correct password.
    if row.suspended {
        return Err(account_suspended());
    }
    let new_hash = if row.must_change_password {
        let Some(new_password) = req.new_password.filter(|p| !p.is_empty()) else {
            return Err(password_change_required());
        };
        validate_password(&new_password)?;
        if new_password == req.password {
            return Err(ApiError::bad_request(
                "password_unchanged",
                "choose a password different from the temporary one",
            ));
        }
        Some(new_password)
    } else {
        None
    };
    let code = if row.two_factor {
        let Some(code) = req
            .two_factor_code
            .as_deref()
            .filter(|c| !c.trim().is_empty())
        else {
            return Err(two_factor_required());
        };
        Some(code)
    } else {
        None
    };
    let new_hash = match new_hash {
        Some(p) => Some(password::hash(p).await?),
        None => None,
    };

    let mut tx = state.db.begin().await?;
    // The code is used up only if the session is created too.
    if let Some(code) = code {
        super::two_factor::verify_code(&state, &mut tx, user_id, code).await?;
    }
    // Everything above was checked without a lock. A password change, reset,
    // suspension or 2FA activation since then has ended all sessions, and
    // this one must not slip through behind it. (Not before `verify_code`,
    // which updates the same row on another connection.)
    super::account::lock_sessions(&mut tx, user_id).await?;
    let now: LoginRow = sqlx::query_as(AssertSqlSafe(format!("{LOGIN_SELECT} WHERE id = $1")))
        .bind(row.id)
        .fetch_one(&mut *tx)
        .await?;
    if now.password_hash != row.password_hash {
        return Err(invalid_credentials());
    }
    if now.suspended {
        return Err(account_suspended());
    }
    if now.two_factor && !row.two_factor {
        return Err(two_factor_required());
    }
    if let Some(hash) = new_hash {
        sqlx::query(
            "UPDATE users SET password_hash = $2, must_change_password = false WHERE id = $1",
        )
        .bind(row.id)
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
        tracing::info!(%user_id, "temporary password replaced");
    }
    let tokens = issue_tokens(&state, &mut tx, user_id, state.ids.next()).await?;
    tx.commit().await?;
    state.guard.remember_address(user_id, ip);
    Ok(Json(tokens))
}

/// `POST /auth/password-reset`: sets a new password with a token an
/// operator created, and signs out every session. Two-factor
/// authentication stays on; the client logs in normally afterwards.
pub async fn reset_password(
    State(state): State<Arc<AppState>>,
    ClientIp(ip): ClientIp,
    Json(req): Json<ResetPasswordRequest>,
) -> ApiResult<Json<ResetPasswordResponse>> {
    state.rate_limit(&format!("auth:{ip}"), state.config.limits.auth)?;
    let invalid = || {
        ApiError::bad_request(
            "invalid_reset_token",
            "the reset link is invalid, expired or already used",
        )
    };
    validate_password(&req.new_password)?;
    let token_hash = hash_refresh_token(req.token.trim());
    let hash = password::hash(req.new_password).await?;

    let mut tx = state.db.begin().await?;
    let row: Option<(i64, OffsetDateTime)> = sqlx::query_as(
        "DELETE FROM password_resets WHERE token_hash = $1 RETURNING user_id, expires_at",
    )
    .bind(&token_hash)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((user_id, expires_at)) = row else {
        return Err(invalid());
    };
    if expires_at < OffsetDateTime::now_utc() {
        // Commit, so the expired token is gone.
        tx.commit().await?;
        return Err(invalid());
    }
    let username: Option<String> = sqlx::query_scalar(
        "UPDATE users SET password_hash = $2, must_change_password = false
         WHERE id = $1 AND home_server IS NULL AND deleted_at IS NULL
         RETURNING username",
    )
    .bind(user_id)
    .bind(&hash)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(username) = username else {
        return Err(invalid());
    };
    let revoked = super::account::delete_other_sessions(&mut tx, sf(user_id), None).await?;
    tx.commit().await?;
    state
        .guard
        .revoke_sessions(sf(user_id), revoked.into_iter().map(sf), None);
    tracing::info!(user_id, "password reset with an operator's link");
    Ok(Json(ResetPasswordResponse { username }))
}

#[derive(sqlx::FromRow)]
struct RefreshRow {
    user_id: i64,
    family_id: i64,
    expires_at: OffsetDateTime,
    used_at: Option<OffsetDateTime>,
}

pub async fn refresh(
    State(state): State<Arc<AppState>>,
    ClientIp(ip): ClientIp,
    Json(req): Json<RefreshRequest>,
) -> ApiResult<Json<TokenResponse>> {
    state.rate_limit(&format!("refresh:{ip}"), state.config.limits.refresh)?;
    let hash = hash_refresh_token(&req.refresh_token);
    let mut tx = state.db.begin().await?;
    // The user's session lock comes before the token's row lock, in the
    // same order as session deletions (see `account::lock_sessions`).
    let owner: Option<i64> =
        sqlx::query_scalar("SELECT user_id FROM refresh_tokens WHERE token_hash = $1")
            .bind(&hash)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(owner) = owner else {
        return Err(invalid_refresh_token());
    };
    super::account::lock_sessions(&mut tx, sf(owner)).await?;
    let row: Option<RefreshRow> = sqlx::query_as(
        "SELECT user_id, family_id, expires_at, used_at FROM refresh_tokens
             WHERE token_hash = $1 FOR UPDATE",
    )
    .bind(&hash)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(RefreshRow {
        user_id,
        family_id,
        expires_at,
        used_at,
    }) = row
    else {
        return Err(invalid_refresh_token());
    };

    // Expiry comes first: an expired token is inert, so a stolen old copy
    // must not be able to end the live session through reuse detection.
    if expires_at < OffsetDateTime::now_utc() {
        return Err(invalid_refresh_token());
    }
    if used_at.is_some() {
        // A rotated token was presented again: someone else has a copy.
        // Revoke the whole family so both parties must log in again.
        sqlx::query("DELETE FROM refresh_tokens WHERE family_id = $1")
            .bind(family_id)
            .execute(&mut *tx)
            .await?;
        crate::guard::persist_revoked(&mut tx, &[family_id]).await?;
        tx.commit().await?;
        tracing::warn!(user_id, "refresh token reuse detected, family revoked");
        state.guard.revoke_session(sf(user_id), sf(family_id));
        return Err(invalid_refresh_token());
    }
    if state.guard.is_suspended(sf(user_id)) {
        return Err(account_suspended());
    }

    sqlx::query("UPDATE refresh_tokens SET used_at = now() WHERE token_hash = $1")
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
    let tokens = issue_tokens(&state, &mut tx, sf(user_id), sf(family_id)).await?;
    tx.commit().await?;
    state.guard.remember_address(sf(user_id), ip);
    Ok(Json(tokens))
}

/// Deletes expired refresh tokens (rotated ones stay until then for reuse
/// detection), expired password reset tokens and finished revocations.
pub async fn purge_expired(state: &AppState) -> ApiResult<u64> {
    let tokens = sqlx::query("DELETE FROM refresh_tokens WHERE expires_at < now()")
        .execute(&state.db)
        .await?;
    let resets = sqlx::query("DELETE FROM password_resets WHERE expires_at < now()")
        .execute(&state.db)
        .await?;
    let revoked = sqlx::query("DELETE FROM revoked_sessions WHERE expires_at < now()")
        .execute(&state.db)
        .await?;
    let devices = crate::push::purge_stale(&state.db).await?;
    let nonces = super::messages::forget_nonces(state).await?;
    tracing::debug!(nonces, "forgot message nonces");
    Ok(tokens.rows_affected() + resets.rows_affected() + revoked.rows_affected() + devices)
}

/// Runs [`purge_expired`] every few hours.
pub fn spawn_background(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(6 * 60 * 60));
        loop {
            tick.tick().await;
            match purge_expired(&state).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(removed = n, "removed expired auth tokens"),
                Err(e) => tracing::warn!(error = %e.message, "auth token cleanup failed"),
            }
        }
    });
}

pub async fn logout(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RefreshRequest>,
) -> ApiResult<StatusCode> {
    let hash = hash_refresh_token(&req.refresh_token);
    let mut tx = state.db.begin().await?;
    let owner: Option<i64> =
        sqlx::query_scalar("SELECT user_id FROM refresh_tokens WHERE token_hash = $1")
            .bind(&hash)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(owner) = owner else {
        return Ok(StatusCode::NO_CONTENT);
    };
    super::account::lock_sessions(&mut tx, sf(owner)).await?;
    let revoked: Vec<(i64, i64)> = sqlx::query_as(
        "DELETE FROM refresh_tokens WHERE family_id =
            (SELECT family_id FROM refresh_tokens WHERE token_hash = $1)
         RETURNING user_id, family_id",
    )
    .bind(&hash)
    .fetch_all(&mut *tx)
    .await?;
    if let Some((_, family_id)) = revoked.first() {
        crate::guard::persist_revoked(&mut tx, &[*family_id]).await?;
    }
    tx.commit().await?;
    // Reject the session's access tokens and close its gateway connections.
    if let Some((user_id, family_id)) = revoked.first() {
        state.guard.revoke_session(sf(*user_id), sf(*family_id));
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn issue_tokens(
    state: &AppState,
    tx: &mut Transaction<'_, Postgres>,
    user_id: Snowflake,
    family_id: Snowflake,
) -> ApiResult<TokenResponse> {
    let (refresh_token, hash) = new_refresh_token()?;
    let expires_at = OffsetDateTime::now_utc() + REFRESH_TOKEN_TTL;
    sqlx::query(
        "INSERT INTO refresh_tokens (token_hash, user_id, family_id, expires_at)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(&hash)
    .bind(db_id(user_id))
    .bind(db_id(family_id))
    .bind(expires_at)
    .execute(&mut **tx)
    .await?;

    let row: UserRow = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {USER_COLUMNS} FROM users WHERE id = $1"
    )))
    .bind(db_id(user_id))
    .fetch_one(&mut **tx)
    .await?;
    Ok(TokenResponse {
        access_token: state.tokens.issue_session_access(user_id, family_id)?,
        refresh_token,
        expires_in: ACCESS_TOKEN_TTL.as_secs(),
        user: state.user_from_row(row),
    })
}
