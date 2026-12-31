//! Server operator endpoints (`/admin/...`).
//!
//! Operators are the local users listed in `ROOKLA_ADMINS`. They handle
//! escalated reports, suspend accounts and can delete guilds hosted on
//! this server.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::gateway::ServerEvent;
use rookla_proto::moderation::{
    limits, AdminGuild, AdminGuildQuery, AdminOverview, AdminUser, AdminUserFilter, AdminUserQuery,
    AuditLogQuery, OperatorAuditEntry, PasswordResetToken, Report, ReportCategoryStats,
    ReportQuery, ReportStats, ReportStatsQuery, ReportStatus, ResolveReportRequest,
    SetQuotaRequest, SetTemporaryPasswordRequest, SuspendRequest,
};
use rookla_proto::moderation::{CreateRegistrationInviteRequest, RegistrationInvite};
use rookla_proto::Snowflake;
use sqlx::AssertSqlSafe;
use time::OffsetDateTime;

use super::reports::{fetch_report, resolve, to_report, ReportRow, Resolver, REPORT_SELECT};
use crate::audit::{operator, record_operator};
use crate::auth::tokens::new_refresh_token;
use crate::auth::{password, AuthUser};
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState, UserRow};
use std::collections::BTreeMap;

/// Fails with 403 unless `user` is a server operator.
pub async fn require_admin(state: &AppState, user: Snowflake) -> ApiResult<()> {
    let row: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT username, home_server FROM users WHERE id = $1")
            .bind(db_id(user))
            .fetch_optional(&state.db)
            .await?;
    match row {
        Some((username, home)) if state.is_admin_username(&username, home.as_deref()) => Ok(()),
        _ => Err(ApiError::forbidden()),
    }
}

pub async fn is_admin(state: &AppState, user: Snowflake) -> ApiResult<bool> {
    match require_admin(state, user).await {
        Ok(()) => Ok(true),
        Err(e) if e.status == StatusCode::FORBIDDEN => Ok(false),
        Err(e) => Err(e),
    }
}

/// `GET /admin/reports?status=&before=`: escalated reports.
pub async fn reports(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<ReportQuery>,
) -> ApiResult<Json<Vec<Report>>> {
    require_admin(&state, me).await?;
    let status = match query.status.unwrap_or(ReportStatus::Open) {
        ReportStatus::Open => 0i16,
        ReportStatus::Resolved => 1,
        ReportStatus::Dismissed => 2,
    };
    let rows: Vec<ReportRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{REPORT_SELECT} WHERE r.escalated AND r.status = $1 AND r.id < $2
         ORDER BY r.id DESC LIMIT 50"
    )))
    .bind(status)
    .bind(query.before.map(db_id).unwrap_or(i64::MAX))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter().map(|r| to_report(&state, r)).collect(),
    ))
}

/// `GET /admin/reports/stats?from=&to=`: numbers for a transparency report.
pub async fn report_stats(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<ReportStatsQuery>,
) -> ApiResult<Json<ReportStats>> {
    require_admin(&state, me).await?;
    if query.to <= query.from {
        return Err(ApiError::bad_request(
            "invalid_field",
            "`to` must be after `from`",
        ));
    }
    let (from, to) = (query.from, query.to);
    let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        "SELECT category,
                count(*) FILTER (WHERE status = 0),
                count(*) FILTER (WHERE status = 1),
                count(*) FILTER (WHERE status = 2)
         FROM reports WHERE created_at >= $1 AND created_at < $2
         GROUP BY category ORDER BY category",
    )
    .bind(from)
    .bind(to)
    .fetch_all(&state.db)
    .await?;
    let (escalated, median): (i64, Option<f64>) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE escalated),
                percentile_cont(0.5) WITHIN GROUP (
                    ORDER BY extract(epoch FROM resolved_at - created_at) / 3600.0
                ) FILTER (WHERE resolved_at IS NOT NULL)
         FROM reports WHERE created_at >= $1 AND created_at < $2",
    )
    .bind(from)
    .bind(to)
    .fetch_one(&state.db)
    .await?;
    let count_actions = |table: &'static str| {
        let db = state.db.clone();
        async move {
            let rows: Vec<(String, i64)> = sqlx::query_as(AssertSqlSafe(format!(
                "SELECT action, count(*) FROM {table}
                 WHERE created_at >= $1 AND created_at < $2 GROUP BY action"
            )))
            .bind(from)
            .bind(to)
            .fetch_all(&db)
            .await?;
            ApiResult::Ok(rows.into_iter().collect::<BTreeMap<_, _>>())
        }
    };
    let moderation = [
        crate::audit::action::MEMBER_KICK,
        crate::audit::action::MEMBER_BAN,
        crate::audit::action::MEMBER_UNBAN,
        crate::audit::action::MESSAGE_DELETE,
        crate::audit::action::REPORT_RESOLVE,
        crate::audit::action::VOICE_MUTE,
        crate::audit::action::VOICE_DISCONNECT,
    ];
    let mut guild_actions = count_actions("audit_log").await?;
    guild_actions.retain(|action, _| moderation.contains(&action.as_str()));
    Ok(Json(ReportStats {
        from,
        to,
        categories: rows
            .into_iter()
            .map(
                |(category, open, resolved, dismissed)| ReportCategoryStats {
                    category,
                    open,
                    resolved,
                    dismissed,
                },
            )
            .collect(),
        escalated,
        median_hours_to_decision: median,
        guild_actions,
        operator_actions: count_actions("operator_audit_log").await?,
        retention_days: state
            .config
            .report_retention
            .map(|d| d.as_secs() / (24 * 60 * 60)),
    }))
}

