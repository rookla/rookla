# OpenCom Protocol (draft, version 0.1)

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

`GET /.well-known/opencom`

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
    }
  ]
}
```

`GET /health` returns `{"status":"ok","version":"<server version>"}`.

## Client API – *implemented*

Base: `{api_base_url}` (e.g. `https://chat.example.org/api/v0`).
Authenticated endpoints need `Authorization: Bearer <access_token>`.
Request bodies are JSON, at most 64 KiB. Payload types are defined in
`crates/opencom-proto/src/api.rs`.

Errors always look like `{"code": "missing_permissions", "message": "..."}`.
Resources the caller may not see return **404**, never 403, so their
existence is not revealed.

### Authentication

| Method | Path             | Body                                     | Result |
|--------|------------------|------------------------------------------|--------|
| POST   | `/auth/register` | `username`, `password`, `display_name?` | 201 `TokenResponse` |
| POST   | `/auth/login`    | `username`, `password`                   | `TokenResponse` |
| POST   | `/auth/refresh`  | `refresh_token`                          | `TokenResponse` |
| POST   | `/auth/logout`   | `refresh_token`                          | 204 |

- Passwords: 8–256 characters, stored as Argon2id hashes.
- Access tokens: PASETO `v4.public`, signed with the server key, valid
  15 minutes, bound to their purpose with an implicit assertion.
- Refresh tokens: random 256-bit values, only the SHA-256 hash is stored,
  valid 30 days, **single use**. Each refresh returns a new pair. Presenting
  an already used refresh token revokes the whole token family (theft
  detection), forcing a new login.
- Registration can be disabled with `OPENCOM_REGISTRATION=closed`.

### Resources

| Method | Path | Permission |
|--------|------|------------|
| GET    | `/users/@me` | – |
| GET    | `/users/@me/guilds` | – |
| GET    | `/users/@me/channels` | – (DM channels) |
| POST   | `/users/@me/channels` `{recipient}` | – (opens or returns DM) |
| POST   | `/guilds` `{name}` | – |
| GET    | `/guilds/{id}` | member |
| PATCH  | `/guilds/{id}` `{name?}` | MANAGE_GUILD |
| DELETE | `/guilds/{id}` | owner |
| GET    | `/guilds/{id}/members` | member |
| DELETE | `/guilds/{id}/members/@me` | member (not owner) |
| POST   | `/guilds/{id}/roles` `{name, permissions?}` | MANAGE_ROLES |
| PATCH  | `/guilds/{id}/roles/{role}` `{name?, permissions?, position?}` | MANAGE_ROLES |
| DELETE | `/guilds/{id}/roles/{role}` | MANAGE_ROLES |
| PUT/DELETE | `/guilds/{id}/members/{user}/roles/{role}` | MANAGE_ROLES |
| POST   | `/guilds/{id}/channels` `{name, topic?}` | MANAGE_CHANNELS |
| PATCH  | `/channels/{id}` `{name?, topic?, position?}` | MANAGE_CHANNELS |
| DELETE | `/channels/{id}` | MANAGE_CHANNELS |
| PUT    | `/channels/{id}/overwrites/{target}` `{kind, allow?, deny?}` | MANAGE_ROLES |
| DELETE | `/channels/{id}/overwrites/{target}` | MANAGE_ROLES |
| GET    | `/channels/{id}/messages?before=&limit=` | READ_HISTORY |
| POST   | `/channels/{id}/messages` `{content, nonce?}` | SEND_MESSAGES |
| PATCH  | `/channels/{id}/messages/{msg}` `{content}` | author only |
| DELETE | `/channels/{id}/messages/{msg}` | author, or MANAGE_MESSAGES |
| POST   | `/guilds/{id}/invites` `{max_age_secs?, max_uses?}` | CREATE_INVITE |
| GET    | `/invites/{code}` | logged in |
| POST   | `/invites/{code}` | logged in (joins the guild) |

History is returned newest first; page with `before=<oldest id>`
(`limit` 1–100, default 50). Messages are 1–4000 characters.

### Permissions

Bit flags, serialized as decimal strings:

| Bit | Name | Bit | Name |
|-----|------|-----|------|
| 0 | VIEW_CHANNELS   | 6  | MANAGE_GUILD  |
| 1 | SEND_MESSAGES   | 7  | CREATE_INVITE |
| 2 | READ_HISTORY    | 8  | KICK_MEMBERS  |
| 3 | MANAGE_MESSAGES | 9  | BAN_MEMBERS   |
| 4 | MANAGE_CHANNELS | 31 | ADMINISTRATOR |
| 5 | MANAGE_ROLES    |    |               |

Effective permissions = union of the `@everyone` role (id = guild id) and
all assigned roles. The owner and ADMINISTRATOR have everything. Role
hierarchy: members can only edit, delete or assign roles below their own
highest role, and cannot grant permissions they lack.

### Channel overwrites

A guild channel can override the channel-scoped permissions (VIEW_CHANNELS,
SEND_MESSAGES, READ_HISTORY, MANAGE_MESSAGES, MANAGE_CHANNELS) for a role
(`kind: "role"`; the guild id targets `@everyone`) or a single member
(`kind: "member"`). They are applied in this order:

1. the `@everyone` overwrite,
2. all overwrites of the member's roles combined (denies, then allows),
3. the member's own overwrite.

Owner and ADMINISTRATOR are never restricted. A bit in both `allow` and
`deny` counts as denied. The same no-escalation rules as for roles apply.
Guild channels carry their `overwrites` and the receiving user's
`my_permissions`; channels without VIEW_CHANNELS are omitted entirely.

### Account – *implemented*

| Method | Path | Notes |
|--------|------|-------|
| GET    | `/users/@me/account` | `{user, is_admin}`; `is_admin` marks server operators |
| PATCH  | `/users/@me` `{display_name}` | |
| POST   | `/users/@me/password` `{current_password, new_password}` | revokes every **other** session |
| GET    | `/users/@me/reports` | the caller's reports and their status |

Access tokens carry the session (refresh token family) in the `sid`
claim. Logging out, refresh token reuse, a password change or a suspension
revokes sessions: their access tokens are rejected immediately (even
before expiry) and their gateway connections are closed with 4005.

### Moderation – *implemented*

| Method | Path | Permission |
|--------|------|------------|
| DELETE | `/guilds/{id}/members/{user}?reason=` | KICK_MEMBERS (kick) |
| GET    | `/guilds/{id}/bans` | BAN_MEMBERS |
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
| POST   | `/channels/{c}/messages/{m}/report` `{category, reason?, escalate?}` | can view the message |
| GET    | `/guilds/{id}/reports?status=&before=` | MANAGE_MESSAGES |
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

Operators are the local users listed in `OPENCOM_ADMINS`.

| Method | Path | Notes |
|--------|------|-------|
| GET    | `/admin/reports?status=&before=` | escalated reports only |
| POST   | `/admin/reports/{r}/resolve` | same body as guild resolve |
| GET    | `/admin/users?q=` | username prefix search |
| PUT    | `/admin/users/{u}/suspension` `{reason?}` | operators cannot be suspended |
| DELETE | `/admin/users/{u}/suspension` | lift suspension |
| DELETE | `/admin/guilds/{id}` | delete a guild hosted here |

A suspended account cannot log in or refresh (403 `account_suspended`,
only revealed after a correct password); its refresh tokens are deleted,
its access tokens rejected and its gateway connections closed.

### Rate limits and errors – *implemented*

Token buckets (`<count>/<seconds>`: `count` requests at once, refilled
evenly over `seconds`). Exceeding one returns **429** with
`{"code":"rate_limited"}` and a `Retry-After` header (seconds).

| Bucket | Key | Default |
|--------|-----|---------|
| register, login, refresh | client IP | 10/60 |
| password change | user | 10/60 |
| send message | user | 10/10 |
| create invite | user | 10/300 |
| create guild | user | 10/3600 |
| open DM | user | 20/600 |
| report | user | 10/600 |
| gateway connections | user | 10 concurrent (close 4008) |

The client IP is the TCP peer address. `X-Forwarded-For` is only honored
when the peer is the configured `OPENCOM_TRUSTED_PROXY` (then its
right-most entry is used). Limits are per server process; a cluster needs
a shared limiter (planned).

Every error, including malformed JSON, invalid path parameters, unknown
routes (404) and oversized bodies (413), uses the `{code, message}` body.
Requests time out after 30 s (503 `timeout`). Responses carry
`X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`,
`X-Frame-Options: DENY`, a restrictive `Content-Security-Policy` and
`Cache-Control: no-store`.

## Gateway – *implemented*

WebSocket at `{api_base_url}/gateway`. Frames are JSON text.

1. Client sends `{"op":"identify","d":{"token":"<access token>"}}` within
   10 s. The token is never put in the URL, so it does not end up in logs.
2. Server replies `{"t":"READY","d":{user, guilds, dm_channels,
   heartbeat_interval_ms}}`.
3. Client sends `{"op":"heartbeat"}` every `heartbeat_interval_ms`; the
   server answers `HEARTBEAT_ACK` and closes the connection after 45 s
   without a heartbeat.

Events (`t`): `GUILD_CREATE`, `GUILD_UPDATE`, `GUILD_DELETE`,
`CHANNEL_CREATE`, `CHANNEL_UPDATE`, `CHANNEL_DELETE`, `ROLE_CREATE`,
`ROLE_UPDATE`, `ROLE_DELETE`, `MEMBER_ADD`, `MEMBER_UPDATE`,
`MEMBER_REMOVE`, `MESSAGE_CREATE`, `MESSAGE_UPDATE`, `MESSAGE_DELETE`.
Channel-scoped events are only delivered for channels the receiver can
view. If a permission change hides a channel, the client receives
`CHANNEL_DELETE`; if it reveals one, `CHANNEL_CREATE`.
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
| 4010 | client lagged behind | reconnect and resync |

## Federation (M2, planned)

- **Federation token**: signed by the user's home server, fields `sub`
  (user id), `aud` (target server name), `iat`, `exp` (max. 5 minutes),
  `kid` (signing key id). Format: PASETO v4.public.
- **Server-to-server requests** are signed with the server key (HTTP Message
  Signatures, RFC 9421) and verified against the sender's discovery document.
- Target servers cache discovery documents and honor key rotation.
