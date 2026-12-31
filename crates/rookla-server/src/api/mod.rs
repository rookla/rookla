//! Client API (`/api/v0`) and shared access-control helpers.

pub mod account;
pub mod admin;
pub mod attachments;
pub mod auth;
pub mod avatars;
pub mod categories;
mod channels;
pub mod data;
pub mod decorations;
pub mod e2ee;
pub mod guild_icons;
pub mod guild_order;
pub mod guilds;
mod image_cache;
mod invites;
pub mod member_invites;
mod messages;
pub mod moderation;
pub mod notification_settings;
pub mod perms;
pub mod privacy;
pub mod profiles;
pub mod read_states;
pub mod reports;
pub mod reviews;
mod roles;
pub mod two_factor;
pub mod unused_files;
pub mod users;

use std::sync::Arc;

use axum::http::StatusCode;
use axum::routing::{delete, get, patch, post, put};
use axum::Router;
use rookla_proto::api::{
    Channel, ChannelKind, Guild, GuildDetail, Member, PermissionOverwrite, Role,
};
use rookla_proto::{Permissions, Snowflake};
use sqlx::{AssertSqlSafe, PgExecutor};

use self::perms::{channel_overwrites, effective_overwrites, MemberContext, OverwriteRow};
use crate::error::{ApiError, ApiResult};
use crate::state::{db_id, sf, AppState, UserRow};

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/auth/register", post(auth::register))
        .route("/auth/registration", get(auth::registration))
        .route("/auth/login", post(auth::login))
        .route("/auth/refresh", post(auth::refresh))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/password-reset", post(auth::reset_password))
        .route(
            "/users/@me",
            get(users::me)
                .patch(account::update_me)
                .delete(data::delete_account),
        )
        .route("/users/@me/export", get(data::export))
        .route("/users/@me/account", get(account::account))
        .route("/users/@me/password", post(account::change_password))
        .route("/users/@me/two-factor/setup", post(two_factor::setup))
        .route("/users/@me/two-factor/enable", post(two_factor::enable))
        .route("/users/@me/two-factor/disable", post(two_factor::disable))
        .route(
            "/users/@me/two-factor/recovery-codes",
            post(two_factor::regenerate_recovery_codes),
        )
        .route("/users/@me/reports", get(reports::mine))
        .route("/users/@me/reviews", get(reviews::open))
        .route("/users/@me/attachments", get(attachments::own))
        .route("/users/@me/guilds", get(users::my_guilds))
        .route("/link-preview", get(crate::previews::preview))
        .route("/link-preview/image", get(crate::previews::image))
        .route(
            "/users/@me/notification-settings/{target_id}",
            put(notification_settings::update),
        )
        .route(
            "/users/@me/privacy",
            get(privacy::get).patch(privacy::update),
        )
        .route("/users/@me/guild-order", put(guild_order::update))
        .route(
            "/users/@me/blocks/{handle}",
            put(privacy::block).delete(privacy::unblock),
        )
        .route(
            "/users/@me/channels",
            get(users::my_dms).post(users::create_dm),
        )
        .route(
            "/users/@me/channels/{channel_id}",
            axum::routing::delete(users::close_dm),
        )
        .route("/guilds", post(guilds::create))
        .route(
            "/guilds/{guild_id}",
            get(guilds::get)
                .patch(guilds::update)
                .delete(guilds::delete),
        )
        .route("/guilds/{guild_id}/members", get(guilds::members))
        .route("/guilds/{guild_id}/messages/search", get(messages::search))
        .route("/guilds/public", get(guilds::directory))
        .route(
            "/guilds/{guild_id}/members/@me",
            put(guilds::join).delete(guilds::leave),
        )
        .route(
            "/guilds/{guild_id}/members/{user_id}",
            delete(moderation::kick),
        )
        .route(
            "/guilds/{guild_id}/members/{user_id}/voice",
            patch(crate::voice::update_member),
        )
        .route(
            "/guilds/{guild_id}/members/{user_id}/voice/move",
            post(crate::voice::move_member),
        )
        .route(
            "/channels/{channel_id}/viewers",
            get(guilds::channel_viewers),
        )
        .route("/channels/{channel_id}/voice", post(crate::voice::join))
        .route(
            "/channels/{channel_id}/voice/decline",
            post(crate::voice::decline),
        )
        .route(
            "/channels/{channel_id}/voice/@me",
            patch(crate::voice::update_self),
        )
        .route(
            "/channels/{channel_id}/voice/{user_id}",
            delete(crate::voice::disconnect),
        )
        .route("/voice/webhook", post(crate::voice::webhook))
        .route("/guilds/{guild_id}/bans", get(moderation::bans))
        .route(
            "/guilds/{guild_id}/bans/{user_id}",
            put(moderation::ban).delete(moderation::unban),
        )
        .route("/guilds/{guild_id}/audit-log", get(moderation::audit_log))
        .route("/guilds/{guild_id}/reports", get(reports::list_guild))
        .route(
            "/guilds/{guild_id}/reports/{report_id}/resolve",
            post(reports::resolve_guild),
        )
        .route(
            "/guilds/{guild_id}/reports/{report_id}/escalate",
            post(reports::escalate_guild),
        )
        .route(
            "/channels/{channel_id}/messages/{message_id}/report",
            post(reports::create),
        )
        .route("/admin/reports", get(admin::reports))
        .route("/admin/reports/stats", get(admin::report_stats))
        .route(
            "/admin/reports/{report_id}/resolve",
            post(admin::resolve_report),
        )
        .route("/admin/audit-log", get(admin::audit_log))
        .route("/admin/users", get(admin::users))
        .route(
            "/admin/users/{user_id}/suspension",
            put(admin::suspend).delete(admin::unsuspend),
        )
        .route(
            "/admin/users/{user_id}/password",
            put(admin::set_temporary_password),
        )
        .route(
            "/admin/users/{user_id}/password-reset",
            post(admin::create_password_reset),
        )
        .route(
            "/admin/users/{user_id}/two-factor",
            delete(admin::disable_two_factor),
        )
        .route(
            "/admin/users/{user_id}/quota",
            put(admin::set_quota).delete(admin::reset_quota),
        )
        .route("/admin/overview", get(admin::overview))
        .route(
            "/admin/registration-invites",
            get(admin::registration_invites).post(admin::create_registration_invite),
        )
        .route(
            "/admin/registration-invites/{code}",
            delete(admin::delete_registration_invite),
        )
        .route(
            "/admin/member-invites",
            get(member_invites::get_settings).put(member_invites::put_settings),
        )
        .route(
            "/admin/public-directory",
            get(guilds::get_directory_settings).put(guilds::put_directory_settings),
        )
        .route("/admin/invite-tree", get(member_invites::tree))
        .route(
            "/admin/users/{user_id}/branch-suspension",
            get(member_invites::count_branch).put(member_invites::suspend_branch),
        )
        .route(
            "/registration-invites",
            get(member_invites::list).post(member_invites::create),
        )
        .route(
            "/registration-invites/{code}",
            delete(member_invites::delete),
        )
        .route("/admin/guilds", get(admin::guilds))
        .route("/admin/guilds/{guild_id}", delete(admin::delete_guild))
        .route(
            "/guilds/{guild_id}/members/{user_id}/roles/{role_id}",
            put(roles::assign).delete(roles::unassign),
        )
        .route(
            "/guilds/{guild_id}/roles",
            post(roles::create).patch(roles::reorder),
        )
        .route(
            "/guilds/{guild_id}/roles/{role_id}",
            patch(roles::update).delete(roles::delete),
        )
        .route(
            "/guilds/{guild_id}/channels",
            post(channels::create).patch(channels::place),
        )
        .route(
            "/guilds/{guild_id}/categories",
            post(categories::create).patch(categories::reorder),
        )
        .route(
            "/guilds/{guild_id}/categories/{category_id}",
            patch(categories::update).delete(categories::delete),
        )
        .route(
            "/guilds/{guild_id}/categories/{category_id}/overwrites/{target_id}",
            put(categories::set_overwrite).delete(categories::delete_overwrite),
        )
        .route(
            "/guilds/{guild_id}/icon",
            put(guild_icons::upload).delete(guild_icons::remove),
        )
        .route("/guilds/{guild_id}/icon/{hash}", get(guild_icons::get))
        .route(
            "/guilds/{guild_id}/invites",
            get(invites::list).post(invites::create),
        )
        .route(
            "/channels/{channel_id}",
            patch(channels::update).delete(channels::delete),
        )
        .route(
            "/channels/{channel_id}/overwrites/{target_id}",
            put(channels::set_overwrite).delete(channels::delete_overwrite),
        )
        .route(
            "/channels/{channel_id}/messages",
            get(messages::history).post(messages::send),
        )
        .route("/channels/{channel_id}/ack", post(read_states::ack))
        .route("/channels/{channel_id}/typing", post(messages::typing))
        .route(
            "/channels/{channel_id}/attachments",
            post(attachments::upload),
        )
        .route("/attachments/limits", get(attachments::upload_limits))
        .route(
            "/users/@me/avatar",
            put(avatars::upload).delete(avatars::remove),
        )
        .route("/avatars/{username}/{hash}", get(avatars::get))
        .route("/avatar-proxy", get(avatars::proxy))
        .route(
            "/attachments/{attachment_id}",
            get(attachments::download).delete(attachments::delete),
        )
        .route(
            "/attachments/{attachment_id}/thumbnail",
            get(attachments::thumbnail),
        )
        .route(
            "/attachments/{attachment_id}/stream",
            get(attachments::stream).post(attachments::media_url),
        )
        .route(
            "/channels/{channel_id}/messages/{message_id}",
            patch(messages::edit).delete(messages::delete),
        )
        .route(
            "/invites/{code}",
            get(invites::preview)
                .post(invites::accept)
                .delete(invites::delete),
        )
        .merge(crate::federation::router())
        .merge(e2ee::router())
        .merge(profiles::router())
        .merge(decorations::router())
        .merge(crate::push::router())
}

