//! Client API payloads (`/api/v0`).

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::{Permissions, Snowflake, UserId};

/// Limits enforced by servers. Clients should validate the same way.
pub mod limits {
    pub const PASSWORD_MIN: usize = 8;
    pub const PASSWORD_MAX: usize = 256;
    pub const DISPLAY_NAME_MAX: usize = 64;
    pub const GUILD_NAME_MAX: usize = 100;
    /// Guild description shown in the directory of public guilds.
    pub const GUILD_DESCRIPTION_MAX: usize = 300;
    /// Custom join notice of a guild.
    pub const WELCOME_MESSAGE_MAX: usize = 200;
    pub const CHANNEL_NAME_MAX: usize = 100;
    pub const CHANNEL_TOPIC_MAX: usize = 1024;
    pub const ROLE_NAME_MAX: usize = 100;
    pub const CATEGORY_NAME_MAX: usize = 100;
    pub const CHANNELS_MAX: usize = 500;
    /// Roles per guild, without @everyone.
    pub const ROLES_MAX: usize = 250;
    /// Usable invites per guild.
    pub const INVITES_MAX: usize = 200;
    /// Channel categories per guild.
    pub const CATEGORIES_MAX: usize = 50;
    /// Channels one `PATCH /guilds/{id}/channels` may move.
    pub const CHANNEL_MOVE_MAX: usize = 500;
    pub const MESSAGE_MAX: usize = 4000;
    pub const HISTORY_LIMIT_DEFAULT: u32 = 50;
    pub const HISTORY_LIMIT_MAX: u32 = 100;
    /// Distinct users one message can mention; more are not notified.
    pub const MENTIONS_MAX: usize = 50;
    /// Unread counts (DM messages, mentions) are capped at this value.
    pub const UNREAD_COUNT_MAX: u32 = 99;
    pub const ATTACHMENTS_PER_MESSAGE: usize = 10;
    /// Encrypted messages may carry an encrypted thumbnail per file.
    pub const ATTACHMENTS_PER_ENCRYPTED_MESSAGE: usize = 2 * ATTACHMENTS_PER_MESSAGE;
    pub const FILENAME_MAX: usize = 200;
    /// Message search: longest query, most words, page size.
    pub const SEARCH_QUERY_MAX: usize = 200;
    pub const SEARCH_TERMS_MAX: usize = 8;
    pub const SEARCH_LIMIT_DEFAULT: u32 = 25;
    pub const SEARCH_LIMIT_MAX: u32 = 50;
    /// Highest user limit of a voice channel.
    pub const VOICE_USER_LIMIT_MAX: u16 = 99;
    /// Range of a voice channel's audio bitrate in kbps.
    pub const VOICE_BITRATE_MIN: u16 = 8;
    pub const VOICE_BITRATE_MAX: u16 = 128;
    /// Guilds up to this size are loaded completely by clients.
    pub const MEMBER_LIST_FULL_MAX: u64 = 1000;
    pub const MEMBER_SEARCH_MAX: i64 = 25;
    pub const MEMBER_LOOKUP_MAX: usize = 100;
    /// Guilds in a user's saved order.
    pub const GUILD_ORDER_MAX: usize = 1000;
    /// Self-written profile text.
    pub const BIO_MAX: usize = 500;
    pub const DECORATION_NAME_MAX: usize = 40;
    /// Decorations a user may have uploaded at once.
    pub const DECORATIONS_PER_USER: i64 = 30;
    /// Largest side of a decoration image in pixels.
    pub const DECORATION_SIDE_MAX: u32 = 2048;
    /// Longest side of avatars and guild icons, in pixels.
    pub const AVATAR_SIDE_MAX: u32 = 4096;
    pub const DECORATION_PAGE: i64 = 48;
}

// ---------------------------------------------------------------- models

/// A guild on any server.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GuildRef {
    pub server: String,
    pub id: Snowflake,
}

/// `PUT /users/@me/guild-order`, also sent as `GUILD_ORDER_UPDATE`: the
/// order the user gave their guilds, kept at their home server. Guilds that
/// aren't in it come last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuildOrder {
    pub guilds: Vec<GuildRef>,
}

