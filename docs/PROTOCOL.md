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

## Federation – *implemented*

Every guild and every DM lives on exactly one server. Users act on another
server with that server's normal access and refresh tokens, which they get
by presenting a **federation token** from their home server. Servers talk
to each other only through **signed S2S requests**.

### Server policy

| Variable | Meaning |
|----------|---------|
| `OPENCOM_FEDERATION` | `open` (default), `allowlist` or `closed` |
| `OPENCOM_FEDERATION_ALLOWLIST` | comma-separated server names (mode `allowlist`) |
| `OPENCOM_FEDERATION_BLOCKLIST` | comma-separated server names, always refused |
| `OPENCOM_FEDERATION_INSECURE_HTTP` | `true` only for development: allows `http` and private/loopback targets |

The policy applies in both directions: issuing tokens, accepting sessions,
sending and receiving S2S requests. Denied requests return 403
`federation_denied`.

Outbound requests (discovery, S2S) only use `https`, refuse private,
loopback, link-local and other non-public addresses, pin the connection to
the checked addresses (no DNS rebinding), follow no redirects, time out
after 10 s and accept at most 256 KiB.

### Discovery and keys

A server fetches `https://{server}/.well-known/opencom` and caches it for
10 minutes. The document's `server_name` must equal the requested server.
Keys are looked up by `kid`; an unknown `kid` triggers one refetch (key
rotation), at most every 30 s per server.

### Federation token

`POST /federation/token` `{audience}` (authenticated, local users only) on
the home server returns `{token, audience, expires_in}`.

PASETO `v4.public`, signed with the home server key, implicit assertion
`opencom:federation:v1` (access tokens use `opencom:access:v1`, so neither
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
{ "channel_id": "…", "from": "@alice:A", "from_display_name": "Alice", "to": "@bob:B" }
```

B checks that `from` belongs to A and `to` is a local user (404 otherwise),
stores the link, answers `{ "display_name": "Bob" }` and sends Bob's clients
`REMOTE_DM_CREATE {server, channel_id, with, with_display_name}`. `READY`
contains these links as `remote_dms`; `GET /users/@me/remote-dms` lists them.
Bob's client then opens a federated session at A, where the DM appears as a
normal DM channel.

### Signed S2S requests

Headers:

| Header | Content |
|--------|---------|
| `OpenCom-Origin` | sending server name |
| `OpenCom-Destination` | receiving server name |
| `OpenCom-Timestamp` | Unix seconds |
| `OpenCom-Request-Id` | random id, at most 128 characters |
| `OpenCom-Key-Id` | `kid` of the signing key |
| `OpenCom-Signature` | Ed25519 signature, base64url without padding |

The signature covers these lines, joined with `\n`:

```text
opencom-s2s-v1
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