// ------------------------------------------------------------ guild access

/// What a user may do in a guild they are a member of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuildAccess {
    pub owner_id: Snowflake,
    pub permissions: Permissions,
    /// Position of the member's highest role; owners rank above everything.
    pub top_position: i32,
}

impl GuildAccess {
    pub fn require(self, perm: Permissions) -> ApiResult<Self> {
        if self.permissions.has(perm) {
            Ok(self)
        } else {
            Err(ApiError::forbidden())
        }
    }
}

/// Loads the user's access to a guild. Non-members get 404 so that the
/// existence of guilds is not revealed.
pub async fn guild_access(
    db: impl PgExecutor<'_>,
    guild_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<GuildAccess> {
    // One row per role (@everyone + the member's), or a single row with
    // NULL role columns; no rows at all if not a member.
    type AccessRow = (i64, Option<i64>, Option<i64>, Option<i32>);
    let rows: Vec<AccessRow> = sqlx::query_as(
        "SELECT g.owner_id, r.id, r.permissions, r.position
         FROM guilds g
         JOIN members m ON m.guild_id = g.id AND m.user_id = $2
         LEFT JOIN roles r ON r.guild_id = g.id
              AND (r.id = g.id OR r.id IN (
                  SELECT mr.role_id FROM member_roles mr
                  WHERE mr.guild_id = g.id AND mr.user_id = $2))
         WHERE g.id = $1",
    )
    .bind(db_id(guild_id))
    .bind(db_id(user_id))
    .fetch_all(db)
    .await?;

    let owner_id = rows
        .first()
        .map(|r| sf(r.0))
        .ok_or_else(|| ApiError::not_found("guild"))?;
    let roles = rows
        .into_iter()
        .filter_map(|(_, id, perms, position)| Some((id?, perms? as u64, position?)));
    Ok(perms::compute_access(guild_id, owner_id, user_id, roles))
}

/// For [`guild_access`] of someone else: `None` if they aren't a member.
/// Other errors stay errors, so a check that compares ranks fails instead of
/// taking an unreadable target for a non-member.
pub fn member_or_none(access: ApiResult<GuildAccess>) -> ApiResult<Option<GuildAccess>> {
    match access {
        Ok(access) => Ok(Some(access)),
        Err(e) if e.status == StatusCode::NOT_FOUND => Ok(None),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------- channel access

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ChannelRow {
    pub id: i64,
    pub kind: i16,
    pub guild_id: Option<i64>,
    pub name: Option<String>,
    pub topic: Option<String>,
    pub position: i32,
    pub encrypted: bool,
    pub user_limit: Option<i16>,
    pub bitrate: Option<i16>,
    pub category_id: Option<i64>,
}

pub const KIND_TEXT: i16 = 0;
pub const KIND_DM: i16 = 1;
pub const KIND_VOICE: i16 = 2;

pub const CHANNEL_COLUMNS: &str =
    "id, kind, guild_id, name, topic, position, encrypted, user_limit, bitrate, category_id";

/// How the requesting user can access a channel.
pub enum ChannelAccess {
    Guild {
        guild_id: Snowflake,
        access: GuildAccess,
    },
    Dm {
        participants: Vec<Snowflake>,
    },
}

impl ChannelAccess {
    /// Checks a guild permission; DM participants may do everything that
    /// concerns their own messages.
    pub fn require(&self, perm: Permissions) -> ApiResult<()> {
        match self {
            Self::Guild { access, .. } => access.require(perm).map(|_| ()),
            Self::Dm { .. } => Ok(()),
        }
    }
}

/// Loads a channel and the user's access to it. Returns 404 if the channel
/// does not exist or the user cannot see it.
pub async fn channel_access(
    state: &AppState,
    channel_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<(ChannelRow, ChannelAccess)> {
    channel_access_on(&mut *state.db.acquire().await?, channel_id, user_id).await
}

/// Like [`channel_access`], on the caller's connection (inside a
/// transaction, where waiting for a second one can block the whole pool).
pub async fn channel_access_on(
    conn: &mut sqlx::PgConnection,
    channel_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<(ChannelRow, ChannelAccess)> {
    load_channel_access(conn, channel_id, user_id, false).await
}

/// Like [`channel_access`], inside a transaction, and locks the channel row
/// so concurrent edits of its settings (e.g. overwrites) run one after
/// another. `FOR NO KEY UPDATE` doesn't block messages referencing it.
pub async fn channel_access_locked(
    conn: &mut sqlx::PgConnection,
    channel_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<(ChannelRow, ChannelAccess)> {
    load_channel_access(conn, channel_id, user_id, true).await
}

async fn load_channel_access(
    conn: &mut sqlx::PgConnection,
    channel_id: Snowflake,
    user_id: Snowflake,
    lock: bool,
) -> ApiResult<(ChannelRow, ChannelAccess)> {
    let lock = if lock { " FOR NO KEY UPDATE" } else { "" };
    let channel: ChannelRow = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {CHANNEL_COLUMNS} FROM channels WHERE id = $1{lock}"
    )))
    .bind(db_id(channel_id))
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| ApiError::not_found("channel"))?;

    let access = match channel.guild_id {
        Some(guild_id) => {
            let guild_id = sf(guild_id);
            let mut access = guild_access(&mut *conn, guild_id, user_id)
                .await
                .map_err(|e| e.hide("channel"))?;
            let ctx = MemberContext::load(&mut *conn, guild_id, user_id, access).await?;
            let overwrites = effective_overwrites(conn, channel.id, channel.category_id).await?;
            access.permissions = ctx.channel_permissions(&overwrites);
            if !access.permissions.has(Permissions::VIEW_CHANNELS) {
                return Err(ApiError::not_found("channel"));
            }
            ChannelAccess::Guild { guild_id, access }
        }
        None => {
            let participants: Vec<i64> =
                sqlx::query_scalar("SELECT user_id FROM dm_participants WHERE channel_id = $1")
                    .bind(channel.id)
                    .fetch_all(&mut *conn)
                    .await?;
            let participants: Vec<_> = participants.into_iter().map(sf).collect();
            if !participants.contains(&user_id) {
                return Err(ApiError::not_found("channel"));
            }
            ChannelAccess::Dm { participants }
        }
    };
    Ok((channel, access))
}

// ----------------------------------------------------------------- loaders

pub const USER_COLUMNS: &str =
    "id, username, home_server, display_name, avatar_hash, frame_hash, nameplate_hash";

pub async fn load_user(state: &AppState, user_id: Snowflake) -> ApiResult<rookla_proto::api::User> {
    let row: UserRow = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {USER_COLUMNS} FROM users WHERE id = $1"
    )))
    .bind(db_id(user_id))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("user"))?;
    Ok(state.user_from_row(row))
}