/// `GET /channels/{id}/viewers`: which members of the guild can see the
/// channel. Without `only` and `except`, everyone, whoever joins; otherwise
/// the shorter of the two lists is given (`except` may be empty: all of them
/// see it, but a new member might not).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelViewers {
    pub count: u64,
    /// Exactly these members see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<Vec<Snowflake>>,
    /// Everyone but these members sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub except: Option<Vec<Snowflake>>,
}

/// The part of a user's profile they write and design themselves, shown on
/// their user card. Lives at the home server: `GET /profiles?handle=` there
/// (other servers' users are fetched through the viewer's home server).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfile {
    /// Markdown, at most [`limits::BIO_MAX`] characters; empty = none.
    #[serde(default)]
    pub bio: String,
    /// Colours as `#rrggbb`; `None` = the client's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner_color: Option<String>,
    /// Hash of the banner image (a [`Decoration`]), shown instead of the
    /// colour. Set with `PUT /users/@me/decorations`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<String>,
}

/// `PATCH /users/@me/profile`: absent fields stay; an empty string clears.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateProfileRequest {
    pub bio: Option<String>,
    pub accent_color: Option<String>,
    pub banner_color: Option<String>,
}

/// Whether `value` is a colour as stored in [`UserProfile`] (`#rrggbb`).
pub fn is_profile_color(value: &str) -> bool {
    value.len() == 7
        && value.starts_with('#')
        && value[1..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Public profile of a user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    /// Server-local id.
    pub id: Snowflake,
    /// Global, federated id, e.g. `@alice:chat.example.org`.
    pub handle: UserId,
    pub display_name: String,
    /// Hash of the avatar image; load it through the user's own home
    /// server (`/avatars/...` for its users, `/avatar-proxy` for others).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// Hash of the avatar frame (a [`Decoration`]); load it through the
    /// viewer's home server like avatars (`/decorations/images/...` for its
    /// users, `/decoration-proxy` for others).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    /// Hash of the image behind the user's row in lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nameplate: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecorationKind {
    /// Square, mostly transparent image over the avatar.
    Frame,
    /// Wide background of the user's row in member and DM lists.
    Nameplate,
    /// Wide image at the top of the profile card.
    Banner,
}

impl DecorationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Nameplate => "nameplate",
            Self::Banner => "banner",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Frame, Self::Nameplate, Self::Banner]
            .into_iter()
            .find(|k| k.as_str() == value)
    }

    /// Frames and nameplates are loaded for whole member lists, so they
    /// have to be smaller than banners.
    pub const fn max_bytes(self) -> usize {
        match self {
            Self::Frame | Self::Nameplate => 1024 * 1024,
            Self::Banner => 2 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecorationStatus {
    /// Only its creator can put it on.
    Private,
    /// Waits for a reviewer.
    Pending,
    /// In the gallery, for everyone on the server.
    Published,
    Rejected,
}

impl DecorationStatus {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "private" => Self::Private,
            "pending" => Self::Pending,
            "published" => Self::Published,
            "rejected" => Self::Rejected,
            _ => return None,
        })
    }
}

/// An avatar frame, nameplate or profile banner of this server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decoration {
    pub id: Snowflake,
    pub kind: DecorationKind,
    pub name: String,
    pub hash: String,
    pub status: DecorationStatus,
    /// `None` for the ones that ship with the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<User>,
    /// Stable name of a decoration that ships with the server; clients
    /// translate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin: Option<String>,
    /// Why a reviewer rejected it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_note: Option<String>,
    /// How many local users wear it.
    pub users: u64,
}

/// `GET /users/@me/decorations`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MyDecorations {
    /// The caller's own uploads, newest first.
    pub items: Vec<Decoration>,
    pub can_review: bool,
    /// Operators: may appoint reviewers.
    pub can_manage_reviewers: bool,
    /// Open submissions and reported images (0 unless `can_review`).
    pub open_reviews: u64,
}

