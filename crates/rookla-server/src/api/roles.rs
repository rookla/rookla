//! Roles and role assignment.
//!
//! Hierarchy rules (owner is exempt from all of them):
//! - Managing roles requires [`Permissions::MANAGE_ROLES`].
//! - You can only edit, delete or assign roles positioned *below* your own
//!   highest role.
//! - You cannot grant permissions you do not have yourself. For role
//!   assignment that includes the role's channel overwrites: adding or
//!   removing a role must not give the member channel permissions the
//!   editor lacks in that channel. Deleting a role takes it from everyone
//!   who has it, so the same goes for each of them.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{limits, CreateRoleRequest, ReorderRolesRequest, Role, UpdateRoleRequest};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};
use sqlx::{AssertSqlSafe, PgConnection};

use super::perms::{compute_access, GuildOverwrites, MemberContext, OverwriteRow, TARGET_ROLE};
use super::{guild_access, load_member, load_member_on, GuildAccess, RoleRow};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

const ROLE_COLUMNS: &str = "id, guild_id, name, permissions, position, mentionable, color";

fn check_color(color: u32) -> ApiResult<i32> {
    if color > 0xFF_FFFF {
        return Err(ApiError::bad_request(
            "invalid_field",
            "color must be 0xRRGGBB",
        ));
    }
    Ok(color as i32)
}

fn check_grantable(access: &GuildAccess, wanted: Permissions) -> ApiResult<()> {
    if access.permissions.has(Permissions::ADMINISTRATOR) || wanted.0 & !access.permissions.0 == 0 {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

fn check_below(access: &GuildAccess, role: &RoleRow) -> ApiResult<()> {
    if role.position < access.top_position {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

async fn fetch_role(
    state: &AppState,
    guild_id: Snowflake,
    role_id: Snowflake,
) -> ApiResult<RoleRow> {
    sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {ROLE_COLUMNS} FROM roles WHERE id = $1 AND guild_id = $2"
    )))
    .bind(db_id(role_id))
    .bind(db_id(guild_id))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("role"))
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Json(req): Json<CreateRoleRequest>,
) -> ApiResult<(StatusCode, Json<Role>)> {
    let access = guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_ROLES)?;
    let name = validate_text(&req.name, limits::ROLE_NAME_MAX, "name")?;
    let permissions = req.permissions.truncate();
    check_grantable(&access, permissions)?;
    let color = check_color(req.color)?;

    // New roles go to the bottom, directly above @everyone.
    let mut tx = state.db.begin().await?;
    // Concurrent creations wait, so the limit holds.
    super::categories::lock_layout(&mut tx, guild_id).await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM roles WHERE guild_id = $1 AND id <> $1")
            .bind(db_id(guild_id))
            .fetch_one(&mut *tx)
            .await?;
    if count as usize >= limits::ROLES_MAX {
        return Err(ApiError::bad_request(
            "too_many_roles",
            format!("a guild can have at most {} roles", limits::ROLES_MAX),
        ));
    }
    sqlx::query("UPDATE roles SET position = position + 1 WHERE guild_id = $1 AND position >= 1")
        .bind(db_id(guild_id))
        .execute(&mut *tx)
        .await?;
    let row: RoleRow = sqlx::query_as(AssertSqlSafe(format!(
        "INSERT INTO roles (id, guild_id, name, permissions, position, mentionable, color)
         VALUES ($1, $2, $3, $4, 1, $5, $6)
         RETURNING {ROLE_COLUMNS}"
    )))
    .bind(db_id(state.ids.next()))
    .bind(db_id(guild_id))
    .bind(&name)
    .bind(permissions.0 as i64)
    .bind(req.mentionable)
    .bind(color)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

    let role = Role::from(row);
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::RoleCreate(role.clone()),
    );
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::ROLE_CREATE,
        Some(role.id),
        &[("name", &role.name)],
    )
    .await;
    Ok((StatusCode::CREATED, Json(role)))
}

