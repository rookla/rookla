//! Guild invites.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rookla_proto::api::{limits, CreateInviteRequest, GuildDetail, GuildInvite, Invite};
use rookla_proto::{Permissions, Snowflake};
use sqlx::AssertSqlSafe;
use time::OffsetDateTime;

use super::guild_access;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::state::{db_id, sf, AppState, UserRow};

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

/// Whether invite `i` still works (see [`InviteRow::is_usable`]).
const USABLE: &str = "((i.expires_at IS NULL OR i.expires_at > now())
     AND (i.max_uses IS NULL OR i.uses < i.max_uses))";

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
    let mut tx = state.db.begin().await?;
    // Concurrent creations wait, so the limit holds.
    super::categories::lock_layout(&mut tx, guild_id).await?;
    sqlx::query(AssertSqlSafe(format!(
        "DELETE FROM invites i WHERE i.guild_id = $1 AND NOT {USABLE}"
    )))
    .bind(db_id(guild_id))
    .execute(&mut *tx)
    .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM invites WHERE guild_id = $1")
        .bind(db_id(guild_id))
        .fetch_one(&mut *tx)
        .await?;
    if count as usize >= limits::INVITES_MAX {
        return Err(ApiError::bad_request(
            "too_many_invites",
            format!("a guild can have at most {} invites", limits::INVITES_MAX),
        ));
    }
    sqlx::query(
        "INSERT INTO invites (code, guild_id, creator_id, expires_at, max_uses)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(&code)
    .bind(db_id(guild_id))
    .bind(db_id(me))
    .bind(expires_at)
    .bind(req.max_uses)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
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

#[derive(sqlx::FromRow)]
struct ListedRow {
    #[sqlx(flatten)]
    invite: InviteRow,
    created_at: OffsetDateTime,
    creator_id: i64,
    username: String,
    home_server: Option<String>,
    display_name: String,
    avatar_hash: Option<String>,
}

/// `GET /guilds/{guild}/invites`: the usable invites, newest first.
pub async fn list(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
) -> ApiResult<Json<Vec<GuildInvite>>> {
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_GUILD)?;
    let rows: Vec<ListedRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT i.code, i.guild_id, g.name AS guild_name,
                (SELECT count(*) FROM members m WHERE m.guild_id = i.guild_id) AS member_count,
                i.expires_at, i.max_uses, i.uses, i.created_at, u.id AS creator_id,
                u.username, u.home_server, u.display_name, u.avatar_hash
         FROM invites i JOIN guilds g ON g.id = i.guild_id JOIN users u ON u.id = i.creator_id
         WHERE i.guild_id = $1 AND {USABLE} ORDER BY i.created_at DESC, i.code"
    )))
    .bind(db_id(guild_id))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| GuildInvite {
                invite: row.invite.into(),
                created_at: row.created_at,
                creator: state.user_from_row(UserRow {
                    id: row.creator_id,
                    username: row.username,
                    home_server: row.home_server,
                    display_name: row.display_name,
                    avatar_hash: row.avatar_hash,
                    ..Default::default()
                }),
            })
            .collect(),
    ))
}

/// `DELETE /invites/{code}`: by whoever created it or MANAGE_GUILD. Others
/// get the same answer as for a code that doesn't exist.
pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(code): Path<String>,
) -> ApiResult<StatusCode> {
    let not_found = || ApiError::not_found("invite");
    let row: Option<(i64, i64)> =
        sqlx::query_as("SELECT guild_id, creator_id FROM invites WHERE code = $1")
            .bind(&code)
            .fetch_optional(&state.db)
            .await?;
    let (guild, creator) = row.ok_or_else(not_found)?;
    let guild_id = sf(guild);
    let access = super::member_or_none(guild_access(&state.db, guild_id, me).await)?
        .ok_or_else(not_found)?;
    if sf(creator) != me && !access.permissions.has(Permissions::MANAGE_GUILD) {
        return Err(not_found());
    }
    let deleted = sqlx::query("DELETE FROM invites WHERE code = $1")
        .bind(&code)
        .execute(&state.db)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(not_found());
    }
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::INVITE_DELETE,
        None,
        &[("code", &code)],
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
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
    // The guild before the invite, like a deletion of the guild does.
    let guild: Option<i64> = sqlx::query_scalar("SELECT guild_id FROM invites WHERE code = $1")
        .bind(&code)
        .fetch_optional(&mut *tx)
        .await?;
    if let Some(guild) = guild {
        super::guilds::lock_owner(&mut tx, sf(guild)).await?;
    }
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
    let joined = super::guilds::add_member(&state, &mut tx, sf(guild_id), me).await?;
    if joined.is_some() {
        sqlx::query("UPDATE invites SET uses = uses + 1 WHERE code = $1")
            .bind(&code)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    super::guilds::finish_join(&state, sf(guild_id), me, joined)
        .await
        .map(Json)
}