/// `PUT /users/@me/decorations`: image hashes to wear. Absent fields stay;
/// an empty string takes the decoration off.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WearDecorationsRequest {
    pub frame: Option<String>,
    pub nameplate: Option<String>,
    pub banner: Option<String>,
}

/// `POST /decorations/{id}/review`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewDecorationRequest {
    pub approve: bool,
    /// Shown to the creator.
    #[serde(default)]
    pub note: Option<String>,
}

/// `POST /decorations/images/{hash}/report`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportDecorationRequest {
    #[serde(default)]
    pub reason: String,
}

/// An image users reported (it may be worn without being in the gallery).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportedDecoration {
    pub hash: String,
    pub kind: DecorationKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<User>,
    pub users: u64,
    /// What the reporters wrote, oldest first.
    pub reasons: Vec<String>,
}

/// `GET /decorations/review`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecorationReviewQueue {
    /// Oldest first.
    pub pending: Vec<Decoration>,
    pub reported: Vec<ReportedDecoration>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guild {
    pub id: Snowflake,
    pub name: String,
    pub owner_id: Snowflake,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Hash of the guild icon (`null` = none); members load it from
    /// `GET /guilds/{id}/icon/{hash}` on the guild's server.
    #[serde(default)]
    pub icon: Option<String>,
    /// Listed in the server's directory of public guilds
    /// (`GET /guilds/public`), where every user of the server can join it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub public: bool,
    /// Text channel where joins are announced (`null` = no announcements).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_channel_id: Option<Snowflake>,
    /// Short description, shown in the directory of public guilds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Custom join notice; [`WELCOME_USER_PLACEHOLDER`] stands for the new
    /// member. `None`: the client's default text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub welcome_message: Option<String>,
}

/// Stands for the new member in [`Guild::welcome_message`] and in the
/// `content` of a [`MessageKind::MemberJoin`] notice.
pub const WELCOME_USER_PLACEHOLDER: &str = "{user}";

/// An entry of the directory of public guilds (`GET /guilds/public`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicGuild {
    pub id: Snowflake,
    pub name: String,
    /// Hash of the guild icon; anyone may load the icon of a public guild.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub member_count: i64,
    /// The requesting user is a member already.
    #[serde(default, skip_serializing_if = "is_false")]
    pub joined: bool,
}

/// `GET /guilds/public`
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PublicGuildQuery {
    /// Only guilds whose name or description contains this (case ignored).
    #[serde(default)]
    pub query: Option<String>,
}

/// What a message is: something a user wrote, or a notice the server
/// posted (then `content` is empty and the client renders the notice).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    #[default]
    Default,
    /// `author` joined the guild. `content` is the guild's welcome message
    /// at that time (with [`WELCOME_USER_PLACEHOLDER`]), or empty for the
    /// client's default text.
    MemberJoin,
}

impl MessageKind {
    pub fn is_default(&self) -> bool {
        *self == MessageKind::Default
    }
}

/// A guild with everything a member needs to render it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuildDetail {
    #[serde(flatten)]
    pub guild: Guild,
    pub channels: Vec<Channel>,
    /// Channel categories the requesting user can see, by position.
    #[serde(default)]
    pub categories: Vec<ChannelCategory>,
    pub roles: Vec<Role>,
    /// Effective permissions of the requesting user in this guild.
    pub my_permissions: Permissions,
    /// Users connected to voice channels the requesting user can see.
    #[serde(default)]
    pub voice_states: Vec<crate::voice::VoiceState>,
    /// Roles of the requesting user (without `@everyone`).
    #[serde(default)]
    pub my_roles: Vec<Snowflake>,
    /// Members who are not offline.
    #[serde(default)]
    pub presences: Vec<crate::gateway::Presence>,
    /// Number of members. Clients load the full member list only for
    /// guilds up to [`limits::MEMBER_LIST_FULL_MAX`] members; above that they
    /// page, search and look up members by id.
    #[serde(default)]
    pub member_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    /// Text channel inside a guild.
    Text,
    /// Direct message channel between users.
    Dm,
    /// Voice and video channel inside a guild.
    Voice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub id: Snowflake,
    pub kind: ChannelKind,
    /// Set for guild channels, `None` for DMs.
    pub guild_id: Option<Snowflake>,
    /// Set for guild channels, `None` for DMs.
    pub name: Option<String>,
    pub topic: Option<String>,
    /// Order within its category (or among uncategorized channels); ties
    /// are broken by id.
    pub position: i32,
    /// The category the guild channel is sorted into; `None` = none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_id: Option<Snowflake>,
    /// Participants of a DM channel; empty for guild channels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recipients: Vec<User>,
    /// Permission overwrites set on a guild channel itself, without those
    /// it inherits from its category.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overwrites: Vec<PermissionOverwrite>,
    /// Effective permissions of the receiving user in this guild channel.
    /// Set in responses and gateway events addressed to one user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_permissions: Option<Permissions>,
    /// End-to-end encrypted (MLS): messages carry only ciphertext.
    #[serde(default)]
    pub encrypted: bool,
    /// Voice channels: most users connected at once; `None` = no limit.
    /// Members with MOVE_MEMBERS may join a full channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_limit: Option<u16>,
    /// Voice channels: audio bitrate in kbps that clients send with;
    /// `None` = the client default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u16>,
}

