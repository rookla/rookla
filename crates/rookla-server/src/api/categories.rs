//! Channel categories: named groups that sort a guild's sidebar.
//!
//! A category can carry permission overwrites, which its channels inherit
//! (see [`super::perms`]). Members see a category if they have
//! VIEW_CHANNELS in it or in one of its channels; others are 404. Changes
//! need MANAGE_CHANNELS in the category, overwrites MANAGE_ROLES. They are
//! announced with the full list in `CATEGORIES_UPDATE`, which the gateway
//! cuts down to the categories each receiver can see.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{
    limits, CategoryRequest, ChannelCategory, PermissionOverwrite, ReorderCategoriesRequest,
    SetOverwriteRequest,
};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use sqlx::{AssertSqlSafe, PgConnection, PgExecutor};

use super::channels::{overwrite_bits, OverwriteContext, POSITION_MAX};
use super::perms::{GuildOverwrites, GuildSnapshot, MemberContext};
use super::{guild_access, load_channel, ChannelRow, GuildAccess, CHANNEL_COLUMNS};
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
            overwrites: Vec::new(),
        }
    }
}

/// A guild's categories, by position.
pub async fn load(
    db: impl PgExecutor<'_>,
    guild_id: Snowflake,
    overwrites: &GuildOverwrites,
) -> ApiResult<Vec<ChannelCategory>> {
    let rows: Vec<CategoryRow> = sqlx::query_as(
        "SELECT id, guild_id, name, position FROM channel_categories
         WHERE guild_id = $1 ORDER BY position, id",
    )
    .bind(db_id(guild_id))
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let own = overwrites.own(row.id);
            ChannelCategory {
                overwrites: own.iter().map(PermissionOverwrite::from).collect(),
                ..row.into()
            }
        })
        .collect())
}

fn normalize_name(raw: &str) -> ApiResult<String> {
    validate_text(raw, limits::CATEGORY_NAME_MAX, "name")
}

/// A member's access to a category they can see.
pub(super) struct CategoryAccess {
    /// Guild-level access.
    guild: GuildAccess,
    /// Permissions in the category, after its overwrites.
    permissions: Permissions,
    member: MemberContext,
    overwrites: GuildOverwrites,
}

impl CategoryAccess {
    pub fn require(&self, perm: Permissions) -> ApiResult<()> {
        if self.permissions.has(perm) {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }
}

/// Loads a user's access to a category: 404 if it doesn't exist or they
/// can't see it.
pub(super) async fn access(
    conn: &mut PgConnection,
    guild_id: Snowflake,
    category_id: Snowflake,
    me: Snowflake,
) -> ApiResult<CategoryAccess> {
    let guild = guild_access(&mut *conn, guild_id, me).await?;
    let member = MemberContext::load(&mut *conn, guild_id, me, guild).await?;
    let overwrites = GuildOverwrites::load(conn, guild_id).await?;
    let id = db_id(category_id);
    if !overwrites.category_visible(&member, id) {
        return Err(ApiError::not_found("category"));
    }
    Ok(CategoryAccess {
        guild,
        permissions: member.channel_permissions(overwrites.effective(id)),
        member,
        overwrites,
    })
}

/// Serializes changes to what channels inherit (category overwrites, moves
/// between categories, deleted categories) until the transaction ends. Take
/// it before channel locks. Doesn't block rows that reference the guild.
pub(super) async fn lock_layout(conn: &mut PgConnection, guild_id: Snowflake) -> ApiResult<()> {
    sqlx::query("SELECT id FROM guilds WHERE id = $1 FOR NO KEY UPDATE")
        .bind(db_id(guild_id))
        .execute(conn)
        .await?;
    Ok(())
}

/// Locks a category's channels, so overwrite edits in them wait.
async fn lock_channels(
    conn: &mut PgConnection,
    guild_id: Snowflake,
    category_id: Snowflake,
) -> ApiResult<()> {
    sqlx::query(
        "SELECT id FROM channels WHERE category_id = $1 AND guild_id = $2
         ORDER BY id FOR NO KEY UPDATE",
    )
    .bind(db_id(category_id))
    .bind(db_id(guild_id))
    .execute(conn)
    .await?;
    Ok(())
}

/// Publishes the guild's current categories and returns them (all of them:
/// filter before answering a request).
pub(super) async fn announce(
    state: &AppState,
    guild_id: Snowflake,
) -> ApiResult<Vec<ChannelCategory>> {
    let mut conn = state.db.acquire().await?;
    let overwrites = GuildOverwrites::load(&mut conn, guild_id).await?;
    let categories = load(&mut *conn, guild_id, &overwrites).await?;
    drop(conn);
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
    guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_CHANNELS)?;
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
    let mut conn = state.db.acquire().await?;
    access(&mut conn, guild_id, category_id, me)
        .await?
        .require(Permissions::MANAGE_CHANNELS)?;
    drop(conn);
    let name = normalize_name(&req.name)?;
    sqlx::query("UPDATE channel_categories SET name = $3 WHERE id = $1 AND guild_id = $2")
        .bind(db_id(category_id))
        .bind(db_id(guild_id))
        .bind(&name)
        .execute(&state.db)
        .await?;
    let category = announce(&state, guild_id)
        .await?
        .into_iter()
        .find(|c| c.id == category_id)
        .ok_or_else(|| ApiError::not_found("category"))?;
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::CATEGORY_UPDATE,
        Some(category_id),
        &[("name", &name)],
    )
    .await;
    Ok(Json(category))
}

