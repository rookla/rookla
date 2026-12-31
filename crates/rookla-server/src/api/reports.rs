//! Content reports (notice and action).
//!
//! - Members report messages they can see. A snapshot of the content is
//!   stored, so the report stays meaningful after edits or deletion.
//! - Guild moderators (MANAGE_MESSAGES) handle reports of their guild, for
//!   the channels they moderate. Reports about a moderator are left to the
//!   others and the owner.
//! - Reports are escalated to the server operators when the reporter asks
//!   for it, for the `illegal` category, for DMs (no guild moderators), or
//!   when a moderator escalates them.
//! - Reporters can follow the status of their reports.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::gateway::ServerEvent;
use rookla_proto::moderation::{
    limits, CreateReportRequest, Report, ReportCategory, ReportQuery, ReportStatus,
    ResolveReportRequest,
};
use rookla_proto::{Permissions, Snowflake};
use sqlx::AssertSqlSafe;
use time::OffsetDateTime;

use super::{channel_access, guild_access, reviews, ChannelAccess};
use crate::audit::{self, action};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState, UserRow};

const PAGE: i64 = 50;
const STATUS_OPEN: i16 = 0;
const STATUS_RESOLVED: i16 = 1;
const STATUS_DISMISSED: i16 = 2;

fn status_code(status: ReportStatus) -> i16 {
    match status {
        ReportStatus::Open => STATUS_OPEN,
        ReportStatus::Resolved => STATUS_RESOLVED,
        ReportStatus::Dismissed => STATUS_DISMISSED,
    }
}

fn status_from(code: i16) -> ReportStatus {
    match code {
        STATUS_RESOLVED => ReportStatus::Resolved,
        STATUS_DISMISSED => ReportStatus::Dismissed,
        _ => ReportStatus::Open,
    }
}

#[derive(sqlx::FromRow)]
pub struct ReportRow {
    id: i64,
    guild_id: Option<i64>,
    channel_id: i64,
    message_id: i64,
    category: String,
    reason: String,
    message_content: String,
    content_unverified: bool,
    status: i16,
    escalated: bool,
    resolution: Option<String>,
    created_at: OffsetDateTime,
    resolved_at: Option<OffsetDateTime>,
    reporter_id: i64,
    reporter_username: String,
    reporter_home: Option<String>,
    reporter_display: String,
    reported_id: i64,
    reported_username: String,
    reported_home: Option<String>,
    reported_display: String,
}

impl ReportRow {
    pub fn is_escalated(&self) -> bool {
        self.escalated
    }

    pub fn guild_id(&self) -> Option<Snowflake> {
        self.guild_id.map(sf)
    }

    pub fn channel_id(&self) -> Snowflake {
        sf(self.channel_id)
    }

    pub fn reported_user(&self) -> Snowflake {
        sf(self.reported_id)
    }
}

/// Report query; append `WHERE ...`.
pub const REPORT_SELECT: &str = "SELECT r.id, r.guild_id, r.channel_id, r.message_id, r.category,
            r.reason, r.message_content, r.content_unverified, r.status, r.escalated, r.resolution,
            r.created_at, r.resolved_at,
            a.id AS reporter_id, a.username AS reporter_username,
            a.home_server AS reporter_home, a.display_name AS reporter_display,
            b.id AS reported_id, b.username AS reported_username,
            b.home_server AS reported_home, b.display_name AS reported_display
     FROM reports r
     JOIN users a ON a.id = r.reporter_id
     JOIN users b ON b.id = r.reported_user_id";

pub fn to_report(state: &AppState, r: ReportRow) -> Report {
    Report {
        id: sf(r.id),
        guild_id: r.guild_id.map(sf),
        channel_id: sf(r.channel_id),
        message_id: sf(r.message_id),
        reporter: state.user_from_row(UserRow {
            id: r.reporter_id,
            username: r.reporter_username,
            home_server: r.reporter_home,
            display_name: r.reporter_display,
            avatar_hash: None,
            ..Default::default()
        }),
        reported_user: state.user_from_row(UserRow {
            id: r.reported_id,
            username: r.reported_username,
            home_server: r.reported_home,
            display_name: r.reported_display,
            avatar_hash: None,
            ..Default::default()
        }),
        category: ReportCategory::parse(&r.category).unwrap_or(ReportCategory::Other),
        reason: r.reason,
        message_content: r.message_content,
        content_unverified: r.content_unverified,
        status: status_from(r.status),
        escalated: r.escalated,
        resolution: r.resolution,
        created_at: r.created_at,
        resolved_at: r.resolved_at,
    }
}