/// A named group of channels in a guild sidebar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelCategory {
    pub id: Snowflake,
    pub guild_id: Snowflake,
    pub name: String,
    /// Order among the guild's categories, from 0.
    pub position: i32,
    /// Permission overwrites the category's channels inherit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overwrites: Vec<PermissionOverwrite>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverwriteKind {
    Role,
    Member,
}

/// Allows or denies channel-scoped permissions for a role or member in one
/// channel, or in all channels of a category: there, bits a channel's own
/// overwrite for the same target sets win. Precedence: `@everyone` overwrite, then role overwrites (all
/// denies, then all allows), then the member overwrite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionOverwrite {
    /// Role id (the guild id for `@everyone`) or user id.
    pub id: Snowflake,
    pub kind: OverwriteKind,
    pub allow: Permissions,
    pub deny: Permissions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Role {
    pub id: Snowflake,
    pub guild_id: Snowflake,
    pub name: String,
    pub permissions: Permissions,
    pub position: i32,
    /// Everyone may mention this role (others need `MENTION_EVERYONE`).
    #[serde(default)]
    pub mentionable: bool,
    /// Display colour `0xRRGGBB`; 0 means none.
    #[serde(default)]
    pub color: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub user: User,
    /// Role ids, not including the implicit `@everyone` role.
    pub roles: Vec<Snowflake>,
    #[serde(with = "time::serde::rfc3339")]
    pub joined_at: OffsetDateTime,
}

/// `content` may mention users as `<@id>` and roles as `<@&id>` (ids local
/// to the hosting server), and `@everyone` / `@here`; clients render them
/// as names. The `mention_*` fields say which of them took effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: Snowflake,
    pub channel_id: Snowflake,
    pub author: User,
    pub content: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub edited_at: Option<OffsetDateTime>,
    /// Echo of the client-provided nonce, to match optimistic sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    /// Set in encrypted channels; `content` is empty then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted: Option<crate::e2ee::EncryptedContent>,
    /// `@everyone` mentioned every member.
    #[serde(default, skip_serializing_if = "is_false")]
    pub mention_everyone: bool,
    /// `@here` mentioned every member connected at the time.
    #[serde(default, skip_serializing_if = "is_false")]
    pub mention_here: bool,
    /// Roles whose members were mentioned.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mention_roles: Vec<Snowflake>,
    /// Files sent with the message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// Omitted for messages users wrote.
    #[serde(default, skip_serializing_if = "MessageKind::is_default")]
    pub kind: MessageKind,
}

/// A file uploaded to a channel (`POST /channels/{id}/attachments`) and
/// sent with a message. Downloaded via `GET /attachments/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub id: Snowflake,
    pub filename: String,
    pub size: u64,
    /// Detected for images, as declared otherwise; `application/octet-stream`
    /// for encrypted files.
    pub content_type: String,
    /// Encrypted by the sender; the key is in the encrypted message.
    #[serde(default, skip_serializing_if = "is_false")]
    pub encrypted: bool,
    /// After this the file is deleted.
    #[serde(
        default,
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub expires_at: Option<OffsetDateTime>,
    /// The file has expired and is gone.
    #[serde(default, skip_serializing_if = "is_false")]
    pub expired: bool,
    /// Size of images in pixels (after EXIF rotation), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// A smaller preview is available at `GET /attachments/{id}/thumbnail`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub thumbnail: bool,
}