/// `PATCH /guilds/{id}/categories`: the new order of all categories the
/// caller can see. Hidden ones keep their place.
pub async fn reorder(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Json(req): Json<ReorderCategoriesRequest>,
) -> ApiResult<Json<Vec<ChannelCategory>>> {
    let guild = guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_CHANNELS)?;
    let mut tx = state.db.begin().await?;
    lock_layout(&mut tx, guild_id).await?;
    let all: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM channel_categories WHERE guild_id = $1 ORDER BY position, id",
    )
    .bind(db_id(guild_id))
    .fetch_all(&mut *tx)
    .await?;
    let member = MemberContext::load(&mut *tx, guild_id, me, guild).await?;
    let overwrites = GuildOverwrites::load(&mut tx, guild_id).await?;
    let mut have: Vec<i64> = all
        .iter()
        .copied()
        .filter(|id| overwrites.category_visible(&member, *id))
        .collect();
    let order: Vec<i64> = req.category_ids.iter().map(|id| db_id(*id)).collect();
    let mut wanted = order.clone();
    wanted.sort_unstable();
    have.sort_unstable();
    if wanted != have {
        return Err(ApiError::bad_request(
            "invalid_field",
            "category_ids must list every category you can see exactly once",
        ));
    }
    let mut next = order.iter();
    for (position, id) in all.iter().enumerate() {
        let id = if have.contains(id) {
            next.next().unwrap_or(id)
        } else {
            id
        };
        sqlx::query("UPDATE channel_categories SET position = $2 WHERE id = $1")
            .bind(id)
            .bind(position as i32)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    announce(&state, guild_id).await?;
    let categories = GuildSnapshot::load(&state.db, guild_id)
        .await?
        .categories_for(&member);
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
/// end of the uncategorized ones and keep the permissions they inherited as
/// their own, so deleting a category never reveals a hidden channel.
pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, category_id)): Path<(Snowflake, Snowflake)>,
) -> ApiResult<StatusCode> {
    let mut tx = state.db.begin().await?;
    lock_layout(&mut tx, guild_id).await?;
    let name: String = sqlx::query_scalar(
        "SELECT name FROM channel_categories WHERE id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(db_id(category_id))
    .bind(db_id(guild_id))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::not_found("category"))?;
    lock_channels(&mut tx, guild_id, category_id).await?;
    let access = access(&mut tx, guild_id, category_id, me).await?;
    access.require(Permissions::MANAGE_CHANNELS)?;
    for channel in access.overwrites.channels_in(db_id(category_id)) {
        for o in access.overwrites.effective(channel) {
            sqlx::query(
                "INSERT INTO channel_overwrites (channel_id, target_id, target_kind, allow, deny)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (channel_id, target_id)
                 DO UPDATE SET allow = EXCLUDED.allow, deny = EXCLUDED.deny",
            )
            .bind(channel)
            .bind(o.target_id)
            .bind(o.target_kind)
            .bind(o.allow)
            .bind(o.deny)
            .execute(&mut *tx)
            .await?;
        }
    }
    let moved: Vec<ChannelRow> = sqlx::query_as(AssertSqlSafe(format!(
        "UPDATE channels SET category_id = NULL,
                position = LEAST(position, {POSITION_MAX})
                         + (SELECT LEAST(COALESCE(max(position), -1), {POSITION_MAX}) + 1 FROM channels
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

/// Loads what an overwrite edit needs and locks the category's channels, so
/// the decision still holds when the write happens.
async fn overwrite_access(
    conn: &mut PgConnection,
    guild_id: Snowflake,
    category_id: Snowflake,
    me: Snowflake,
) -> ApiResult<(CategoryAccess, OverwriteContext)> {
    lock_layout(conn, guild_id).await?;
    lock_channels(conn, guild_id, category_id).await?;
    let access = access(conn, guild_id, category_id, me).await?;
    let ctx = OverwriteContext {
        me,
        guild_id,
        guild: access.guild.require(Permissions::MANAGE_ROLES)?,
        scope: access.permissions,
    };
    Ok((access, ctx))
}

/// No escalation: the caller needs the touched bits in the category and in
/// every channel that inherits them (that doesn't set them itself).
fn check_touched(
    access: &CategoryAccess,
    ctx: &OverwriteContext,
    category_id: Snowflake,
    target_id: Snowflake,
    touched: u64,
) -> ApiResult<()> {
    ctx.check_bits(touched)?;
    for channel in access.overwrites.channels_in(db_id(category_id)) {
        let own = access
            .overwrites
            .own(channel)
            .iter()
            .find(|o| o.target_id == db_id(target_id))
            .map_or(0, |o| (o.allow | o.deny) as u64);
        let mine = access
            .member
            .channel_permissions(access.overwrites.effective(channel));
        ctx.check_bits_in(touched & !own, mine).map_err(|_| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                "category_changes_channels",
                "a channel of this category would get permissions changed that you lack there",
            )
        })?;
    }
    Ok(())
}

/// `PUT /guilds/{id}/categories/{category}/overwrites/{target}`: creates or
/// replaces a permission overwrite the category's channels inherit.
///
/// Same rules as for channel overwrites, checked in the category and in each
/// channel that inherits the change. Returns the category, or `null` if the
/// change hid it from the caller.
pub async fn set_overwrite(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, category_id, target_id)): Path<(Snowflake, Snowflake, Snowflake)>,
    Json(req): Json<SetOverwriteRequest>,
) -> ApiResult<Json<Option<ChannelCategory>>> {
    let mut tx = state.db.begin().await?;
    let (access, ctx) = overwrite_access(&mut tx, guild_id, category_id, me).await?;
    let kind = ctx.check_new_target(&mut tx, req.kind, target_id).await?;
    let (allow, deny) = overwrite_bits(&req);
    // Replacing an overwrite also undoes the bits it set.
    let previous = existing(&access, category_id, target_id).map_or(0, |(_, bits)| bits);
    let touched = allow | deny | previous;
    check_touched(&access, &ctx, category_id, target_id, touched)?;
    sqlx::query(
        "INSERT INTO category_overwrites (category_id, target_id, target_kind, allow, deny)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (category_id, target_id)
         DO UPDATE SET target_kind = EXCLUDED.target_kind, allow = EXCLUDED.allow, deny = EXCLUDED.deny",
    )
    .bind(db_id(category_id))
    .bind(db_id(target_id))
    .bind(kind)
    .bind(allow as i64)
    .bind(deny as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::OVERWRITE_SET,
        Some(target_id),
        &[
            ("category", &category_id.to_string()),
            ("allow", &allow.to_string()),
            ("deny", &deny.to_string()),
        ],
    )
    .await;
    respond(&state, guild_id, category_id, &access).await
}

/// `DELETE /guilds/{id}/categories/{category}/overwrites/{target}`
pub async fn delete_overwrite(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, category_id, target_id)): Path<(Snowflake, Snowflake, Snowflake)>,
) -> ApiResult<Json<Option<ChannelCategory>>> {
    let mut tx = state.db.begin().await?;
    let (access, ctx) = overwrite_access(&mut tx, guild_id, category_id, me).await?;
    let (kind, bits) = existing(&access, category_id, target_id)
        .ok_or_else(|| ApiError::not_found("overwrite"))?;
    ctx.check_target(&mut tx, kind, target_id).await?;
    // Removing an overwrite changes the same bits as setting it did.
    check_touched(&access, &ctx, category_id, target_id, bits)?;
    sqlx::query("DELETE FROM category_overwrites WHERE category_id = $1 AND target_id = $2")
        .bind(db_id(category_id))
        .bind(db_id(target_id))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::OVERWRITE_DELETE,
        Some(target_id),
        &[("category", &category_id.to_string())],
    )
    .await;
    respond(&state, guild_id, category_id, &access).await
}

/// Target kind and bits of the category's current overwrite for a target.
fn existing(
    access: &CategoryAccess,
    category_id: Snowflake,
    target_id: Snowflake,
) -> Option<(i16, u64)> {
    access
        .overwrites
        .own(db_id(category_id))
        .iter()
        .find(|o| o.target_id == db_id(target_id))
        .map(|o| (o.target_kind, (o.allow | o.deny) as u64))
}

/// Announces the change and returns the category if the caller still sees it.
async fn respond(
    state: &AppState,
    guild_id: Snowflake,
    category_id: Snowflake,
    access: &CategoryAccess,
) -> ApiResult<Json<Option<ChannelCategory>>> {
    announce(state, guild_id).await?;
    let visible = GuildSnapshot::load(&state.db, guild_id)
        .await?
        .categories_for(&access.member);
    Ok(Json(visible.into_iter().find(|c| c.id == category_id)))
}
