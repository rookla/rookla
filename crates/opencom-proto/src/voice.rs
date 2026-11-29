//! Voice and video channels.
//!
//! Media flows through a LiveKit SFU that belongs to the server hosting the
//! guild. The OpenCom server never touches media: it checks permissions,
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
    pub guild_id: Snowflake,
    pub channel_id: Snowflake,
    pub user: User,
    /// Muted by a moderator (guild-wide, persists across reconnects).
    pub server_muted: bool,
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
    /// What the user may publish in this channel.
    pub can_speak: bool,
    pub can_video: bool,
}

/// Body of `PATCH /guilds/{guild_id}/members/{user_id}/voice`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateVoiceMemberRequest {
    /// Server mute (requires MUTE_MEMBERS).
    pub muted: bool,
}