/// Upload limits of a server (`GET /attachments/limits`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadLimits {
    pub max_bytes: u64,
    /// Longest time an attachment stays available; `None` = no limit.
    pub max_age_secs: Option<u64>,
    pub avatar_max_bytes: u64,
    /// Storage the caller may use for attachments here; `None` = no limit.
    #[serde(default)]
    pub quota_bytes: Option<u64>,
    /// Storage the caller's attachments use now.
    #[serde(default)]
    pub used_bytes: u64,
}

/// Paging of user lists (`GET /guilds/{id}/members`, `GET /guilds/{id}/bans`):
/// pass the last user id of a page as `after` to get the next one.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PageQuery {
    pub after: Option<Snowflake>,
    /// The `joined_at` or `created_at` of that entry, so the page is also
    /// found if the entry is gone by now.
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub after_time: Option<OffsetDateTime>,
    /// 1-1000, default 1000.
    pub limit: Option<u32>,
}

impl PageQuery {
    pub const MAX: u32 = 1000;

    pub fn limit(&self) -> i64 {
        i64::from(self.limit.unwrap_or(Self::MAX).clamp(1, Self::MAX))
    }
}

/// `GET /guilds/{id}/members`: a page (`after`, `limit`), or a search
/// (`query`: prefix of the username or display name, case-insensitive, at
/// most [`limits::MEMBER_SEARCH_MAX`] results), or a lookup (`ids`:
/// comma-separated user ids, at most [`limits::MEMBER_LOOKUP_MAX`]; users who
/// aren't members are left out).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemberQuery {
    pub after: Option<Snowflake>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub after_time: Option<OffsetDateTime>,
    pub limit: Option<u32>,
    pub query: Option<String>,
    pub ids: Option<String>,
}

/// One of the caller's own uploads (`GET /users/@me/attachments`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnAttachment {
    pub attachment: Attachment,
    pub channel_id: Snowflake,
    /// `None` for DMs.
    pub guild_id: Option<Snowflake>,
    /// `None` while the file has not been sent yet.
    pub message_id: Option<Snowflake>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// Query of `GET /users/@me/attachments` (newest first, 50 per page).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OwnAttachmentQuery {
    pub before: Option<Snowflake>,
}

/// `POST /attachments/{id}/stream`: a URL that `<video>`/`<audio>` can load
/// directly (with range requests) without an `Authorization` header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaUrl {
    /// Path below the API base, e.g. `/attachments/1/stream?token=...`.
    pub path: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// Query of `GET /attachments/{id}/stream`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MediaQuery {
    pub token: String,
}

/// Query of `POST /channels/{id}/attachments`; the body is the file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UploadQuery {
    pub filename: String,
    /// Delete the file after this many seconds (capped by the server).
    pub expires_in: Option<u64>,
    /// The body is ciphertext (required in encrypted channels).
    #[serde(default)]
    pub encrypted: bool,
}

pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

/// How much a guild or channel notifies the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationLevel {
    All,
    Mentions,
    Nothing,
}

/// The user's notification setting for a guild or channel (incl. DMs).
/// Channels without a level inherit their guild's; the defaults are
/// `mentions` for guilds and `all` for DMs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationSetting {
    /// Guild or channel id.
    pub target_id: Snowflake,
    pub level: Option<NotificationLevel>,
    /// No unread markers and no notifications (mention badges stay).
    pub muted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateNotificationSettingRequest {
    #[serde(default)]
    pub level: Option<NotificationLevel>,
    #[serde(default)]
    pub muted: bool,
}