/// Deletes closed reports older than the retention period.
pub async fn purge_old_reports(state: &AppState) -> ApiResult<u64> {
    let Some(retention) = state.config.report_retention else {
        return Ok(0);
    };
    let deleted = sqlx::query(
        "DELETE FROM reports
         WHERE status <> 0 AND resolved_at < now() - make_interval(secs => $1)",
    )
    .bind(retention.as_secs_f64())
    .execute(&state.db)
    .await?;
    Ok(deleted.rows_affected())
}

/// Runs [`purge_old_reports`] every few hours.
pub fn spawn_background(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(6 * 60 * 60));
        loop {
            tick.tick().await;
            match purge_old_reports(&state).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(removed = n, "removed old reports"),
                Err(e) => tracing::warn!(error = ?e, "report cleanup failed"),
            }
        }
    });
}

/// `POST /admin/reports/{report}/resolve`
pub async fn resolve_report(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(report_id): Path<Snowflake>,
    Json(req): Json<ResolveReportRequest>,
) -> ApiResult<Json<Report>> {
    require_admin(&state, me).await?;
    let row = fetch_report(&state, report_id).await?;
    // Guild-internal reports stay with the guild's moderators.
    if !row.is_escalated() {
        return Err(ApiError::not_found("report"));
    }
    let report = resolve(&state, row, me, req, Resolver::Operator).await?;
    tracing::info!(report_id = %report.id, operator = %me, status = ?report.status, "report resolved");
    Ok(Json(report))
}

#[derive(sqlx::FromRow)]
struct AdminUserRow {
    id: i64,
    username: String,
    home_server: Option<String>,
    display_name: String,
    avatar_hash: Option<String>,
    suspended_at: Option<OffsetDateTime>,
    suspension_reason: Option<String>,
    deleted_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    storage_quota: Option<i64>,
    storage_used: i64,
    guild_count: i64,
    two_factor: bool,
    must_change_password: bool,
    inv_id: Option<i64>,
    inv_username: Option<String>,
    inv_home_server: Option<String>,
    inv_display_name: Option<String>,
    inv_avatar_hash: Option<String>,
}

const ADMIN_USER_SELECT: &str = "SELECT id, username, home_server, display_name, avatar_hash,
            suspended_at, suspension_reason, deleted_at, created_at, storage_quota,
            totp_secret IS NOT NULL AS two_factor, must_change_password,
            (SELECT coalesce(sum(size), 0)::BIGINT FROM attachments
             WHERE uploader_id = users.id AND NOT deleted) AS storage_used,
            (SELECT count(*) FROM members WHERE user_id = users.id) AS guild_count,
            inv_id, inv_username, inv_home_server, inv_display_name, inv_avatar_hash
            FROM users LEFT JOIN LATERAL (
                SELECT i.id AS inv_id, i.username AS inv_username,
                       i.home_server AS inv_home_server, i.display_name AS inv_display_name,
                       i.avatar_hash AS inv_avatar_hash
                FROM users i WHERE i.id = users.invited_by
            ) inviter ON true";

