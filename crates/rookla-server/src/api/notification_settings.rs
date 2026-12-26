//! Per-user notification settings for guilds and channels.
//!
//! Stored on the server hosting the guild or channel (like read states), so
//! a user's devices share them. The server only stores them; clients apply
//! levels and muting to unread markers and notifications.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rookla_proto::api::{NotificationLevel, NotificationSetting, UpdateNotificationSettingRequest};
use rookla_proto::gateway::ServerEvent;
use rookla_proto::Snowflake;

use super::{channel_access, guild_access};
use crate::auth::AuthUser;
use crate::error::ApiResult;
use crate::events::Topic;
use crate::state::{db_id, sf, AppState};

fn level_to_db(level: Option<NotificationLevel>) -> Option<i16> {
    level.map(|l| match l {
        NotificationLevel::All => 0,
        NotificationLevel::Mentions => 1,
        NotificationLevel::Nothing => 2,
    })
}

fn level_from_db(level: Option<i16>) -> Option<NotificationLevel> {
    match level? {
        0 => Some(NotificationLevel::All),
        1 => Some(NotificationLevel::Mentions),
        2 => Some(NotificationLevel::Nothing),
        _ => None,
    }
}

/// `PUT /users/@me/notification-settings/{target}`: sets the user's
/// setting for a guild they belong to or a channel they can see. A setting
/// without level and not muted is the default and is removed.
pub async fn update(
    State(state): State<Arc<AppState>>,
    AuthUser(me): AuthUser,
    Path(target): Path<Snowflake>,
    Json(req): Json<UpdateNotificationSettingRequest>,
) -> ApiResult<Json<NotificationSetting>> {
    // A guild the user is in, or else a channel they can see.
    match guild_access(&state.db, target, me).await {
        Ok(_) => {}
        Err(e) if e.status == StatusCode::NOT_FOUND => {
            channel_access(&state, target, me)
                .await
                .map_err(|e| e.hide("target"))?;
        }
        Err(e) => return Err(e),
    }
    if req.level.is_none() && !req.muted {
        sqlx::query("DELETE FROM notification_settings WHERE user_id = $1 AND target_id = $2")
            .bind(db_id(me))
            .bind(db_id(target))
            .execute(&state.db)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO notification_settings (user_id, target_id, level, muted)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (user_id, target_id) DO UPDATE SET level = $3, muted = $4",
        )
        .bind(db_id(me))
        .bind(db_id(target))
        .bind(level_to_db(req.level))
        .bind(req.muted)
        .execute(&state.db)
        .await?;
    }
    let setting = NotificationSetting {
        target_id: target,
        level: req.level,
        muted: req.muted,
    };
    state.bus.publish(
        Topic::User(me),
        ServerEvent::NotificationSettingUpdate(setting.clone()),
    );
    Ok(Json(setting))
}

/// The user's settings for the given guilds and channels, and for DMs they
/// closed: a new message brings those back.
pub async fn load(
    state: &AppState,
    user: Snowflake,
    targets: &[Snowflake],
) -> ApiResult<Vec<NotificationSetting>> {
    let ids: Vec<i64> = targets.iter().copied().map(db_id).collect();
    let rows: Vec<(i64, Option<i16>, bool)> = sqlx::query_as(
        "SELECT target_id, level, muted FROM notification_settings
         WHERE user_id = $1
           AND (target_id = ANY($2)
                OR target_id IN (SELECT channel_id FROM dm_participants
                                 WHERE user_id = $1 AND hidden))",
    )
    .bind(db_id(user))
    .bind(&ids)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(target, level, muted)| NotificationSetting {
            target_id: sf(target),
            level: level_from_db(level),
            muted,
        })
        .collect())
}