/// Loads a channel with DM recipients or guild overwrites. `my_permissions`
/// is left empty; callers that know the viewer fill it in.
pub async fn load_channel(state: &AppState, row: ChannelRow) -> ApiResult<Channel> {
    let recipients = if row.kind == KIND_DM {
        let users: Vec<UserRow> = sqlx::query_as(
            "SELECT u.id, u.username, u.home_server, u.display_name, u.avatar_hash,
            u.frame_hash, u.nameplate_hash
             FROM dm_participants p JOIN users u ON u.id = p.user_id
             WHERE p.channel_id = $1 ORDER BY u.id",
        )
        .bind(row.id)
        .fetch_all(&state.db)
        .await?;
        users.into_iter().map(|u| state.user_from_row(u)).collect()
    } else {
        Vec::new()
    };
    let overwrites = if row.kind == KIND_DM {
        Vec::new()
    } else {
        channel_overwrites(&state.db, row.id).await?
    };
    Ok(channel_from_row(row, recipients, &overwrites, None))
}

pub fn channel_from_row(
    row: ChannelRow,
    recipients: Vec<rookla_proto::api::User>,
    overwrites: &[OverwriteRow],
    my_permissions: Option<Permissions>,
) -> Channel {
    Channel {
        id: sf(row.id),
        kind: match row.kind {
            KIND_DM => ChannelKind::Dm,
            KIND_VOICE => ChannelKind::Voice,
            _ => ChannelKind::Text,
        },
        guild_id: row.guild_id.map(sf),
        name: row.name,
        topic: row.topic,
        position: row.position,
        category_id: row.category_id.map(sf),
        recipients,
        overwrites: overwrites.iter().map(PermissionOverwrite::from).collect(),
        my_permissions,
        encrypted: row.encrypted,
        user_limit: row.user_limit.map(|l| l as u16),
        bitrate: row.bitrate.map(|b| b as u16),
    }
}