pub async fn fetch_report(state: &AppState, id: Snowflake) -> ApiResult<ReportRow> {
    sqlx::query_as(AssertSqlSafe(format!("{REPORT_SELECT} WHERE r.id = $1")))
        .bind(db_id(id))
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found("report"))
}

/// `POST /channels/{channel}/messages/{message}/report`
pub async fn create(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((channel_id, message_id)): Path<(Snowflake, Snowflake)>,
    Json(req): Json<CreateReportRequest>,
) -> ApiResult<(StatusCode, Json<Report>)> {
    state.rate_limit(&format!("report:{me}"), state.config.limits.reports)?;
    let (_, access) = channel_access(&state, channel_id, me).await?;
    // The report contains the message, so the reporter must be able to read it.
    access.require(Permissions::READ_HISTORY)?;
    let reason = req.reason.trim();
    if reason.chars().count() > limits::REASON_MAX {
        return Err(ApiError::bad_request(
            "invalid_field",
            format!("reason must be at most {} characters", limits::REASON_MAX),
        ));
    }
    let (author, content, mls_kind): (i64, String, Option<i16>) = sqlx::query_as(
        "SELECT author_id, content, mls_kind FROM messages WHERE id = $1 AND channel_id = $2",
    )
    .bind(db_id(message_id))
    .bind(db_id(channel_id))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("message"))?;
    // The server only has ciphertext of encrypted messages: the reporter
    // supplies the decrypted content. With the franking key it is checked
    // against the tag the author sent; otherwise it is marked unverified.
    let mut unverified = mls_kind.is_some();
    let content = match (mls_kind, req.content) {
        (None, _) => content,
        (Some(crate::api::e2ee::MLS_APPLICATION), Some(text)) => {
            if let Some(key) = &req.franking_key {
                verify_franking(
                    &state,
                    channel_id,
                    req.franking_message.unwrap_or(message_id),
                    message_id,
                    author,
                    key,
                    &text,
                )
                .await?;
                unverified = false;
            }
            // Verified text is kept exactly as committed.
            let text = if unverified {
                text.trim().to_owned()
            } else {
                text
            };
            if text.trim().is_empty()
                || text.chars().count() > rookla_proto::api::limits::MESSAGE_MAX
            {
                return Err(ApiError::bad_request(
                    "invalid_content",
                    "reported content must be 1-4000 characters",
                ));
            }
            text
        }
        (Some(crate::api::e2ee::MLS_APPLICATION), None) => {
            return Err(ApiError::bad_request(
                "content_required",
                "reports of encrypted messages must include the decrypted content",
            ))
        }
        (Some(_), _) => return Err(ApiError::not_found("message")),
    };
    if sf(author) == me {
        return Err(ApiError::bad_request(
            "invalid_target",
            "you cannot report your own message",
        ));
    }
    let guild_id = match &access {
        ChannelAccess::Guild { guild_id, .. } => Some(*guild_id),
        ChannelAccess::Dm { .. } => None,
    };
    let escalated = req.escalate || req.category == ReportCategory::Illegal || guild_id.is_none();

    let id = state.ids.next();
    let inserted = sqlx::query(
        "INSERT INTO reports (id, guild_id, channel_id, message_id, reporter_id,
                              reported_user_id, category, reason, message_content, escalated,
                              content_unverified)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
         ON CONFLICT DO NOTHING",
    )
    .bind(db_id(id))
    .bind(guild_id.map(db_id))
    .bind(db_id(channel_id))
    .bind(db_id(message_id))
    .bind(db_id(me))
    .bind(author)
    .bind(req.category.as_str())
    .bind(reason)
    .bind(&content)
    .bind(escalated)
    .bind(unverified)
    .execute(&state.db)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(ApiError::conflict(
            "already_reported",
            "you already have an open report for this message",
        ));
    }
    tracing::info!(report_id = %id, %channel_id, escalated, "message reported");
    let row = fetch_report(&state, id).await?;
    reviews::report_changed(&state, &row).await;
    Ok((StatusCode::CREATED, Json(to_report(&state, row))))
}

/// Checks reported content of an encrypted message against the franking
/// tag of `source`: the reported message itself or a later edit of it by
/// the same author in the same channel.
async fn verify_franking(
    state: &AppState,
    channel_id: Snowflake,
    source: Snowflake,
    reported: Snowflake,
    author: i64,
    key: &str,
    content: &str,
) -> ApiResult<()> {
    let invalid = || {
        ApiError::bad_request(
            "invalid_franking",
            "the reported content does not match what the author sent",
        )
    };
    if source != reported && source.0 < reported.0 {
        return Err(invalid());
    }
    let row: Option<(Option<String>, bool)> = sqlx::query_as(
        "SELECT franking_tag, mls_edit FROM messages
         WHERE id = $1 AND channel_id = $2 AND author_id = $3 AND mls_kind = $4",
    )
    .bind(db_id(source))
    .bind(db_id(channel_id))
    .bind(author)
    .bind(crate::api::e2ee::MLS_APPLICATION)
    .fetch_optional(&state.db)
    .await?;
    match row {
        Some((Some(tag), edit))
            if (source == reported || edit)
                && rookla_e2ee::franking::verify(key, content, &tag) =>
        {
            Ok(())
        }
        _ => Err(invalid()),
    }
}