fn to_admin_user(state: &AppState, r: AdminUserRow) -> AdminUser {
    let is_admin = state.is_admin_username(&r.username, r.home_server.as_deref());
    let remote = r.home_server.is_some();
    let invited_by = match (r.inv_id, r.inv_username, r.inv_display_name) {
        (Some(id), Some(username), Some(display_name)) => Some(state.user_from_row(UserRow {
            id,
            username,
            home_server: r.inv_home_server,
            display_name,
            avatar_hash: r.inv_avatar_hash,
            ..Default::default()
        })),
        _ => None,
    };
    AdminUser {
        user: state.user_from_row(UserRow {
            id: r.id,
            username: r.username,
            home_server: r.home_server,
            display_name: r.display_name,
            avatar_hash: r.avatar_hash,
            ..Default::default()
        }),
        is_admin,
        suspended: r.suspended_at.is_some(),
        suspension_reason: r.suspension_reason,
        created_at: r.created_at,
        storage_used_bytes: r.storage_used.max(0) as u64,
        quota_bytes: super::attachments::effective_quota(state, r.storage_quota),
        quota_override: r.storage_quota.is_some(),
        guild_count: r.guild_count.max(0) as u64,
        deleted: r.deleted_at.is_some(),
        remote,
        two_factor: r.two_factor,
        must_change_password: r.must_change_password,
        invited_by,
    }
}

/// A search term for `LIKE`, with its wildcards escaped.
fn like_escape(q: &str) -> String {
    q.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn page_offset(offset: Option<u32>) -> ApiResult<i64> {
    match offset.unwrap_or(0) {
        o if o <= 100_000 => Ok(i64::from(o)),
        _ => Err(ApiError::bad_request(
            "invalid_field",
            "offset is too large",
        )),
    }
}

/// `GET /admin/users?q=&filter=&offset=`: users known to this server,
/// newest first; `q` matches a username prefix or part of the display name.
pub async fn users(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<AdminUserQuery>,
) -> ApiResult<Json<Vec<AdminUser>>> {
    require_admin(&state, me).await?;
    let q = query.q.unwrap_or_default().trim().to_lowercase();
    if q.chars().count() > rookla_proto::user_id::MAX_LOCALPART_LEN {
        return Err(ApiError::bad_request(
            "invalid_field",
            "search term is too long",
        ));
    }
    let offset = page_offset(query.offset)?;
    let filter = match query.filter.unwrap_or_default() {
        AdminUserFilter::All => "true",
        AdminUserFilter::Local => "home_server IS NULL",
        AdminUserFilter::Remote => "home_server IS NOT NULL",
        AdminUserFilter::Suspended => "suspended_at IS NOT NULL",
    };
    let term = like_escape(&q);
    let rows: Vec<AdminUserRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{ADMIN_USER_SELECT}
         WHERE {filter}
           AND ($1 = '' OR username LIKE $1 || '%' OR lower(display_name) LIKE '%' || $1 || '%')
         ORDER BY id DESC LIMIT $2 OFFSET $3"
    )))
    .bind(term)
    .bind(i64::from(limits::ADMIN_PAGE))
    .bind(offset)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter().map(|r| to_admin_user(&state, r)).collect(),
    ))
}

/// `GET /admin/overview`: totals for the operator's dashboard.
pub async fn overview(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<AdminOverview>> {
    require_admin(&state, me).await?;
    let (local, remote, suspended, guilds, channels, messages, storage): (
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
    ) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM users WHERE home_server IS NULL AND deleted_at IS NULL),
            (SELECT count(*) FROM users WHERE home_server IS NOT NULL),
            (SELECT count(*) FROM users WHERE suspended_at IS NOT NULL),
            (SELECT count(*) FROM guilds),
            (SELECT count(*) FROM channels WHERE guild_id IS NOT NULL),
            (SELECT count(*) FROM messages),
            (SELECT coalesce(sum(size), 0)::BIGINT FROM attachments WHERE NOT deleted)",
    )
    .fetch_one(&state.db)
    .await?;
    let n = |v: i64| v.max(0) as u64;
    Ok(Json(AdminOverview {
        local_users: n(local),
        remote_users: n(remote),
        suspended_users: n(suspended),
        guilds: n(guilds),
        channels: n(channels),
        messages: n(messages),
        storage_used_bytes: n(storage),
    }))
}

#[derive(sqlx::FromRow)]
struct AdminGuildRow {
    id: i64,
    name: String,
    created_at: OffsetDateTime,
    owner_id: i64,
    owner_username: String,
    owner_home_server: Option<String>,
    owner_display_name: String,
    owner_avatar_hash: Option<String>,
    member_count: i64,
    remote_member_count: i64,
    channel_count: i64,
    message_count: i64,
    last_message_at: Option<OffsetDateTime>,
    storage_used: i64,
}