/// All channels of a guild the user can see, with their permissions in each.
pub async fn visible_channels(
    state: &AppState,
    guild_id: Snowflake,
    user_id: Snowflake,
    access: GuildAccess,
) -> ApiResult<Vec<Channel>> {
    let ctx = MemberContext::load(&state.db, guild_id, user_id, access).await?;
    // Same code path as the gateway's per-event recomputation.
    let snapshot = perms::GuildSnapshot::load(&state.db, guild_id).await?;
    Ok(snapshot.channels_for(&ctx))
}

pub const GUILD_COLUMNS: &str =
    "id, name, owner_id, created_at, icon_hash, public, system_channel_id, description, welcome_message";

#[derive(sqlx::FromRow)]
pub struct GuildRow {
    pub id: i64,
    pub name: String,
    pub owner_id: i64,
    pub created_at: time::OffsetDateTime,
    pub icon_hash: Option<String>,
    pub public: bool,
    pub system_channel_id: Option<i64>,
    pub description: Option<String>,
    pub welcome_message: Option<String>,
}

impl From<GuildRow> for Guild {
    fn from(row: GuildRow) -> Self {
        Guild {
            id: sf(row.id),
            name: row.name,
            owner_id: sf(row.owner_id),
            created_at: row.created_at,
            icon: row.icon_hash,
            public: row.public,
            system_channel_id: row.system_channel_id.map(sf),
            description: row.description,
            welcome_message: row.welcome_message,
        }
    }
}

