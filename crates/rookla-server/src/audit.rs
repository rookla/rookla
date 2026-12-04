//! Audit logs: who changed what in a guild, and what server operators did.
//!
//! Recording never fails the request that triggered it; errors are logged.

use std::collections::BTreeMap;

use rookla_proto::Snowflake;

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
    pub const QUOTA_SET: &str = "quota_set";
    pub const QUOTA_RESET: &str = "quota_reset";
    pub const GUILD_DELETE: &str = "guild_delete";
    pub const REPORT_RESOLVE: &str = "report_resolve";
    pub const REGISTRATION_INVITE_CREATE: &str = "registration_invite_create";
    pub const REGISTRATION_INVITE_DELETE: &str = "registration_invite_delete";
    pub const PASSWORD_RESET_LINK: &str = "password_reset_link";
    pub const PASSWORD_SET_TEMPORARY: &str = "password_set_temporary";
    pub const TWO_FACTOR_DISABLE: &str = "two_factor_disable";
}

/// Appends an entry to the operator audit log.
pub async fn record_operator(
    state: &AppState,
    actor: Snowflake,
    action: &str,
    target: Option<Snowflake>,
    details: &[(&str, &str)],
) {
    let details: BTreeMap<&str, &str> = details.iter().copied().collect();
    let details = serde_json::to_string(&details).unwrap_or_else(|_| "{}".to_owned());
    let result = sqlx::query(
        "INSERT INTO operator_audit_log (id, actor_id, action, target_id, details)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(db_id(state.ids.next()))
    .bind(db_id(actor))
    .bind(action)
    .bind(target.map(db_id))
    .bind(details)
    .execute(&state.db)
    .await;
    if let Err(err) = result {
        tracing::error!(error = %err, action, "failed to write operator audit log");
    }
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
    let details: BTreeMap<&str, &str> = details.iter().copied().collect();
    let details = serde_json::to_string(&details).unwrap_or_else(|_| "{}".to_owned());
    let result = sqlx::query(
        "INSERT INTO audit_log (id, guild_id, actor_id, action, target_id, details)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(db_id(state.ids.next()))
    .bind(db_id(guild_id))
    .bind(db_id(actor))
    .bind(action)
    .bind(target.map(db_id))
    .bind(details)
    .execute(&state.db)
    .await;
    if let Err(err) = result {
        tracing::error!(error = %err, %guild_id, action, "failed to write audit log");
    }
}
