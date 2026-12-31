// TypeScript mirrors of `crates/rookla-proto`. Ids are decimal strings.

export type Id = string;

export interface User {
  id: Id;
  handle: string;
  display_name: string;
  /** Avatar hash; load through the home server. */
  avatar?: string;
  /** Hashes of the decorations they wear, loaded the same way. */
  frame?: string;
  nameplate?: string;
}

export type DecorationKind = "frame" | "nameplate" | "banner";

export interface Decoration {
  id: Id;
  kind: DecorationKind;
  name: string;
  hash: string;
  status: "private" | "pending" | "published" | "rejected";
  /** Absent for the ones that ship with the server. */
  creator?: User;
  /** Stable name of one that ships with the server (`decorations.builtin.*`). */
  builtin?: string;
  review_note?: string;
  /** How many local users wear it. */
  users: number;
}

/** `GET /users/@me/decorations` */
export interface MyDecorations {
  items: Decoration[];
  can_review: boolean;
  can_manage_reviewers: boolean;
  open_reviews: number;
}

export interface ReportedDecoration {
  hash: string;
  kind: DecorationKind;
  name?: string;
  creator?: User;
  users: number;
  reasons: string[];
}

/** `GET /decorations/review` */
export interface DecorationReviewQueue {
  pending: Decoration[];
  reported: ReportedDecoration[];
}

/** Self-written part of a profile (`GET /profiles?handle=` at the home server). */
export interface UserProfile {
  bio: string;
  /** `#rrggbb`, absent = default. */
  accent_color?: string;
  banner_color?: string;
  /** Hash of the banner image (a decoration), shown instead of the colour. */
  banner?: string;
}

export interface UpdateProfileRequest {
  bio?: string;
  /** Empty string clears. */
  accent_color?: string;
  banner_color?: string;
}

export interface Guild {
  id: Id;
  name: string;
  owner_id: Id;
  created_at: string;
  /** Hash of the guild icon; load it from `/guilds/{id}/icon/{hash}`. */
  icon?: string | null;
  /** Listed in the server's directory, joinable without an invite. */
  public?: boolean;
  /** Text channel where joins are announced (absent: off). */
  system_channel_id?: Id | null;
  /** Shown in the directory of public guilds. */
  description?: string | null;
  /** Custom join notice; `{user}` stands for the new member. Absent: the default text. */
  welcome_message?: string | null;
}

/** Stands for the new member in a welcome message. */
export const WELCOME_USER_PLACEHOLDER = "{user}";

/** An entry of the directory of public guilds (`GET /guilds/public`). */
export interface PublicGuild {
  id: Id;
  name: string;
  icon?: string | null;
  description?: string | null;
  member_count: number;
  /** I'm a member already. */
  joined?: boolean;
}

/** `PATCH /guilds/{id}`: omitted fields stay; `system_channel_id: null` turns announcements off. */
export interface GuildChanges {
  name?: string;
  public?: boolean;
  system_channel_id?: Id | null;
  /** Empty clears it. */
  description?: string;
  /** Empty restores the default notice. */
  welcome_message?: string;
}

/** A named group of channels in the guild sidebar. */
export interface ChannelCategory {
  id: Id;
  guild_id: Id;
  name: string;
  position: number;
  /** Overwrites its channels inherit (absent = none). */
  overwrites?: PermissionOverwrite[];
}

/** Where `PATCH /guilds/{id}/channels` puts a channel. */
export interface ChannelPlacement {
  id: Id;
  position: number;
  category_id: Id | null;
}

export interface GuildDetail extends Guild {
  channels: Channel[];
  /** Channel categories I can see, by position (even empty ones). */
  categories?: ChannelCategory[];
  roles: Role[];
  my_permissions: string;
  /** Users connected to voice channels I can see. */
  voice_states?: VoiceState[];
  /** My roles (without @everyone). */
  my_roles?: Id[];
  /** Members who are not offline. */
  presences?: Presence[];
  /** Number of members (large guilds load their member list lazily). */
  member_count?: number;
}

/** `invisible` is only ever sent by clients; others see `offline`. */
export type PresenceStatus = "online" | "idle" | "dnd" | "invisible" | "offline";

export interface Presence {
  user_id: Id;
  status: PresenceStatus;
}

export type ChannelKind = "text" | "dm" | "voice";

/** A user connected to a voice channel (`crates/rookla-proto/src/voice.rs`). */
export interface VoiceState {
  /** `null` for calls in DMs. */
  guild_id: Id | null;
  channel_id: Id;
  user: User;
  server_muted: boolean;
  /** Reported by the user's client. */
  self_mute?: boolean;
  self_deaf?: boolean;
  self_video?: boolean;
  self_stream?: boolean;
  joined_at: string;
}

