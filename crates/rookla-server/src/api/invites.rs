//! Guild invites.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rookla_proto::api::{CreateInviteRequest, GuildDetail, Invite};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use sqlx::AssertSqlSafe;
use time::OffsetDateTime;

use super::{guild_access, load_guild_detail, load_member};
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

/// Longest allowed invite lifetime: 30 days.
const MAX_AGE_SECS: u32 = 30 * 24 * 60 * 60;

#[derive(sqlx::FromRow)]
struct InviteRow {
    code: String,
    guild_id: i64,
    guild_name: String,
    member_count: i64,
    expires_at: Option<OffsetDateTime>,
    max_uses: Option<i32>,
    uses: i32,
}

impl InviteRow {
    fn is_usable(&self) -> bool {
        self.expires_at
            .is_none_or(|t| t > OffsetDateTime::now_utc())
            && self.max_uses.is_none_or(|max| self.uses < max)
    }
}

impl From<InviteRow> for Invite {
    fn from(row: InviteRow) -> Self {
        Invite {
            code: row.code,
            guild_id: sf(row.guild_id),
            guild_name: row.guild_name,
            member_count: row.member_count,
            expires_at: row.expires_at,
            max_uses: row.max_uses,
            uses: row.uses,
        }
    }
}

const INVITE_SELECT: &str = "SELECT i.code, i.guild_id, g.name AS guild_name,
            (SELECT count(*) FROM members m WHERE m.guild_id = i.guild_id) AS member_count,
            i.expires_at, i.max_uses, i.uses
     FROM invites i JOIN guilds g ON g.id = i.guild_id";

/// 64 random bits, base64url encoded: 11 characters.
fn new_code() -> ApiResult<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("rng failed: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Json(req): Json<CreateInviteRequest>,
) -> ApiResult<(StatusCode, Json<Invite>)> {
    state.rate_limit(&format!("invite:{me}"), state.config.limits.invites)?;
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::CREATE_INVITE)?;
    if req.max_age_secs.is_some_and(|s| s == 0 || s > MAX_AGE_SECS)
        || req.max_uses.is_some_and(|u| u < 1)
    {
        return Err(ApiError::bad_request(
            "invalid_field",
            "invalid invite limits",
        ));
    }
    let expires_at = req
        .max_age_secs
        .map(|s| OffsetDateTime::now_utc() + time::Duration::seconds(i64::from(s)));
    let code = new_code()?;
    sqlx::query(
        "INSERT INTO invites (code, guild_id, creator_id, expires_at, max_uses)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(&code)
    .bind(db_id(guild_id))
    .bind(db_id(me))
    .bind(expires_at)
    .bind(req.max_uses)
    .execute(&state.db)
    .await?;
    let row = fetch(&state, &code).await?;
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::INVITE_CREATE,
        None,
        &[("code", &code)],
    )
    .await;
    Ok((StatusCode::CREATED, Json(row.into())))
}

async fn fetch(state: &AppState, code: &str) -> ApiResult<InviteRow> {
    sqlx::query_as(AssertSqlSafe(format!("{INVITE_SELECT} WHERE i.code = $1")))
        .bind(code)
        .fetch_optional(&state.db)
        .await?
        .filter(InviteRow::is_usable)
        .ok_or_else(|| ApiError::not_found("invite"))
}

pub async fn preview(
    State(state): State<Arc<AppState>>,
    AuthUser(_): AuthUser,
    Path(code): Path<String>,
) -> ApiResult<Json<Invite>> {
    Ok(Json(fetch(&state, &code).await?.into()))
}

#[derive(sqlx::FromRow)]
struct LockedInvite {
    guild_id: i64,
    expires_at: Option<OffsetDateTime>,
    max_uses: Option<i32>,
    uses: i32,
}

pub async fn accept(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(code): Path<String>,
) -> ApiResult<Json<GuildDetail>> {
    let mut tx = state.db.begin().await?;
    let row: Option<LockedInvite> = sqlx::query_as(
        "SELECT guild_id, expires_at, max_uses, uses FROM invites WHERE code = $1 FOR UPDATE",
    )
    .bind(&code)
    .fetch_optional(&mut *tx)
    .await?;
    let LockedInvite {
        guild_id,
        expires_at,
        max_uses,
        uses,
    } = row.ok_or_else(|| ApiError::not_found("invite"))?;
    let usable = expires_at.is_none_or(|t| t > OffsetDateTime::now_utc())
        && max_uses.is_none_or(|m| uses < m);
    if !usable {
        return Err(ApiError::not_found("invite"));
    }
    if super::moderation::is_banned(&mut *tx, sf(guild_id), me).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "banned",
            "you are banned from this guild",
        ));
    }

    let joined = sqlx::query(
        "INSERT INTO members (guild_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(guild_id)
    .bind(db_id(me))
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if joined {
        sqlx::query("UPDATE invites SET uses = uses + 1 WHERE code = $1")
            .bind(&code)
            .execute(&mut *tx)
            .await?;
        super::read_states::mark_guild_read(&mut *tx, guild_id, me).await?;
    }
    tx.commit().await?;

    let guild_id = sf(guild_id);
    let loaded = async {
        let detail = load_guild_detail(&state, guild_id, me).await?;
        let member = load_member(&state, guild_id, me).await?;
        ApiResult::Ok((detail, member))
    }
    .await;
    let (detail, member) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => {
            // The membership is committed but the event that subscribes
            // the user's connections can't be built: make them reconnect,
            // so READY includes the guild.
            if joined {
                state.guard.resync_user(me);
            }
            return Err(e);
        }
    };
    // GUILD_CREATE first: it subscribes the joining user's gateway sessions
    // to the guild, so they also receive the MEMBER_ADD. A repeated accept
    // sends it again, in case the first one never reached them.
    state
        .bus
        .publish(Topic::User(me), ServerEvent::GuildCreate(detail.clone()));
    if joined {
        state.bus.publish(
            Topic::Guild(guild_id),
            ServerEvent::MemberAdd { guild_id, member },
        );
    }
    Ok(Json(detail))
}