#[derive(sqlx::FromRow)]
pub struct RoleRow {
    pub id: i64,
    pub guild_id: i64,
    pub name: String,
    pub permissions: i64,
    pub position: i32,
    pub mentionable: bool,
    pub color: i32,
}

impl From<RoleRow> for Role {
    fn from(row: RoleRow) -> Self {
        Role {
            id: sf(row.id),
            guild_id: sf(row.guild_id),
            name: row.name,
            permissions: Permissions(row.permissions as u64),
            position: row.position,
            mentionable: row.mentionable,
            color: row.color as u32 & 0xFF_FFFF,
        }
    }
}

/// Loads a guild with channels and roles as seen by `user_id`.
pub async fn load_guild_detail(
    state: &AppState,
    guild_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<GuildDetail> {
    let access = guild_access(&state.db, guild_id, user_id).await?;
    let guild: GuildRow = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {GUILD_COLUMNS} FROM guilds WHERE id = $1"
    )))
    .bind(db_id(guild_id))
    .fetch_one(&state.db)
    .await?;
    let roles: Vec<RoleRow> = sqlx::query_as(
        "SELECT id, guild_id, name, permissions, position, mentionable, color FROM roles
         WHERE guild_id = $1 ORDER BY position, id",
    )
    .bind(db_id(guild_id))
    .fetch_all(&state.db)
    .await?;
    let ctx = MemberContext::load(&state.db, guild_id, user_id, access).await?;
    // Same code path as the gateway's per-event recomputation.
    let snapshot = perms::GuildSnapshot::load(&state.db, guild_id).await?;
    let channels = snapshot.channels_for(&ctx);
    let visible = channels.iter().map(|c| c.id).collect();
    let voice_states = crate::voice::guild_voice_states(state, guild_id, Some(&visible)).await?;
    let my_roles: Vec<i64> = sqlx::query_scalar(
        "SELECT role_id FROM member_roles WHERE guild_id = $1 AND user_id = $2 ORDER BY role_id",
    )
    .bind(db_id(guild_id))
    .bind(db_id(user_id))
    .fetch_all(&state.db)
    .await?;
    let member_count: i64 = sqlx::query_scalar("SELECT count(*) FROM members WHERE guild_id = $1")
        .bind(db_id(guild_id))
        .fetch_one(&state.db)
        .await?;
    Ok(GuildDetail {
        guild: guild.into(),
        channels,
        categories: snapshot.categories_for(&ctx),
        roles: roles.into_iter().map(Role::from).collect(),
        my_permissions: access.permissions,
        voice_states,
        my_roles: my_roles.into_iter().map(sf).collect(),
        presences: crate::presence::guild_presences(state, guild_id).await?,
        member_count: member_count as u64,
    })
}

