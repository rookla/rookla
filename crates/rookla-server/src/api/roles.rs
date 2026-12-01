//! Roles and role assignment.
//!
//! Hierarchy rules (owner is exempt from all of them):
//! - Managing roles requires [`Permissions::MANAGE_ROLES`].
//! - You can only edit, delete or assign roles positioned *below* your own
//!   highest role.
//! - You cannot grant permissions you do not have yourself.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{limits, CreateRoleRequest, Role, UpdateRoleRequest};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::{Permissions, Snowflake};

use super::{guild_access, load_member, GuildAccess, RoleRow};
use crate::auth::AuthUser;
use crate::error::{validate_text, ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, AppState};

const ROLE_COLUMNS: &str = "id, guild_id, name, permissions, position, mentionable";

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
    sqlx::query_as(&format!(
        "SELECT {ROLE_COLUMNS} FROM roles WHERE id = $1 AND guild_id = $2"
    ))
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

    // New roles go to the bottom, directly above @everyone.
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE roles SET position = position + 1 WHERE guild_id = $1 AND position >= 1")
        .bind(db_id(guild_id))
        .execute(&mut *tx)
        .await?;
    let row: RoleRow = sqlx::query_as(&format!(
        "INSERT INTO roles (id, guild_id, name, permissions, position, mentionable)
         VALUES ($1, $2, $3, $4, 1, $5)
         RETURNING {ROLE_COLUMNS}"
    ))
    .bind(db_id(state.ids.next()))
    .bind(db_id(guild_id))
    .bind(&name)
    .bind(permissions.0 as i64)
    .bind(req.mentionable)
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
        check_grantable(&access, p)?;
    }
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

    let row: RoleRow = sqlx::query_as(&format!(
        "UPDATE roles SET name = COALESCE($3, name),
                          permissions = COALESCE($4, permissions),
                          position = COALESCE($5, position),
                          mentionable = COALESCE($6, mentionable)
         WHERE id = $1 AND guild_id = $2 RETURNING {ROLE_COLUMNS}"
    ))
    .bind(db_id(role_id))
    .bind(db_id(guild_id))
    .bind(name)
    .bind(permissions.map(|p| p.0 as i64))
    .bind(position)
    .bind(req.mentionable)
    .fetch_one(&state.db)
    .await?;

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
    sqlx::query("DELETE FROM channel_overwrites WHERE target_id = $1 AND target_kind = 0")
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
    // Ensures the target is a member (404 otherwise).
    load_member(state, guild_id, user_id).await?;

    let query = if add {
        "INSERT INTO member_roles (guild_id, user_id, role_id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM member_roles WHERE guild_id = $1 AND user_id = $2 AND role_id = $3"
    };
    sqlx::query(query)
        .bind(db_id(guild_id))
        .bind(db_id(user_id))
        .bind(db_id(role_id))
        .execute(&state.db)
        .await?;

    let member = load_member(state, guild_id, user_id).await?;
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