/// `GET /users/@me/reports`: the reporter's own reports and their status.
pub async fn mine(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<Vec<Report>>> {
    let rows: Vec<ReportRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{REPORT_SELECT} WHERE r.reporter_id = $1 ORDER BY r.id DESC LIMIT {PAGE}"
    )))
    .bind(db_id(me))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter().map(|r| to_report(&state, r)).collect(),
    ))
}

/// `GET /guilds/{guild}/reports?status=&before=`
pub async fn list_guild(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Query(query): Query<ReportQuery>,
) -> ApiResult<Json<Vec<Report>>> {
    let scope = ReportScope::load(&state, guild_id, me).await?;
    let rows: Vec<ReportRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{REPORT_SELECT} WHERE r.guild_id = $1 AND r.status = $2 AND r.id < $3
           AND ($4 OR r.channel_id = ANY($5)) AND ($6 OR r.reported_user_id <> $7)
         ORDER BY r.id DESC LIMIT {PAGE}"
    )))
    .bind(db_id(guild_id))
    .bind(status_code(query.status.unwrap_or(ReportStatus::Open)))
    .bind(query.before.map(db_id).unwrap_or(i64::MAX))
    .bind(scope.all_channels)
    .bind(&scope.channels)
    .bind(scope.owner)
    .bind(db_id(me))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter().map(|r| to_report(&state, r)).collect(),
    ))
}

/// How many open reports of the guild `me` may handle: the length of
/// [`list_guild`], and 0 for everyone who isn't a moderator.
pub async fn open_guild_reports(
    state: &AppState,
    guild_id: Snowflake,
    me: Snowflake,
) -> ApiResult<u64> {
    let scope = match ReportScope::load(state, guild_id, me).await {
        Ok(scope) => scope,
        // No moderator, or left the guild meanwhile.
        Err(e) if matches!(e.status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) => {
            return Ok(0)
        }
        Err(e) => return Err(e),
    };
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM reports WHERE guild_id = $1 AND status = $2
           AND ($3 OR channel_id = ANY($4)) AND ($5 OR reported_user_id <> $6)",
    )
    .bind(db_id(guild_id))
    .bind(STATUS_OPEN)
    .bind(scope.all_channels)
    .bind(&scope.channels)
    .bind(scope.owner)
    .bind(db_id(me))
    .fetch_one(&state.db)
    .await?;
    Ok(open as u64)
}

/// Which reports of a guild a moderator may handle.
struct ReportScope {
    /// Owner and administrators: also reports from deleted channels.
    all_channels: bool,
    /// Channels where they have MANAGE_MESSAGES.
    channels: Vec<i64>,
    owner: bool,
}

impl ReportScope {
    async fn load(state: &AppState, guild_id: Snowflake, me: Snowflake) -> ApiResult<Self> {
        let access = guild_access(&state.db, guild_id, me)
            .await?
            .require(Permissions::MANAGE_MESSAGES)?;
        let owner = access.owner_id == me;
        let all_channels = owner || access.permissions.has(Permissions::ADMINISTRATOR);
        let channels = if all_channels {
            Vec::new()
        } else {
            super::visible_channels(state, guild_id, me, access)
                .await?
                .into_iter()
                .filter(|c| {
                    c.my_permissions
                        .is_some_and(|p| p.has(Permissions::MANAGE_MESSAGES))
                })
                .map(|c| db_id(c.id))
                .collect()
        };
        Ok(Self {
            all_channels,
            channels,
            owner,
        })
    }

    fn covers(&self, row: &ReportRow, me: Snowflake) -> bool {
        (self.all_channels || self.channels.contains(&row.channel_id))
            && (self.owner || row.reported_id != db_id(me))
    }
}

async fn guild_report(
    state: &AppState,
    guild_id: Snowflake,
    report_id: Snowflake,
    me: Snowflake,
) -> ApiResult<ReportRow> {
    let scope = ReportScope::load(state, guild_id, me).await?;
    let row = fetch_report(state, report_id).await?;
    if row.guild_id != Some(db_id(guild_id)) || !scope.covers(&row, me) {
        return Err(ApiError::not_found("report"));
    }
    Ok(row)
}