/// `GET /admin/guilds?q=&offset=`: communities hosted here, newest first.
pub async fn guilds(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<AdminGuildQuery>,
) -> ApiResult<Json<Vec<AdminGuild>>> {
    require_admin(&state, me).await?;
    let q = query.q.unwrap_or_default().trim().to_lowercase();
    if q.chars().count() > 100 {
        return Err(ApiError::bad_request(
            "invalid_field",
            "search term is too long",
        ));
    }
    let offset = page_offset(query.offset)?;
    let rows: Vec<AdminGuildRow> = sqlx::query_as(
        "SELECT g.id, g.name, g.created_at,
            o.id AS owner_id, o.username AS owner_username,
            o.home_server AS owner_home_server, o.display_name AS owner_display_name,
            o.avatar_hash AS owner_avatar_hash,
            (SELECT count(*) FROM members m WHERE m.guild_id = g.id) AS member_count,
            (SELECT count(*) FROM members m JOIN users u ON u.id = m.user_id
             WHERE m.guild_id = g.id AND u.home_server IS NOT NULL) AS remote_member_count,
            (SELECT count(*) FROM channels c WHERE c.guild_id = g.id) AS channel_count,
            (SELECT count(*) FROM messages msg JOIN channels c ON c.id = msg.channel_id
             WHERE c.guild_id = g.id) AS message_count,
            (SELECT max(last.created_at) FROM channels c
             CROSS JOIN LATERAL (SELECT msg.created_at FROM messages msg
                                 WHERE msg.channel_id = c.id ORDER BY msg.id DESC LIMIT 1) last
             WHERE c.guild_id = g.id) AS last_message_at,
            (SELECT coalesce(sum(a.size), 0)::BIGINT FROM attachments a
             JOIN channels c ON c.id = a.channel_id
             WHERE c.guild_id = g.id AND NOT a.deleted) AS storage_used
         FROM guilds g JOIN users o ON o.id = g.owner_id
         WHERE $1 = '' OR lower(g.name) LIKE '%' || $1 || '%'
         ORDER BY g.id DESC LIMIT $2 OFFSET $3",
    )
    .bind(like_escape(&q))
    .bind(i64::from(limits::ADMIN_PAGE))
    .bind(offset)
    .fetch_all(&state.db)
    .await?;
    let n = |v: i64| v.max(0) as u64;
    Ok(Json(
        rows.into_iter()
            .map(|r| AdminGuild {
                id: sf(r.id),
                name: r.name,
                owner: state.user_from_row(UserRow {
                    id: r.owner_id,
                    username: r.owner_username,
                    home_server: r.owner_home_server,
                    display_name: r.owner_display_name,
                    avatar_hash: r.owner_avatar_hash,
                    ..Default::default()
                }),
                created_at: r.created_at,
                member_count: n(r.member_count),
                remote_member_count: n(r.remote_member_count),
                channel_count: n(r.channel_count),
                message_count: n(r.message_count),
                last_message_at: r.last_message_at,
                storage_used_bytes: n(r.storage_used),
            })
            .collect(),
    ))
}

pub(super) async fn fetch_admin_user(state: &AppState, id: Snowflake) -> ApiResult<AdminUser> {
    let row: AdminUserRow =
        sqlx::query_as(AssertSqlSafe(format!("{ADMIN_USER_SELECT} WHERE id = $1")))
            .bind(db_id(id))
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| ApiError::not_found("user"))?;
    Ok(to_admin_user(state, row))
}

/// `PUT /admin/users/{user}/suspension`
pub async fn suspend(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(user_id): Path<Snowflake>,
    body: Option<Json<SuspendRequest>>,
) -> ApiResult<Json<AdminUser>> {
    require_admin(&state, me).await?;
    let target = fetch_admin_user(&state, user_id).await?;
    if user_id == me || target.is_admin {
        return Err(ApiError::bad_request(
            "invalid_target",
            "server operators cannot be suspended",
        ));
    }
    if target.deleted {
        return Err(ApiError::bad_request(
            "invalid_target",
            "this account was deleted",
        ));
    }
    let reason = match body.and_then(|Json(b)| b.reason) {
        Some(r) if !r.trim().is_empty() => Some(validate_text(&r, 512, "reason")?),
        _ => None,
    };
    suspend_accounts(&state, &[user_id], reason.as_deref()).await?;
    tracing::warn!(%user_id, operator = %me, "user suspended");
    record_operator(
        &state,
        me,
        operator::USER_SUSPEND,
        Some(user_id),
        &[
            ("user", &target.user.handle.to_string()),
            ("reason", reason.as_deref().unwrap_or("")),
        ],
    )
    .await;
    Ok(Json(fetch_admin_user(&state, user_id).await?))
}

