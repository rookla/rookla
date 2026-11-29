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

Close codes: 4001 invalid payload, 4003 not identified, 4004 invalid
token, 4009 heartbeat timeout, 4010 client lagged (reconnect and resync).

## Federation (M2, planned)

- **Federation token**: signed by the user's home server, fields `sub`
  (user id), `aud` (target server name), `iat`, `exp` (max. 5 minutes),
  `kid` (signing key id). Format: PASETO v4.public.
- **Server-to-server requests** are signed with the server key (HTTP Message
  Signatures, RFC 9421) and verified against the sender's discovery document.
- Target servers cache discovery documents and honor key rotation.
