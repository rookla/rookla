//! Channel-level permission computation.
//!
//! Effective permissions in a guild channel start from the member's guild
//! permissions and are then adjusted by the channel's overwrites:
//! 1. the `@everyone` overwrite (target = guild id),
//! 2. all overwrites of roles the member has (denies first, then allows),
//! 3. the overwrite for the member personally.
//!
//! Owners and administrators are never restricted. Overwrites only touch
//! [`Permissions::CHANNEL_SCOPED`] bits.

use std::collections::HashMap;

use rookla_proto::api::{OverwriteKind, PermissionOverwrite};
use rookla_proto::{Permissions, Snowflake};
use sqlx::{AssertSqlSafe, PgExecutor};

use super::GuildAccess;
use crate::error::ApiResult;
use crate::state::{db_id, sf};

pub const TARGET_ROLE: i16 = 0;
pub const TARGET_MEMBER: i16 = 1;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OverwriteRow {
    pub channel_id: i64,
    pub target_id: i64,
    pub target_kind: i16,
    pub allow: i64,
    pub deny: i64,
}

impl From<&OverwriteRow> for PermissionOverwrite {
    fn from(row: &OverwriteRow) -> Self {
        PermissionOverwrite {
            id: sf(row.target_id),
            kind: if row.target_kind == TARGET_MEMBER {
                OverwriteKind::Member
            } else {
                OverwriteKind::Role
            },
            allow: Permissions(row.allow as u64),
            deny: Permissions(row.deny as u64),
        }
    }
}

pub const OVERWRITE_COLUMNS: &str = "channel_id, target_id, target_kind, allow, deny";

/// Guild-level access from a member's roles: the single definition used by
/// both [`super::guild_access`] (REST) and [`GuildSnapshot`] (gateway).
///
/// `roles` are `(role id, permissions, position)` of the member's roles; the
/// `@everyone` role (id = guild id) may be included and only adds its
/// permissions. The owner always has everything and ranks above all roles.
pub fn compute_access(
    guild_id: Snowflake,
    owner_id: Snowflake,
    user_id: Snowflake,
    roles: impl IntoIterator<Item = (i64, u64, i32)>,
) -> GuildAccess {
    if owner_id == user_id {
        return GuildAccess {
            owner_id,
            permissions: Permissions::ALL,
            top_position: i32::MAX,
        };
    }
    let everyone = db_id(guild_id);
    let mut permissions = 0;
    let mut top_position = 0;
    for (id, perms, position) in roles {
        permissions |= perms;
        if id != everyone {
            top_position = top_position.max(position);
        }
    }
    GuildAccess {
        owner_id,
        permissions: Permissions(permissions).truncate(),
        top_position,
    }
}

/// The facts about a member needed to evaluate overwrites.
pub struct MemberContext {
    pub guild_id: i64,
    pub user_id: i64,
    pub role_ids: Vec<i64>,
    pub access: GuildAccess,
}

impl MemberContext {
    pub async fn load(
        db: impl PgExecutor<'_>,
        guild_id: Snowflake,
        user_id: Snowflake,
        access: GuildAccess,
    ) -> ApiResult<Self> {
        let role_ids: Vec<i64> = sqlx::query_scalar(
            "SELECT role_id FROM member_roles WHERE guild_id = $1 AND user_id = $2",
        )
        .bind(db_id(guild_id))
        .bind(db_id(user_id))
        .fetch_all(db)
        .await?;
        Ok(Self {
            guild_id: db_id(guild_id),
            user_id: db_id(user_id),
            role_ids,
            access,
        })
    }

    /// Effective permissions given the overwrites of one channel.
    pub fn channel_permissions<'a>(
        &self,
        overwrites: impl IntoIterator<Item = &'a OverwriteRow>,
    ) -> Permissions {
        let base = self.access.permissions;
        if base.has(Permissions::ADMINISTRATOR) {
            return base;
        }
        let mut everyone = None;
        let mut member = None;
        let (mut role_allow, mut role_deny) = (0u64, 0u64);
        for ow in overwrites {
            let (allow, deny) = (ow.allow as u64, ow.deny as u64);
            if ow.target_kind == TARGET_MEMBER {
                if ow.target_id == self.user_id {
                    member = Some((allow, deny));
                }
            } else if ow.target_id == self.guild_id {
                everyone = Some((allow, deny));
            } else if self.role_ids.contains(&ow.target_id) {
                role_allow |= allow;
                role_deny |= deny;
            }
        }
        let mut p = base.0;
        let mut apply = |(allow, deny): (u64, u64)| {
            let scoped = Permissions::CHANNEL_SCOPED.0;
            p = (p & !(deny & scoped)) | (allow & scoped);
        };
        if let Some(ow) = everyone {
            apply(ow);
        }
        apply((role_allow, role_deny));
        if let Some(ow) = member {
            apply(ow);
        }
        Permissions(p)
    }
}