pub async fn update(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, role_id)): Path<(Snowflake, Snowflake)>,
    Json(req): Json<UpdateRoleRequest>,
) -> ApiResult<Json<Role>> {
    let access = guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_ROLES)?;
    let role = fetch_role(&state, guild_id, role_id).await?;
    check_below(&access, &role)?;
    let is_everyone = role_id == guild_id;

    let name = match req.name.as_deref() {
        Some(_) if is_everyone => {
            return Err(ApiError::bad_request(
                "invalid_field",
                "@everyone cannot be renamed",
            ))
        }
        Some(n) => Some(validate_text(n, limits::ROLE_NAME_MAX, "name")?),
        None => None,
    };
    let permissions = req.permissions.map(Permissions::truncate);
    if let Some(p) = permissions {
        // Only what the edit adds: a role may already have more than the
        // caller, who can still rename it.
        check_grantable(&access, Permissions(p.0 & !(role.permissions as u64)))?;
    }
    let color = req.color.map(check_color).transpose()?;
    let position = match req.position {
        Some(_) if is_everyone => {
            return Err(ApiError::bad_request(
                "invalid_field",
                "@everyone cannot be moved",
            ))
        }
        Some(p) if p < 1 || p >= access.top_position => return Err(ApiError::forbidden()),
        p => p,
    };

    let row: RoleRow = sqlx::query_as(AssertSqlSafe(format!(
        "UPDATE roles SET name = COALESCE($3, name),
                          permissions = COALESCE($4, permissions),
                          position = COALESCE($5, position),
                          mentionable = COALESCE($6, mentionable),
                          color = COALESCE($7, color)
         WHERE id = $1 AND guild_id = $2 AND permissions = $8 RETURNING {ROLE_COLUMNS}"
    )))
    .bind(db_id(role_id))
    .bind(db_id(guild_id))
    .bind(name)
    .bind(permissions.map(|p| p.0 as i64))
    .bind(position)
    .bind(req.mentionable)
    .bind(color)
    .bind(role.permissions)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| {
        ApiError::conflict(
            "role_changed",
            "someone else just changed this role; try again",
        )
    })?;

    let role = Role::from(row);
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::RoleUpdate(role.clone()),
    );
    let perms = role.permissions.to_string();
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::ROLE_UPDATE,
        Some(role.id),
        &[("name", &role.name), ("permissions", &perms)],
    )
    .await;
    Ok(Json(role))
}