/// Suspends `users` in one transaction, then signs them out everywhere.
pub(super) async fn suspend_accounts(
    state: &AppState,
    users: &[Snowflake],
    reason: Option<&str>,
) -> ApiResult<()> {
    let mut tx = state.db.begin().await?;
    let mut revoked = Vec::with_capacity(users.len());
    for &user_id in users {
        sqlx::query("UPDATE users SET suspended_at = now(), suspension_reason = $2 WHERE id = $1")
            .bind(db_id(user_id))
            .bind(reason)
            .execute(&mut *tx)
            .await?;
        // Its sessions stay revoked even if the suspension is lifted before
        // their tokens have expired.
        revoked.push(super::account::delete_other_sessions(&mut tx, user_id, None).await?);
    }
    tx.commit().await?;
    for (&user_id, sessions) in users.iter().zip(revoked) {
        // Rejects all access tokens and closes gateway connections.
        state.guard.set_suspended(user_id, true);
        state
            .guard
            .revoke_sessions(user_id, sessions.into_iter().map(sf), None);
        crate::voice::disconnect_everywhere(state, user_id).await;
    }
    Ok(())
}

/// `DELETE /admin/users/{user}/suspension`
pub async fn unsuspend(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(user_id): Path<Snowflake>,
) -> ApiResult<Json<AdminUser>> {
    require_admin(&state, me).await?;
    let target = fetch_admin_user(&state, user_id).await?;
    let deleted: bool =
        sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM users WHERE id = $1")
            .bind(db_id(user_id))
            .fetch_one(&state.db)
            .await?;
    if deleted {
        return Err(ApiError::bad_request(
            "invalid_target",
            "deleted accounts cannot be restored",
        ));
    }
    sqlx::query("UPDATE users SET suspended_at = NULL, suspension_reason = NULL WHERE id = $1")
        .bind(db_id(user_id))
        .execute(&state.db)
        .await?;
    state.guard.set_suspended(user_id, false);
    tracing::warn!(%user_id, operator = %me, "user unsuspended");
    record_operator(
        &state,
        me,
        operator::USER_UNSUSPEND,
        Some(user_id),
        &[("user", &target.user.handle.to_string())],
    )
    .await;
    Ok(Json(fetch_admin_user(&state, user_id).await?))
}

/// The account a password or two-factor action targets: a local, not
/// deleted account other than the operator's own (that one is managed in
/// the account settings, with the current password). Other operators are
/// refused too, like for suspensions, so one compromised operator account
/// can't take over the others; they recover with the command-line
/// `reset-password`, which needs access to the server itself.
async fn account_target(
    state: &AppState,
    me: Snowflake,
    user_id: Snowflake,
) -> ApiResult<AdminUser> {
    let target = fetch_admin_user(state, user_id).await?;
    if user_id == me || target.remote || target.deleted || target.is_admin {
        return Err(ApiError::bad_request(
            "invalid_target",
            "only other local accounts that aren't operators can be reset here",
        ));
    }
    Ok(target)
}

/// How long a password reset link stays valid.
const PASSWORD_RESET_TTL: time::Duration = time::Duration::hours(24);

/// Stores a new reset token for `user`, replacing an earlier one.
async fn store_password_reset(
    db: impl sqlx::PgExecutor<'_>,
    user: Snowflake,
    created_by: Option<Snowflake>,
) -> ApiResult<PasswordResetToken> {
    let (token, hash) = new_refresh_token()?;
    let expires_at = OffsetDateTime::now_utc() + PASSWORD_RESET_TTL;
    sqlx::query(
        "INSERT INTO password_resets (token_hash, user_id, created_by, expires_at)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (user_id) DO UPDATE SET token_hash = EXCLUDED.token_hash,
             created_by = EXCLUDED.created_by, created_at = now(),
             expires_at = EXCLUDED.expires_at",
    )
    .bind(&hash)
    .bind(db_id(user))
    .bind(created_by.map(db_id))
    .bind(expires_at)
    .execute(db)
    .await?;
    Ok(PasswordResetToken { token, expires_at })
}