/// Metadata of a web page, fetched by the user's home server so the user's
/// address is never revealed to the site (`GET /link-preview?url=`).
/// Images are loaded through `GET /link-preview/image?url=` for the same
/// reason. All text is plain text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPreview {
    /// The requested URL (without fragment).
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
    /// Absolute image URL, to be loaded through the image proxy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkPreviewQuery {
    pub url: String,
}

/// The user's read position in one channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadState {
    pub channel_id: Snowflake,
    /// Newest message in the channel (MLS commits are not messages here).
    pub last_message_id: Option<Snowflake>,
    /// Newest message the user has read; `None` if never opened.
    pub last_read_id: Option<Snowflake>,
    /// Unread messages that mention the user; in DMs every unread message
    /// from someone else counts. Capped at [`limits::UNREAD_COUNT_MAX`].
    pub mention_count: u32,
    /// The messages counted, so clients can follow edits and deletions.
    #[serde(default)]
    pub mention_ids: Vec<Snowflake>,
}

/// Marks a channel as read up to (and including) a message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AckRequest {
    pub message_id: Snowflake,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub code: String,
    pub guild_id: Snowflake,
    pub guild_name: String,
    pub member_count: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    pub max_uses: Option<i32>,
    pub uses: i32,
}

/// A usable invite as listed for moderators (`GET /guilds/{id}/invites`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuildInvite {
    #[serde(flatten)]
    pub invite: Invite,
    pub creator: User,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

