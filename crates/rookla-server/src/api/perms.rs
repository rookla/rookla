//! Channel-level permission computation.
//!
//! Effective permissions in a guild channel start from the member's guild
//! permissions and are then adjusted by the channel's overwrites:
//! 1. the `@everyone` overwrite (target = guild id),
//! 2. all overwrites of roles the member has (denies first, then allows),
//! 3. the overwrite for the member personally.
//!
//! Channels in a category inherit its overwrites: for each target, the bits
//! that the channel's own overwrite leaves unset come from the category
//! ([`merge_overwrites`]). The three steps above then use the merged ones.
//!
//! Owners and administrators are never restricted. Overwrites only touch
//! [`Permissions::CHANNEL_SCOPED`] bits.

use std::collections::HashMap;

use rookla_proto::api::{ChannelCategory, OverwriteKind, PermissionOverwrite};
use rookla_proto::{Permissions, Snowflake};
use sqlx::{AssertSqlSafe, PgConnection, PgExecutor};

use super::GuildAccess;
use crate::error::ApiResult;
use crate::state::{db_id, sf};

pub const TARGET_ROLE: i16 = 0;
pub const TARGET_MEMBER: i16 = 1;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OverwriteRow {
    /// The channel or category it is set on.
    pub scope_id: i64,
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

/// A channel's overwrites including those inherited from its category. The
/// channel's own bits win, per target.
pub fn merge_overwrites(own: &[OverwriteRow], inherited: &[OverwriteRow]) -> Vec<OverwriteRow> {
    let mut merged = own.to_vec();
    for parent in inherited {
        match merged.iter_mut().find(|o| o.target_id == parent.target_id) {
            Some(o) => {
                let set = o.allow | o.deny;
                o.allow |= parent.allow & !set;
                o.deny |= parent.deny & !set;
            }
            None => merged.push(parent.clone()),
        }
    }
    merged
}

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

/// All overwrites of a guild.
pub struct GuildOverwrites {
    /// Set on the channel or category itself, by channel or category id.
    own: HashMap<i64, Vec<OverwriteRow>>,
    /// In effect, by id: a channel's merged with its category's, or a
    /// category's own. Has an entry for every channel and category.
    effective: HashMap<i64, Vec<OverwriteRow>>,
    /// Channel id -> category id.
    channels: HashMap<i64, Option<i64>>,
}

impl GuildOverwrites {
    pub async fn load(conn: &mut PgConnection, guild_id: Snowflake) -> ApiResult<Self> {
        let rows: Vec<OverwriteRow> = sqlx::query_as(
            "SELECT o.channel_id AS scope_id, o.target_id, o.target_kind, o.allow, o.deny
             FROM channel_overwrites o JOIN channels c ON c.id = o.channel_id
             WHERE c.guild_id = $1
             UNION ALL
             SELECT o.category_id, o.target_id, o.target_kind, o.allow, o.deny
             FROM category_overwrites o JOIN channel_categories c ON c.id = o.category_id
             WHERE c.guild_id = $1
             ORDER BY target_kind, target_id",
        )
        .bind(db_id(guild_id))
        .fetch_all(&mut *conn)
        .await?;
        let channels: Vec<(i64, Option<i64>)> =
            sqlx::query_as("SELECT id, category_id FROM channels WHERE guild_id = $1")
                .bind(db_id(guild_id))
                .fetch_all(&mut *conn)
                .await?;
        let categories: Vec<i64> =
            sqlx::query_scalar("SELECT id FROM channel_categories WHERE guild_id = $1")
                .bind(db_id(guild_id))
                .fetch_all(&mut *conn)
                .await?;
        let mut own: HashMap<i64, Vec<OverwriteRow>> = HashMap::new();
        for row in rows {
            own.entry(row.scope_id).or_default().push(row);
        }
        let mut all = Self {
            own,
            effective: HashMap::new(),
            channels: channels.into_iter().collect(),
        };
        all.effective = all
            .channels
            .iter()
            .map(|(id, category)| (*id, all.effective_in(*id, *category)))
            .chain(categories.iter().map(|id| (*id, all.own(*id).to_vec())))
            .collect();
        Ok(all)
    }

    /// Overwrites set on the channel or category itself.
    pub fn own(&self, id: i64) -> &[OverwriteRow] {
        self.own.get(&id).map_or(&[], Vec::as_slice)
    }

    /// Overwrites in effect in a channel or category.
    pub fn effective(&self, id: i64) -> &[OverwriteRow] {
        self.effective.get(&id).map_or(&[], Vec::as_slice)
    }

    /// What would be in effect in a channel if it were in `category`.
    pub fn effective_in(&self, channel_id: i64, category: Option<i64>) -> Vec<OverwriteRow> {
        let inherited = category.map_or(&[][..], |c| self.own(c));
        merge_overwrites(self.own(channel_id), inherited)
    }

    /// The overwrites in effect in every channel and category.
    pub fn scopes(&self) -> impl Iterator<Item = &[OverwriteRow]> {
        self.effective.values().map(Vec::as_slice)
    }

    /// The channels of a category.
    pub fn channels_in(&self, category_id: i64) -> impl Iterator<Item = i64> + '_ {
        self.channels
            .iter()
            .filter(move |(_, c)| **c == Some(category_id))
            .map(|(id, _)| *id)
    }

    /// Whether a category of this guild is visible to the member: they have
    /// VIEW_CHANNELS in it, or in one of its channels.
    pub fn category_visible(&self, ctx: &MemberContext, category_id: i64) -> bool {
        self.effective.contains_key(&category_id)
            && std::iter::once(category_id)
                .chain(self.channels_in(category_id))
                .any(|id| {
                    ctx.channel_permissions(self.effective(id))
                        .has(Permissions::VIEW_CHANNELS)
                })
    }
}

