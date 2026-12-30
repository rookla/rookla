//! The order a user gave their guilds in the guild rail.
//!
//! It names guilds of any server, so it lives at the user's home server.
//! Entries are neither checked against memberships nor removed when a guild
//! is left: clients skip and drop what they no longer know.

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use rookla_proto::api::{limits, GuildOrder, GuildRef};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::user_id::validate_server_name;
use rookla_proto::Snowflake;

use super::account::require_local;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::events::Topic;
use crate::state::{db_id, AppState};

pub async fn load(state: &AppState, me: Snowflake) -> ApiResult<Vec<GuildRef>> {
    let stored: Vec<String> = sqlx::query_scalar("SELECT guild_order FROM users WHERE id = $1")
        .bind(db_id(me))
        .fetch_one(&state.db)
        .await?;
    Ok(stored
        .iter()
        .filter_map(|entry| {
            let (server, id) = entry.split_once('|')?;
            Some(GuildRef {
                server: server.to_owned(),
                id: id.parse().ok()?,
            })
        })
        .collect())
}

/// `PUT /users/@me/guild-order`: replaces the order.
pub async fn update(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Json(req): Json<GuildOrder>,
) -> ApiResult<Json<GuildOrder>> {
    require_local(&state, me).await?;
    let invalid = |message: &str| ApiError::bad_request("invalid_guild_order", message);
    if req.guilds.len() > limits::GUILD_ORDER_MAX {
        return Err(invalid("too many guilds"));
    }
    let mut seen = HashSet::new();
    let mut guilds = Vec::with_capacity(req.guilds.len());
    for guild in req.guilds {
        let guild = GuildRef {
            server: guild.server.to_ascii_lowercase(),
            id: guild.id,
        };
        validate_server_name(&guild.server).map_err(|_| invalid("invalid server name"))?;
        if seen.insert(guild.clone()) {
            guilds.push(guild);
        }
    }
    let stored: Vec<String> = guilds
        .iter()
        .map(|g| format!("{}|{}", g.server, g.id))
        .collect();
    sqlx::query("UPDATE users SET guild_order = $2 WHERE id = $1")
        .bind(db_id(me))
        .bind(&stored)
        .execute(&state.db)
        .await?;
    let order = GuildOrder { guilds };
    state.bus.publish(
        Topic::User(me),
        ServerEvent::GuildOrderUpdate(order.clone()),
    );
    Ok(Json(order))
}
