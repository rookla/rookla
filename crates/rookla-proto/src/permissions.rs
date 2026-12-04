//! Guild permission bit flags.
//!
//! A member's effective permissions are the union of the permissions of all
//! roles they have, including the guild's `@everyone` role. The guild owner
//! and members with [`Permissions::ADMINISTRATOR`] have every permission.

use std::fmt;
use std::ops::{BitAnd, BitOr, BitOrAssign};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A set of guild permissions, serialized as a decimal string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Permissions(pub u64);

impl Permissions {
    pub const NONE: Self = Self(0);
    pub const VIEW_CHANNELS: Self = Self(1 << 0);
    pub const SEND_MESSAGES: Self = Self(1 << 1);
    pub const READ_HISTORY: Self = Self(1 << 2);
    pub const MANAGE_MESSAGES: Self = Self(1 << 3);
    pub const MANAGE_CHANNELS: Self = Self(1 << 4);
    pub const MANAGE_ROLES: Self = Self(1 << 5);
    pub const MANAGE_GUILD: Self = Self(1 << 6);
    pub const CREATE_INVITE: Self = Self(1 << 7);
    pub const KICK_MEMBERS: Self = Self(1 << 8);
    pub const BAN_MEMBERS: Self = Self(1 << 9);
    /// Join voice channels.
    pub const CONNECT: Self = Self(1 << 10);
    /// Publish audio in voice channels.
    pub const SPEAK: Self = Self(1 << 11);
    /// Publish camera video and screen shares in voice channels.
    pub const VIDEO: Self = Self(1 << 12);
    /// Server-mute other members.
    pub const MUTE_MEMBERS: Self = Self(1 << 13);
    /// Disconnect other members from voice channels.
    pub const MOVE_MEMBERS: Self = Self(1 << 14);
    /// Mention `@everyone`, `@here` and roles that aren't mentionable.
    pub const MENTION_EVERYONE: Self = Self(1 << 15);
    /// Upload files.
    pub const ATTACH_FILES: Self = Self(1 << 16);
    pub const ADMINISTRATOR: Self = Self(1 << 31);

    /// Every defined permission.
    pub const ALL: Self = Self(
        Self::VIEW_CHANNELS.0
            | Self::SEND_MESSAGES.0
            | Self::READ_HISTORY.0
            | Self::MANAGE_MESSAGES.0
            | Self::MANAGE_CHANNELS.0
            | Self::MANAGE_ROLES.0
            | Self::MANAGE_GUILD.0
            | Self::CREATE_INVITE.0
            | Self::KICK_MEMBERS.0
            | Self::BAN_MEMBERS.0
            | Self::CONNECT.0
            | Self::SPEAK.0
            | Self::VIDEO.0
            | Self::MUTE_MEMBERS.0
            | Self::MOVE_MEMBERS.0
            | Self::MENTION_EVERYONE.0
            | Self::ATTACH_FILES.0
            | Self::ADMINISTRATOR.0,
    );

    /// Permissions of the `@everyone` role in a newly created guild.
    pub const DEFAULT_EVERYONE: Self = Self(
        Self::VIEW_CHANNELS.0
            | Self::SEND_MESSAGES.0
            | Self::READ_HISTORY.0
            | Self::CREATE_INVITE.0
            | Self::CONNECT.0
            | Self::SPEAK.0
            | Self::VIDEO.0
            | Self::ATTACH_FILES.0,
    );

    /// Permissions that channel overwrites can change.
    pub const CHANNEL_SCOPED: Self = Self(
        Self::VIEW_CHANNELS.0
            | Self::SEND_MESSAGES.0
            | Self::READ_HISTORY.0
            | Self::MANAGE_MESSAGES.0
            | Self::MANAGE_CHANNELS.0
            | Self::CONNECT.0
            | Self::SPEAK.0
            | Self::VIDEO.0
            | Self::MENTION_EVERYONE.0
            | Self::ATTACH_FILES.0,
    );

    /// Drops bits that do not correspond to a defined permission.
    pub fn truncate(self) -> Self {
        Self(self.0 & Self::ALL.0)
    }

    /// True if all permissions in `other` are present, or if this set
    /// contains [`Permissions::ADMINISTRATOR`].
    pub fn has(self, other: Self) -> bool {
        self.0 & Self::ADMINISTRATOR.0 != 0 || self.0 & other.0 == other.0
    }
}

impl BitOr for Permissions {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for Permissions {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for Permissions {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl fmt::Display for Permissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Serialize for Permissions {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Permissions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map(Self).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_checks_all_bits() {
        let p = Permissions::VIEW_CHANNELS | Permissions::SEND_MESSAGES;
        assert!(p.has(Permissions::VIEW_CHANNELS));
        assert!(p.has(Permissions::VIEW_CHANNELS | Permissions::SEND_MESSAGES));
        assert!(!p.has(Permissions::MANAGE_GUILD));
    }

    #[test]
    fn administrator_implies_everything() {
        assert!(Permissions::ADMINISTRATOR.has(Permissions::BAN_MEMBERS));
    }

    #[test]
    fn truncate_drops_unknown_bits() {
        assert_eq!(Permissions(1 << 50).truncate(), Permissions::NONE);
    }

    #[test]
    fn json_is_string() {
        let json = serde_json::to_string(&Permissions::DEFAULT_EVERYONE).unwrap();
        assert_eq!(json, "\"72839\"");
    }
}
