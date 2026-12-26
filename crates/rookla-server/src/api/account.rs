//! The user's own account: profile, password, operator status.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{limits, User};
use rookla_proto::moderation::{Account, ChangePasswordRequest, UpdateMeRequest};
use rookla_proto::Snowflake;
use sqlx::{AssertSqlSafe, Postgres, Transaction};

use super::auth::validate_password;
use super::{load_user, USER_COLUMNS};
use crate::auth::{password, AuthSession, AuthUser};
use crate::error::{validate_text, ApiError, ApiResult};
use crate::state::{db_id, sf, AppState, UserRow};

/// Remote users' profile and password live at their home server.
pub(crate) async fn require_local(state: &AppState, user: Snowflake) -> ApiResult<()> {
    let home: Option<Option<String>> =
        sqlx::query_scalar("SELECT home_server FROM users WHERE id = $1")
            .bind(db_id(user))
            .fetch_optional(&state.db)
            .await?;
    match home {
        Some(None) => Ok(()),
        Some(Some(_)) => Err(ApiError::bad_request(
            "remote_user",
            "manage this account at its home server",
        )),
        None => Err(ApiError::not_found("user")),
    }
}

/// `GET /users/@me/account`
pub async fn account(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<Account>> {
    let row: UserRow = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {USER_COLUMNS} FROM users WHERE id = $1"
    )))
    .bind(db_id(me))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("user"))?;
    let is_admin = state.is_admin_username(&row.username, row.home_server.as_deref());
    let (two_factor, codes_left): (bool, i64) = sqlx::query_as(
        "SELECT totp_secret IS NOT NULL,
                (SELECT count(*) FROM recovery_codes WHERE user_id = $1)
         FROM users WHERE id = $1",
    )
    .bind(db_id(me))
    .fetch_one(&state.db)
    .await?;
    Ok(Json(Account {
        user: state.user_from_row(row),
        is_admin,
        two_factor,
        recovery_codes_left: if two_factor {
            codes_left.clamp(0, i64::from(u32::MAX)) as u32
        } else {
            0
        },
    }))
}

/// `PATCH /users/@me`
pub async fn update_me(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<UpdateMeRequest>,
) -> ApiResult<Json<User>> {
    require_local(&state, me).await?;
    if let Some(name) = req.display_name.as_deref() {
        let name = validate_text(name, limits::DISPLAY_NAME_MAX, "display_name")?;
        let mut tx = state.db.begin().await?;
        sqlx::query("UPDATE users SET display_name = $2 WHERE id = $1")
            .bind(db_id(me))
            .bind(name)
            .execute(&mut *tx)
            .await?;
        let queued = crate::federation::queue_profile(&mut tx, &state, me).await?;
        tx.commit().await?;
        super::users::profile_changed(&state, me, queued).await?;
    }
    Ok(Json(load_user(&state, me).await?))
}

/// Checks the user's own password, rate limited against brute force.
pub(crate) async fn check_password(
    state: &AppState,
    user: Snowflake,
    given: String,
) -> ApiResult<String> {
    state.rate_limit(&format!("password:{user}"), state.config.limits.auth)?;
    let stored: Option<String> =
        sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1 AND home_server IS NULL")
            .bind(db_id(user))
            .fetch_optional(&state.db)
            .await?
            .flatten();
    match stored {
        Some(hash) if password::verify(given, Some(hash.clone())).await? => Ok(hash),
        _ => Err(wrong_password()),
    }
}

fn wrong_password() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "invalid_credentials",
        "the current password is wrong",
    )
}

/// Serializes changes to a user's sessions: refresh-token rotation and the
/// deletion of sessions both take this lock first. Otherwise a deletion
/// running while a refresh holds the old token could miss the successor the
/// refresh inserts, and the revoked session would live on. `NO KEY UPDATE`
/// doesn't block rows that merely reference the user.
pub(crate) async fn lock_sessions(
    tx: &mut Transaction<'_, Postgres>,
    user: Snowflake,
) -> ApiResult<()> {
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
        .bind(db_id(user))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Deletes the refresh tokens of every session but `keep` and returns the
/// revoked session ids, for [`crate::guard::Guard::revoke_sessions`] after
/// the commit.
pub(crate) async fn delete_other_sessions(
    tx: &mut Transaction<'_, Postgres>,
    user: Snowflake,
    keep: Option<Snowflake>,
) -> ApiResult<Vec<i64>> {
    lock_sessions(tx, user).await?;
    let mut revoked: Vec<i64> = sqlx::query_scalar(
        "DELETE FROM refresh_tokens WHERE user_id = $1 AND family_id IS DISTINCT FROM $2
         RETURNING family_id",
    )
    .bind(db_id(user))
    .bind(keep.map(db_id))
    .fetch_all(&mut **tx)
    .await?;
    revoked.sort_unstable();
    revoked.dedup();
    crate::guard::persist_revoked(tx, &revoked).await?;
    Ok(revoked)
}

/// `POST /users/@me/password`: changes the password and signs out every
/// other session.
pub async fn change_password(
    State(state): State<Arc<AppState>>,
    session: AuthSession,
    Json(req): Json<ChangePasswordRequest>,
) -> ApiResult<StatusCode> {
    let me = session.user;
    require_local(&state, me).await?;
    validate_password(&req.new_password)?;
    let checked = check_password(&state, me, req.current_password).await?;
    let hash = password::hash(req.new_password).await?;

    let mut tx = state.db.begin().await?;
    // A reset or another change since the check ended this session and wins.
    let changed = sqlx::query(
        "UPDATE users SET password_hash = $2, must_change_password = false
         WHERE id = $1 AND password_hash = $3",
    )
    .bind(db_id(me))
    .bind(&hash)
    .bind(&checked)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(wrong_password());
    }
    // A reset link still around belongs to the old password.
    sqlx::query("DELETE FROM password_resets WHERE user_id = $1")
        .bind(db_id(me))
        .execute(&mut *tx)
        .await?;
    let revoked = delete_other_sessions(&mut tx, me, session.session).await?;
    tx.commit().await?;

    state
        .guard
        .revoke_sessions(me, revoked.into_iter().map(sf), session.session);
    tracing::info!(user_id = %me, "password changed, other sessions revoked");
    Ok(StatusCode::NO_CONTENT)
}
