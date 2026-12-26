//! Member invites: while registration is invite-only, operators can let
//! members create single-use registration invites. Each account remembers
//! whose invite created it (`users.invited_by`), so operators see the
//! invite tree and can suspend a whole branch at once.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::moderation::{
    limits, BranchSuspension, CreateMemberInviteRequest, InviteTreeEntry, MemberInviteSettings,
    MyRegistrationInvites, RegistrationInvite, RegistrationMode, SuspendRequest,
};
use rookla_proto::Snowflake;
use sqlx::AssertSqlSafe;
use time::OffsetDateTime;

use super::admin::{
    fetch_admin_user, new_registration_invite_code, require_admin, suspend_accounts,
    to_registration_invite, RegistrationInviteRow, REGISTRATION_INVITE_SELECT,
};
use crate::audit::{operator, record_operator};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::state::{db_id, sf, AppState, UserRow};

/// Lifetime of a member's invite when the request names none (7 days).
const DEFAULT_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;

/// The operators' setting (`server_settings`).
pub async fn settings(state: &AppState) -> ApiResult<MemberInviteSettings> {
    let (enabled, max_open): (bool, i32) =
        sqlx::query_as("SELECT member_invites, member_invite_limit FROM server_settings")
            .fetch_one(&state.db)
            .await?;
    Ok(MemberInviteSettings {
        enabled,
        max_open: max_open.max(0) as u32,
    })
}

fn disabled() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "member_invites_disabled",
        "members can't invite people to this server",
    )
}

/// The setting, if `user` may create invites now: registration is
/// invite-only, member invites are on and the account is a local one.
async fn allowed(state: &AppState, user: Snowflake) -> ApiResult<MemberInviteSettings> {
    if state.config.registration != RegistrationMode::Invite {
        return Err(disabled());
    }
    let settings = settings(state).await?;
    let local: Option<bool> = sqlx::query_scalar(
        "SELECT home_server IS NULL AND deleted_at IS NULL FROM users WHERE id = $1",
    )
    .bind(db_id(user))
    .fetch_optional(&state.db)
    .await?;
    if !settings.enabled || local != Some(true) {
        return Err(disabled());
    }
    Ok(settings)
}

const USABLE: &str = "(r.expires_at IS NULL OR r.expires_at > now())
     AND (r.max_uses IS NULL OR r.uses < r.max_uses)";

/// Whether the invite `r` works now, besides [`USABLE`]: a member's only
/// does while member invites are on and its creator is neither suspended
/// nor deleted.
pub const ACTIVE: &str = "(NOT r.by_member OR (
         (SELECT member_invites FROM server_settings)
         AND EXISTS (SELECT 1 FROM users c WHERE c.id = r.created_by
                     AND c.suspended_at IS NULL AND c.deleted_at IS NULL)))";

async fn my_invites(state: &AppState, me: Snowflake) -> ApiResult<Vec<RegistrationInvite>> {
    let rows: Vec<RegistrationInviteRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{REGISTRATION_INVITE_SELECT}
         WHERE r.created_by = $1 AND r.by_member AND {USABLE}
         ORDER BY r.created_at DESC"
    )))
    .bind(db_id(me))
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| to_registration_invite(state, r))
        .collect())
}

/// `GET /registration-invites`: the caller's open invites and the
/// accounts their invites created.
pub async fn list(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<MyRegistrationInvites>> {
    let settings = allowed(&state, me).await?;
    let invited: Vec<UserRow> = sqlx::query_as(
        "SELECT id, username, home_server, display_name, avatar_hash, frame_hash, nameplate_hash
         FROM users WHERE invited_by = $1 ORDER BY id DESC LIMIT 200",
    )
    .bind(db_id(me))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(MyRegistrationInvites {
        max_open: settings.max_open,
        invites: my_invites(&state, me).await?,
        invited: invited
            .into_iter()
            .map(|u| state.user_from_row(u))
            .collect(),
    }))
}

