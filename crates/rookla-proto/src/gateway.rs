//! Real-time gateway (WebSocket) messages.
//!
//! Flow: client connects to `{api_base_url}/gateway`, sends
//! [`ClientOp::Identify`] within 10 seconds, receives [`ServerEvent::Ready`],
//! then receives events. The client sends [`ClientOp::Heartbeat`] at the
//! interval announced in `Ready`; the connection is closed if heartbeats
//! stop. Tokens are never put into the URL so they do not end up in logs.

use serde::{Deserialize, Serialize};

use crate::api::{
    Channel, ChannelCategory, Guild, GuildDetail, Member, Message, NotificationSetting, ReadState,
    Role, User,
};
use crate::federation::RemoteDm;
use crate::voice::VoiceState;
use crate::Snowflake;

/// Messages sent by the client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", content = "d", rename_all = "snake_case")]
pub enum ClientOp {
    Identify {
        token: String,
        /// Initial presence of this connection (default: online), so an
        /// invisible user never shows up online briefly.
        #[serde(default)]
        status: Option<PresenceStatus>,
    },
    Heartbeat,
    /// Changes this connection's presence, e.g. to `idle` after a while
    /// without input. `offline` is treated as `invisible`.
    Presence {
        status: PresenceStatus,
    },
}

/// Online status. Clients set `online`, `idle`, `dnd` or `invisible` per
/// connection; others see the combination of all connections of a user
/// (`dnd` > `online` > `idle`; invisible connections don't count) and
/// `offline` instead of `invisible`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceStatus {
    #[default]
    Online,
    Idle,
    Dnd,
    Invisible,
    Offline,
}

/// The visible status of a user on this server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presence {
    pub user_id: Snowflake,
    pub status: PresenceStatus,
}