/// `POST /guilds/{guild}/reports/{report}/resolve`
pub async fn resolve_guild(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, report_id)): Path<(Snowflake, Snowflake)>,
    Json(req): Json<ResolveReportRequest>,
) -> ApiResult<Json<Report>> {
    let row = guild_report(&state, guild_id, report_id, me).await?;
    let report = resolve(&state, row, me, req, Resolver::Guild(guild_id)).await?;
    Ok(Json(report))
}

/// `POST /guilds/{guild}/reports/{report}/escalate`
pub async fn escalate_guild(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, report_id)): Path<(Snowflake, Snowflake)>,
) -> ApiResult<Json<Report>> {
    guild_report(&state, guild_id, report_id, me).await?;
    sqlx::query("UPDATE reports SET escalated = true WHERE id = $1")
        .bind(db_id(report_id))
        .execute(&state.db)
        .await?;
    let row = fetch_report(&state, report_id).await?;
    reviews::report_changed(&state, &row).await;
    Ok(Json(to_report(&state, row)))
}

/// Who decides a report, and so which audit log records the decision.
pub enum Resolver {
    Guild(Snowflake),
    Operator,
}

/// Closes an open report, optionally deleting the reported message.
/// Shared by guild moderators and server operators. The decision, the
/// deletion and the audit entries are one transaction; of concurrent
/// decisions only the first succeeds.
pub async fn resolve(
    state: &AppState,
    row: ReportRow,
    me: Snowflake,
    req: ResolveReportRequest,
    resolver: Resolver,
) -> ApiResult<Report> {
    if req.status == ReportStatus::Open {
        return Err(ApiError::bad_request(
            "invalid_field",
            "status must be resolved or dismissed",
        ));
    }
    let already_resolved =
        || ApiError::conflict("already_resolved", "this report has already been handled");
    if row.status != STATUS_OPEN {
        return Err(already_resolved());
    }
    let resolution = match req.resolution.as_deref() {
        Some(r) if !r.trim().is_empty() => {
            Some(validate_text(r, limits::RESOLUTION_MAX, "resolution")?)
        }
        _ => None,
    };

    let mut tx = state.db.begin().await?;
    let claimed = sqlx::query(
        "UPDATE reports SET status = $2, resolution = $3, resolver_id = $4, resolved_at = now()
         WHERE id = $1 AND status = $5",
    )
    .bind(row.id)
    .bind(status_code(req.status))
    .bind(&resolution)
    .bind(db_id(me))
    .bind(STATUS_OPEN)
    .execute(&mut *tx)
    .await?;
    if claimed.rows_affected() == 0 {
        return Err(already_resolved());
    }
    let deleted = req.delete_message && {
        let deleted = sqlx::query("DELETE FROM messages WHERE id = $1 AND channel_id = $2")
            .bind(row.message_id)
            .bind(row.channel_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        deleted > 0 // 0: already gone
    };
    if let (true, Some(guild_id)) = (deleted, row.guild_id) {
        audit::record_in(
            &mut tx,
            state,
            sf(guild_id),
            me,
            action::MESSAGE_DELETE,
            Some(sf(row.message_id)),
            &[("report", &row.id.to_string())],
        )
        .await?;
    }
    let status = if req.status == ReportStatus::Resolved {
        "resolved"
    } else {
        "dismissed"
    };
    match resolver {
        Resolver::Guild(guild_id) => {
            audit::record_in(
                &mut tx,
                state,
                guild_id,
                me,
                action::REPORT_RESOLVE,
                Some(sf(row.id)),
                &[("status", status)],
            )
            .await?;
        }
        Resolver::Operator => {
            audit::record_operator_in(
                &mut tx,
                state,
                me,
                audit::operator::REPORT_RESOLVE,
                Some(sf(row.id)),
                &[("status", status)],
            )
            .await?;
        }
    }
    let participants: Vec<i64> = if deleted && row.guild_id.is_none() {
        sqlx::query_scalar("SELECT user_id FROM dm_participants WHERE channel_id = $1")
            .bind(row.channel_id)
            .fetch_all(&mut *tx)
            .await?
    } else {
        Vec::new()
    };
    tx.commit().await?;

    if deleted {
        let event = ServerEvent::MessageDelete {
            id: sf(row.message_id),
            channel_id: sf(row.channel_id),
        };
        match row.guild_id {
            Some(guild_id) => state.bus.publish(Topic::Guild(sf(guild_id)), event),
            None => {
                for user in participants {
                    state.bus.publish(Topic::User(sf(user)), event.clone());
                }
            }
        }
    }
    let row = fetch_report(state, sf(row.id)).await?;
    reviews::report_changed(state, &row).await;
    Ok(to_report(state, row))
}