export type SelfVoiceState = Pick<VoiceState, "self_mute" | "self_deaf" | "self_video" | "self_stream">;

export interface VoiceJoinResponse {
  url: string;
  token: string;
  can_speak: boolean;
  can_video: boolean;
  /** Missing from servers before 0.1.7, which tied it to `can_video`. */
  can_share_screen?: boolean;
}

export interface Channel {
  id: Id;
  kind: ChannelKind;
  guild_id: Id | null;
  name: string | null;
  topic: string | null;
  /** Order within its category (or among the uncategorized channels). */
  position: number;
  /** The category of a guild channel (absent = none). */
  category_id?: Id | null;
  recipients?: User[];
  /** Set on the channel itself, without those inherited from its category. */
  overwrites?: PermissionOverwrite[];
  /** My permissions in this guild channel (set by the server; null when an
   * edit I just made hid the channel from me). */
  my_permissions?: string | null;
  /** End-to-end encrypted (MLS): messages carry only ciphertext. */
  encrypted?: boolean;
  /** Voice channels: most users connected at once (absent = no limit). */
  user_limit?: number;
  /** Voice channels: audio bitrate in kbps (absent = client default). */
  bitrate?: number;
}

export type OverwriteKind = "role" | "member";

export interface PermissionOverwrite {
  id: Id;
  kind: OverwriteKind;
  allow: string;
  deny: string;
}

export interface Role {
  id: Id;
  guild_id: Id;
  name: string;
  permissions: string;
  position: number;
  /** Everyone may mention it (others need MENTION_EVERYONE). */
  mentionable?: boolean;
  /** Display colour 0xRRGGBB; 0 = none. */
  color?: number;
}

export interface Member {
  user: User;
  roles: Id[];
  joined_at: string;
}

export interface Message {
  id: Id;
  channel_id: Id;
  author: User;
  content: string;
  created_at: string;
  edited_at: string | null;
  nonce?: string;
  /** Set in encrypted channels; `content` is empty then. */
  encrypted?: EncryptedContent;
  /** `@everyone` took effect. */
  mention_everyone?: boolean;
  /** `@here` took effect (members connected at the time). */
  mention_here?: boolean;
  /** Roles whose members were mentioned. */
  mention_roles?: Id[];
  /** Files sent with the message. */
  attachments?: Attachment[];
  /** Absent for messages users wrote; `member_join`: the author joined (`content`: the
   * guild's welcome message then, with `{user}`, or empty for the default text). */
  kind?: MessageKind;
}

export type MessageKind = "default" | "member_join";

/** A file uploaded to a channel and sent with a message. */
export interface Attachment {
  id: Id;
  filename: string;
  size: number;
  /** Detected for images; application/octet-stream for encrypted files. */
  content_type: string;
  /** Encrypted by the sender; key and real name are in the message. */
  encrypted?: boolean;
  expires_at?: string;
  /** Expired and deleted. */
  expired?: boolean;
  /** Image size in pixels, if known. */
  width?: number;
  height?: number;
  /** A preview exists at `/attachments/{id}/thumbnail`. */
  thumbnail?: boolean;
}

export interface UploadLimits {
  max_bytes: number;
  /** Longest availability; null = unlimited. */
  max_age_secs: number | null;
  avatar_max_bytes: number;
  /** Storage the user may use on this server; null = unlimited. */
  quota_bytes?: number | null;
  /** Storage the user's files use now. */
  used_bytes?: number;
}

/** A URL media players can load directly (`POST /attachments/{id}/stream`). */
export interface MediaUrl {
  /** Below the API base; carries a short-lived token. */
  path: string;
  expires_at: string;
}

/** One of the user's own uploads (`GET /users/@me/attachments`). */
export interface OwnAttachment {
  attachment: Attachment;
  channel_id: Id;
  /** null for DMs (or deleted channels). */
  guild_id: Id | null;
  /** null while not sent yet. */
  message_id: Id | null;
  created_at: string;
}

/** Metadata of a web page, fetched by the home server (plain text). */
export interface LinkPreview {
  url: string;
  title?: string;
  description?: string;
  site_name?: string;
  /** Load only through the home server's image proxy. */
  image?: string;
}

export type NotificationLevel = "all" | "mentions" | "nothing";

/** My notification setting for a guild or channel (incl. DMs). */
export interface NotificationSetting {
  target_id: Id;
  /** null: inherit from the guild / default. */
  level: NotificationLevel | null;
  /** No unread markers, no notifications (mention badges stay). */
  muted: boolean;
}