/// `POST /admin/users/{user}/password-reset`: a single-use link for the
/// user to choose a new password; replaces an earlier one.
pub async fn create_password_reset(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(user_id): Path<Snowflake>,
) -> ApiResult<Json<PasswordResetToken>> {
    require_admin(&state, me).await?;
    let target = account_target(&state, me, user_id).await?;
    let reset = store_password_reset(&state.db, user_id, Some(me)).await?;
    tracing::warn!(%user_id, operator = %me, "password reset link created");
    record_operator(
        &state,
        me,
        operator::PASSWORD_RESET_LINK,
        Some(user_id),
        &[("user", &target.user.handle.to_string())],
    )
    .await;
    Ok(Json(reset))
}

/// What [`recover_account`] did.
#[derive(Debug)]
pub struct Recovery {
    pub reset: PasswordResetToken,
    /// Two-factor authentication was on and has been turned off.
    pub two_factor_disabled: bool,
}

/// Account recovery from the command line (`rookla-server reset-password`),
/// for operators locked out of their own account or servers whose only
/// operator is: a reset link for a local account, and optionally 2FA off.
/// Recorded in the operator audit log without an actor.
pub async fn recover_account(
    db: &sqlx::PgPool,
    ids: &crate::ids::IdGenerator,
    username: &str,
    disable_two_factor: bool,
) -> ApiResult<Recovery> {
    let mut tx = db.begin().await?;
    let row: Option<(i64, bool)> = sqlx::query_as(
        "SELECT id, totp_secret IS NOT NULL FROM users
         WHERE username = $1 AND home_server IS NULL AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(username)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, two_factor)) = row else {
        return Err(ApiError::not_found("user"));
    };
    let user = sf(id);
    let reset = store_password_reset(&mut *tx, user, None).await?;
    let two_factor_disabled = disable_two_factor && two_factor;
    if two_factor_disabled {
        super::two_factor::clear(&mut tx, user).await?;
    }
    let mut actions = vec![operator::PASSWORD_RESET_LINK];
    if two_factor_disabled {
        actions.push(operator::TWO_FACTOR_DISABLE);
    }
    for action in actions {
        let details = serde_json::json!({ "user": username, "via": "command line" }).to_string();
        sqlx::query(
            "INSERT INTO operator_audit_log (id, actor_id, action, target_id, details)
             VALUES ($1, NULL, $2, $3, $4)",
        )
        .bind(db_id(ids.next()))
        .bind(action)
        .bind(id)
        .bind(details)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Recovery {
        reset,
        two_factor_disabled,
    })
}

/// `PUT /admin/users/{user}/password`: sets a temporary password the user
/// must replace at the next login, and signs out every session.
pub async fn set_temporary_password(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(user_id): Path<Snowflake>,
    Json(req): Json<SetTemporaryPasswordRequest>,
) -> ApiResult<Json<AdminUser>> {
    require_admin(&state, me).await?;
    let target = account_target(&state, me, user_id).await?;
    super::auth::validate_password(&req.password)?;
    let hash = password::hash(req.password).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE users SET password_hash = $2, must_change_password = true WHERE id = $1")
        .bind(db_id(user_id))
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
    // An open reset link would bypass the forced change.
    sqlx::query("DELETE FROM password_resets WHERE user_id = $1")
        .bind(db_id(user_id))
        .execute(&mut *tx)
        .await?;
    let revoked = super::account::delete_other_sessions(&mut tx, user_id, None).await?;
    tx.commit().await?;
    state
        .guard
        .revoke_sessions(user_id, revoked.into_iter().map(sf), None);
    tracing::warn!(%user_id, operator = %me, "temporary password set");
    record_operator(
        &state,
        me,
        operator::PASSWORD_SET_TEMPORARY,
        Some(user_id),
        &[("user", &target.user.handle.to_string())],
    )
    .await;
    Ok(Json(fetch_admin_user(&state, user_id).await?))
}

/// `DELETE /admin/users/{user}/two-factor`: for users who lost their
/// authenticator and their recovery codes.
pub async fn disable_two_factor(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(user_id): Path<Snowflake>,
) -> ApiResult<Json<AdminUser>> {
    require_admin(&state, me).await?;
    let target = account_target(&state, me, user_id).await?;
    if !target.two_factor {
        return Err(ApiError::bad_request(
            "two_factor_disabled",
            "two-factor authentication is off",
        ));
    }
    let mut tx = state.db.begin().await?;
    super::two_factor::clear(&mut tx, user_id).await?;
    tx.commit().await?;
    tracing::warn!(%user_id, operator = %me, "two-factor authentication disabled by operator");
    record_operator(
        &state,
        me,
        operator::TWO_FACTOR_DISABLE,
        Some(user_id),
        &[("user", &target.user.handle.to_string())],
    )
    .await;
    Ok(Json(fetch_admin_user(&state, user_id).await?))
}

