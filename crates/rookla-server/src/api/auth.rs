//! Registration, login and token refresh.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{limits, LoginRequest, RefreshRequest, RegisterRequest, TokenResponse};
use rookla_proto::moderation::{RegistrationInfo, RegistrationMode};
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

pub async fn register(
    State(state): State<Arc<AppState>>,
    ClientIp(ip): ClientIp,
    Json(req): Json<RegisterRequest>,
) -> ApiResult<(StatusCode, Json<TokenResponse>)> {
    state.rate_limit(&format!("auth:{ip}"), state.config.limits.auth)?;
    let invite = match state.config.registration {
        RegistrationMode::Open => None,
        RegistrationMode::Closed => {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "registration_closed",
                "registration is disabled on this server",
            ))
        }
        RegistrationMode::Invite => match req.invite.as_deref().map(str::trim) {
            Some(code) if !code.is_empty() && code.len() <= 64 => Some(code.to_owned()),
            _ => {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "registration_invite_required",
                    "registration on this server needs an invite",
                ))
            }
        },
    };
    let username = req.username.trim().to_owned();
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
    if let Some(code) = &invite {
        // Counted in the same transaction: a taken username doesn't use it up.
        let used = sqlx::query(
            "UPDATE registration_invites SET uses = uses + 1
             WHERE code = $1
               AND (expires_at IS NULL OR expires_at > now())
               AND (max_uses IS NULL OR uses < max_uses)",
        )
        .bind(code)
        .execute(&mut *tx)
        .await?;
        if used.rows_affected() == 0 {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "invalid_registration_invite",
                "the invite is invalid, expired or used up",
            ));
        }
    }
    let inserted = sqlx::query(
        "INSERT INTO users (id, username, display_name, password_hash)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(db_id(user_id))
    .bind(&username)
    .bind(&display_name)
    .bind(&hash)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(ApiError::conflict(
            "username_taken",
            "username is already taken",
        ));
    }
    let tokens = issue_tokens(&state, &mut tx, user_id, state.ids.next()).await?;
    tx.commit().await?;
    tracing::info!(%user_id, %username, "user registered");
    Ok((StatusCode::CREATED, Json(tokens)))
}

/// `GET /auth/registration`: whether and how accounts can be created.
pub async fn registration(State(state): State<Arc<AppState>>) -> Json<RegistrationInfo> {
    Json(RegistrationInfo {
        mode: state.config.registration,
    })
}

pub async fn login(
    State(state): State<Arc<AppState>>,
    ClientIp(ip): ClientIp,
    Json(req): Json<LoginRequest>,
) -> ApiResult<Json<TokenResponse>> {
    state.rate_limit(&format!("auth:{ip}"), state.config.limits.auth)?;
    let row: Option<(i64, Option<String>, bool)> = sqlx::query_as(
        "SELECT id, password_hash, suspended_at IS NOT NULL
         FROM users WHERE username = $1 AND home_server IS NULL",
    )
    .bind(req.username.trim())
    .fetch_optional(&state.db)
    .await?;

    let (user_id, stored, suspended) = match row {
        Some((id, hash, suspended)) => (Some(sf(id)), hash, suspended),
        None => (None, None, false),
    };
    // Always run the hash check, even for unknown users (timing safety).
    let ok = password::verify(req.password, stored).await?;
    let user_id = match (ok, user_id) {
        (true, Some(id)) => id,
        _ => return Err(invalid_credentials()),
    };
    // Only revealed after a correct password.
    if suspended {
        return Err(account_suspended());
    }

    let mut tx = state.db.begin().await?;
    let tokens = issue_tokens(&state, &mut tx, user_id, state.ids.next()).await?;
    tx.commit().await?;
    Ok(Json(tokens))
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
    state.rate_limit(&format!("auth:{ip}"), state.config.limits.auth)?;
    let hash = hash_refresh_token(&req.refresh_token);
    let mut tx = state.db.begin().await?;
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

    if used_at.is_some() {
        // A rotated token was presented again: someone else has a copy.
        // Revoke the whole family so both parties must log in again.
        sqlx::query("DELETE FROM refresh_tokens WHERE family_id = $1")
            .bind(family_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        tracing::warn!(user_id, "refresh token reuse detected, family revoked");
        state.guard.revoke_session(sf(user_id), sf(family_id));
        return Err(invalid_refresh_token());
    }
    if expires_at < OffsetDateTime::now_utc() {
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
    Ok(Json(tokens))
}

pub async fn logout(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RefreshRequest>,
) -> ApiResult<StatusCode> {
    let revoked: Vec<(i64, i64)> = sqlx::query_as(
        "DELETE FROM refresh_tokens WHERE family_id =
            (SELECT family_id FROM refresh_tokens WHERE token_hash = $1)
         RETURNING user_id, family_id",
    )
    .bind(hash_refresh_token(&req.refresh_token))
    .fetch_all(&state.db)
    .await?;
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