/// Loads the overwrites of all channels in a guild, grouped by channel.
pub async fn guild_overwrites(
    db: impl PgExecutor<'_>,
    guild_id: Snowflake,
) -> ApiResult<HashMap<i64, Vec<OverwriteRow>>> {
    let rows: Vec<OverwriteRow> = sqlx::query_as(
        "SELECT o.channel_id, o.target_id, o.target_kind, o.allow, o.deny
         FROM channel_overwrites o JOIN channels c ON c.id = o.channel_id
         WHERE c.guild_id = $1",
    )
    .bind(db_id(guild_id))
    .fetch_all(db)
    .await?;
    let mut map: HashMap<i64, Vec<OverwriteRow>> = HashMap::new();
    for row in rows {
        map.entry(row.channel_id).or_default().push(row);
    }
    Ok(map)
}

/// Loads the overwrites of one channel.
pub async fn channel_overwrites(
    db: impl PgExecutor<'_>,
    channel_id: i64,
) -> ApiResult<Vec<OverwriteRow>> {
    Ok(sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {OVERWRITE_COLUMNS} FROM channel_overwrites WHERE channel_id = $1
         ORDER BY target_kind, target_id"
    )))
    .bind(channel_id)
    .fetch_all(db)
    .await?)
}

/// Everything needed to compute any member's channel permissions in a
/// guild, loaded once. The gateway shares one per event, so a role or
/// channel change costs a few queries instead of several per connection.
pub struct GuildSnapshot {
    guild_id: Snowflake,
    owner_id: i64,
    /// Role id -> (permissions, position); includes `@everyone`.
    roles: HashMap<i64, (u64, i32)>,
    channels: Vec<super::ChannelRow>,
    overwrites: HashMap<i64, Vec<OverwriteRow>>,
}

impl GuildSnapshot {
    pub async fn load(db: &sqlx::PgPool, guild_id: Snowflake) -> ApiResult<Self> {
        let owner_id: i64 = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = $1")
            .bind(db_id(guild_id))
            .fetch_optional(db)
            .await?
            .ok_or_else(|| crate::error::ApiError::not_found("guild"))?;
        let roles: Vec<(i64, i64, i32)> =
            sqlx::query_as("SELECT id, permissions, position FROM roles WHERE guild_id = $1")
                .bind(db_id(guild_id))
                .fetch_all(db)
                .await?;
        let channels = sqlx::query_as(AssertSqlSafe(format!(
            "SELECT {} FROM channels WHERE guild_id = $1 ORDER BY position, id",
            super::CHANNEL_COLUMNS
        )))
        .bind(db_id(guild_id))
        .fetch_all(db)
        .await?;
        Ok(Self {
            guild_id,
            owner_id,
            roles: roles
                .into_iter()
                .map(|(id, p, pos)| (id, (p as u64, pos)))
                .collect(),
            channels,
            overwrites: guild_overwrites(db, guild_id).await?,
        })
    }

    /// The member's guild-level access (see [`compute_access`]).
    pub fn access(&self, user_id: Snowflake, role_ids: &[i64]) -> GuildAccess {
        let everyone = db_id(self.guild_id);
        let roles = std::iter::once(&everyone)
            .chain(role_ids.iter().filter(|id| **id != everyone))
            .filter_map(|id| self.roles.get(id).map(|(p, pos)| (*id, *p, *pos)));
        compute_access(self.guild_id, sf(self.owner_id), user_id, roles)
    }

    /// Whether the member can see one channel of this guild.
    pub fn can_view(&self, channel_id: i64, user_id: Snowflake, role_ids: Vec<i64>) -> bool {
        let ctx = MemberContext {
            guild_id: db_id(self.guild_id),
            user_id: db_id(user_id),
            access: self.access(user_id, &role_ids),
            role_ids,
        };
        let empty = Vec::new();
        let ows = self.overwrites.get(&channel_id).unwrap_or(&empty);
        ctx.channel_permissions(ows).has(Permissions::VIEW_CHANNELS)
    }

    /// Channels the member can see, with their permissions.
    pub fn visible_channels(
        &self,
        user_id: Snowflake,
        role_ids: Vec<i64>,
    ) -> Vec<rookla_proto::api::Channel> {
        let ctx = MemberContext {
            guild_id: db_id(self.guild_id),
            user_id: db_id(user_id),
            access: self.access(user_id, &role_ids),
            role_ids,
        };
        self.channels_for(&ctx)
    }

