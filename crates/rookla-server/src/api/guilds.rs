//! Guild lifecycle and membership.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{
    limits, CreateGuildRequest, Guild, GuildDetail, Member, MemberQuery, PageQuery,
    UpdateGuildRequest,
};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use sqlx::AssertSqlSafe;

use super::{
    guild_access, load_guild_detail, GuildRow, MemberRow, GUILD_COLUMNS, KIND_TEXT, MEMBER_GROUP,
    MEMBER_SELECT,
};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, AppState};

pub async fn create(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<CreateGuildRequest>,
) -> ApiResult<(StatusCode, Json<GuildDetail>)> {
    state.rate_limit(&format!("guild:{me}"), state.config.limits.guilds)?;
    let name = validate_text(&req.name, limits::GUILD_NAME_MAX, "name")?;
    let guild_id = state.ids.next();
    let channel_id = state.ids.next();

    let mut tx = state.db.begin().await?;
    // Waits for an account deletion in progress and then refuses: a guild
    // must not end up owned by a deleted account.
    let created = sqlx::query(
        "INSERT INTO guilds (id, name, owner_id)
         SELECT $1, $2, id FROM users WHERE id = $3 AND deleted_at IS NULL FOR KEY SHARE",
    )
    .bind(db_id(guild_id))
    .bind(&name)
    .bind(db_id(me))
    .execute(&mut *tx)
    .await?;
    if created.rows_affected() == 0 {
        return Err(ApiError::unauthorized());
    }
    // The @everyone role shares the guild's id.
    sqlx::query(
        "INSERT INTO roles (id, guild_id, name, permissions, position) VALUES ($1, $1, '@everyone', $2, 0)",
    )
    .bind(db_id(guild_id))
    .bind(Permissions::DEFAULT_EVERYONE.0 as i64)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO members (guild_id, user_id) VALUES ($1, $2)")
        .bind(db_id(guild_id))
        .bind(db_id(me))
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO channels (id, kind, guild_id, name, position) VALUES ($1, $2, $3, 'general', 0)",
    )
    .bind(db_id(channel_id))
    .bind(KIND_TEXT)
    .bind(db_id(guild_id))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let detail = load_guild_detail(&state, guild_id, me).await?;
    state
        .bus
        .publish(Topic::User(me), ServerEvent::GuildCreate(detail.clone()));
    Ok((StatusCode::CREATED, Json(detail)))
}

pub async fn get(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
) -> ApiResult<Json<GuildDetail>> {
    Ok(Json(load_guild_detail(&state, guild_id, me).await?))
}

pub async fn update(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Json(req): Json<UpdateGuildRequest>,
) -> ApiResult<Json<Guild>> {
    let access = guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_GUILD)?;
    if let Some(new_owner) = req.owner_id {
        return transfer(&state, guild_id, me, access, new_owner).await;
    }
    let name = req
        .name
        .as_deref()
        .map(|n| validate_text(n, limits::GUILD_NAME_MAX, "name"))
        .transpose()?;
    let row: GuildRow = sqlx::query_as(AssertSqlSafe(format!(
        "UPDATE guilds SET name = COALESCE($2, name) WHERE id = $1 RETURNING {GUILD_COLUMNS}"
    )))
    .bind(db_id(guild_id))
    .bind(name)
    .fetch_one(&state.db)
    .await?;
    let guild = Guild::from(row);
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::GuildUpdate(guild.clone()),
    );
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::GUILD_UPDATE,
        None,
        &[("name", &guild.name)],
    )
    .await;
    Ok(Json(guild))
}

/// Hands a guild over to another member. The old owner keeps their roles.
async fn transfer(
    state: &Arc<AppState>,
    guild_id: Snowflake,
    me: Snowflake,
    access: super::GuildAccess,
    new_owner: Snowflake,
) -> ApiResult<Json<Guild>> {
    if access.owner_id != me {
        return Err(ApiError::forbidden());
    }
    let eligible: Option<bool> = sqlx::query_scalar(
        "SELECT u.suspended_at IS NULL FROM members m JOIN users u ON u.id = m.user_id
         WHERE m.guild_id = $1 AND m.user_id = $2",
    )
    .bind(db_id(guild_id))
    .bind(db_id(new_owner))
    .fetch_optional(&state.db)
    .await?;
    match eligible {
        None => return Err(ApiError::not_found("member")),
        Some(false) => {
            return Err(ApiError::bad_request(
                "invalid_target",
                "suspended users cannot own guilds",
            ))
        }
        Some(true) => {}
    }
    let guild = set_owner(state, guild_id, me, new_owner).await?;
    Ok(Json(guild))
}