// ------------------------------------------------- end-to-end encryption
// Mirrors `crates/rookla-proto/src/e2ee.rs`. Binary data is base64url.

export type EncryptedKind = "application" | "commit";

export interface EncryptedContent {
  kind: EncryptedKind;
  data: string;
  device_id: Id;
  epoch: number;
  /** Declared by the sender as an edit of an earlier message. */
  edit?: boolean;
  /** Commitment to the body (see `e2ee/payload.ts`, message franking). */
  franking_tag?: string;
}

export interface DeviceCertificate {
  payload: string;
  key_id: string;
  signature: string;
}

export interface DeviceRef {
  user: string;
  device_id: Id;
}

export interface Device {
  id: Id;
  name: string;
  certificate: DeviceCertificate;
  created_at: string;
  /** Unclaimed, unexpired one-time key packages. */
  key_packages: number;
  /** When the current last-resort key package was uploaded (absent if none or expired). */
  last_resort_at?: string | null;
}

export interface PublicDevice {
  user: string;
  device_id: Id;
  certificate: DeviceCertificate;
}

export interface ClaimedKeyPackage extends PublicDevice {
  key_package: string;
}

export interface GroupState {
  group_id: string;
  epoch: number | null;
  group_info: string | null;
}

export interface CommitResponse {
  message_id: Id;
  epoch: number;
}

export interface PendingWelcome {
  id: Id;
  channel_id: Id;
  device_id: Id;
  welcome: string;
  commit_message_id: Id;
}

export interface BackupInfo {
  version: Id;
  key_check: string;
  created_at: string;
}

export interface BackupEntry {
  server: string;
  channel_id: Id;
  message_id: Id;
  data: string;
}

export interface Invite {
  code: string;
  guild_id: Id;
  guild_name: string;
  member_count: number;
  expires_at: string | null;
  max_uses: number | null;
  uses: number;
}

/** A usable invite as listed in the guild settings. */
export interface GuildInvite extends Invite {
  creator: User;
  created_at: string;
}

export interface TokenResponse {
  access_token: string;
  refresh_token: string;
  expires_in: number;
  user: User;
}

export interface ErrorBody {
  code: string;
  message: string;
}

export type ServerEvent =
  | {
      t: "READY";
      d: {
        user: User;
        guilds: GuildDetail[];
        dm_channels: Channel[];
        remote_dms?: RemoteDm[];
        /** Only from the home server. */
        privacy?: PrivacySettings;
        /** My order of the guild rail; only from the home server (missing: too old for it). */
        guild_order?: GuildRef[];
        read_states?: ReadState[];
        notification_settings?: NotificationSetting[];
        /** DM partners and me, if not offline. */
        presences?: Presence[];
        /** Who is in calls of my DMs on this server. */
        dm_voice_states?: VoiceState[];
        /** Whether this server has voice (LiveKit) configured. */
        voice_available?: boolean;
        /** Push kinds my devices may register (home server only; see rookla-proto push.rs). */
        push_kinds?: PushKind[];
        heartbeat_interval_ms: number;
      };
    }
  | { t: "HEARTBEAT_ACK" }
  | { t: "GUILD_CREATE"; d: GuildDetail }
  | { t: "GUILD_UPDATE"; d: Guild }
  | { t: "GUILD_DELETE"; d: { id: Id } }
  | { t: "CHANNEL_CREATE"; d: Channel }
  | { t: "CHANNEL_UPDATE"; d: Channel }
  | { t: "CHANNEL_DELETE"; d: { id: Id; guild_id: Id | null } }
  | { t: "ROLE_CREATE"; d: Role }
  | { t: "ROLE_UPDATE"; d: Role }
  | { t: "CATEGORIES_UPDATE"; d: { guild_id: Id; categories: ChannelCategory[] } }
  | { t: "ROLE_DELETE"; d: { id: Id; guild_id: Id } }
  | { t: "MEMBER_ADD"; d: { guild_id: Id; member: Member } }
  | { t: "MEMBER_UPDATE"; d: { guild_id: Id; member: Member } }
  | { t: "MEMBER_REMOVE"; d: { guild_id: Id; user_id: Id } }
  | { t: "MESSAGE_CREATE"; d: Message }
  | { t: "MESSAGE_UPDATE"; d: Message }
  | { t: "MESSAGE_DELETE"; d: { id: Id; channel_id: Id } }
  | { t: "MESSAGE_ACK"; d: { channel_id: Id; message_id: Id } }
  | { t: "ATTACHMENT_DELETE"; d: { id: Id; channel_id: Id; message_id: Id } }
  | { t: "TYPING_START"; d: { channel_id: Id; user: User } }
  | { t: "NOTIFICATION_SETTING_UPDATE"; d: NotificationSetting }
  | { t: "REMOTE_DM_CREATE"; d: RemoteDm }
  | { t: "MLS_WELCOME"; d: PendingWelcome }
  | { t: "VOICE_STATE_UPDATE"; d: VoiceState }
  | { t: "VOICE_STATE_REMOVE"; d: { guild_id: Id | null; channel_id: Id; user_id: Id } }
  | { t: "CALL_DECLINE"; d: { channel_id: Id; user_id: Id } }
  /** A moderator moved me to another voice channel; connect with `voice`. */
  | { t: "VOICE_MOVE"; d: { guild_id: Id; from_channel_id: Id; channel_id: Id; voice: VoiceJoinResponse } }
  | { t: "PUSH_UNDELIVERED"; d: { event: "message" | "call"; channel_id: Id; message_id?: Id | null } }
  | { t: "PRIVACY_UPDATE"; d: PrivacySettings }
  | { t: "GUILD_ORDER_UPDATE"; d: { guilds: GuildRef[] } }
  | { t: "DEVICES_UPDATE" }
  /** `GET /users/@me/reviews` may have changed. */
  | { t: "REVIEWS_UPDATE"; d: { guild_id?: Id } }
  | { t: "USER_UPDATE"; d: User }
  | { t: "PRESENCE_UPDATE"; d: Presence };