/// Loads the overwrites set on one channel (without inherited ones).
pub async fn channel_overwrites(
    db: impl PgExecutor<'_>,
    channel_id: i64,
) -> ApiResult<Vec<OverwriteRow>> {
    Ok(sqlx::query_as(
        "SELECT channel_id AS scope_id, target_id, target_kind, allow, deny
         FROM channel_overwrites WHERE channel_id = $1
         ORDER BY target_kind, target_id",
    )
    .bind(channel_id)
    .fetch_all(db)
    .await?)
}

/// Loads the overwrites in effect in one channel, with inherited ones.
pub async fn effective_overwrites(
    conn: &mut PgConnection,
    channel_id: i64,
    category_id: Option<i64>,
) -> ApiResult<Vec<OverwriteRow>> {
    let own = channel_overwrites(&mut *conn, channel_id).await?;
    let Some(category_id) = category_id else {
        return Ok(own);
    };
    let inherited: Vec<OverwriteRow> = sqlx::query_as(
        "SELECT category_id AS scope_id, target_id, target_kind, allow, deny
         FROM category_overwrites WHERE category_id = $1",
    )
    .bind(category_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(merge_overwrites(&own, &inherited))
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
    categories: Vec<ChannelCategory>,
    overwrites: GuildOverwrites,
}

impl GuildSnapshot {
    pub async fn load(db: &sqlx::PgPool, guild_id: Snowflake) -> ApiResult<Self> {
        Self::load_on(&mut *db.acquire().await?, guild_id).await
    }

    /// Like [`Self::load`] on the caller's connection. Use it inside a
    /// transaction: waiting there for a second connection can block the
    /// whole pool.
    pub async fn load_on(conn: &mut PgConnection, guild_id: Snowflake) -> ApiResult<Self> {
        let owner_id: i64 = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = $1")
            .bind(db_id(guild_id))
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(|| crate::error::ApiError::not_found("guild"))?;
        let roles: Vec<(i64, i64, i32)> =
            sqlx::query_as("SELECT id, permissions, position FROM roles WHERE guild_id = $1")
                .bind(db_id(guild_id))
                .fetch_all(&mut *conn)
                .await?;
        let channels = sqlx::query_as(AssertSqlSafe(format!(
            "SELECT {} FROM channels WHERE guild_id = $1 ORDER BY position, id",
            super::CHANNEL_COLUMNS
        )))
        .bind(db_id(guild_id))
        .fetch_all(&mut *conn)
        .await?;
        let overwrites = GuildOverwrites::load(&mut *conn, guild_id).await?;
        let categories = super::categories::load(&mut *conn, guild_id, &overwrites).await?;
        Ok(Self {
            guild_id,
            owner_id,
            roles: roles
                .into_iter()
                .map(|(id, p, pos)| (id, (p as u64, pos)))
                .collect(),
            channels,
            categories,
            overwrites,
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
        ctx.channel_permissions(self.overwrites.effective(channel_id))
            .has(Permissions::VIEW_CHANNELS)
    }

    /// Whether no member can be kept from seeing the channel: `@everyone`
    /// may view channels and nothing on this one takes that away. Saves
    /// looking at every member; `false` only means "check them".
    pub fn all_can_view(&self, channel_id: i64) -> bool {
        let everyone = self
            .roles
            .get(&db_id(self.guild_id))
            .is_some_and(|(p, _)| Permissions(*p).has(Permissions::VIEW_CHANNELS));
        everyone
            && !self
                .overwrites
                .effective(channel_id)
                .iter()
                .any(|o| Permissions(o.deny as u64).has(Permissions::VIEW_CHANNELS))
    }

    /// Channels (with the member's permissions) and categories the member
    /// can see.
    pub fn visible(
        &self,
        user_id: Snowflake,
        role_ids: Vec<i64>,
    ) -> (Vec<rookla_proto::api::Channel>, Vec<ChannelCategory>) {
        let ctx = MemberContext {
            guild_id: db_id(self.guild_id),
            user_id: db_id(user_id),
            access: self.access(user_id, &role_ids),
            role_ids,
        };
        (self.channels_for(&ctx), self.categories_for(&ctx))
    }

    /// Categories visible to an already loaded member context.
    pub fn categories_for(&self, ctx: &MemberContext) -> Vec<ChannelCategory> {
        self.categories
            .iter()
            .filter(|c| self.overwrites.category_visible(ctx, db_id(c.id)))
            .cloned()
            .collect()
    }

    /// Channels visible to an already loaded member context.
    pub fn channels_for(&self, ctx: &MemberContext) -> Vec<rookla_proto::api::Channel> {
        self.channels
            .iter()
            .filter_map(|row| {
                let perms = ctx.channel_permissions(self.overwrites.effective(row.id));
                let own = self.overwrites.own(row.id);
                perms
                    .has(Permissions::VIEW_CHANNELS)
                    .then(|| super::channel_from_row(row.clone(), Vec::new(), own, Some(perms)))
            })
            .collect()
    }
}

/// Every member of a guild with their role ids, in one query.
pub async fn members_with_roles(
    db: &sqlx::PgPool,
    guild_id: Snowflake,
) -> ApiResult<Vec<(i64, Vec<i64>)>> {
    Ok(sqlx::query_as(
        "SELECT m.user_id,
                COALESCE(array_agg(mr.role_id) FILTER (WHERE mr.role_id IS NOT NULL), '{}')
         FROM members m
         LEFT JOIN member_roles mr ON mr.guild_id = m.guild_id AND mr.user_id = m.user_id
         WHERE m.guild_id = $1
         GROUP BY m.user_id",
    )
    .bind(db_id(guild_id))
    .fetch_all(db)
    .await?)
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
            scope_id: 1,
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
    fn channels_inherit_unset_bits_from_their_category() {
        // A hidden category for moderators.
        let category = [
            ow(GUILD, TARGET_ROLE, NONE, VIEW | SEND),
            ow(MOD_ROLE, TARGET_ROLE, VIEW | SEND, NONE),
        ];
        let everyone = ctx(Permissions::DEFAULT_EVERYONE, &[]);
        let moderator = ctx(Permissions::DEFAULT_EVERYONE, &[MOD_ROLE]);
        let merged = merge_overwrites(&[], &category);
        assert!(!everyone.channel_permissions(&merged).has(VIEW));
        assert!(moderator.channel_permissions(&merged).has(VIEW | SEND));

        // The channel shows itself to everyone but leaves SEND inherited.
        let own = [ow(GUILD, TARGET_ROLE, VIEW, NONE)];
        let merged = merge_overwrites(&own, &category);
        let p = everyone.channel_permissions(&merged);
        assert!(p.has(VIEW) && !p.has(SEND));

        // A deny of the channel beats the category's allow.
        let own = [ow(MOD_ROLE, TARGET_ROLE, NONE, SEND)];
        let p = moderator.channel_permissions(&merge_overwrites(&own, &category));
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