/// Messages sent by the server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", content = "d", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ServerEvent {
    Ready {
        user: User,
        guilds: Vec<GuildDetail>,
        dm_channels: Vec<Channel>,
        /// DMs with users of other servers that are hosted elsewhere.
        #[serde(default)]
        remote_dms: Vec<RemoteDm>,
        /// DM policy and block list; only for users of this server.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        privacy: Option<crate::moderation::PrivacySettings>,
        /// The user's own order of their guilds; only for users of this server.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        guild_order: Option<Vec<crate::api::GuildRef>>,
        /// Read positions of all text channels and DMs in this payload.
        #[serde(default)]
        read_states: Vec<ReadState>,
        /// Notification settings for guilds and channels in this payload.
        #[serde(default)]
        notification_settings: Vec<NotificationSetting>,
        /// Status of DM partners and of the user; guild members' status is
        /// in each guild's `presences`. Offline users are left out.
        #[serde(default)]
        presences: Vec<Presence>,
        /// Users in calls of the user's DMs on this server.
        #[serde(default)]
        dm_voice_states: Vec<VoiceState>,
        /// Whether this server has voice (LiveKit) configured; without it
        /// voice channels and DM calls can't be joined.
        #[serde(default)]
        voice_available: bool,
        /// Push notification kinds devices of this server's own users may
        /// register (empty for users of other servers, who register with
        /// their home server, and when the operator turned push off).
        #[serde(default)]
        push_kinds: Vec<crate::push::PushKind>,
        heartbeat_interval_ms: u64,
    },
    HeartbeatAck,

    GuildCreate(GuildDetail),
    GuildUpdate(Guild),
    GuildDelete {
        id: Snowflake,
    },

    ChannelCreate(Channel),
    ChannelUpdate(Channel),
    ChannelDelete {
        id: Snowflake,
        guild_id: Option<Snowflake>,
    },

    /// The guild's categories changed (created, renamed, reordered or
    /// deleted): the complete new list. Channels of a deleted category get
    /// a `CHANNEL_UPDATE` without `category_id`.
    CategoriesUpdate {
        guild_id: Snowflake,
        categories: Vec<ChannelCategory>,
    },

    RoleCreate(Role),
    RoleUpdate(Role),
    RoleDelete {
        id: Snowflake,
        guild_id: Snowflake,
    },

    MemberAdd {
        guild_id: Snowflake,
        member: Member,
    },
    MemberUpdate {
        guild_id: Snowflake,
        member: Member,
    },
    MemberRemove {
        guild_id: Snowflake,
        user_id: Snowflake,
    },

    MessageCreate(Message),
    MessageUpdate(Message),
    MessageDelete {
        id: Snowflake,
        channel_id: Snowflake,
    },

    /// Someone started typing (`POST /channels/{id}/typing`); clients show
    /// it for about 10 seconds or until that user's next message.
    TypingStart {
        channel_id: Snowflake,
        user: crate::api::User,
    },

    /// The uploader deleted an attachment; clients show it as gone.
    AttachmentDelete {
        id: Snowflake,
        channel_id: Snowflake,
        message_id: Snowflake,
    },

    /// The user read a channel up to `message_id` (on any device).
    MessageAck {
        channel_id: Snowflake,
        message_id: Snowflake,
    },

    /// The user changed a notification setting (on any device).
    NotificationSettingUpdate(NotificationSetting),

    /// A user on another server opened a DM hosted on that server.
    RemoteDmCreate(RemoteDm),

    /// A welcome is waiting for one of the user's devices.
    MlsWelcome(crate::e2ee::PendingWelcome),

    /// A user connected to a voice channel or their voice state changed.
    VoiceStateUpdate(VoiceState),
    /// A user left a voice channel.
    VoiceStateRemove {
        /// `None` for calls in DMs.
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
        user_id: Snowflake,
    },
    /// A DM participant declined the DM's call. Sent to all participants,
    /// so the caller stops ringing and the decliner's other sessions stop
    /// showing the incoming call.
    CallDecline {
        channel_id: Snowflake,
        user_id: Snowflake,
    },
    /// A moderator moved me to another voice channel. Sent only to the
    /// moved user, with a token for the new room; the client leaves
    /// `from_channel_id` and connects with `voice`. Joining the new room
    /// ends the old connection on the server either way.
    VoiceMove {
        guild_id: Snowflake,
        from_channel_id: Snowflake,
        channel_id: Snowflake,
        voice: crate::voice::VoiceJoinResponse,
    },
    /// A push notification for me could not be handed to my home server.
    /// Sent only to me, by the server hosting the channel: a connected
    /// client that leaves notifying to pushes shows this one itself.
    PushUndelivered {
        event: crate::push::PushEvent,
        channel_id: Snowflake,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<Snowflake>,
    },

    /// The user's DM policy or block list changed (home server only).
    PrivacyUpdate(crate::moderation::PrivacySettings),

    /// The user rearranged their guilds (home server only).
    GuildOrderUpdate(crate::api::GuildOrder),

    /// The numbers of `GET /users/@me/reviews` may have changed. Sent only
    /// to people who can decide about what changed.
    ReviewsUpdate {
        /// Set for a guild's reports.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        guild_id: Option<Snowflake>,
        /// Server-internal: the reported message's channel, if it still
        /// exists. Only its moderators get the event.
        #[serde(skip)]
        channel_id: Option<Snowflake>,
        /// Server-internal: the reported moderator, who must not notice.
        #[serde(skip)]
        hidden_from: Option<Snowflake>,
    },

    /// A user's public profile (display name, avatar) changed. Sent to
    /// the user, to everyone sharing a guild with them and to DM partners.
    UserUpdate(User),

    /// A user's visible status changed. Sent to guilds they are in, to DM
    /// partners and to the user.
    PresenceUpdate(Presence),

    /// An encryption device was added to or removed from the user's
    /// account (home server only); clients reload `/users/@me/devices`.
    DevicesUpdate,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_format() {
        let op: ClientOp = serde_json::from_str(r#"{"op":"identify","d":{"token":"x"}}"#).unwrap();
        assert!(matches!(op, ClientOp::Identify { token, status: None } if token == "x"));
        let op: ClientOp =
            serde_json::from_str(r#"{"op":"presence","d":{"status":"dnd"}}"#).unwrap();
        assert!(matches!(
            op,
            ClientOp::Presence {
                status: PresenceStatus::Dnd
            }
        ));

        let op: ClientOp = serde_json::from_str(r#"{"op":"heartbeat"}"#).unwrap();
        assert!(matches!(op, ClientOp::Heartbeat));

        let ev = ServerEvent::GuildDelete { id: Snowflake(5) };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"t":"GUILD_DELETE","d":{"id":"5"}}"#
        );
    }
}