/** A guild on any server. */
export interface GuildRef {
  server: string;
  id: Id;
}

/**
 * Which members see a channel: exactly `only`, or everyone but `except`.
 * Without either, everyone does and new members will too.
 */
export interface ChannelViewers {
  count: number;
  only?: Id[];
  except?: Id[];
}

/** The user's read position in one channel. */
export interface ReadState {
  channel_id: Id;
  /** Newest message (MLS commits don't count). */
  last_message_id: Id | null;
  /** Newest message the user has read; null if never opened. */
  last_read_id: Id | null;
  /** Unread mentions; in DMs, every unread message from others. Capped at 99. */
  mention_count: number;
  /** Which messages those are (missing from older servers). */
  mention_ids?: Id[];
}

/** Who may open a new DM with a user. */
export type DmPolicy = "everyone" | "shared_guilds" | "nobody";

/** DM policy and block list, kept at the home server. */
export interface PrivacySettings {
  dm_policy: DmPolicy;
  /** Handles of blocked users. */
  blocked: string[];
}

/** A DM with a user of another server, hosted on `server`. */
export interface RemoteDm {
  server: string;
  channel_id: Id;
  with: string;
  with_display_name: string;
}

export interface FederationTokenResponse {
  token: string;
  audience: string;
  expires_in: number;
}

/** Permission bits, see docs/PROTOCOL.md. */
export const Permission = {
  VIEW_CHANNELS: 1n << 0n,
  SEND_MESSAGES: 1n << 1n,
  READ_HISTORY: 1n << 2n,
  MANAGE_MESSAGES: 1n << 3n,
  MANAGE_CHANNELS: 1n << 4n,
  MANAGE_ROLES: 1n << 5n,
  MANAGE_GUILD: 1n << 6n,
  CREATE_INVITE: 1n << 7n,
  KICK_MEMBERS: 1n << 8n,
  BAN_MEMBERS: 1n << 9n,
  CONNECT: 1n << 10n,
  SPEAK: 1n << 11n,
  VIDEO: 1n << 12n,
  MUTE_MEMBERS: 1n << 13n,
  MOVE_MEMBERS: 1n << 14n,
  MENTION_EVERYONE: 1n << 15n,
  ATTACH_FILES: 1n << 16n,
  ADMINISTRATOR: 1n << 31n,
} as const;

/** Permissions that channel overwrites can change. */
export const CHANNEL_SCOPED: bigint =
  Permission.VIEW_CHANNELS |
  Permission.SEND_MESSAGES |
  Permission.READ_HISTORY |
  Permission.MANAGE_MESSAGES |
  Permission.MANAGE_CHANNELS |
  Permission.CONNECT |
  Permission.SPEAK |
  Permission.VIDEO |
  Permission.MENTION_EVERYONE |
  Permission.ATTACH_FILES;

export type PermissionName = keyof typeof Permission;

export function hasPermission(perms: string, wanted: bigint): boolean {
  const p = BigInt(perms);
  return (p & Permission.ADMINISTRATOR) !== 0n || (p & wanted) === wanted;
}

/** How a mobile device receives pushes (`rookla_proto::push::PushKind`). */
export type PushKind = "fcm" | "unifiedpush";