/// Member query; append a WHERE clause on `m.guild_id` / `m.user_id`.
pub const MEMBER_SELECT: &str =
    "SELECT u.id, u.username, u.home_server, u.display_name, u.avatar_hash,
            u.frame_hash, u.nameplate_hash, m.joined_at,
            COALESCE(array_agg(mr.role_id) FILTER (WHERE mr.role_id IS NOT NULL), '{}') AS roles
     FROM members m
     JOIN users u ON u.id = m.user_id
     LEFT JOIN member_roles mr ON mr.guild_id = m.guild_id AND mr.user_id = m.user_id";

pub const MEMBER_GROUP: &str = "GROUP BY u.id, m.joined_at";

#[derive(sqlx::FromRow)]
pub struct MemberRow {
    pub id: i64,
    pub username: String,
    pub home_server: Option<String>,
    pub display_name: String,
    pub avatar_hash: Option<String>,
    pub frame_hash: Option<String>,
    pub nameplate_hash: Option<String>,
    pub joined_at: time::OffsetDateTime,
    pub roles: Vec<i64>,
}

impl AppState {
    pub fn member_from_row(&self, row: MemberRow) -> Member {
        Member {
            user: self.user_from_row(UserRow {
                id: row.id,
                username: row.username,
                home_server: row.home_server,
                display_name: row.display_name,
                avatar_hash: row.avatar_hash,
                frame_hash: row.frame_hash,
                nameplate_hash: row.nameplate_hash,
            }),
            roles: row.roles.into_iter().map(sf).collect(),
            joined_at: row.joined_at,
        }
    }
}

/// Loads one member of a guild.
pub async fn load_member(
    state: &AppState,
    guild_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<Member> {
    load_member_on(state, &state.db, guild_id, user_id).await
}

/// Like [`load_member`], on the caller's connection.
pub async fn load_member_on(
    state: &AppState,
    db: impl sqlx::PgExecutor<'_>,
    guild_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<Member> {
    let row: MemberRow = sqlx::query_as(AssertSqlSafe(format!(
        "{MEMBER_SELECT} WHERE m.guild_id = $1 AND m.user_id = $2 {MEMBER_GROUP}"
    )))
    .bind(db_id(guild_id))
    .bind(db_id(user_id))
    .fetch_optional(db)
    .await?
    .ok_or_else(|| ApiError::not_found("member"))?;
    Ok(state.member_from_row(row))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_not_found_means_no_member() {
        assert!(matches!(
            member_or_none(Err(ApiError::not_found("guild"))),
            Ok(None)
        ));
        // A database error must not let a moderator act on higher ranks.
        assert!(member_or_none(Err(ApiError::internal())).is_err());
    }
}
