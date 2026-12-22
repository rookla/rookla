//! Audit logs: who changed what in a guild, and what server operators did.
//!
//! [`record`] and [`record_operator`] never fail the request that
//! triggered them; errors are logged. Where the entry must exist whenever
//! the change does, use [`record_in`] / [`record_operator_in`] inside the
//! change's transaction.

use std::collections::BTreeMap;

use rookla_proto::Snowflake;
use sqlx::PgConnection;

use crate::error::ApiResult;
use crate::state::{db_id, AppState};

/// Stable action names stored in `audit_log.action`.
pub mod action {
    pub const GUILD_UPDATE: &str = "guild_update";
    pub const CHANNEL_CREATE: &str = "channel_create";
    pub const CHANNEL_UPDATE: &str = "channel_update";
    pub const CHANNEL_DELETE: &str = "channel_delete";
    pub const CATEGORY_CREATE: &str = "category_create";
    pub const CATEGORY_UPDATE: &str = "category_update";
    pub const CATEGORY_DELETE: &str = "category_delete";
    pub const OVERWRITE_SET: &str = "overwrite_set";
    pub const OVERWRITE_DELETE: &str = "overwrite_delete";
    pub const ROLE_CREATE: &str = "role_create";
    pub const ROLE_UPDATE: &str = "role_update";
    pub const ROLE_DELETE: &str = "role_delete";
    pub const MEMBER_ROLE_ADD: &str = "member_role_add";
    pub const MEMBER_ROLE_REMOVE: &str = "member_role_remove";
    pub const INVITE_CREATE: &str = "invite_create";
    pub const INVITE_DELETE: &str = "invite_delete";
    pub const MEMBER_KICK: &str = "member_kick";
    pub const MEMBER_BAN: &str = "member_ban";
    pub const MEMBER_UNBAN: &str = "member_unban";
    pub const MESSAGE_DELETE: &str = "message_delete";
    pub const REPORT_RESOLVE: &str = "report_resolve";
    pub const VOICE_MUTE: &str = "voice_mute";
    pub const VOICE_UNMUTE: &str = "voice_unmute";
    pub const VOICE_DISCONNECT: &str = "voice_disconnect";
    pub const VOICE_MOVE: &str = "voice_move";
}

/// Stable action names stored in `operator_audit_log.action`.
pub mod operator {
    pub const USER_SUSPEND: &str = "user_suspend";
    pub const USER_UNSUSPEND: &str = "user_unsuspend";
    pub const USER_BRANCH_SUSPEND: &str = "user_branch_suspend";
    pub const MEMBER_INVITES_SET: &str = "member_invites_set";
    pub const PUBLIC_DIRECTORY_SET: &str = "public_directory_set";
    pub const QUOTA_SET: &str = "quota_set";
    pub const QUOTA_RESET: &str = "quota_reset";
    pub const GUILD_DELETE: &str = "guild_delete";
    pub const REPORT_RESOLVE: &str = "report_resolve";
    pub const REGISTRATION_INVITE_CREATE: &str = "registration_invite_create";
    pub const REGISTRATION_INVITE_DELETE: &str = "registration_invite_delete";
    pub const PASSWORD_RESET_LINK: &str = "password_reset_link";
    pub const PASSWORD_SET_TEMPORARY: &str = "password_set_temporary";
    pub const TWO_FACTOR_DISABLE: &str = "two_factor_disable";
    pub const DECORATION_APPROVE: &str = "decoration_approve";
    pub const DECORATION_REJECT: &str = "decoration_reject";
    pub const DECORATION_REMOVE: &str = "decoration_remove";
    pub const DECORATION_REVIEWER_ADD: &str = "decoration_reviewer_add";
    pub const DECORATION_REVIEWER_REMOVE: &str = "decoration_reviewer_remove";
}

/// Appends an entry to the operator audit log.
pub async fn record_operator(
    state: &AppState,
    actor: Snowflake,
    action: &str,
    target: Option<Snowflake>,
    details: &[(&str, &str)],
) {
    let result = match state.db.acquire().await {
        Ok(mut conn) => record_operator_in(&mut conn, state, actor, action, target, details).await,
        Err(err) => Err(err.into()),
    };
    // The cause is already logged by the `sqlx::Error` conversion.
    if result.is_err() {
        tracing::error!(action, "failed to write operator audit log");
    }
}

/// Appends an entry to the operator audit log as part of `conn`'s
/// transaction.
pub async fn record_operator_in(
    conn: &mut PgConnection,
    state: &AppState,
    actor: Snowflake,
    action: &str,
    target: Option<Snowflake>,
    details: &[(&str, &str)],
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO operator_audit_log (id, actor_id, action, target_id, details)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(db_id(state.ids.next()))
    .bind(db_id(actor))
    .bind(action)
    .bind(target.map(db_id))
    .bind(details_json(details))
    .execute(conn)
    .await?;
    Ok(())
}

/// Appends an entry to a guild's audit log.
pub async fn record(
    state: &AppState,
    guild_id: Snowflake,
    actor: Snowflake,
    action: &str,
    target: Option<Snowflake>,
    details: &[(&str, &str)],
) {
    let result = match state.db.acquire().await {
        Ok(mut conn) => record_in(&mut conn, state, guild_id, actor, action, target, details).await,
        Err(err) => Err(err.into()),
    };
    if result.is_err() {
        tracing::error!(%guild_id, action, "failed to write audit log");
    }
}

/// Appends an entry to a guild's audit log as part of `conn`'s transaction.
pub async fn record_in(
    conn: &mut PgConnection,
    state: &AppState,
    guild_id: Snowflake,
    actor: Snowflake,
    action: &str,
    target: Option<Snowflake>,
    details: &[(&str, &str)],
) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO audit_log (id, guild_id, actor_id, action, target_id, details)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(db_id(state.ids.next()))
    .bind(db_id(guild_id))
    .bind(db_id(actor))
    .bind(action)
    .bind(target.map(db_id))
    .bind(details_json(details))
    .execute(conn)
    .await?;
    Ok(())
}

fn details_json(details: &[(&str, &str)]) -> String {
    let details: BTreeMap<&str, &str> = details.iter().copied().collect();
    serde_json::to_string(&details).unwrap_or_else(|_| "{}".to_owned())
}
