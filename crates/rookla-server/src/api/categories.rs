//! Channel categories: named groups that sort a guild's sidebar.
//!
//! Categories carry no permissions. Every member sees all of them (clients
//! hide empty ones from members who can't manage channels); which channels
//! a member sees inside is decided per channel as before. All changes need
//! MANAGE_CHANNELS and are announced with the full list in
//! `CATEGORIES_UPDATE`.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{limits, CategoryRequest, ChannelCategory, ReorderCategoriesRequest};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use sqlx::{AssertSqlSafe, PgExecutor};

use super::{guild_access, load_channel, ChannelRow, CHANNEL_COLUMNS};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

#[derive(sqlx::FromRow)]
struct CategoryRow {
    id: i64,
    guild_id: i64,
    name: String,
    position: i32,
}

impl From<CategoryRow> for ChannelCategory {
    fn from(row: CategoryRow) -> Self {
        ChannelCategory {
            id: sf(row.id),
            guild_id: sf(row.guild_id),
            name: row.name,
            position: row.position,
        }
    }
}

/// A guild's categories, by position.
pub async fn load(db: impl PgExecutor<'_>, guild_id: Snowflake) -> ApiResult<Vec<ChannelCategory>> {
    let rows: Vec<CategoryRow> = sqlx::query_as(
        "SELECT id, guild_id, name, position FROM channel_categories
         WHERE guild_id = $1 ORDER BY position, id",
    )
    .bind(db_id(guild_id))
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(ChannelCategory::from).collect())
}

fn normalize_name(raw: &str) -> ApiResult<String> {
    validate_text(raw, limits::CATEGORY_NAME_MAX, "name")
}

async fn require_manage(state: &AppState, guild_id: Snowflake, me: Snowflake) -> ApiResult<()> {
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_CHANNELS)?;
    Ok(())
}

/// Publishes the guild's current categories and returns them.
async fn announce(state: &AppState, guild_id: Snowflake) -> ApiResult<Vec<ChannelCategory>> {
    let categories = load(&state.db, guild_id).await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::CategoriesUpdate {
            guild_id,
            categories: categories.clone(),
        },
    );
    Ok(categories)
}

/// `POST /guilds/{id}/categories`: a new category at the end.
pub async fn create(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Json(req): Json<CategoryRequest>,
) -> ApiResult<(StatusCode, Json<ChannelCategory>)> {
    require_manage(&state, guild_id, me).await?;
    let name = normalize_name(&req.name)?;
    let id = state.ids.next();
    let mut tx = state.db.begin().await?;
    // Serializes concurrent creations so the limit holds.
    sqlx::query("SELECT id FROM guilds WHERE id = $1 FOR UPDATE")
        .bind(db_id(guild_id))
        .execute(&mut *tx)
        .await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM channel_categories WHERE guild_id = $1")
            .bind(db_id(guild_id))
            .fetch_one(&mut *tx)
            .await?;
    if count as usize >= limits::CATEGORIES_MAX {
        return Err(ApiError::bad_request(
            "too_many_categories",
            format!(
                "a guild can have at most {} categories",
                limits::CATEGORIES_MAX
            ),
        ));
    }
    let row: CategoryRow = sqlx::query_as(
        "INSERT INTO channel_categories (id, guild_id, name, position)
         VALUES ($1, $2, $3,
                 (SELECT COALESCE(max(position) + 1, 0) FROM channel_categories WHERE guild_id = $2))
         RETURNING id, guild_id, name, position",
    )
    .bind(db_id(id))
    .bind(db_id(guild_id))
    .bind(&name)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    announce(&state, guild_id).await?;
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::CATEGORY_CREATE,
        Some(id),
        &[("name", &name)],
    )
    .await;
    Ok((StatusCode::CREATED, Json(row.into())))
}

/// `PATCH /guilds/{id}/categories/{category}`: renames a category.
pub async fn update(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, category_id)): Path<(Snowflake, Snowflake)>,
    Json(req): Json<CategoryRequest>,
) -> ApiResult<Json<ChannelCategory>> {
    require_manage(&state, guild_id, me).await?;
    let name = normalize_name(&req.name)?;
    let row: CategoryRow = sqlx::query_as(
        "UPDATE channel_categories SET name = $3 WHERE id = $1 AND guild_id = $2
         RETURNING id, guild_id, name, position",
    )
    .bind(db_id(category_id))
    .bind(db_id(guild_id))
    .bind(&name)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("category"))?;
    announce(&state, guild_id).await?;
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::CATEGORY_UPDATE,
        Some(category_id),
        &[("name", &name)],
    )
    .await;
    Ok(Json(row.into()))
}

/// `PATCH /guilds/{id}/categories`: the new order of all categories.
pub async fn reorder(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Json(req): Json<ReorderCategoriesRequest>,
) -> ApiResult<Json<Vec<ChannelCategory>>> {
    require_manage(&state, guild_id, me).await?;
    let mut tx = state.db.begin().await?;
    let mut have: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM channel_categories WHERE guild_id = $1 ORDER BY id FOR UPDATE",
    )
    .bind(db_id(guild_id))
    .fetch_all(&mut *tx)
    .await?;
    let order: Vec<i64> = req.category_ids.iter().map(|id| db_id(*id)).collect();
    let mut wanted = order.clone();
    wanted.sort_unstable();
    have.sort_unstable();
    if wanted != have {
        return Err(ApiError::bad_request(
            "invalid_field",
            "category_ids must list every category exactly once",
        ));
    }
    for (position, id) in order.iter().enumerate() {
        sqlx::query("UPDATE channel_categories SET position = $2 WHERE id = $1")
            .bind(id)
            .bind(position as i32)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let categories = announce(&state, guild_id).await?;
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::CATEGORY_UPDATE,
        None,
        &[("reordered", &categories.len().to_string())],
    )
    .await;
    Ok(Json(categories))
}

/// `DELETE /guilds/{id}/categories/{category}`: its channels move to the
/// end of the uncategorized ones.
pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, category_id)): Path<(Snowflake, Snowflake)>,
) -> ApiResult<StatusCode> {
    require_manage(&state, guild_id, me).await?;
    let mut tx = state.db.begin().await?;
    let name: String = sqlx::query_scalar(
        "SELECT name FROM channel_categories WHERE id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(db_id(category_id))
    .bind(db_id(guild_id))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::not_found("category"))?;
    let moved: Vec<ChannelRow> = sqlx::query_as(AssertSqlSafe(format!(
        "UPDATE channels SET category_id = NULL,
                position = position + (SELECT COALESCE(max(position) + 1, 0) FROM channels
                                       WHERE guild_id = $1 AND category_id IS NULL)
         WHERE guild_id = $1 AND category_id = $2 RETURNING {CHANNEL_COLUMNS}"
    )))
    .bind(db_id(guild_id))
    .bind(db_id(category_id))
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM channel_categories WHERE id = $1")
        .bind(db_id(category_id))
        .execute(&mut *tx)
        .await?;
    // Close the gap.
    sqlx::query(
        "UPDATE channel_categories c SET position = o.rank - 1
         FROM (SELECT id, row_number() OVER (ORDER BY position, id) AS rank
               FROM channel_categories WHERE guild_id = $1) o
         WHERE c.id = o.id",
    )
    .bind(db_id(guild_id))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    for row in moved {
        let channel = load_channel(&state, row).await?;
        state
            .bus
            .publish(Topic::Guild(guild_id), ServerEvent::ChannelUpdate(channel));
    }
    announce(&state, guild_id).await?;
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::CATEGORY_DELETE,
        Some(category_id),
        &[("name", &name)],
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