/// Reorders all roles at once (positions 1..n, bottom to top), so
/// positions never collide. Roles at or above the caller's top role must
/// keep their place.
pub async fn reorder(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(guild_id): Path<Snowflake>,
    Json(req): Json<ReorderRolesRequest>,
) -> ApiResult<Json<Vec<Role>>> {
    let access = guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_ROLES)?;
    let mut tx = state.db.begin().await?;
    // Lock the guild's roles so concurrent edits can't interleave.
    let current: Vec<RoleRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {ROLE_COLUMNS} FROM roles WHERE guild_id = $1 AND id <> $1
         ORDER BY position, id FOR UPDATE"
    )))
    .bind(db_id(guild_id))
    .fetch_all(&mut *tx)
    .await?;
    let mut wanted: Vec<i64> = req.role_ids.iter().map(|id| db_id(*id)).collect();
    let mut have: Vec<i64> = current.iter().map(|r| r.id).collect();
    let order = wanted.clone();
    wanted.sort_unstable();
    have.sort_unstable();
    if wanted != have {
        return Err(ApiError::bad_request(
            "invalid_field",
            "role_ids must list every role except @everyone exactly once",
        ));
    }
    let mut changed = Vec::new();
    for (index, id) in order.iter().enumerate() {
        let new_position = index as i32 + 1;
        let old = current.iter().find(|r| r.id == *id).expect("checked above");
        // Old positions may collide; compare by rank for roles at the top.
        let old_rank = current.iter().position(|r| r.id == *id).expect("checked") as i32 + 1;
        let protected = old.position >= access.top_position || new_position >= access.top_position;
        if protected && old_rank != new_position {
            return Err(ApiError::forbidden());
        }
        if old.position != new_position {
            changed.push((*id, new_position));
        }
    }
    let mut roles = Vec::new();
    for (id, position) in changed {
        let row: RoleRow = sqlx::query_as(AssertSqlSafe(format!(
            "UPDATE roles SET position = $2 WHERE id = $1 RETURNING {ROLE_COLUMNS}"
        )))
        .bind(id)
        .bind(position)
        .fetch_one(&mut *tx)
        .await?;
        roles.push(Role::from(row));
    }
    tx.commit().await?;
    for role in &roles {
        state.bus.publish(
            Topic::Guild(guild_id),
            ServerEvent::RoleUpdate(role.clone()),
        );
    }
    if !roles.is_empty() {
        crate::audit::record(
            &state,
            guild_id,
            me,
            crate::audit::action::ROLE_UPDATE,
            None,
            &[("reordered", &roles.len().to_string())],
        )
        .await;
    }
    Ok(Json(roles))
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, role_id)): Path<(Snowflake, Snowflake)>,
) -> ApiResult<StatusCode> {
    let access = guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_ROLES)?;
    if role_id == guild_id {
        return Err(ApiError::bad_request(
            "invalid_role",
            "@everyone cannot be deleted",
        ));
    }
    let role = fetch_role(&state, guild_id, role_id).await?;
    check_below(&access, &role)?;
    let mut tx = state.db.begin().await?;
    // Locked, so nobody gets the role between the check and the deletion.
    sqlx::query("SELECT 1 FROM roles WHERE id = $1 FOR UPDATE")
        .bind(db_id(role_id))
        .execute(&mut *tx)
        .await?;
    check_deletion(&mut tx, guild_id, me, access, role_id).await?;
    sqlx::query("DELETE FROM channel_overwrites WHERE target_id = $1 AND target_kind = 0")
        .bind(db_id(role_id))
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM category_overwrites WHERE target_id = $1 AND target_kind = 0")
        .bind(db_id(role_id))
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM roles WHERE id = $1")
        .bind(db_id(role_id))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::RoleDelete {
            id: role_id,
            guild_id,
        },
    );
    crate::audit::record(
        &state,
        guild_id,
        me,
        crate::audit::action::ROLE_DELETE,
        Some(role_id),
        &[("name", &role.name)],
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Refuses a role's deletion if a member who has it would gain channel
/// permissions the editor lacks there, because the role denies them.
async fn check_deletion(
    conn: &mut PgConnection,
    guild_id: Snowflake,
    me: Snowflake,
    access: GuildAccess,
    role_id: Snowflake,
) -> ApiResult<()> {
    if access.permissions.has(Permissions::ADMINISTRATOR) {
        return Ok(());
    }
    let role = db_id(role_id);
    let is_role = |o: &OverwriteRow| o.target_kind == TARGET_ROLE && o.target_id == role;
    let overwrites = GuildOverwrites::load(&mut *conn, guild_id).await?;
    // In effect with and without the role, where it denies something.
    let scopes: Vec<(&[OverwriteRow], Vec<OverwriteRow>)> = overwrites
        .scopes()
        .filter(|ows| ows.iter().any(|o| is_role(o) && o.deny != 0))
        .map(|ows| (ows, ows.iter().filter(|o| !is_role(o)).cloned().collect()))
        .collect();
    if scopes.is_empty() {
        return Ok(());
    }
    let owner_id: i64 = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = $1")
        .bind(db_id(guild_id))
        .fetch_one(&mut *conn)
        .await?;
    let roles: Vec<(i64, i64, i32)> =
        sqlx::query_as("SELECT id, permissions, position FROM roles WHERE guild_id = $1")
            .bind(db_id(guild_id))
            .fetch_all(&mut *conn)
            .await?;
    let holders: Vec<(i64, Vec<i64>)> = sqlx::query_as(
        "SELECT user_id, array_agg(role_id) FROM member_roles
         WHERE guild_id = $1
           AND user_id IN (SELECT user_id FROM member_roles WHERE guild_id = $1 AND role_id = $2)
         GROUP BY user_id",
    )
    .bind(db_id(guild_id))
    .bind(role)
    .fetch_all(&mut *conn)
    .await?;
    let context = |user_id: i64, role_ids: Vec<i64>| MemberContext {
        guild_id: db_id(guild_id),
        user_id,
        access: compute_access(
            guild_id,
            sf(owner_id),
            sf(user_id),
            roles
                .iter()
                .filter(|(id, ..)| *id == db_id(guild_id) || role_ids.contains(id))
                .map(|(id, perms, position)| (*id, *perms as u64, *position)),
        ),
        role_ids,
    };
    let editor = MemberContext::load(&mut *conn, guild_id, me, access).await?;
    let lacking: Vec<u64> = scopes
        .iter()
        .map(|(with, _)| Permissions::CHANNEL_SCOPED.0 & !editor.channel_permissions(*with).0)
        .collect();
    for (user_id, role_ids) in holders {
        let remaining = role_ids.iter().copied().filter(|id| *id != role).collect();
        let before = context(user_id, role_ids);
        let after = context(user_id, remaining);
        for ((with, without), lacking) in scopes.iter().zip(&lacking) {
            let gained =
                after.channel_permissions(without).0 & !before.channel_permissions(*with).0;
            if gained & lacking != 0 {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "role_deletion_grants_channel_permissions",
                    "deleting the role would give its members channel permissions you lack",
                ));
            }
        }
    }
    Ok(())
}