/// `POST /registration-invites`: a single-use invite, if the caller has
/// fewer open ones than the operators allow.
pub async fn create(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    body: Option<Json<CreateMemberInviteRequest>>,
) -> ApiResult<(StatusCode, Json<RegistrationInvite>)> {
    let settings = allowed(&state, me).await?;
    state.rate_limit(&format!("invite:{me}"), state.config.limits.invites)?;
    let max_age = body
        .and_then(|Json(b)| b.max_age_secs)
        .unwrap_or(DEFAULT_MAX_AGE_SECS);
    if max_age == 0 || max_age > limits::MEMBER_INVITE_MAX_AGE_SECS {
        return Err(ApiError::bad_request(
            "invalid_field",
            "max_age_secs must be 1 second to 30 days",
        ));
    }
    let mut tx = state.db.begin().await?;
    // Serializes the count and the insert per member.
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(db_id(me))
        .execute(&mut *tx)
        .await?;
    let open: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT count(*) FROM registration_invites r
         WHERE r.created_by = $1 AND r.by_member AND {USABLE}"
    )))
    .bind(db_id(me))
    .fetch_one(&mut *tx)
    .await?;
    if open >= i64::from(settings.max_open) {
        return Err(ApiError::conflict(
            "invite_limit_reached",
            format!("you can have at most {} open invites", settings.max_open),
        ));
    }
    let code = new_registration_invite_code()?;
    let expires_at = OffsetDateTime::now_utc() + time::Duration::seconds(max_age as i64);
    sqlx::query(
        "INSERT INTO registration_invites (code, created_by, expires_at, max_uses, by_member)
         VALUES ($1, $2, $3, 1, true)",
    )
    .bind(&code)
    .bind(db_id(me))
    .bind(expires_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(user = %me, "member created a registration invite");
    let row: RegistrationInviteRow = sqlx::query_as(AssertSqlSafe(format!(
        "{REGISTRATION_INVITE_SELECT} WHERE r.code = $1"
    )))
    .bind(&code)
    .fetch_one(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(to_registration_invite(&state, row)),
    ))
}

