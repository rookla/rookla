//! What waits for the user's decision: open reports of guilds they
//! moderate, escalated reports (operators) and decorations to review.
//!
//! Clients show the numbers as badges. `REVIEWS_UPDATE` only says that they
//! may have changed and goes to people who can decide, never to others: it
//! would tell them that something was reported.

use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use rookla_proto::gateway::ServerEvent;
use rookla_proto::moderation::{GuildOpenReports, OpenReviews};
use rookla_proto::Snowflake;

use super::reports::{open_guild_reports, ReportRow};
use super::{admin, decorations};
use crate::auth::AuthUser;
use crate::error::ApiResult;
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

/// `GET /users/@me/reviews`
pub async fn open(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
) -> ApiResult<Json<OpenReviews>> {
    let candidates: Vec<i64> = sqlx::query_scalar(
        "SELECT m.guild_id FROM members m WHERE m.user_id = $1
           AND EXISTS (SELECT 1 FROM reports r WHERE r.guild_id = m.guild_id AND r.status = 0)
         ORDER BY m.guild_id",
    )
    .bind(db_id(me))
    .fetch_all(&state.db)
    .await?;
    let mut guilds = Vec::new();
    for guild_id in candidates.into_iter().map(sf) {
        let reports = open_guild_reports(&state, guild_id, me).await?;
        if reports > 0 {
            guilds.push(GuildOpenReports { guild_id, reports });
        }
    }
    let reports: i64 = if admin::is_admin(&state, me).await? {
        sqlx::query_scalar("SELECT count(*) FROM reports WHERE escalated AND status = 0")
            .fetch_one(&state.db)
            .await?
    } else {
        0
    };
    Ok(Json(OpenReviews {
        guilds,
        reports: reports as u64,
        decorations: decorations::open_reviews(&state, me).await?,
    }))
}

/// Tells everyone who may handle this report that it is new or changed.
/// The change is stored already, so a failure is only logged.
pub async fn report_changed(state: &AppState, report: &ReportRow) {
    if let Err(e) = try_report_changed(state, report).await {
        tracing::warn!(error = %e, "could not announce a changed report");
    }
}

async fn try_report_changed(state: &AppState, report: &ReportRow) -> sqlx::Result<()> {
    if let Some(guild_id) = report.guild_id() {
        let guild: Option<(i64, bool)> = sqlx::query_as(
            "SELECT owner_id, EXISTS (SELECT 1 FROM channels WHERE id = $2)
             FROM guilds WHERE id = $1",
        )
        .bind(db_id(guild_id))
        .bind(db_id(report.channel_id()))
        .fetch_optional(&state.db)
        .await?;
        if let Some((owner, channel_exists)) = guild {
            let reported = report.reported_user();
            state.bus.publish(
                Topic::Guild(guild_id),
                ServerEvent::ReviewsUpdate {
                    guild_id: Some(guild_id),
                    channel_id: channel_exists.then(|| report.channel_id()),
                    // Only owners handle reports about themselves.
                    hidden_from: (sf(owner) != reported).then_some(reported),
                },
            );
        }
    }
    if report.is_escalated() {
        publish_to(state, operators(state).await?);
    }
    Ok(())
}

/// Tells the operators and decoration reviewers that their queue changed.
pub async fn decorations_changed(state: &AppState) {
    match reviewers(state).await {
        Ok(ids) => publish_to(state, ids),
        Err(e) => tracing::warn!(error = %e, "could not announce a changed review queue"),
    }
}

/// Everyone who may review decorations, operators included.
async fn reviewers(state: &AppState) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar(
        "SELECT id FROM users WHERE home_server IS NULL AND username = ANY($1)
         UNION SELECT user_id FROM decoration_reviewers",
    )
    .bind(&state.config.admins)
    .fetch_all(&state.db)
    .await
}

/// Tells one user that what they may review changed.
pub fn reviewer_changed(state: &AppState, user: Snowflake) {
    publish_to(state, vec![db_id(user)]);
}

async fn operators(state: &AppState) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar("SELECT id FROM users WHERE home_server IS NULL AND username = ANY($1)")
        .bind(&state.config.admins)
        .fetch_all(&state.db)
        .await
}

fn publish_to(state: &AppState, users: Vec<i64>) {
    for id in users {
        state.bus.publish(
            Topic::User(sf(id)),
            ServerEvent::ReviewsUpdate {
                guild_id: None,
                channel_id: None,
                hidden_from: None,
            },
        );
    }
}
