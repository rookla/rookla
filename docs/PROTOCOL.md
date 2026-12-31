# Rookla Protocol (draft, version 0.1)

Status: **draft**. Only the parts marked *implemented* exist today.

## Conventions

- JSON over HTTPS. Field names are `snake_case`.
- All ids are [Snowflakes](#snowflake-ids) and are encoded as **decimal
  strings**, because JavaScript cannot represent every 64-bit integer.
- User ids: `@localpart:server_name`
  - `localpart`: 1–32 chars of `[a-z0-9._-]`
  - `server_name`: DNS host name, optional `:port`, compared case-insensitively

## Snowflake ids

64-bit, time-ordered:

| Bits | Field                                         |
|------|-----------------------------------------------|
| 1    | always 0 (fits signed 64-bit columns)         |
| 41   | milliseconds since 2026-01-01T00:00:00Z       |
| 10   | worker id                                     |
| 12   | sequence within the millisecond               |

## Discovery – *implemented*

`GET /.well-known/rookla`

No authentication; CORS allowed from any origin without credentials.

```json
{
  "server_name": "chat.example.org",
  "api_base_url": "https://chat.example.org/api/v0",
  "protocol_version": "0.1",
  "signing_keys": [
    {
      "key_id": "ed25519:AbCdEfGh",
      "algorithm": "ed25519",
      "public_key": "<32 bytes, base64url without padding>"
    },
    {
      "key_id": "ed25519:XyZ01234",
      "algorithm": "ed25519",
      "public_key": "…",
      "retired_at": 1764700000
    }
  ]
}
```

**Signing keys.** The first key without `retired_at` is the one the server
signs with now. Keys it rotated away from stay listed with `retired_at`
(Unix seconds): they still verify device certificates issued before that
time, and signed S2S requests and federation tokens for one hour after it
(`RETIRED_KEY_GRACE_SECS`, requests in flight). A revoked key (leaked) is
simply no longer listed. Discovery documents are cached for up to 10
minutes; an unknown `key_id` triggers one refetch.

**Delegation.** A server name can point to another host by serving
`{"server_name": "example.org", "delegate_to": "chat.example.org"}` (host and
optional port) instead. Servers and clients follow exactly one delegation;
the delegate's document must carry the same `server_name` and must not
delegate again.

Reverse proxies must forward requests unchanged (no path rewriting):
signed S2S requests cover the request path.

`GET /health` returns `{"status":"ok","version":"<server version>"}`.

## Client API – *implemented*

Base: `{api_base_url}` (e.g. `https://chat.example.org/api/v0`).
Authenticated endpoints need `Authorization: Bearer <access_token>`.
Request bodies are JSON, at most 64 KiB. Exceptions are the MLS endpoints
whose payloads grow with the group: key package uploads and commits (bounds
in `rookla_proto::e2ee::limits`, derived from the largest group). Payload
types are defined in `crates/rookla-proto/src/api.rs`.

Errors always look like `{"code": "missing_permissions", "message": "..."}`.
Resources the caller may not see return **404**, never 403, so their
existence is not revealed.

### Authentication

| Method | Path             | Body                                     | Result |
|--------|------------------|------------------------------------------|--------|
| POST   | `/auth/register` | `username`, `password`, `display_name?`, `invite?` | 201 `TokenResponse` |
| GET    | `/auth/registration` | – | `{mode, member_invites}`: `mode` is `open`, `invite` or `closed`; `member_invites` = members may create invites |
| POST   | `/auth/login`    | `username`, `password`, `two_factor_code?`, `new_password?` | `TokenResponse` |
| POST   | `/auth/refresh`  | `refresh_token`                          | `TokenResponse` |
| POST   | `/auth/logout`   | `refresh_token`                          | 204 |
| POST   | `/auth/password-reset` | `token`, `new_password`            | `{username}` |

- Passwords: 8–256 characters, stored as Argon2id hashes.
- Access tokens: PASETO `v4.public`, signed with the server key, valid
  15 minutes, bound to their purpose with an implicit assertion.
- Refresh tokens: random 256-bit values, only the SHA-256 hash is stored,
  valid 30 days, **single use**. Each refresh returns a new pair. Presenting
  an already used refresh token revokes the whole token family (theft
  detection), forcing a new login.
- Login steps after a correct password: a temporary password set by an
  operator answers 403 `password_change_required` until `new_password`
  is sent (it must differ: 400 `password_unchanged`); then an account with
  two-factor authentication answers 401 `two_factor_required` until
  `two_factor_code` is sent (401 `invalid_two_factor_code` if wrong). The
  password change is checked first so a TOTP code isn't spent on a failing
  request. After five wrong codes (TOTP or recovery) an account's codes are
  refused with 429 `rate_limited` for 15 minutes, doubling with each
  further lockout up to 24 hours, until a correct code resets it. This is
  stored with the account, so it also holds with `ROOKLA_RATE_LIMITS=off`.
- Two-factor authentication: TOTP (RFC 6238, HMAC-SHA1, 30 s, 6 digits,
  ±1 step) or one of ten single-use recovery codes (`xxxxx-xxxxx`, stored
  as SHA-256; case, spaces and dashes ignored). A TOTP time step is
  accepted only once. It only exists at the home server: other servers
  are reached with federation tokens, so they are covered too.
- `/auth/password-reset` uses a token from an operator's reset link
  (`<server>/?reset=<token>`, 24 h, single use, 400 `invalid_reset_token`),
  clears a pending temporary password and revokes every session; 2FA
  stays on.
- Registration can be disabled with `ROOKLA_REGISTRATION=closed`, or made
  invite-only with `ROOKLA_REGISTRATION=invite`: then `invite` must be a
  registration invite code (403 `registration_invite_required` /
  `invalid_registration_invite`). A use is only counted when the account is
  created. Invite links have the form `https://<web client>/?invite=<code>`.
- The names in `ROOKLA_ADMINS` carry operator rights, so in every mode,
  also `open` and `closed`, they can only be registered with an invite made
  on the server itself (`rookla-server invite`), not with one of an operator
  or member (403 `operator_invite_required`).
- A login whose account changes while it is checked (new password,
  suspension, two-factor authentication turned on) is refused.
- Member invites: operators can let members invite people while
  registration is invite-only (`/admin/member-invites`). Members then create
  single-use invites (`/registration-invites`, up to 30 days, at most
  `max_open` open at once, else 409 `invite_limit_reached`; 403
  `member_invites_disabled` while off). A member's invite only works while
  member invites are on and its creator is neither suspended nor deleted.
  Every account created with an invite records its creator
  (`users.invited_by`), which gives operators the invite tree.

| Method | Path | Body / result |
|--------|------|---------------|
| GET    | `/registration-invites` | `{max_open, invites, invited}`: own usable invites and the accounts they created |
| POST   | `/registration-invites` | `{max_age_secs?}` (default 7 days) → 201 invite (`max_uses` 1, `by_member`) |
| DELETE | `/registration-invites/{code}` | withdraw an own invite → 204 |

### Resources

| Method | Path | Permission |
|--------|------|------------|
| GET    | `/users/@me` | – |
| GET    | `/users/@me/guilds` | – |
| GET    | `/users/@me/channels` | – (DM channels) |
| POST   | `/users/@me/channels` `{recipient}` | – (opens or returns DM) |
| DELETE | `/users/@me/channels/{id}` | participant: closes the DM for the caller only (204, 404 if not theirs). It leaves their list (`GET`, `READY.dm_channels`) and their gateway gets `CHANNEL_DELETE` `{id, guild_id: null}`; nothing is deleted and the other side keeps it. It comes back (`CHANNEL_CREATE` before the event that brought it) for whoever closed it when a message is sent or a call is started in it, and for the caller on `POST /users/@me/channels` with the same recipient. Events of a closed DM still reach its participants; clients ignore them |
| POST   | `/guilds` `{name}` | – |
| GET    | `/guilds/{id}` | member |
| PATCH  | `/guilds/{id}` `{name?, public?, system_channel_id?, description?, welcome_message?}` (empty `description` clears it, empty `welcome_message` restores the default; 403 `directory_disabled` for `public: true` while the operators turned the directory off) or `{owner_id}` (hand over to another, unsuspended member; sends `GUILD_UPDATE` and `MEMBER_UPDATE` for both) | MANAGE_GUILD; `owner_id` owner only |
| DELETE | `/guilds/{id}` | owner |
| GET    | `/guilds/public?query=` → `[{id, name, icon?, description?, member_count, joined?}]`: the server's public guilds, most members first (≤ 100), without guilds that banned the caller; `query` filters by name or description (contains, case-insensitive); 403 `directory_disabled` if the operators turned it off | logged in |
| PUT    | `/guilds/{id}/members/@me` → `GuildDetail`: joins a public guild like an invite does (404 for private guilds and while the directory is off, 403 `banned`); a member gets the guild again | logged in |
| GET    | `/guilds/{id}/members?after=&after_time=&limit=` | member; oldest first, pages of up to 1000 (`after` = last user id, `after_time` = their `joined_at`; without it the page is empty if they left meanwhile) |
| GET    | `/guilds/{id}/members?query=` | member; up to 25 members whose username or display name starts with `query` (case-insensitive) |
| GET    | `/guilds/{id}/members?ids=` | member; the members among up to 100 comma-separated user ids (others are left out) |
| GET    | `/channels/{id}/viewers` → `{count, only?, except?}`: which members see a guild channel (`only`: exactly these ids, `except`: everyone but these, whichever list is shorter; an empty `except`: all of them, but a new member might not; neither: everyone, whoever joins) | sees the channel |
| DELETE | `/guilds/{id}/members/@me` | member (not owner) |
| POST   | `/guilds/{id}/roles` `{name, permissions?, mentionable?, color?}` | MANAGE_ROLES |
| PATCH  | `/guilds/{id}/roles/{role}` `{name?, permissions?, position?, mentionable?, color?}` | MANAGE_ROLES |
| PATCH  | `/guilds/{id}/roles` `{role_ids}`: all roles except `@everyone`, bottom to top; renumbers positions 1..n, roles at or above the caller's top role must keep their place; returns the changed roles | MANAGE_ROLES |
| DELETE | `/guilds/{id}/roles/{role}` | MANAGE_ROLES |

`color` is `0xRRGGBB` as a number, 0 for none; names show the colour of a
member's highest coloured role.
| PUT/DELETE | `/guilds/{id}/members/{user}/roles/{role}` | MANAGE_ROLES |
| POST   | `/guilds/{id}/channels` `{name, topic?, kind?, user_limit?, bitrate?, category_id?}` (`text` or `voice`; goes to the end of its category) | MANAGE_CHANNELS |
| PATCH  | `/guilds/{id}/channels` `[{id, position, category_id}]` (≤ 500): moves channels; `category_id: null` = uncategorized. Clients send the visible channels of the target group renumbered; hidden channels keep their place. Channels the caller can't see are 404, a missing MANAGE_CHANNELS in any listed channel is 403. Returns the changed channels, sends `CHANNEL_UPDATE` | MANAGE_CHANNELS in each channel |
| POST   | `/guilds/{id}/categories` `{name}` (≤ 100 chars, ≤ 50 per guild, else 400 `too_many_categories`) | MANAGE_CHANNELS |
| PATCH  | `/guilds/{id}/categories/{category}` `{name}` | MANAGE_CHANNELS |
| PATCH  | `/guilds/{id}/categories` `{category_ids}`: all categories the caller can see, top to bottom (hidden ones keep their place); renumbers positions 0..n | MANAGE_CHANNELS |
| DELETE | `/guilds/{id}/categories/{category}`: its channels move to the end of the uncategorized ones (`CHANNEL_UPDATE` each) and keep inherited overwrites as their own | MANAGE_CHANNELS |
| PUT    | `/guilds/{id}/categories/{category}/overwrites/{target}` `{kind, allow?, deny?}` → the category, or `null` if the edit hid it from the caller | MANAGE_ROLES |
| DELETE | `/guilds/{id}/categories/{category}/overwrites/{target}` → same | MANAGE_ROLES |
| PUT / DELETE | `/guilds/{id}/icon` (body = PNG/JPEG/GIF/WebP, avatar size limit) → `Guild`; sends `GUILD_UPDATE` | MANAGE_GUILD |
| GET    | `/guilds/{id}/icon/{hash}` (`Guild.icon`; private, immutable) | member; anyone for public guilds |
| PATCH  | `/channels/{id}` `{name?, topic?, position?, user_limit?, bitrate?}` (`user_limit` and `bitrate` only for voice channels: limit 1–99, bitrate 8–128 kbps; 0 removes either) | MANAGE_CHANNELS |
| DELETE | `/channels/{id}` | MANAGE_CHANNELS |
| PUT    | `/channels/{id}/overwrites/{target}` `{kind, allow?, deny?}` | MANAGE_ROLES |
| DELETE | `/channels/{id}/overwrites/{target}` | MANAGE_ROLES |
| GET    | `/channels/{id}/messages?before=&limit=` | READ_HISTORY |
| POST   | `/channels/{id}/messages` `{content, nonce?}` | SEND_MESSAGES. A repeated `nonce` (same user and channel, within a day) returns the stored message with 200 |
| PATCH  | `/channels/{id}/messages/{msg}` `{content}` | author only, with SEND_MESSAGES (in DMs: not while blocked); not for notices (`kind` set) |
| DELETE | `/channels/{id}/messages/{msg}` | author, or MANAGE_MESSAGES |
| POST   | `/channels/{id}/ack` `{message_id}` | can view the channel |
| POST   | `/channels/{id}/typing` → 204; sends `TYPING_START {channel_id, user}` to everyone who sees the channel (at most one per user and channel every 4 s; clients send every 8 s while typing and show it for 10 s or until that user's next message) | SEND_MESSAGES |
| GET    | `/guilds/{id}/messages/search?q=&channel_id=&author_id=&before=&limit=` → messages newest first (limit ≤ 50, default 25). Every word or `"quoted phrase"` of `q` (≤ 200 chars, ≤ 8 terms) must occur in the content or a file name, case-insensitively. Only unencrypted text channels where the caller has VIEW_CHANNELS + READ_HISTORY; `q` may be empty if `author_id` is set. 400 `invalid_query` | member |
| PUT    | `/users/@me/notification-settings/{id}` `{level?, muted}` | member of the guild / can view the channel |
| POST   | `/guilds/{id}/invites` `{max_age_secs?, max_uses?}` | CREATE_INVITE |
| GET    | `/guilds/{id}/invites` | MANAGE_GUILD: usable invites, newest first, with `creator` and `created_at` |
| GET    | `/invites/{code}` | logged in |
| DELETE | `/invites/{code}` | withdraw: own invites or MANAGE_GUILD |
| POST   | `/invites/{code}` | logged in (joins the guild) |

Guild invites are shared as `code@server`, as a link to a web client,
`https://<web client>/invite/<code>@<server>` (`https://<server>/invite/<code>`
is accepted too), or as `rookla://invite/<code>@<server>`, which opens the
desktop and Android apps. A client opened through a link must not contact a
server it has no session with until the user confirms: signing in there tells
it who they are.

Channel categories (`GuildDetail.categories`, `ChannelCategory {id,
guild_id, name, position, overwrites?}`) sort the sidebar and can carry
permission overwrites their channels inherit (see
[Channel overwrites](#channel-overwrites)). A member sees a category with
VIEW_CHANNELS in it or in one of its channels; others don't get it at all
(404). Clients hide empty ones from members without MANAGE_CHANNELS. `Channel.category_id` names the category,
`Channel.position` orders channels within it; clients show uncategorized
channels first, then the categories. Each change sends the complete list
of the categories the receiver can see as `CATEGORIES_UPDATE {guild_id,
categories}`, followed by `CHANNEL_CREATE`, `CHANNEL_UPDATE` and
`CHANNEL_DELETE` for channels whose permissions changed with it.

Public guilds (`Guild.public`) are listed in the server's directory
(`GET /guilds/public`), where every user with a session on the server can
join them without an invite. Only the guild's own server lists it; other
servers' users see it after opening a federated session there.
`Guild.description` (≤ 300 characters) is shown in the directory. Operators
can turn the directory off (`/admin/public-directory`); guilds keep their
`public` flag and are listed again once it's back on.

Join announcements: `Guild.system_channel_id` names an unencrypted text
channel (new guilds: their first channel; `null` or absent = off, also
after the channel is deleted). Every join (invite or directory) posts a
message there with `kind: "member_join"`, the new member as `author` and
as `content` the guild's `welcome_message` at that moment (≤ 200
characters, `{user}` stands for the new member; empty = the client's
default text), sent as `MESSAGE_CREATE` after `MEMBER_ADD`; it counts as
read for the new member. Rejoining within a day posts no second notice. Clients render it as a notice; it can't be
edited, isn't a search result, but its author and MANAGE_MESSAGES can delete it. Notices of a
user of another server go with the row when the server forgets that user.
Messages users write have no `kind`.

History is returned newest first; page with `before=<oldest id>`
(`limit` 1–100, default 50). Messages are 1–4000 characters.

### Mentions and read states – *implemented*

Message content mentions a user as `<@id>` and a role as `<@&id>` (ids on
the server hosting the channel), or everyone with the words `@everyone` and
`@here`; clients show `@Display Name` / `@Role`. In plaintext guild
messages the server records the mentioned members (at most 50 users and 50
roles per message, never the author): `@everyone`, `@here` and roles that
are not `mentionable` need `MENTION_EVERYONE` (bit 15, channel-scoped);
`@here` reaches members with an open gateway connection at send time.
Messages carry what took effect as `mention_everyone`, `mention_here` and
`mention_roles`; `GuildDetail.my_roles` lets clients match role mentions.
`GuildDetail.member_count` tells clients whether to load the whole member
list (up to `MEMBER_LIST_FULL_MAX` = 1000) or page, search and look up
members on demand.
Encrypted messages carry no server-visible mentions: clients decrypt and
count them (direct and mentionable-role mentions only). Encrypted messages
that only edit an earlier one are sent with `encrypted.edit = true` and
don't make a channel unread.

Notification settings exist per guild and per channel (incl. DMs) and are
stored on the hosting server: `level` is `all`, `mentions`, `nothing` or
null (channels inherit the guild's; defaults: `mentions` for guilds, `all`
for DMs), `muted` hides unread markers and notifications. `READY` carries
them as `notification_settings`; changes are sent as
`NOTIFICATION_SETTING_UPDATE`. Joining a guild marks its channels read.

Each user has one read position per text channel and DM, stored on the
hosting server. Sending a message moves the author's position to it;
`POST /channels/{id}/ack` moves it forward (never back) and sends
`MESSAGE_ACK {channel_id, message_id}` to the user's sessions. `READY`
carries `read_states: [{channel_id, last_message_id, last_read_id,
mention_count, mention_ids}]`: `last_message_id` ignores MLS commits, `mention_count`
counts unread mentions, in DMs every unread message from the other side
(capped at 99) and `mention_ids` names those messages. Clients keep these
current from `MESSAGE_CREATE`, `MESSAGE_UPDATE` and `MESSAGE_DELETE`.

### Permissions

Bit flags, serialized as decimal strings:

| Bit | Name | Bit | Name |
|-----|------|-----|------|
| 0 | VIEW_CHANNELS   | 6  | MANAGE_GUILD  |
| 1 | SEND_MESSAGES   | 7  | CREATE_INVITE |
| 2 | READ_HISTORY    | 8  | KICK_MEMBERS  |
| 3 | MANAGE_MESSAGES | 9  | BAN_MEMBERS   |
| 4 | MANAGE_CHANNELS | 10 | CONNECT       |
| 5 | MANAGE_ROLES    | 11 | SPEAK         |
|   |                 | 12 | VIDEO (camera, screen share) |
|   |                 | 13 | MUTE_MEMBERS  |
|   |                 | 14 | MOVE_MEMBERS  |
|   |                 | 31 | ADMINISTRATOR |

Effective permissions = union of the `@everyone` role (id = guild id) and
all assigned roles. The owner and ADMINISTRATOR have everything. Role
hierarchy: members can only edit, delete or assign roles below their own
highest role, and cannot grant permissions they lack.

### Channel overwrites

A guild channel can override the channel-scoped permissions (VIEW_CHANNELS,
SEND_MESSAGES, READ_HISTORY, MANAGE_MESSAGES, MANAGE_CHANNELS, CONNECT, SPEAK,
VIDEO) for a role
(`kind: "role"`; the guild id targets `@everyone`) or a single member
(`kind: "member"`). They are applied in this order:

1. the `@everyone` overwrite,
2. all overwrites of the member's roles combined (denies, then allows),
3. the member's own overwrite.

Channels inherit the overwrites of their category, live: for each target,
bits that the channel's own overwrite neither allows nor denies come from
the category's overwrite for the same target. `Channel.overwrites` lists
only the channel's own ones, `ChannelCategory.overwrites` the inherited.

Owner and ADMINISTRATOR are never restricted. A bit in both `allow` and
`deny` counts as denied. The same no-escalation rules as for roles apply:
role and member targets must rank below the editor's highest role (so no
overwrites on oneself), and only bits the editor has *in that channel* can
be set or cleared, including those of an overwrite being replaced. If an
edit hides the channel from the editor, the response has
`my_permissions: null`.
For a category the editor needs the bits in the category and in every
channel that inherits the change (403 `category_changes_channels`). Moving
a channel between categories that pass on different permissions counts as
such an edit too: it needs MANAGE_ROLES and follows the same rules (403
`move_changes_permissions`). Giving or taking a role, or deleting it, must
not give a member channel permissions the editor lacks there (403
`role_grants_channel_permissions`,
`role_deletion_grants_channel_permissions`).
Guild channels carry their `overwrites` and the receiving user's
`my_permissions`; channels without VIEW_CHANNELS are omitted entirely.

### Voice and video – *implemented*

Voice channels (`kind: "voice"`) have no messages. Media goes through the
LiveKit SFU of the server hosting the guild; Rookla only authorizes and
tracks. Rooms are named `<server name>/<channel id>`, participant
identities are the user's id on that server.

| Method | Path | Permission |
|--------|------|------------|
| POST   | `/channels/{id}/voice` → `{url, token, can_speak, can_video, can_share_screen}` | CONNECT (voice channels); DM participant, not blocked (DM calls) |
| DELETE | `/channels/{id}/voice/{user}` | yourself, or MOVE_MEMBERS + higher role (in DMs only yourself) |
| PATCH  | `/channels/{id}/voice/@me` `{self_mute?, self_deaf?, self_video?, self_stream?}` → 204; client-reported state, sent as `VOICE_STATE_UPDATE` (fields reset on every new connection; 404 if not connected) | connected to the channel |
| POST   | `/channels/{id}/voice/decline` → 204; sends `CALL_DECLINE {channel_id, user_id}` to the DM's participants if someone else is in its call (else a no-op) | DM participant |
| PATCH  | `/guilds/{id}/members/{user}/voice` `{muted}` | MUTE_MEMBERS + higher role |
| POST   | `/guilds/{id}/members/{user}/voice/move` `{channel_id}` → 204; sends `VOICE_MOVE` to the member (404 if not connected, 403 `voice_move_denied` if they can't connect to the target) | MOVE_MEMBERS + CONNECT to the target + higher role |
| POST   | `/voice/webhook` | LiveKit webhook signature |

The join token is valid for 2 minutes and only allows the sources the user
may publish: the microphone needs SPEAK and no server mute, the camera
needs VIDEO, screen sharing needs VIDEO and no server mute, and a screen
share's audio also needs SPEAK. So a server-muted member can't be heard
through a screen share either. Without LiveKit configured the join answers 503
`voice_unavailable`; `READY.voice_available` tells clients up front, so they
can hide call buttons. `GuildDetail.voice_states` lists who is connected to
the visible voice channels; changes arrive as `VOICE_STATE_UPDATE` /
`VOICE_STATE_REMOVE`. The server re-checks connected users whenever roles,
overwrites, memberships or channels change (kick, ban, CONNECT revoked,
channel deleted → removed; SPEAK/VIDEO/mute → publish rights updated),
disconnects suspended users, and reconciles with LiveKit every 5 minutes.
Server mutes are guild-wide and survive reconnects and rejoining.

**User limits and moving.** A voice channel's `user_limit` caps how many
users are connected at once: joining a full channel answers 403
`voice_channel_full`, except for members with MOVE_MEMBERS (users already
in the channel may reconnect). Lowering the limit disconnects nobody.
Moving a member sends `VOICE_MOVE {guild_id, from_channel_id, channel_id,
voice}` to that member's sessions only; `voice` is a join response for the
target room (issued by the server, so the user limit doesn't apply). The
client leaves the old room and connects to the new one, and the server
ends the old connection when the new one starts (one voice channel per
user and server). A client that isn't in `from_channel_id` any more
ignores it. Moves are recorded in the audit log (`voice_move`).

**Bitrate.** A voice channel's `bitrate` (kbps) is the most audio bitrate
clients send with in that channel; without one they use their default
(48 kbps). The server doesn't enforce it: it only stores the setting, and
clients apply it, also to a call in progress when it changes. Video
quality is chosen by each client (camera resolution, screen share
preset, receiving cameras in low quality).

Push-to-talk and per-person volume are client-side only: the server sees
an ordinary microphone track (muted while the key is up) and never learns
someone's chosen volumes.

**DM calls.** A DM's channel doubles as a call room on the DM's hosting
server: both participants may talk and share video. Their voice states have
`guild_id: null` and go to the participants' user topics; `READY` carries
`dm_voice_states` (calls in the user's DMs on that server). Someone being
in a DM call *is* the ring: clients ring (a generated tone, silent for
muted DMs and in Do Not Disturb) for the first 45 s of a call and show it
until the user joins or declines. Declining sends `CALL_DECLINE` to all
participants: the caller sees it and stops the ringback, the decliner's
other sessions stop ringing. Declines are forgotten when the call ends.
Blocking ends a running call and refuses new joins (403 `dm_blocked`).
DMs have exactly two participants (there are no group DMs yet).

**End-to-end encrypted calls.** Calls in encrypted DMs are end-to-end
encrypted with LiveKit's frame encryption (insertable streams, AES-GCM);
LiveKit and the hosting server only forward ciphertext. The key comes from
the DM's MLS group: `MLS-Exporter("rookla call key v1", group_id, 32)` of the
current epoch, imported as HKDF key material. All members derive the same
key in the same epoch, so nothing is exchanged for calls. The key's slot in
LiveKit's keyring (16 slots) is `epoch mod 16`; it travels with every frame,
so when the group moves to a new epoch (a device joins or leaves) each
client sends with the new key as soon as it has processed the commit and
still decrypts frames of the previous epochs. Clients never fall back to
unencrypted media in an encrypted DM: a browser without insertable streams
refuses the call (`voice_e2ee_unsupported`). Calls in guild voice channels
are transport-encrypted only (guild voice channels can't be encrypted).

### Attachments and avatars – *implemented*

| Method | Path | Notes |
|--------|------|-------|
| GET | `/attachments/limits` | `{max_bytes, max_age_secs, avatar_max_bytes, quota_bytes, used_bytes}` |
| POST | `/channels/{id}/attachments?filename=&expires_in=&encrypted=` | body = the file; SEND_MESSAGES + ATTACH_FILES (bit 16) |
| GET | `/attachments/{id}` | the file; can read the message (or uploader before sending); single `Range: bytes=` requests answer 206 |
| POST | `/attachments/{id}/stream` | `{path, expires_at}`: `path` (below the API base) carries a 4 h media token (PASETO, own purpose, bound to user, session and file) |
| GET | `/attachments/{id}/stream?token=` | like the download, without `Authorization`, for `<video>`/`<audio>`; access is re-checked per request |
| GET | `/attachments/{id}/thumbnail` | JPEG/PNG preview if `thumbnail` is set; same access |
| DELETE | `/attachments/{id}` | uploader only; a sent file stays in its message with `expired: true` and `ATTACHMENT_DELETE {id, channel_id, message_id}` goes to the channel |
| GET | `/users/@me/attachments?before=` | the caller's files that count towards the quota, newest first, 50 per page: `[{attachment, channel_id, guild_id, message_id, created_at}]` |
| PUT / DELETE | `/users/@me/avatar` | body = PNG/JPEG/GIF/WebP, at most 4096×4096, local users |
| GET | `/avatars/{username}/{hash}` | public, immutable |
| GET | `/avatar-proxy?handle=&hash=` | any user's avatar via the own home server |

Uploads return an `Attachment {id, filename, size, content_type,
encrypted, expires_at, expired, width, height, thumbnail}`; sending `attachments: [ids]` with a
message (also allowed with empty `content`; encrypted messages send them in
`encrypted.attachments`) attaches them, at most 10. Unsent uploads are
deleted after an hour. Images are recognised by their bytes and stored
without metadata (EXIF/XMP/IPTC, text chunks; the JPEG orientation is
kept), so `size` can be smaller than the upload; clients strip encrypted
images the same way before encrypting. Images and declared audio/video are
served inline with their type; everything else as `application/octet-stream`
download. All files come with `nosniff` and a sandboxing CSP. `expires_in` (seconds) is capped by the operator's
`ROOKLA_ATTACHMENT_MAX_AGE`, which also applies when none is given;
expired files are deleted and reported as `expired` (410
`attachment_expired` on download).

Images get `width`/`height` (after EXIF rotation) and, if they are larger
than 640×480 or 256 KB and not animated, a server-made thumbnail fitting
640×480. Decoding is limited (dimensions, memory, two at a time).

Quotas: a user's live attachments on a server may use `quota_bytes`
(`ROOKLA_UPLOAD_QUOTA_MB`, default 1 GB); uploads beyond it fail with 413
`quota_exceeded`. If the operator sets a total (`ROOKLA_STORAGE_QUOTA_GB`),
uploads beyond it fail with 507 `storage_full`. Expired, unsent and deleted
files no longer count.

In encrypted channels clients encrypt each file with a fresh AES-256-GCM
key, upload the ciphertext (`encrypted=true`, name `file`) and put
`files: [{id, name, type, size, key, iv, w?, h?, thumb?}]` into the MLS
payload. For larger images the client makes its own preview, encrypts it
with the same key and a fresh IV, uploads it as another attachment and
references it as `thumb: {id, iv, size}`; both ids are sent with the
message (up to 20 attachments for encrypted messages).

Clients play `video/*` and `audio/*` files in the page after the user asks
for it (the file is downloaded first; no streaming).

`User.avatar` is the hash of the current avatar. Home servers announce it
in federation tokens (`avatar` claim). Clients load avatars only from their
own home server: its users via `/avatars/...`, everyone else via
`/avatar-proxy`, which fetches from the user's home server and caches. The
hash is the first 8 bytes of the image's SHA-256 (hex); an image that
doesn't match it, or is larger than an upload may be, counts as missing
(404). The same holds for `/decoration-proxy`. The cache is limited to
512 MiB; the images unused for longest go first.

#### Decorations – *implemented*

Avatar frames, nameplates (background of a user's row in lists) and profile
banners. Users upload them to their home server, wear them, and can submit
them for that server's gallery, where every local user can put them on.
`User.frame`, `User.nameplate` and the profile's `banner` are image hashes,
announced like `avatar` (federation token claims `frame` and `nameplate`,
`/s2s/profile`); the banner comes with the profile. Everything below except
the image itself is for local users.

| Method | Path | Notes |
|--------|------|-------|
| GET | `/users/@me/decorations` | `{items, can_review, can_manage_reviewers, open_reviews}`: own uploads |
| PUT | `/users/@me/decorations` `{frame?, nameplate?, banner?}` | image hashes to wear, own or from the gallery; absent stays, empty takes off; `{user, profile}` |
| POST | `/decorations?kind=&name=` | body = PNG/JPEG/GIF/WebP, at most 2048×2048; `frame`/`nameplate` ≤ 1 MiB, `banner` ≤ 2 MiB; 30 per user (409 `too_many_decorations`) |
| DELETE | `/decorations/{id}` | own; whoever wears it keeps it |
| PUT / DELETE | `/decorations/{id}/submission` | ask for a place in the gallery / take it back out; whoever wears it keeps it |
| GET | `/decorations?kind=&q=&before=` | the gallery, newest first, 48 per page |
| GET | `/decorations/images/{hash}` | public, immutable |
| GET | `/decoration-proxy?server=&hash=` | another server's image via the own home server, cached there |
| POST | `/decorations/images/{hash}/report` `{reason}` | once per user |
| GET | `/decorations/review` | reviewers: `{pending, reported}` |
| POST | `/decorations/{id}/review` `{approve, note?}` | reviewers; not their own (403 `own_decoration`), operators may |
| DELETE | `/decorations/images/{hash}` | reviewers: removes it from the gallery and every local user wearing it |
| DELETE | `/decorations/images/{hash}/reports` | reviewers: dismisses the reports |
| GET | `/decorations/reviewers` | operators |
| PUT / DELETE | `/decorations/reviewers/{username}` | operators appoint reviewers |

A `Decoration` is `{id, kind, name, hash, status, creator?, builtin?,
review_note?, users}` with `status` `private`, `pending`, `published` or
`rejected`. Servers start with a built-in set (`builtin` is its stable name,
for translation); one that is removed doesn't come back. An image is deleted
once no decoration and no local user refers to it. An upload whose hash
belongs to a different image is refused (400 `invalid_image`), so an
approved image can't be swapped. Decisions are in the
operator audit log. Clients show animated images still until pointed at.

Storage is the local disk (`ROOKLA_STORAGE_PATH`) or an S3-compatible
bucket (`ROOKLA_STORAGE=s3`).

### Link previews – *implemented*

| Method | Path | Notes |
|--------|------|-------|
| GET | `/link-preview?url=` | `{url, title?, description?, site_name?, image?}`; 404 `no_preview` |
| GET | `/link-preview/image?url=` | the image of a cached preview (PNG, JPEG, GIF or WebP) |

Clients never contact linked sites: the user's **home server** fetches the
page (only for its own users, rate limited, `ROOKLA_LINK_PREVIEWS=off`
disables it) and proxies the preview image, so sites never see users'
addresses. Every hop (up to 3 redirects) is resolved and checked against
private and loopback addresses and pinned (no DNS rebinding); pages are
read up to 512 KiB, images up to 5 MiB and must match an allowed format by
their magic bytes (never SVG). The image endpoint only serves images that
appeared in a cached preview. Results are cached for 24 h (failures 1 h).
Clients only request previews for bare links (not `<url>`, masked links or
spoilers), at most 3 per message, and by default not in end-to-end
encrypted conversations (the home server would learn the links).

Messages are written in a markdown subset (see `client/src/markdown.ts`);
clients render it without interpreting HTML and only link http(s) URLs.

### Account – *implemented*

| Method | Path | Notes |
|--------|------|-------|
| GET    | `/users/@me/account` | `{user, is_admin, two_factor, recovery_codes_left}`; `is_admin` marks server operators |
| PATCH  | `/users/@me` `{display_name}` | |
| GET    | `/users/@me/profile` | own self-written profile `{bio, accent_color?, banner_color?, banner?}` (`banner`: see Decorations); local users |
| PATCH  | `/users/@me/profile` | same fields except `banner`, all optional; an empty string clears. `bio` ≤ 500 characters (Markdown), colours `#rrggbb` |
| GET    | `/profiles?handle=` | any user's profile, asked at the caller's home server (local users only); 404 for unknown, deleted or suspended users. Other servers' users are fetched from their home server with the signed `POST /s2s/profile/query {user}` and re-checked against the same limits. Profiles are not replicated or cached by servers |
| POST   | `/users/@me/password` `{current_password, new_password}` | revokes every **other** session |
| POST   | `/users/@me/two-factor/setup` | `{secret, uri}`: a new pending TOTP secret (base32 and `otpauth://` URI); 409 `two_factor_enabled` |
| POST   | `/users/@me/two-factor/enable` `{password, code}` | code from the pending secret (400 `two_factor_setup_missing` without one) → `{codes}` (recovery codes, shown once); revokes every **other** session |
| POST   | `/users/@me/two-factor/disable` `{password, code}` | TOTP or recovery code → 204 |
| POST   | `/users/@me/two-factor/recovery-codes` `{password, code}` | replaces all recovery codes → `{codes}` |
| GET    | `/users/@me/reports` | the caller's reports and their status |
| GET    | `/users/@me/reviews` | what waits for the caller's decision on this server: `{guilds: [{guild_id, reports}], reports, decorations}` — open reports they may handle per guild (guilds without any are left out), open escalated reports (operators, else 0) and decorations to review (reviewers, else 0). `REVIEWS_UPDATE` tells when to ask again |
| GET    | `/users/@me/export` | everything the server stores about the caller (for a federated user: about their copy there) as JSON (`format: "rookla-export/1"`: account, guilds, DMs, own messages — encrypted ones without content —, join notices, attachments, devices, blocks, settings, read states, filed reports, sessions); ids as strings; 3 per hour |
| DELETE | `/users/@me` `{password, delete_messages?}` | local accounts only; 409 `owns_guilds` while the caller owns guilds. Leaves every guild (`MEMBER_REMOVE`), deletes devices, key backups, sessions, settings, invites and blocks, expires all uploads and removes the avatar; with `delete_messages` also every message (`MESSAGE_DELETE`). The row stays as a tombstone (`deleted_at`, suspended, display name "Deleted user", no password) so the username is never reused; the new profile is forwarded to other servers like any profile change, and they are told to erase the account (`/s2s/account-deleted`). Reports stay until their retention ends |

Access tokens carry the session (refresh token family) in the `sid`
claim. Logging out, refresh token reuse, a password change or a suspension
revokes sessions: their access tokens are rejected immediately (even
before expiry) and their gateway connections are closed with 4005.

### DM privacy and blocking – *implemented*

Kept at the user's home server (remote sessions get 400 `remote_user`).

| Method | Path | Notes |
|--------|------|-------|
| GET    | `/users/@me/privacy` | `{dm_policy, blocked: [handle]}` |
| PATCH  | `/users/@me/privacy` `{dm_policy}` | `everyone` \| `shared_guilds` (default) \| `nobody` |
| PUT    | `/users/@me/blocks/{handle}` | URL-encoded handle; returns the settings; max. 1000 |
| DELETE | `/users/@me/blocks/{handle}` | returns the settings |

Changes are sent to all of the user's sessions as `PRIVACY_UPDATE` (same
payload); `READY` from the home server carries them as `privacy`.

### Guild order – *implemented*

`PUT /users/@me/guild-order` `{guilds: [{server, id}]}` saves the order the
user gave their guilds, on any servers (max. 1000, duplicates are dropped).
It lives at the home server (remote sessions get 400 `remote_user`), goes to
all of the user's sessions as `GUILD_ORDER_UPDATE` (same payload) and comes
with `READY` from the home server as `guild_order`; without that field the
server is too old to store one. Guilds that aren't in it are shown last;
clients skip entries they don't know.

- **New DMs** are checked by the recipient's home server: refused with 403
  `dm_not_allowed` if the recipient blocks the sender, has `nobody`, or has
  `shared_guilds` and no shared guild is known. A shared guild counts if it
  is on the recipient's server or the hosting server vouches for one there
  (`shares_guild` in `/s2s/dm`). Guilds on third servers are not seen.
  Existing DMs are not affected by the policy.
- **Blocking** closes existing DMs in both directions: sending fails with
  403 `dm_blocked` while any participant blocks; history stays readable.
  The home server marks locally hosted DMs and forwards the block to the
  hosting server of remote ones (`/s2s/dm/block`). A DM opened with someone
  the caller blocks starts out closed the same way. The notification is
  queued in the same transaction as the block list change; if that server
  is unreachable, it is retried with backoff (1 min doubling up to 6 h,
  about two days in total), then parked: retried once a day and right away
  once the server answers again (a delivery to it succeeds or it sends a
  signed request). Only the latest state per DM is kept, so a block
  followed by an unblock sends just the unblock. Hiding a
  blocked user's guild messages is up to the client.

### Push notifications – *implemented*

For the mobile app; background and operator choices in [PUSH.md](PUSH.md).
Devices register with their home server only (other servers answer 400
`not_home_server`), bound to the session (refresh token family) that
registered them: once it ends, the device gets nothing and is removed.

| Method | Path | Notes |
|--------|------|-------|
| POST   | `/users/@me/push-devices` `{kind, endpoint, p256dh, auth}` | `kind`: `fcm` (endpoint = FCM registration token, sent through the server's push gateway) or `unifiedpush` (endpoint = https URL the server posts to). `p256dh`: the device's uncompressed P-256 public key, `auth`: 16 random bytes, both base64url. 201 `{id, kind, created_at, current}`; the same endpoint again (from any account) moves to this session → 200. 400 `push_unavailable` if the operator didn't enable that kind (`READY.push_kinds`), `invalid_endpoint`, `invalid_keys`, `too_many_devices` (10), `session_required` |
| GET    | `/users/@me/push-devices` | the user's devices with a live session; `current` marks the caller's |
| DELETE | `/users/@me/push-devices/{id}` | 204 |
| PUT    | `/push-devices/endpoint` `{endpoint, auth, new: {kind, endpoint, p256dh, auth}}` | no login: a device whose endpoint changed while the app was closed moves its registration; the old endpoint and its `auth` prove that it is the device. 204; 404 if they don't match |

A push carries one JSON `PushNotification`, encrypted for the device
with RFC 8291 (`aes128gcm`, one record, as in Web Push):

```json
{"event":"message","server":"chat.example.org","channel_id":"…",
 "message_id":"…","guild_id":"…","guild_name":"…","channel_name":"…",
 "author":{"id":"@alice:example.org","display_name":"Alice"},
 "body":"hi @Bob","encrypted":false,"mention":true}
```

`event` is `message` or `call` (someone started a call in a DM);
`server` hosts the channel. `guild_*`/`channel_name` only for guild
channels; `body` (≤ 300 characters, mentions resolved to names) is left out
for encrypted messages, calls and messages with only files.

Who is notified (decided by the hosting server): not the author; for
DMs the other participants, for guild channels members who can see the
channel; then the channel's level, else the guild's, else the default
(DMs `all`, guilds `mentions`; `mentioned` = a recorded mention, see
above); muted channel or guild = nothing. Encrypted guild messages only
reach level `all`; edits and MLS commits notify nobody. The home server
then skips users in Do Not Disturb and users who block the author.

Delivery by the home server:

- `fcm`: `POST <ROOKLA_PUSH_GATEWAY>/v1/push {token, payload, urgency, ttl}`
  with the encrypted body as base64url `payload` (≤ 2400 bytes);
  `urgency` `high` for DMs, mentions and calls, else `normal`; `ttl` 30 s
  for calls, else one day. The gateway sends an FCM data message
  `{"p": payload}`. 410 `unregistered` = token gone, the device is removed.
- `unifiedpush`: `POST <endpoint>` (RFC 8030) with the encrypted body and
  `Content-Encoding: aes128gcm`, `TTL`, `Urgency`, through the same SSRF
  guards as federation. 404/410 = endpoint gone, the device is removed.

### Moderation – *implemented*

| Method | Path | Permission |
|--------|------|------------|
| DELETE | `/guilds/{id}/members/{user}?reason=` | KICK_MEMBERS (kick) |
| GET    | `/guilds/{id}/bans?after=&after_time=&limit=` | BAN_MEMBERS; newest first, paged like members (`after_time` = `created_at`). Kicks and bans also delete the person's own channel overwrites (leaving keeps them) |
| PUT    | `/guilds/{id}/bans/{user}` `{reason?, delete_message_seconds?}` | BAN_MEMBERS |
| DELETE | `/guilds/{id}/bans/{user}` | BAN_MEMBERS (unban) |
| GET    | `/guilds/{id}/audit-log?before=&limit=` | MANAGE_GUILD |

- Kicks and bans follow the role hierarchy: the owner can never be targeted,
  nobody can target themselves (use leave), and non-owners can only target
  members whose highest role is below their own.
- A ban removes the member, blocks every way of rejoining (invites return
  403 `banned`) and can delete the user's messages in the guild from the
  last `delete_message_seconds` (max. 7 days). Non-members can be banned
  pre-emptively.
- The audit log records guild, channel, overwrite, role, role assignment,
  invite, kick, ban, unban, moderator message deletion and report
  resolution, with actor, target, small details and time. Newest first.

### Reports – *implemented*

| Method | Path | Permission |
|--------|------|------------|
| POST   | `/channels/{c}/messages/{m}/report` `{category, reason?, escalate?}` | can read the message (READ_HISTORY) |
| GET    | `/guilds/{id}/reports?status=&before=` | MANAGE_MESSAGES; only reports from channels where the caller has it too, and none about themselves (except the owner). The same goes for the next two |
| POST   | `/guilds/{id}/reports/{r}/resolve` `{status, resolution?, delete_message?}` | MANAGE_MESSAGES |
| POST   | `/guilds/{id}/reports/{r}/escalate` | MANAGE_MESSAGES |

Categories: `spam`, `harassment`, `hate`, `violence`, `sexual`,
`illegal`, `other`. Status: `open`, `resolved` (action taken),
`dismissed`. A report stores a snapshot of the message, so it stays
meaningful if the message is edited or deleted. One open report per
reporter and message (409 `already_reported`); own messages cannot be
reported.

Reports are **escalated** to the server operators when the reporter asks
for it, for the `illegal` category, for direct messages (no guild
moderators exist there), or when a guild moderator escalates them.

### Server operators – *implemented*

Operators are the local users listed in `ROOKLA_ADMINS`.

| Method | Path | Notes |
|--------|------|-------|
| GET    | `/admin/reports?status=&before=` | escalated reports only |
| POST   | `/admin/reports/{r}/resolve` | same body as guild resolve |
| GET    | `/admin/registration-invites` | usable registration invites (`code`, `created_by?`, `created_at`, `expires_at?`, `max_uses?`, `uses`) |
| POST   | `/admin/registration-invites` | `{max_uses?, max_age_secs?}` (1–10000 uses, up to 1 year) → 201 invite |
| DELETE | `/admin/registration-invites/{code}` | 204 |
| GET/PUT | `/admin/member-invites` | `{enabled, max_open}` (1–100 open invites per member) |
| GET/PUT | `/admin/public-directory` | `{enabled}`: the directory of public guilds (default on) |
| GET    | `/admin/invite-tree` | local accounts with an inviter or invitees: `[{user, invited_by?, created_at, is_admin, suspended, deleted}]`, oldest first |
| GET    | `/admin/users/{u}/branch-suspension` | how many accounts the next one would suspend → `{suspended}` |
| PUT    | `/admin/users/{u}/branch-suspension` `{reason?}` | suspends the user and everyone invited below them, skipping operators → `{suspended}` |
| GET    | `/admin/overview` | totals: users (local/remote/suspended), guilds, channels, messages, storage |
| GET    | `/admin/users?q=&filter=&offset=` | newest first, 50 per page; `q` = username prefix or part of the display name; `filter` = `all`/`local`/`remote`/`suspended` |
| GET    | `/admin/guilds?q=&offset=` | guilds hosted here, newest first, 50 per page, with owner and member/channel/message/storage counts |
| GET    | `/admin/audit-log?before=&limit=` | operator actions (suspensions, quotas, guild deletions, escalated reports, password resets, 2FA resets), newest first |
| GET    | `/admin/reports/stats?from=&to=` (RFC 3339, `to` exclusive) | transparency numbers: all reports created in the period by category and status, escalations, median hours to a decision, guild moderation and operator actions by type, retention in days |
| PUT    | `/admin/users/{u}/suspension` `{reason?}` | operators cannot be suspended |
| DELETE | `/admin/users/{u}/suspension` | lift suspension |
| PUT    | `/admin/users/{u}/quota` `{quota_bytes}` | storage quota for one user; `null` = no limit |
| DELETE | `/admin/users/{u}/quota` | back to the server default (`ROOKLA_UPLOAD_QUOTA_MB`) |
| POST   | `/admin/users/{u}/password-reset` | `{token, expires_at}`: single-use reset token (24 h) for `/auth/password-reset`, replaces an earlier one |
| PUT    | `/admin/users/{u}/password` `{password}` | temporary password the user must replace at the next login; revokes every session and open reset token |
| DELETE | `/admin/users/{u}/two-factor` | turn off 2FA of a user who lost the authenticator |

The three account actions above refuse other operators (400
`invalid_target`), like suspensions do; a locked-out operator recovers
with the command-line `rookla-server reset-password`.
| DELETE | `/admin/guilds/{id}` | delete a guild hosted here |

A suspended account cannot log in or refresh (403 `account_suspended`,
only revealed after a correct password); its refresh tokens are deleted,
its access tokens rejected and its gateway connections closed.

### Rate limits and errors – *implemented*

Token buckets (`<count>/<seconds>`: `count` requests at once, refilled
evenly over `seconds`). Exceeding one returns **429** with
`{"code":"rate_limited"}` and a `Retry-After` header (seconds). Client IP
buckets key IPv6 clients by their /64 prefix and IPv4-mapped addresses as
IPv4; behind `ROOKLA_TRUSTED_PROXY` only the right-most `X-Forwarded-For`
entry counts (`ip`, `ip:port` or `[ipv6]:port`, otherwise the proxy's
address).

| Bucket | Key | Default |
|--------|-----|---------|
| register, password reset | client IP | 10/60 |
| login | client IP | 10/60 |
| refresh | client IP | 120/60 |
| login | username (also unknown ones); addresses the account is signed in at are counted separately, each on its own | 10/600 |
| password change | user | 10/60 |
| every request that changes something | user | 300/60 |
| send or edit a message | user | 10/10 |
| create invite | user | 10/300 |
| create guild | user | 10/3600 |
| open DM | user | 20/600 |
| report | user | 10/600 |
| federation session (`/federation/session`) | client IP | 60/60 |
| federation token (`/federation/token`) | user | 60/60 |
| server-to-server (`/s2s/*`) | client IP before, origin server after signature check | 60/60 |
| server-to-server key requests (`/s2s/keys/*`) | the same, counted separately | 120/60 |
| voice join token | user | 20/60 |
| E2EE (devices, key packages, commits, backup) | user | 120/60 |
| gateway connection attempts | client IP | 30/60 |
| gateway connections | user | 10 concurrent (close 4008) |

The client IP is the TCP peer address. `X-Forwarded-For` is only honored
when the peer is the configured `ROOKLA_TRUSTED_PROXY` (then its
right-most entry is used). Limits are per server process; a cluster needs
a shared limiter (planned).

Every error, including malformed JSON, invalid path parameters, unknown
routes (404) and oversized bodies (413), uses the `{code, message}` body.
Requests time out after 30 s (503 `timeout`). Responses carry
`X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`,
`X-Frame-Options: DENY`, a restrictive `Content-Security-Policy` and
`Cache-Control: no-store`.

## End-to-end encryption – *implemented*

DMs are end-to-end encrypted with **MLS** (RFC 9420, post-quantum hybrid
ciphersuite `MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`, X-Wing key
exchange from draft-ietf-mls-pq-ciphersuites) via OpenMLS. Servers refuse
key packages and group infos of other ciphersuites; clients drop local
groups of the former classical suite and join the channel's new group. Clients run the
`rookla-e2ee` crate compiled to WebAssembly. Servers never see plaintext;
they only see who talks to whom, when, and message sizes (padded to 64
bytes). New DMs are encrypted by default (`CreateDmRequest.encrypted`,
default `true`); `POST /channels/{id}/encryption` switches an existing DM on
(one-way, emits `CHANNEL_UPDATE`). Encrypted channels have
`Channel.encrypted = true` and accept only MLS messages.

All binary MLS data travels as unpadded base64url. Types live in
`crates/rookla-proto/src/e2ee.rs`.

### Encrypted guild channels

Guild **text** channels can be switched on with the same
`POST /channels/{id}/encryption` by users with `MANAGE_CHANNELS` (one-way,
audit-logged as `channel_update` with `encrypted=true`). It is refused with
`channel_too_large` if the users who can view the channel have more than
**200 devices**. The group id is `"rookla-ch\0<server>\0<channel id>"`.

- The participants of the group are the users who can **view** the
  channel, as computed by the hosting server from roles and overwrites;
  `GET /channels/{id}/mls/members` lists them. Membership in guild channels
  therefore trusts the hosting server's permission data (it is the
  authority for permissions anyway); it does not let the server read
  messages passively.
- When permissions change (member removed, role or overwrite changed),
  online members' clients reconcile the group: they remove devices of
  users who lost access and add devices of users who gained it (up to 200).
  Users who lose access get 404 on all channel endpoints at once; their
  devices keep the current epoch's keys until a member commits the removal.
- New members only read messages sent after they joined.
- Commits and messages are published on the guild topic; the gateway
  delivers them only to connections that can view the channel.

### Devices and certificates

Each browser profile or app is a **device** with its own Ed25519 MLS
signature key. The user's **home server** certifies it:

| Method | Path | Notes |
|--------|------|-------|
| GET    | `/users/@me/devices` | own devices with unclaimed key package count and `last_resort_at` |
| POST   | `/users/@me/devices` | `{name, signature_key}` → device with certificate (max 20) |
| DELETE | `/users/@me/devices/{id}` | on sign-out; other members then remove it from groups |
| POST   | `/users/@me/devices/{id}/key-packages` | `{key_packages[], last_resort?}`, max 50 per call, 100 stored |

A **device certificate** is `{payload, key_id, signature}`: `payload` is
JSON `{v:1, user, device_id, signature_key, issued_at}` and `signature` is
Ed25519 by the home server's key `key_id` (from its discovery document)
over `"rookla-device-cert-v1\0" || payload`. The certificate JSON is the
device's MLS basic credential identity, so every member verifies every
other member against the published key of *that user's* home server: a
hosting server cannot inject devices for users of other servers. Uploaded
key packages must carry exactly the device's certificate and key.

**Key rotation.** After the home server rotates its signing key it
re-issues every local device certificate with the new key (on start;
`GET /users/@me/devices` returns the new one, and key packages must then
carry it). A device that sees a new certificate installs it and updates
its leaf in every group with an MLS self-update commit carrying the new
credential. Members check a commit's new leaf, not the old one, so this
works even when the old key was revoked. If a certificate that has to be
checked names a key id the receiver doesn't know, processing fails with
`unknown_server_key` and leaves the MLS state unchanged; the receiver
refetches that server's discovery document and retries. Commits are
checked against keys fetched at most 30 seconds earlier. Clients store the
keys they fetched: while a home server is unreachable, its last known keys
count, and if there are none, the message is processed later (never by
leaving the group).
Key packages whose certificate key is no longer
published are deleted on start.

**Key package lifetime.** Servers hand out key packages for 60 days after
upload (`KEY_PACKAGE_MAX_AGE_DAYS`; OpenMLS packages expire after 84):
older one-time packages are skipped and deleted, an older last-resort
package is no longer handed out, and `key_packages` / `last_resort_at`
only count fresh ones. Clients check on start and every 6 hours: they top
up one-time packages below 10 (to 30), replace the last-resort package
when it is older than 7 days, and drop the private parts of packages
issued more than 90 days ago (a welcome for such a package fails and the
device joins by external commit instead).

### Delivery service (hosting server)

The group id of a DM is `"rookla-dm\0<hosting server>\0<channel id>"`.

| Method | Path | Notes |
|--------|------|-------|
| GET  | `/channels/{id}/mls` | `{group_id, epoch, group_info}`; `epoch` null until created |
| GET  | `/channels/{id}/mls/members` | handles allowed in the group |
| POST | `/channels/{id}/mls/devices` | `{users: []}` → `{devices, answered}`: participants' devices (remote ones via S2S) and the users whose home server answered |
| POST | `/channels/{id}/mls/claim` | `{users, exclude_device}` → one key package per device; `users`: at most 10, or empty for all participants |
| POST | `/channels/{id}/mls/commit` | `{commit, group_info, welcome?, welcome_recipients[], device_id}` |
| POST | `/channels/{id}/messages` | `{encrypted: {data, device_id}, nonce}` |
| GET  | `/channels/{id}/messages?after=<id>` | log oldest first, for catching up |
| GET/DELETE | `/users/@me/mls/welcomes[/{id}]` | welcomes waiting for my devices, oldest first; `GET` takes `?device_id=&channel_id=&after=&limit=` (at most 200) |
| GET  | `/channels/{id}/mls/commits?after=&epoch=&limit=` | the channel's commits as messages, oldest first (`epoch`: only the commit that ended it); needs only access to the channel, so members without READ_HISTORY can follow the group |
| GET  | `/channels/{id}/mls/deleted?after=&limit=` | `[{id, message_id}]`: deleted encrypted messages, oldest first (`id` is the cursor) |

- **Commits are totally ordered**: the server accepts a commit only if its
  epoch equals the group's current epoch (or the group does not exist and
  the epoch is 0), stores the group info for the next epoch and answers
  409 `stale_epoch` otherwise. The loser discards its pending commit,
  processes the log and retries.
- **Commits are checked**: commits are signed but not encrypted
  (`PublicMessage`; the server knows the members from the group info
  anyway). The server applies a commit to the public state in the stored
  group info and accepts it only if the signature is valid, it was made by
  the submitting device and the new group info describes exactly the
  resulting group (400 `invalid_commit`). A device with 5 refused commits
  is blocked from committing for up to an hour (429). For the first commit
  only the group info can be checked. The secret parts of a commit can only
  be checked by members; a member that can't apply an accepted commit joins
  again by external commit.
- Clients up to 0.1.7 send members' commits encrypted (`PrivateMessage`).
  Clients still read those in the log; servers after 0.1.8 always refuse
  new ones (400 `unsigned_commit`), because they can't be checked.
- **Unanswered commits**: a client stores its state, including the pending
  commit, before submitting. If the answer never arrives (the app stops,
  the request fails, a 5xx), the server may have accepted the commit, so
  the client keeps it pending and catches up with the log: its own commit
  at its epoch means the server accepted it, and the pending commit is
  merged. If the commit is still pending after the catch-up and
  `GET /channels/{id}/mls` reports the same epoch, it was never accepted
  and is discarded. Only a 4xx answer discards it right away.
- **Device limit**: the server counts the members in the commit's group
  info (Rookla always includes the ratchet tree) and refuses commits that
  would exceed 200 devices in a guild channel or 40 in a DM (400
  `channel_too_large`). This also covers external joins, whose adds the
  server can't see otherwise.
- Application messages must be `PrivateMessage`s of the channel's group
  within the last 3 epochs. Message ids are generated while the group row is
  locked, so the log order matches the epoch order.
- Commits are stored as messages (`encrypted.kind = "commit"`), can't be
  deleted and are hidden by clients. Encrypted messages can't be edited on
  the server: an edit is a new encrypted message `{type:"edit", target}`.
- **Deletes**: deleting an encrypted application message (by anyone, any
  way) leaves a tombstone for 180 days. Clients drop their local plaintext
  and backup entry on `MESSAGE_DELETE` and, when opening a channel, catch
  up with `/mls/deleted` from a stored cursor. Whoever deletes a message
  also deletes the edits of it that their client knows.
- Welcomes wait for each recipient device and are announced with the gateway
  event `MLS_WELCOME` (with an empty `welcome`: fetch it). Recipients must
  be in the group after the commit, and a welcome may exceed the group info
  by at most 8 KiB per recipient (plus 8 KiB). Removing a device deletes its welcomes; welcomes of
  devices that no longer exist and those older than 180 days are purged
  (such a device joins with an external commit instead).

### Joining and membership

- The first device to open the DM claims key packages of all other devices
  and creates the group (commit at epoch 0 with a welcome).
- A device that is not in the group (new device, lost state) joins on its
  own with an **external commit** built from the stored group info; an
  older leaf with the same credential is replaced.
- Members **reconcile** membership with the participants' device lists:
  they add devices that are missing and remove deleted ones. A device is
  only removed for a user listed in `answered` (a user without devices
  there signed out everywhere, so their old devices go too); users of
  unreachable servers are left alone until their server answers. Every change is
  validated by every member (certificate signature, signature key match).
- **Outsiders**: a device that was away replays commits that added users
  who have left since. A leaf whose user isn't a participant is therefore
  accepted without checking its certificate, but marked. Before a member
  encrypts anything for the group (messages, call keys), it removes all
  devices of non-participants and all marked ones whose certificate still
  doesn't check out. Devices a client adds itself are always checked in
  full.
- Clients store decrypted messages before the MLS state that can no longer
  decrypt them, and that state before anything derived from it is sent.
- Plaintext payload: `{"v":1,"type":"text","body"}` or
  `{"v":1,"type":"edit","target","body"}`. Clients display the
  MLS-authenticated sender and flag messages whose sender differs from the
  author the server claims.

### Verifying contacts (client side)

Device certificates make users trust their contacts' home servers. To
remove that trust, two users compare a **safety number** (60 digits,
shown in 12 groups of 5). Per user, with `keys` = the base64url signature
keys of all their devices (those listed by `/channels/{id}/mls/devices` and
those in the channel's MLS group, so a device can't be left out unnoticed),
deduplicated and sorted:

```
data   = "rookla-safety-v1" 0x00 handle 0x00 join(keys, ",")    (UTF-8)
h      = SHA-512(data); repeat 5199 times: h = SHA-512(h || data)
digits = for i in 0..6: (big-endian 40-bit int of h[5i..5i+5]) mod 100000, 5 digits
```

The safety number is the 30 digits of the user with the lexicographically
smaller handle followed by those of the other user, so both see the same
number. The QR code carries `rookla-verify:1:<smaller handle>|<other
handle>:<60 digits>`; a scanning client compares it with its own value.

A verification stores the contact's device keys at that time. When the
contact later has a key that was not verified, the client warns until the
user verifies again (it reloads the keys whenever a commit changes the
group). Clients also remember which devices of the user's **own** account
they know and warn about others (`DEVICES_UPDATE`): a home server could
otherwise add a device to its own user's account unnoticed.

Both lists form a trust document kept in the encrypted local state and,
when a key backup exists, in the backup so all of the user's devices share
it: one entry at the reserved coordinates `server` = home server,
`channel_id` = `0`, `message_id` = `1`, sealed like message entries
(the AAD binds it to that slot). Content:
`{"v":1,"verified":{handle:{"keys":[…]|null,"at":iso}},"ownDevices":[key…]}`.
Clients merge by taking the newer `at` per contact (`keys: null` records a
removed verification) and the union of own devices, and upload the result
if it changed. A device without any trust data trusts the account's
current devices on first use.

### Key backup (home server)

| Method | Path | Notes |
|--------|------|-------|
| GET/PUT/DELETE | `/users/@me/backup` | `PUT {key_check, replaces?}` starts a new backup. If there is one already, `replaces` must be its version (its entries are deleted), else 409 `backup_exists` |
| PUT | `/users/@me/backup/entries` | `{version, entries: [{server, channel_id, message_id, data}]}` (max 100). 409 `backup_version` if the backup was replaced, `backup_full` if it would exceed the quota (then nothing is stored) |
| GET | `/users/@me/backup/entries?server=&channel_id=&before=&limit=` | newest first |
| DELETE | `/users/@me/backup/entries` | `{server, channel_id, message_ids}` (max 100): drop copies of deleted messages, no key needed |

The backup key is 32 random bytes shown once as a **recovery key**
(Crockford base32, groups of four). Each entry is the decrypted payload plus
its verified sender, sealed with XChaCha20-Poly1305; the associated data
binds it to server, channel and message id. `key_check` is the first 16
bytes of `SHA-256("rookla-backup-check-v1\0" || key)`.

A backup may take up `ROOKLA_BACKUP_QUOTA_MB` (default 256 MB, `off` =
unlimited); each entry counts its `data` and `server` plus 100 bytes.
Replacing entries with smaller ones works even when it is full.

### Federation

Remote users' devices and key packages stay on their home server. The
hosting server fetches them with signed `POST /s2s/keys/query` and
`POST /s2s/keys/claim` (`{users, exclude_device}`, only users of the
receiving server, max 10; more users take several requests). It asks all
servers at once and waits at most 15 seconds: users of servers that didn't
answer by then are missing from `answered`. Remote participants talk to the
hosting server with their federated session as for plaintext DMs.

### Message franking

Every encrypted application message commits to its body so that reports
can be verified without the server reading anything else:

- The sender picks a random 32-byte franking key per message and puts it
  into the encrypted payload as `fk` (base64url).
- Next to the ciphertext it sends `encrypted.franking_tag` =
  base64url(HMAC-SHA256(fk, "rookla-franking-v1\0" || body)) (UTF-8
  body exactly as in the payload). The hosting server requires the tag
  (400 `franking_required` / `invalid_franking`), stores it with the
  message, bound to the authenticated author and the channel, and returns
  it in `Message.encrypted.franking_tag`.
- Recipients recompute the tag after decrypting. A message whose tag
  doesn't match (or that has a tag but no `fk`, or the other way round) is
  not shown, and such an edit is ignored: every visible message carries a
  valid commitment. Messages from before franking have neither.

### Reports

Reports of encrypted messages must include the decrypted `content`. With
`franking_key` (the payload's `fk`) the server recomputes the tag and
compares it with the one stored for the message, or for
`franking_message` when the shown text comes from a later edit (same
author, same channel, declared as edit). A match stores the content
exactly as sent and leaves `content_unverified` false; a mismatch is
rejected with 400 `invalid_franking`. Without a key (messages from before
franking) the report is marked `content_unverified`.

## Gateway – *implemented*

WebSocket at `{api_base_url}/gateway`. Frames are JSON text.

1. Client sends `{"op":"identify","d":{"token":"<access token>",
   "status"?:"online"}}` within 10 s. The token is never put in the URL, so it does not end up in logs.
2. Server replies `{"t":"READY","d":{user, guilds, dm_channels,
   remote_dms, privacy?, read_states, notification_settings, presences,
   dm_voice_states, voice_available, push_kinds, heartbeat_interval_ms}}` (`privacy` and
   `push_kinds` only for users of this server;
   `presences` covers DM partners and the user, each guild carries the
   `presences` of its members; offline users are left out).
3. Client sends `{"op":"heartbeat"}` every `heartbeat_interval_ms`; the
   server answers `HEARTBEAT_ACK` and closes the connection after 45 s
   without a heartbeat.
4. Client may send `{"op":"presence","d":{"status":"online"|"idle"|"dnd"|"invisible"}}`
   at any time (at most 5 per 10 s are applied).

**Presence.** Each connection has a status (default `online`). Others see
the combination of a user's connections on this server: `dnd` > `online` >
`idle`; `invisible` connections don't count, and no connection means
`offline`. Changes are sent as `PRESENCE_UPDATE {user_id, status}` to the
user's guilds, DM partners and the user. Users of other servers are online
here while they hold a gateway connection to this server. The status is
kept in memory per process (like the event bus). Clients choose online,
away, do not disturb (suppresses notifications) or invisible, and switch
`online` to `idle` after 10 minutes without input.

Events (`t`): `GUILD_CREATE`, `GUILD_UPDATE`, `GUILD_DELETE`,
`CHANNEL_CREATE`, `CHANNEL_UPDATE`, `CHANNEL_DELETE`, `CATEGORIES_UPDATE`, `ROLE_CREATE`,
`ROLE_UPDATE`, `ROLE_DELETE`, `MEMBER_ADD`, `MEMBER_UPDATE`,
`MEMBER_REMOVE`, `MESSAGE_CREATE`, `MESSAGE_UPDATE`, `MESSAGE_DELETE`,
`ATTACHMENT_DELETE`, `MESSAGE_ACK`, `NOTIFICATION_SETTING_UPDATE`,
`VOICE_STATE_UPDATE`, `VOICE_STATE_REMOVE`, `CALL_DECLINE`, `VOICE_MOVE`,
`PUSH_UNDELIVERED` (`{event: "message"|"call", channel_id, message_id?}`, only
to the user: the hosting server couldn't hand a push for them to their home
server, so a client that leaves notifying to pushes notifies itself), `MLS_WELCOME`,
`REMOTE_DM_CREATE`, `PRIVACY_UPDATE`, `GUILD_ORDER_UPDATE`, `PRESENCE_UPDATE`, `USER_UPDATE` (a `User` whose display
name or avatar changed; sent to the user, members of shared guilds and DM
partners), `DEVICES_UPDATE` (no payload: an
encryption device was added to or removed from the user's account; sent by
the home server so the user's other devices can check it),
`REVIEWS_UPDATE` (`{guild_id?}`: the numbers of `GET /users/@me/reviews` may
have changed; only sent to moderators of the reported message's channel,
operators and decoration reviewers, and never to a moderator who was
reported, except the guild's owner).
Channel-scoped events are only delivered for channels the receiver can
view. If a permission change hides a channel, the client receives
`CHANNEL_DELETE`; if it reveals one, `CHANNEL_CREATE`.
A role from `ROLE_CREATE` takes its position; the roles from there on move
up by one without an event of their own.
`MESSAGE_CREATE` echoes the sender's `nonce` so clients can match
optimistic sends.

Close codes:

| Code | Meaning | Client action |
|------|---------|---------------|
| 4001 | invalid payload | fix the client |
| 4003 | not identified in time | reconnect |
| 4004 | invalid or expired token | refresh the token, reconnect |
| 4005 | session revoked (logout, password change, suspension) | **do not reconnect**; sign out |
| 4008 | too many concurrent connections for this user | reconnect later |
| 4009 | heartbeat timeout | reconnect |
| 4010 | client lagged behind, or its view could not be recomputed | reconnect and resync |

## Federation – *implemented*

Every guild and every DM lives on exactly one server. Users act on another
server with that server's normal access and refresh tokens, which they get
by presenting a **federation token** from their home server. Servers talk
to each other only through **signed S2S requests**.

### Server policy

| Variable | Meaning |
|----------|---------|
| `ROOKLA_FEDERATION` | `open` (default), `allowlist` or `closed` |
| `ROOKLA_FEDERATION_ALLOWLIST` | comma-separated server names (mode `allowlist`) |
| `ROOKLA_FEDERATION_BLOCKLIST` | comma-separated server names, always refused; sessions of their users end when the server starts with the new setting (they sign in again if it is taken back) |
| `ROOKLA_FEDERATION_INSECURE_HTTP` | `true` only for development: allows `http` and private/loopback targets |

The policy applies in both directions: issuing tokens, accepting sessions,
sending and receiving S2S requests. Denied requests return 403
`federation_denied`.

Outbound requests (discovery, S2S) only use `https`, refuse private,
loopback, link-local and other non-public addresses, pin the connection to
the checked addresses (no DNS rebinding), follow no redirects, time out
after 10 s and accept at most 256 KiB (key claims: one key package and
certificate per device of the claimed users).

### Discovery and keys

A server fetches `https://{server}/.well-known/rookla` and caches it for
10 minutes (following one delegation, see Discovery). The document's
`server_name` must equal the requested server.
Keys are looked up by `kid`; an unknown `kid` triggers one refetch (key
rotation), at most every 30 s per server.

### Federation token

`POST /federation/token` `{audience}` (authenticated, local users only) on
the home server returns `{token, audience, expires_in}`.

PASETO `v4.public`, signed with the home server key, implicit assertion
`rookla:federation:v1` (access tokens use `rookla:access:v1`, so neither
can stand in for the other). Claims:

| Claim | Value |
|-------|-------|
| `iss` | home server name |
| `aud` | target server name |
| `sub` | user handle, `@name:home` (its server must equal `iss`) |
| `iat`, `nbf`, `exp` | `exp` at most 5 minutes after issue |
| `jti` | random id, single use |
| `display_name` | the user's display name |
| `kid` | id of the signing key in the issuer's discovery document |

### Federated session

`POST /federation/session` `{token}` on the target server verifies the token
(signature via the issuer's discovery document, `aud`, `exp`, `iss` ≠ self,
policy), rejects reused `jti`s and returns a normal `TokenResponse`. The user
gets a local record (`home_server` set, no password); password login and
registration never apply to it. Everything else (REST, gateway, permissions)
works as for local users. Remote users cannot request federation tokens from
a server they only visit (403 `remote_user`).

A remote user who is in no guild and no DM on the server anymore is marked
inactive; after `ROOKLA_REMOTE_USER_RETENTION` (default 30 days, `off` keeps
them) and once no session of theirs was refreshed in the last hour, the
server ends their sessions and deletes the record. If messages, bans, voice
mutes, reports or audit entries still refer to it, the record stays with id,
handle and display name only (devices, key backups, read states, settings,
invites, avatar and profile are removed) and ignores `/s2s/profile` until the
user opens a session or a DM there again. Clients log out of a federated
server and stop reconnecting to it once nothing of theirs is left there (no
guild, no listed DM, no DM hosted there in `remote_dms`).

### Invites across servers

Canonical invite reference: `code@server`, e.g. `Xy3_aB9-kLq@chat.example.org`.
Clients also accept a bare code (home server) and links of the form
`https://server/invite/code`. Joining a remote guild: discover the server,
get a federation token from the home server, open a session, then
`POST /invites/{code}` there.

### Direct messages across servers

A DM lives on the server of the user who opens it. When `@alice:A` opens a DM
with `@bob:B`, A first sends B the signed request `POST {api_base_url}/s2s/dm`:

```json
{ "channel_id": "…", "from": "@alice:A", "from_display_name": "Alice", "to": "@bob:B",
  "shares_guild": true }
```

B checks that `from` belongs to A and `to` is a local user (404 otherwise),
applies Bob's DM policy and block list (403 `dm_not_allowed`, which A passes
on to Alice; `shares_guild` is A's claim that both are in a guild on A),
stores the link, answers `{ "display_name": "Bob" }` and sends Bob's clients
`REMOTE_DM_CREATE {server, channel_id, with, with_display_name}`. `READY`
contains these links as `remote_dms`; `GET /users/@me/remote-dms` lists them.
Bob's client then opens a federated session at A, where the DM appears as a
normal DM channel.

A creates the channel before it tells B, so B's link always points to an
existing DM; Alice sees it once B has answered. If B refuses (404,
`dm_not_allowed`), A deletes it again. If no clear answer arrives, A keeps it
hidden and announces the same channel id when Alice opens the DM again (B
treats a repeated notification as an update). A serializes concurrent DM
requests for the same pair, so B only ever learns one channel id. If Bob later asks B for a DM with Alice while A already hosts
one, B answers 409 `dm_hosted_elsewhere` (clients open the existing DM).

The home server remembers on which servers a user opened federated sessions:
`GET /users/@me/federated-servers` lists them (seen in the last 180 days), so
clients reconnect there after a fresh login.
`DELETE /users/@me/federated-servers/{server}` drops a server from that list
(clients do this when nothing is left there); a new federation token for it
adds it again.

When Bob blocks or unblocks Alice, B tells A with the signed
`POST /s2s/dm/block {channel_id, user: "@bob:B", blocked, revision?}`; A checks that
`user` belongs to B and is a participant of that DM and sets or clears the
block (sending then fails with `dm_blocked`).

Profile changes: home servers remember which servers know a local user
(federation tokens issued for them if that server answered, DMs in either
direction). A user can connect to at most 200 other servers themselves (400
`too_many_servers`). When the
user changes their display name, avatar or decorations, the home server sends the
signed `POST /s2s/profile {user, display_name, avatar, frame?, nameplate?, revision?}` to each of them
(retried via the outbox; the newest profile wins). The receiver checks
that `user` belongs to the origin, updates only users it already knows and
sends `USER_UPDATE` to everyone who sees them. For users it only knows from
DMs hosted on the origin it updates the name there and sends
`REMOTE_DM_CREATE` again. `revision` (a snowflake) grows with each such
notification; the receiver ignores one older than what it applied, as a
request the sender gave up on may still arrive. Federated sessions also
update the stored profile from the federation token.

Account deletion: after `DELETE /users/@me` the home server also sends the
signed `POST /s2s/account-deleted {user, delete_messages}` to each of those
servers (via the outbox). The receiver erases its copy of the user like a
local deletion: memberships (`MEMBER_REMOVE`), sessions, devices,
settings, blocks, invites, uploads and, with `delete_messages`, their
messages; the row stays as a "Deleted user" tombstone that later profile
updates don't revive. Guilds the user owned there go to the remaining
member with the highest role (earliest joined on ties) or are deleted when
nobody else is left. DMs stay for the other participants. For a while the
receiver refuses federation tokens of that user, also if it didn't know them.
The sender retries until the receiver confirms.

Push notifications: when users of B should be notified about something
in a channel hosted on A, A sends the signed
`POST /s2s/push {users: ["@bob:B", …], notification}` (at most 1000
users; `notification` as in "Push notifications" above, with
`server` = A). B ignores it when push is off, otherwise checks that
`notification.server` is the origin and keeps only its own users who have
used A (federation token issued for A or a DM with A, see profile changes
above), answers, then delivers like for its own channels. Not retried: a
late push is worthless.

### Signed S2S requests

Headers:

| Header | Content |
|--------|---------|
| `Rookla-Origin` | sending server name |
| `Rookla-Destination` | receiving server name |
| `Rookla-Timestamp` | Unix seconds |
| `Rookla-Request-Id` | random id, at most 128 characters |
| `Rookla-Key-Id` | `kid` of the signing key |
| `Rookla-Signature` | Ed25519 signature, base64url without padding |

The signature covers these lines, joined with `\n`:

```text
rookla-s2s-v1
<METHOD>
<request path>
<origin>
<destination>
<timestamp>
<request id>
<base64url(SHA-256(body)) without padding>
```

The receiver checks that the destination is itself, the origin is allowed and
not itself, the timestamp is within ±5 minutes, the signature verifies with
the origin's published key, and the request id was not seen before (ids are
kept for 10 minutes). Failures return 401 `invalid_signature`.