    /// Channels visible to an already loaded member context.
    pub fn channels_for(&self, ctx: &MemberContext) -> Vec<rookla_proto::api::Channel> {
        let empty = Vec::new();
        self.channels
            .iter()
            .filter_map(|row| {
                let ows = self.overwrites.get(&row.id).unwrap_or(&empty);
                let perms = ctx.channel_permissions(ows);
                perms
                    .has(Permissions::VIEW_CHANNELS)
                    .then(|| super::channel_from_row(row.clone(), Vec::new(), ows, Some(perms)))
            })
            .collect()
    }
}

/// Role ids of a guild member, or `None` if they aren't a member.
pub async fn member_role_ids(
    db: &sqlx::PgPool,
    guild_id: Snowflake,
    user_id: Snowflake,
) -> ApiResult<Option<Vec<i64>>> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(array_agg(mr.role_id) FILTER (WHERE mr.role_id IS NOT NULL), '{}')
         FROM members m
         LEFT JOIN member_roles mr ON mr.guild_id = m.guild_id AND mr.user_id = m.user_id
         WHERE m.guild_id = $1 AND m.user_id = $2
         GROUP BY m.user_id",
    )
    .bind(db_id(guild_id))
    .bind(db_id(user_id))
    .fetch_optional(db)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUILD: i64 = 100;
    const USER: i64 = 7;
    const MOD_ROLE: i64 = 200;
    const OTHER_ROLE: i64 = 201;

    fn ctx(perms: Permissions, roles: &[i64]) -> MemberContext {
        MemberContext {
            guild_id: GUILD,
            user_id: USER,
            role_ids: roles.to_vec(),
            access: GuildAccess {
                owner_id: Snowflake(1),
                permissions: perms,
                top_position: 1,
            },
        }
    }

    fn ow(target_id: i64, kind: i16, allow: Permissions, deny: Permissions) -> OverwriteRow {
        OverwriteRow {
            channel_id: 1,
            target_id,
            target_kind: kind,
            allow: allow.0 as i64,
            deny: deny.0 as i64,
        }
    }

    const VIEW: Permissions = Permissions::VIEW_CHANNELS;
    const SEND: Permissions = Permissions::SEND_MESSAGES;
    const NONE: Permissions = Permissions::NONE;

    #[test]
    fn no_overwrites_keeps_guild_permissions() {
        let c = ctx(Permissions::DEFAULT_EVERYONE, &[]);
        assert_eq!(c.channel_permissions(&[]), Permissions::DEFAULT_EVERYONE);
    }

    #[test]
    fn private_channel_for_a_role() {
        let ows = [
            ow(GUILD, TARGET_ROLE, NONE, VIEW),
            ow(MOD_ROLE, TARGET_ROLE, VIEW, NONE),
        ];
        let everyone = ctx(Permissions::DEFAULT_EVERYONE, &[]);
        assert!(!everyone.channel_permissions(&ows).has(VIEW));
        let moderator = ctx(Permissions::DEFAULT_EVERYONE, &[MOD_ROLE]);
        assert!(moderator.channel_permissions(&ows).has(VIEW));
    }

    #[test]
    fn role_allow_beats_role_deny_and_member_beats_roles() {
        let ows = [
            ow(MOD_ROLE, TARGET_ROLE, SEND, NONE),
            ow(OTHER_ROLE, TARGET_ROLE, NONE, SEND),
            ow(USER, TARGET_MEMBER, NONE, SEND),
        ];
        let c = ctx(VIEW, &[MOD_ROLE, OTHER_ROLE]);
        assert!(!c.channel_permissions(&ows).has(SEND), "member deny wins");
        let c = ctx(VIEW, &[MOD_ROLE, OTHER_ROLE]);
        assert!(
            c.channel_permissions(&ows[..2]).has(SEND),
            "role allow wins over role deny"
        );
    }

    #[test]
    fn read_only_announcements() {
        let ows = [ow(GUILD, TARGET_ROLE, NONE, SEND)];
        let p = ctx(Permissions::DEFAULT_EVERYONE, &[]).channel_permissions(&ows);
        assert!(p.has(VIEW) && !p.has(SEND));
    }

    #[test]
    fn administrators_are_not_restricted() {
        let ows = [ow(GUILD, TARGET_ROLE, NONE, VIEW | SEND)];
        let c = ctx(Permissions::ADMINISTRATOR, &[]);
        assert!(c.channel_permissions(&ows).has(VIEW | SEND));
    }

    #[test]
    fn overwrites_cannot_grant_guild_wide_permissions() {
        let ows = [ow(
            GUILD,
            TARGET_ROLE,
            Permissions::ADMINISTRATOR | Permissions::BAN_MEMBERS,
            NONE,
        )];
        let p = ctx(VIEW, &[]).channel_permissions(&ows);
        assert!(!p.has(Permissions::BAN_MEMBERS));
        assert_eq!(p.0 & Permissions::ADMINISTRATOR.0, 0);
    }
}
