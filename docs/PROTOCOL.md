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

## Client API (M1, planned)

Base: `{api_base_url}`. Authenticated with `Authorization: Bearer <token>`.

| Method | Path                                   | Purpose                 |
|--------|----------------------------------------|-------------------------|
| POST   | `/auth/register`                       | Create account          |
| POST   | `/auth/login`                          | Obtain tokens           |
| POST   | `/auth/refresh`                        | Rotate refresh token    |
| POST   | `/guilds`                              | Create guild            |
| GET    | `/guilds/{guild_id}`                   | Guild with channels     |
| POST   | `/guilds/{guild_id}/channels`          | Create channel          |
| GET    | `/channels/{channel_id}/messages`      | History (`before`, `limit`) |
| POST   | `/channels/{channel_id}/messages`      | Send message            |
| PATCH  | `/channels/{channel_id}/messages/{id}` | Edit message            |
| DELETE | `/channels/{channel_id}/messages/{id}` | Delete message          |
| GET    | `/gateway` (WebSocket)                 | Real-time events        |

## Federation (M2, planned)

- **Federation token**: signed by the user's home server, fields `sub`
  (user id), `aud` (target server name), `iat`, `exp` (max. 5 minutes),
  `kid` (signing key id). Format: PASETO v4.public.
- **Server-to-server requests** are signed with the server key (HTTP Message
  Signatures, RFC 9421) and verified against the sender's discovery document.
- Target servers cache discovery documents and honor key rotation.