/// Makes `new_owner` (a member) the owner of the guild and tells everyone.
pub async fn set_owner(
    state: &Arc<AppState>,
    guild_id: Snowflake,
    me: Snowflake,
    new_owner: Snowflake,
) -> ApiResult<Guild> {
    // The new owner must still be an active member when the row changes:
    // the lock waits for an account deletion in progress and then sees it.
    let row: Option<GuildRow> = sqlx::query_as(AssertSqlSafe(format!(
        "UPDATE guilds SET owner_id = $2 WHERE id = $1
           AND EXISTS (SELECT 1 FROM users u JOIN members m ON m.user_id = u.id AND m.guild_id = $1
                       WHERE u.id = $2 AND u.deleted_at IS NULL AND u.suspended_at IS NULL
                       FOR KEY SHARE OF u)
         RETURNING {GUILD_COLUMNS}"
    )))
    .bind(db_id(guild_id))
    .bind(db_id(new_owner))
    .fetch_optional(&state.db)
    .await?;
    let row = row.ok_or_else(|| ApiError::not_found("member"))?;
    let guild = Guild::from(row);
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::GuildUpdate(guild.clone()),
    );
    // Both permission sets changed: clients and gateway sessions reload.
    for user in [me, new_owner] {
        let member = super::load_member(state, guild_id, user).await?;
        state.bus.publish(
            Topic::Guild(guild_id),
            ServerEvent::MemberUpdate { guild_id, member },
        );
    }
    let owner = new_owner.to_string();
    crate::audit::record(
        state,
        guild_id,
        me,
        crate::audit::action::GUILD_UPDATE,
        None,
        &[("owner", &owner)],
    )
    .await;
    Ok(guild)
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    let access = guild_access(&state.db, guild_id, me).await?;
    if access.owner_id != me {
        return Err(ApiError::forbidden());
    }
    remove(&state, guild_id).await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::GuildDelete { id: guild_id },
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes a guild with everything in it, including its icon. Returns its
/// name, or `None` if it didn't exist. Callers publish `GUILD_DELETE`.
pub async fn remove(state: &AppState, guild_id: Snowflake) -> ApiResult<Option<String>> {
    let row: Option<(String, Option<String>)> =
        sqlx::query_as("DELETE FROM guilds WHERE id = $1 RETURNING name, icon_hash")
            .bind(db_id(guild_id))
            .fetch_optional(&state.db)
            .await?;
    let Some((name, icon)) = row else {
        return Ok(None);
    };
    if let Some(hash) = icon {
        super::guild_icons::delete_blob(state, guild_id, &hash).await;
    }
    Ok(Some(name))
}

pub async fn members(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Query(page): Query<MemberQuery>,
) -> ApiResult<Json<Vec<Member>>> {
    guild_access(&state.db, guild_id, me).await?;
    if let Some(ids) = &page.ids {
        let ids: Vec<i64> = ids
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| s.trim().parse::<i64>())
            .collect::<Result<_, _>>()
            .map_err(|_| ApiError::bad_request("invalid_ids", "ids must be user ids"))?;
        if ids.len() > limits::MEMBER_LOOKUP_MAX {
            return Err(ApiError::bad_request(
                "invalid_ids",
                format!("at most {} ids", limits::MEMBER_LOOKUP_MAX),
            ));
        }
        let rows: Vec<MemberRow> = sqlx::query_as(AssertSqlSafe(format!(
            "{MEMBER_SELECT} WHERE m.guild_id = $1 AND m.user_id = ANY($2)
             {MEMBER_GROUP} ORDER BY m.joined_at, u.id"
        )))
        .bind(db_id(guild_id))
        .bind(&ids)
        .fetch_all(&state.db)
        .await?;
        return Ok(Json(
            rows.into_iter().map(|r| state.member_from_row(r)).collect(),
        ));
    }
    if let Some(query) = &page.query {
        let query = query.trim().to_lowercase();
        if query.is_empty() || query.chars().count() > limits::DISPLAY_NAME_MAX {
            return Err(ApiError::bad_request("invalid_query", "invalid search"));
        }
        // Prefix match on the username or the display name.
        let pattern = format!(
            "{}%",
            query
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        let rows: Vec<MemberRow> = sqlx::query_as(AssertSqlSafe(format!(
            "{MEMBER_SELECT} WHERE m.guild_id = $1
               AND (lower(u.username) LIKE $2 OR lower(u.display_name) LIKE $2)
             {MEMBER_GROUP} ORDER BY lower(u.display_name), u.id LIMIT $3"
        )))
        .bind(db_id(guild_id))
        .bind(&pattern)
        .bind(limits::MEMBER_SEARCH_MAX)
        .fetch_all(&state.db)
        .await?;
        return Ok(Json(
            rows.into_iter().map(|r| state.member_from_row(r)).collect(),
        ));
    }
    let page = PageQuery {
        after: page.after,
        limit: page.limit,
    };
    // Oldest members first; `after` continues behind that member.
    let rows: Vec<MemberRow> = sqlx::query_as(AssertSqlSafe(format!(
        "{MEMBER_SELECT} WHERE m.guild_id = $1
           AND ($2::BIGINT IS NULL OR (m.joined_at, m.user_id) >
                (SELECT joined_at, user_id FROM members WHERE guild_id = $1 AND user_id = $2))
         {MEMBER_GROUP} ORDER BY m.joined_at, u.id LIMIT $3"
    )))
    .bind(db_id(guild_id))
    .bind(page.after.map(db_id))
    .bind(page.limit())
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter().map(|r| state.member_from_row(r)).collect(),
    ))
}

pub async fn leave(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
) -> ApiResult<StatusCode> {
    let access = guild_access(&state.db, guild_id, me).await?;
    if access.owner_id == me {
        return Err(ApiError::bad_request(
            "owner_cannot_leave",
            "the owner cannot leave the guild; delete it instead",
        ));
    }
    sqlx::query("DELETE FROM members WHERE guild_id = $1 AND user_id = $2")
        .bind(db_id(guild_id))
        .bind(db_id(me))
        .execute(&state.db)
        .await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::MemberRemove {
            guild_id,
            user_id: me,
        },
    );
    state
        .bus
        .publish(Topic::User(me), ServerEvent::GuildDelete { id: guild_id });
    Ok(StatusCode::NO_CONTENT)
}