/// `DELETE /registration-invites/{code}`: withdraws one of the caller's
/// invites (also while member invites are off).
pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(code): Path<String>,
) -> ApiResult<StatusCode> {
    let deleted = sqlx::query(
        "DELETE FROM registration_invites WHERE code = $1 AND created_by = $2 AND by_member",
    )
    .bind(&code)
    .bind(db_id(me))
    .execute(&state.db)
    .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found("invite"));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /admin/member-invites`.
pub async fn get_settings(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<MemberInviteSettings>> {
    require_admin(&state, me).await?;
    Ok(Json(settings(&state).await?))
}

/// `PUT /admin/member-invites`. Turning them off doesn't delete members'
/// invites, but registration refuses them until they are on again.
pub async fn put_settings(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<MemberInviteSettings>,
) -> ApiResult<Json<MemberInviteSettings>> {
    require_admin(&state, me).await?;
    if !(1..=limits::MEMBER_INVITE_LIMIT_MAX).contains(&req.max_open) {
        return Err(ApiError::bad_request(
            "invalid_field",
            format!("max_open must be 1-{}", limits::MEMBER_INVITE_LIMIT_MAX),
        ));
    }
    sqlx::query("UPDATE server_settings SET member_invites = $1, member_invite_limit = $2")
        .bind(req.enabled)
        .bind(req.max_open as i32)
        .execute(&state.db)
        .await?;
    record_operator(
        &state,
        me,
        operator::MEMBER_INVITES_SET,
        None,
        &[
            ("enabled", &req.enabled.to_string()),
            ("max_open", &req.max_open.to_string()),
        ],
    )
    .await;
    Ok(Json(req))
}

#[derive(sqlx::FromRow)]
struct TreeRow {
    id: i64,
    username: String,
    display_name: String,
    avatar_hash: Option<String>,
    invited_by: Option<i64>,
    created_at: OffsetDateTime,
    suspended: bool,
    deleted: bool,
}

/// `GET /admin/invite-tree`: local accounts that were invited by another
/// account or invited someone themselves, oldest first; the client builds
/// the tree from `invited_by`.
pub async fn tree(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<Vec<InviteTreeEntry>>> {
    require_admin(&state, me).await?;
    let rows: Vec<TreeRow> = sqlx::query_as(
        "SELECT id, username, display_name, avatar_hash, invited_by, created_at,
                suspended_at IS NOT NULL AS suspended, deleted_at IS NOT NULL AS deleted
         FROM users u
         WHERE home_server IS NULL
           AND (invited_by IS NOT NULL
                OR EXISTS (SELECT 1 FROM users c WHERE c.invited_by = u.id))
         ORDER BY id LIMIT $1",
    )
    .bind(i64::from(limits::INVITE_TREE_MAX))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| InviteTreeEntry {
                is_admin: state.is_admin_username(&r.username, None),
                user: state.user_from_row(UserRow {
                    id: r.id,
                    username: r.username,
                    home_server: None,
                    display_name: r.display_name,
                    avatar_hash: r.avatar_hash,
                    ..Default::default()
                }),
                invited_by: r.invited_by.map(sf),
                created_at: r.created_at,
                suspended: r.suspended,
                deleted: r.deleted,
            })
            .collect(),
    ))
}

/// The accounts [`suspend_branch`] would suspend.
async fn branch_targets(
    state: &AppState,
    me: Snowflake,
    user_id: Snowflake,
) -> ApiResult<Vec<Snowflake>> {
    // UNION (not UNION ALL) also ends the walk if a cycle ever existed.
    let branch: Vec<(i64, String)> = sqlx::query_as(
        "WITH RECURSIVE branch (id) AS (
             SELECT id FROM users WHERE id = $1
             UNION
             SELECT u.id FROM users u JOIN branch b ON u.invited_by = b.id
         )
         SELECT u.id, u.username FROM users u JOIN branch USING (id)
         WHERE u.home_server IS NULL AND u.suspended_at IS NULL AND u.deleted_at IS NULL",
    )
    .bind(db_id(user_id))
    .fetch_all(&state.db)
    .await?;
    Ok(branch
        .into_iter()
        .filter(|(id, username)| sf(*id) != me && !state.is_admin_username(username, None))
        .map(|(id, _)| sf(id))
        .collect())
}

/// `GET /admin/users/{user}/branch-suspension`: how many accounts it would
/// suspend (on a large server the tree lists only the first ones).
pub async fn count_branch(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(user_id): Path<Snowflake>,
) -> ApiResult<Json<BranchSuspension>> {
    require_admin(&state, me).await?;
    Ok(Json(BranchSuspension {
        suspended: branch_targets(&state, me, user_id).await?.len() as u32,
    }))
}

/// `PUT /admin/users/{user}/branch-suspension`: suspends the user and
/// every account invited below them (directly or further down). Operators
/// in the branch are skipped, the accounts they invited are not; already
/// suspended and deleted accounts are left as they are.
pub async fn suspend_branch(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(user_id): Path<Snowflake>,
    body: Option<Json<SuspendRequest>>,
) -> ApiResult<Json<BranchSuspension>> {
    require_admin(&state, me).await?;
    let root = fetch_admin_user(&state, user_id).await?;
    if root.remote {
        return Err(ApiError::bad_request(
            "invalid_target",
            "only local accounts have an invite branch",
        ));
    }
    let reason = match body.and_then(|Json(b)| b.reason) {
        Some(r) if !r.trim().is_empty() => Some(validate_text(&r, 512, "reason")?),
        _ => None,
    };
    let targets = branch_targets(&state, me, user_id).await?;
    suspend_accounts(&state, &targets, reason.as_deref()).await?;
    tracing::warn!(%user_id, operator = %me, count = targets.len(), "invite branch suspended");
    record_operator(
        &state,
        me,
        operator::USER_BRANCH_SUSPEND,
        Some(user_id),
        &[
            ("user", &root.user.handle.to_string()),
            ("count", &targets.len().to_string()),
            ("reason", reason.as_deref().unwrap_or("")),
        ],
    )
    .await;
    Ok(Json(BranchSuspension {
        suspended: targets.len() as u32,
    }))
}