// -------------------------------------------------------------- requests

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub username: String,
    pub password: String,
    pub display_name: Option<String>,
    /// Registration invite code; required while registration is
    /// invite-only, ignored while it is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    /// A TOTP code or a recovery code; required (401 `two_factor_required`)
    /// when the account has two-factor authentication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub two_factor_code: Option<String>,
    /// Replaces a temporary password an operator set; required (403
    /// `password_change_required`) until the user has chosen their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_password: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshRequest {
    pub refresh_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenResponse {
    /// Short-lived bearer token for API and gateway requests.
    pub access_token: String,
    /// Single-use token to obtain a new token pair.
    pub refresh_token: String,
    /// Lifetime of the access token in seconds.
    pub expires_in: u64,
    pub user: User,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGuildRequest {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGuildRequest {
    pub name: Option<String>,
    /// Hands the guild over to another member (owner only).
    #[serde(default)]
    pub owner_id: Option<Snowflake>,
    /// Lists the guild in the server's directory of public guilds.
    #[serde(default)]
    pub public: Option<bool>,
    /// Channel for join announcements; `null` turns them off, omitted
    /// keeps the current one. Must be an unencrypted text channel.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "nullable")]
    pub system_channel_id: Option<Option<Snowflake>>,
    /// Empty clears it.
    #[serde(default)]
    pub description: Option<String>,
    /// Custom join notice; empty restores the default.
    #[serde(default)]
    pub welcome_message: Option<String>,
}

/// An optional field that may also be `null`: omitted = `None`,
/// `null` = `Some(None)`.
mod nullable {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<T: Serialize, S: Serializer>(
        value: &Option<Option<T>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => inner.serialize(s),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(d).map(Some)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateChannelRequest {
    pub name: String,
    pub topic: Option<String>,
    /// `text` (default) or `voice`.
    #[serde(default)]
    pub kind: Option<ChannelKind>,
    /// Voice channels only: 1 to [`limits::VOICE_USER_LIMIT_MAX`]; omitted
    /// or 0 = no limit.
    #[serde(default)]
    pub user_limit: Option<u16>,
    /// Voice channels only: audio bitrate in kbps,
    /// [`limits::VOICE_BITRATE_MIN`] to [`limits::VOICE_BITRATE_MAX`];
    /// omitted or 0 = the client default.
    #[serde(default)]
    pub bitrate: Option<u16>,
    /// Category to put the channel in (at its end).
    #[serde(default)]
    pub category_id: Option<Snowflake>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateChannelRequest {
    pub name: Option<String>,
    pub topic: Option<String>,
    pub position: Option<i32>,
    /// Voice channels only; 0 removes the limit.
    #[serde(default)]
    pub user_limit: Option<u16>,
    /// Voice channels only; 0 returns to the client default.
    #[serde(default)]
    pub bitrate: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRoleRequest {
    pub name: String,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub mentionable: bool,
    #[serde(default)]
    pub color: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateRoleRequest {
    pub name: Option<String>,
    pub permissions: Option<Permissions>,
    pub position: Option<i32>,
    #[serde(default)]
    pub mentionable: Option<bool>,
    /// `0xRRGGBB`, or 0 to remove the colour.
    #[serde(default)]
    pub color: Option<u32>,
}

/// `POST /guilds/{id}/categories` and `PATCH /guilds/{id}/categories/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryRequest {
    pub name: String,
}

/// `PATCH /guilds/{id}/categories`: the new order of all categories.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderCategoriesRequest {
    pub category_ids: Vec<Snowflake>,
}

/// One entry of `PATCH /guilds/{id}/channels`: where a channel goes.
/// Requires MANAGE_CHANNELS in each listed channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelPlacement {
    pub id: Snowflake,
    pub position: i32,
    /// `None` moves the channel out of its category.
    #[serde(default)]
    pub category_id: Option<Snowflake>,
}

/// `PATCH /guilds/{id}/roles`: the new order of all roles except
/// `@everyone`, from the bottom (position 1) to the top.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderRolesRequest {
    pub role_ids: Vec<Snowflake>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetOverwriteRequest {
    pub kind: OverwriteKind,
    #[serde(default)]
    pub allow: Permissions,
    #[serde(default)]
    pub deny: Permissions,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateInviteRequest {
    /// Lifetime in seconds; `None` means the invite never expires.
    pub max_age_secs: Option<u32>,
    /// Maximum number of uses; `None` means unlimited.
    pub max_uses: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendMessageRequest {
    /// Plaintext; must be empty in encrypted channels. May be empty if
    /// attachments are sent.
    #[serde(default)]
    pub content: String,
    /// Uploaded attachments to send with the message.
    #[serde(default)]
    pub attachments: Vec<Snowflake>,
    pub nonce: Option<String>,
    /// MLS application message; required in encrypted channels.
    #[serde(default)]
    pub encrypted: Option<EncryptedMessageRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedMessageRequest {
    /// The MLS message (base64url).
    pub data: String,
    /// Sending device.
    pub device_id: Snowflake,
    /// The message only edits an earlier one (it won't make the channel
    /// unread). Visible to the server.
    #[serde(default)]
    pub edit: bool,
    /// Franking tag committing to the message body (base64url, 32 bytes;
    /// see PROTOCOL "Message franking"). Required.
    #[serde(default)]
    pub franking_tag: Option<String>,
    /// Encrypted attachments referenced by the message (their keys are
    /// inside the encrypted content).
    #[serde(default)]
    pub attachments: Vec<Snowflake>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditMessageRequest {
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateDmRequest {
    pub recipient: UserId,
    /// Whether a newly created DM is end-to-end encrypted (default: yes).
    /// Ignored if the DM already exists.
    #[serde(default)]
    pub encrypted: Option<bool>,
}

/// Query for paginated message history, newest first.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HistoryQuery {
    /// Only messages with an id smaller than this.
    pub before: Option<Snowflake>,
    /// Only messages with an id larger than this, oldest first (used by
    /// encrypted channels to catch up in order).
    pub after: Option<Snowflake>,
    pub limit: Option<u32>,
}

/// `GET /guilds/{id}/messages/search`: finds messages in the guild's
/// unencrypted channels the caller can read, newest first. Every word of
/// `q` (or `"quoted phrase"`) must occur in the content or a file name,
/// case-insensitively.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchQuery {
    pub q: String,
    /// Only this channel.
    pub channel_id: Option<Snowflake>,
    /// Only messages by this user (server-local id).
    pub author_id: Option<Snowflake>,
    /// Only messages with an id smaller than this (paging).
    pub before: Option<Snowflake>,
    pub limit: Option<u32>,
}

/// Error body returned with every non-2xx response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    /// Stable machine-readable code, e.g. `invalid_credentials`.
    pub code: String,
    /// Human-readable description (English).
    pub message: String,
}