pub async fn assign(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, user_id, role_id)): Path<(Snowflake, Snowflake, Snowflake)>,
) -> ApiResult<StatusCode> {
    change_assignment(&state, me, guild_id, user_id, role_id, true).await
}

pub async fn unassign(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path((guild_id, user_id, role_id)): Path<(Snowflake, Snowflake, Snowflake)>,
) -> ApiResult<StatusCode> {
    change_assignment(&state, me, guild_id, user_id, role_id, false).await
}

/// A member's current guild access and roles, as seen by `conn`.
async fn member_context(
    conn: &mut PgConnection,
    guild_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<MemberContext> {
    let access = guild_access(&mut *conn, guild_id, user_id).await?;
    MemberContext::load(&mut *conn, guild_id, user_id, access).await
}

async fn change_assignment(
    state: &AppState,
    me: Snowflake,
    guild_id: Snowflake,
    user_id: Snowflake,
    role_id: Snowflake,
    add: bool,
) -> ApiResult<StatusCode> {
    let access = guild_access(&state.db, guild_id, me)
        .await?
        .require(Permissions::MANAGE_ROLES)?;
    if role_id == guild_id {
        return Err(ApiError::bad_request(
            "invalid_role",
            "@everyone is implicit and cannot be assigned",
        ));
    }
    let role = fetch_role(state, guild_id, role_id).await?;
    check_below(&access, &role)?;
    if add {
        // Handing out a role grants its permissions.
        check_grantable(&access, Permissions(role.permissions as u64))?;
    }
    // Ensures the target is a member (404 otherwise).
    load_member(state, guild_id, user_id).await?;

    let query = if add {
        "INSERT INTO member_roles (guild_id, user_id, role_id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM member_roles WHERE guild_id = $1 AND user_id = $2 AND role_id = $3"
    };
    let mut tx = state.db.begin().await?;
    let overwrites = GuildOverwrites::load(&mut tx, guild_id).await?;
    let role_overwrites: Vec<_> = overwrites
        .scopes()
        .filter_map(|ows| {
            ows.iter()
                .find(|o| o.target_kind == TARGET_ROLE && o.target_id == db_id(role_id))
                .map(|o| (ows, (o.allow | o.deny) as u64))
        })
        .collect();
    let check = !role_overwrites.is_empty() && !access.permissions.has(Permissions::ADMINISTRATOR);
    let before = if check {
        // The editor too: they may be assigning the role to themselves.
        let editor = MemberContext::load(&mut *tx, guild_id, me, access).await?;
        Some((member_context(&mut tx, guild_id, user_id).await?, editor))
    } else {
        None
    };
    sqlx::query(query)
        .bind(db_id(guild_id))
        .bind(db_id(user_id))
        .bind(db_id(role_id))
        .execute(&mut *tx)
        .await?;
    if let Some((before, editor)) = before {
        // Compare the member's channel permissions before and after, in
        // every channel and category where this role has an overwrite (its
        // own or inherited). Bits outside the overwrite only change through
        // the role's guild permissions, which `check_grantable` covers.
        let after = member_context(&mut tx, guild_id, user_id).await?;
        for (ows, touched) in role_overwrites {
            let gained = after.channel_permissions(ows).0
                & !before.channel_permissions(ows).0
                & touched
                & Permissions::CHANNEL_SCOPED.0;
            if gained & !editor.channel_permissions(ows).0 != 0 {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "role_grants_channel_permissions",
                    "the role would give the member channel permissions you lack",
                ));
            }
        }
    }
    // Before the commit: afterwards a failure would leave everyone, the
    // gateway included, with the old roles.
    let member = load_member_on(state, &mut *tx, guild_id, user_id).await?;
    tx.commit().await?;
    state.bus.publish(
        Topic::Guild(guild_id),
        ServerEvent::MemberUpdate { guild_id, member },
    );
    let action = if add {
        crate::audit::action::MEMBER_ROLE_ADD
    } else {
        crate::audit::action::MEMBER_ROLE_REMOVE
    };
    crate::audit::record(
        state,
        guild_id,
        me,
        action,
        Some(user_id),
        &[("role", &role_id.to_string())],
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