/// `DELETE /admin/guilds/{guild}`
pub async fn delete_guild(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    require_admin(&state, me).await?;
    let name = super::guilds::remove(&state, guild_id, None)
        .await?
        .ok_or_else(|| ApiError::not_found("guild"))?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::GuildDelete { id: guild_id },
    );
    tracing::warn!(%guild_id, operator = %me, "guild deleted by operator");
    record_operator(
        &state,
        me,
        operator::GUILD_DELETE,
        Some(guild_id),
        &[("guild", &name)],
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /admin/users/{user}/quota`: a storage quota for one user.
pub async fn set_quota(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(user_id): Path<Snowflake>,
    Json(req): Json<SetQuotaRequest>,
) -> ApiResult<Json<AdminUser>> {
    let stored = match req.quota_bytes {
        None => -1,
        Some(q) => i64::try_from(q)
            .map_err(|_| ApiError::bad_request("invalid_field", "quota is too large"))?,
    };
    store_quota(&state, me, user_id, Some(stored)).await
}

/// `DELETE /admin/users/{user}/quota`: back to the server default.
pub async fn reset_quota(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(user_id): Path<Snowflake>,
) -> ApiResult<Json<AdminUser>> {
    store_quota(&state, me, user_id, None).await
}

async fn store_quota(
    state: &AppState,
    me: Snowflake,
    user_id: Snowflake,
    stored: Option<i64>,
) -> ApiResult<Json<AdminUser>> {
    require_admin(state, me).await?;
    let target = fetch_admin_user(state, user_id).await?;
    sqlx::query("UPDATE users SET storage_quota = $2 WHERE id = $1")
        .bind(db_id(user_id))
        .bind(stored)
        .execute(&state.db)
        .await?;
    tracing::warn!(%user_id, operator = %me, quota = ?stored, "storage quota changed");
    let (action, quota) = match stored {
        None => (operator::QUOTA_RESET, String::new()),
        Some(q) if q < 0 => (operator::QUOTA_SET, "unlimited".to_owned()),
        Some(q) => (operator::QUOTA_SET, q.to_string()),
    };
    record_operator(
        state,
        me,
        action,
        Some(user_id),
        &[
            ("user", &target.user.handle.to_string()),
            ("quota_bytes", &quota),
        ],
    )
    .await;
    Ok(Json(fetch_admin_user(state, user_id).await?))
}

#[derive(sqlx::FromRow)]
struct OperatorAuditRow {
    id: i64,
    action: String,
    target_id: Option<i64>,
    details: String,
    created_at: OffsetDateTime,
    actor_id: Option<i64>,
    username: Option<String>,
    home_server: Option<String>,
    display_name: Option<String>,
}

/// `GET /admin/audit-log?before=&limit=`: what operators did, newest first.
pub async fn audit_log(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Query(query): Query<AuditLogQuery>,
) -> ApiResult<Json<Vec<OperatorAuditEntry>>> {
    require_admin(&state, me).await?;
    let limit = query
        .limit
        .unwrap_or(50)
        .clamp(1, rookla_proto::moderation::limits::AUDIT_LIMIT_MAX);
    let rows: Vec<OperatorAuditRow> = sqlx::query_as(
        "SELECT a.id, a.action, a.target_id, a.details, a.created_at,
                u.id AS actor_id, u.username, u.home_server, u.display_name
         FROM operator_audit_log a LEFT JOIN users u ON u.id = a.actor_id
         WHERE a.id < $1 ORDER BY a.id DESC LIMIT $2",
    )
    .bind(query.before.map(db_id).unwrap_or(i64::MAX))
    .bind(i64::from(limit))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| OperatorAuditEntry {
                id: sf(r.id),
                actor: match (r.actor_id, r.username, r.display_name) {
                    (Some(id), Some(username), Some(display_name)) => {
                        Some(state.user_from_row(UserRow {
                            id,
                            username,
                            home_server: r.home_server,
                            display_name,
                            avatar_hash: None,
                            ..Default::default()
                        }))
                    }
                    _ => None,
                },
                action: r.action,
                target_id: r.target_id.map(sf),
                details: serde_json::from_str::<BTreeMap<String, String>>(&r.details)
                    .unwrap_or_default(),
                created_at: r.created_at,
            })
            .collect(),
    ))
}

// ------------------------------------------------- registration invites

/// Registration invites live at most this long (one year).
const REGISTRATION_INVITE_MAX_AGE_SECS: u64 = 365 * 24 * 60 * 60;

#[derive(sqlx::FromRow)]
pub(super) struct RegistrationInviteRow {
    code: String,
    by_member: bool,
    created_at: OffsetDateTime,
    expires_at: Option<OffsetDateTime>,
    max_uses: Option<i32>,
    uses: i32,
    #[sqlx(flatten)]
    creator: OptionalUserRow,
}

#[derive(sqlx::FromRow)]
struct OptionalUserRow {
    id: Option<i64>,
    username: Option<String>,
    home_server: Option<String>,
    display_name: Option<String>,
    avatar_hash: Option<String>,
}

pub(super) const REGISTRATION_INVITE_SELECT: &str =
    "SELECT r.code, r.by_member, r.created_at, r.expires_at,
            r.max_uses, r.uses, u.id, u.username, u.home_server, u.display_name,
            u.avatar_hash
     FROM registration_invites r LEFT JOIN users u ON u.id = r.created_by";

pub(super) fn to_registration_invite(
    state: &AppState,
    row: RegistrationInviteRow,
) -> RegistrationInvite {
    let c = row.creator;
    let created_by = match (c.id, c.username, c.display_name) {
        (Some(id), Some(username), Some(display_name)) => Some(state.user_from_row(UserRow {
            id,
            username,
            home_server: c.home_server,
            display_name,
            avatar_hash: c.avatar_hash,
            ..Default::default()
        })),
        _ => None,
    };
    RegistrationInvite {
        code: row.code,
        created_by,
        created_at: row.created_at,
        expires_at: row.expires_at,
        max_uses: row.max_uses,
        uses: row.uses,
        by_member: row.by_member,
    }
}

/// A new registration invite code: 128 random bits, base64url (22 chars).
pub fn new_registration_invite_code() -> anyhow::Result<String> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("rng failed: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// `GET /admin/registration-invites`: invites that can still be used.
pub async fn registration_invites(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<Vec<RegistrationInvite>>> {
    require_admin(&state, me).await?;
    let rows: Vec<RegistrationInviteRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{REGISTRATION_INVITE_SELECT}
         WHERE (r.expires_at IS NULL OR r.expires_at > now())
           AND (r.max_uses IS NULL OR r.uses < r.max_uses) AND {}
         ORDER BY r.created_at DESC LIMIT 200",
        super::member_invites::ACTIVE
    )))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| to_registration_invite(&state, r))
            .collect(),
    ))
}

/// `POST /admin/registration-invites`.
pub async fn create_registration_invite(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<CreateRegistrationInviteRequest>,
) -> ApiResult<(StatusCode, Json<RegistrationInvite>)> {
    require_admin(&state, me).await?;
    state.rate_limit(&format!("invite:{me}"), state.config.limits.invites)?;
    if req
        .max_age_secs
        .is_some_and(|s| s == 0 || s > REGISTRATION_INVITE_MAX_AGE_SECS)
        || req.max_uses.is_some_and(|u| !(1..=10_000).contains(&u))
    {
        return Err(ApiError::bad_request(
            "invalid_field",
            "max_uses must be 1-10000, max_age_secs 1 second to 1 year",
        ));
    }
    let code = new_registration_invite_code()?;
    let expires_at = req
        .max_age_secs
        .map(|s| OffsetDateTime::now_utc() + time::Duration::seconds(s as i64));
    sqlx::query(
        "INSERT INTO registration_invites (code, created_by, expires_at, max_uses)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(&code)
    .bind(db_id(me))
    .bind(expires_at)
    .bind(req.max_uses)
    .execute(&state.db)
    .await?;
    let max_uses = req.max_uses.map(|u| u.to_string()).unwrap_or_default();
    record_operator(
        &state,
        me,
        operator::REGISTRATION_INVITE_CREATE,
        None,
        &[("max_uses", &max_uses)],
    )
    .await;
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

/// `DELETE /admin/registration-invites/{code}`.
pub async fn delete_registration_invite(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(code): Path<String>,
) -> ApiResult<StatusCode> {
    require_admin(&state, me).await?;
    let deleted = sqlx::query("DELETE FROM registration_invites WHERE code = $1")
        .bind(&code)
        .execute(&state.db)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found("invite"));
    }
    record_operator(&state, me, operator::REGISTRATION_INVITE_DELETE, None, &[]).await;
    Ok(StatusCode::NO_CONTENT)
}
