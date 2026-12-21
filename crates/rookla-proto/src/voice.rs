//! Voice and video channels.
//!
//! Media flows through a LiveKit SFU that belongs to the server hosting the
//! guild. The Rookla server never touches media: it checks permissions,
//! hands out short-lived LiveKit join tokens and tracks who is connected
//! (from LiveKit webhooks). Room names are `<server name>/<channel id>`;
//! participant identities are the user's id on the hosting server.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::api::User;
use crate::Snowflake;

/// A user connected to a voice channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceState {
    /// `None` for calls in DMs.
    pub guild_id: Option<Snowflake>,
    pub channel_id: Snowflake,
    pub user: User,
    /// Muted by a moderator (guild-wide, persists across reconnects).
    pub server_muted: bool,
    /// Reported by the user's client: microphone off, sound off, camera
    /// on, sharing the screen. Informational only.
    #[serde(default)]
    pub self_mute: bool,
    #[serde(default)]
    pub self_deaf: bool,
    #[serde(default)]
    pub self_video: bool,
    #[serde(default)]
    pub self_stream: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub joined_at: OffsetDateTime,
}

/// Answer to `POST /channels/{id}/voice`: how to connect to the room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceJoinResponse {
    /// LiveKit WebSocket URL, e.g. `wss://voice.example.org`.
    pub url: String,
    /// LiveKit access token; only valid for connecting within a short time.
    pub token: String,
    /// What the user may publish in this channel: microphone, camera and
    /// screen share. A server mute takes away the microphone and screen
    /// sharing; a screen share's audio also needs `can_speak`.
    pub can_speak: bool,
    pub can_video: bool,
    /// Missing in answers of servers before 0.1.7, which tied screen
    /// sharing to `can_video`.
    #[serde(default)]
    pub can_share_screen: bool,
}

/// Body of `PATCH /channels/{channel_id}/voice/@me`: my own state in the
/// channel I'm connected to. Omitted fields stay as they are.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateSelfVoiceRequest {
    pub self_mute: Option<bool>,
    pub self_deaf: Option<bool>,
    pub self_video: Option<bool>,
    pub self_stream: Option<bool>,
}

/// Body of `PATCH /guilds/{guild_id}/members/{user_id}/voice`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateVoiceMemberRequest {
    /// Server mute (requires MUTE_MEMBERS).
    pub muted: bool,
}

/// Body of `POST /guilds/{guild_id}/members/{user_id}/voice/move`: moves a
/// connected member to another voice channel of the guild (requires
/// MOVE_MEMBERS, CONNECT to the target and a higher role). The member's
/// client receives `VOICE_MOVE` with a token for the new room and switches.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveVoiceMemberRequest {
    pub channel_id: Snowflake,
}
