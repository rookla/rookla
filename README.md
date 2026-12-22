<p align="center">
  <a href="https://rookla.org"><img src="branding/rookla-icon.svg" alt="Rookla logo: three rooks in their nests sharing one speech bubble" width="128" height="128"></a>
</p>

<h1 align="center">Rookla</h1>

<p align="center">
  <strong>Your communities. Your server.</strong><br>
  A federated, open-source chat platform with Discord-style communities.<br>
  Run your own server, keep your data, and still talk to everyone on the network.
</p>

<p align="center">
  <a href="https://github.com/rookla/rookla/releases/latest"><img src="https://img.shields.io/github/v/release/rookla/rookla?style=flat-square&color=ffc53d&labelColor=1e1e2a&label=release" alt="Latest release"></a>
  <a href="#license"><img src="https://img.shields.io/badge/license-AGPL--3.0%20%2F%20MIT%20%2B%20Apache--2.0-ffc53d?style=flat-square&labelColor=1e1e2a" alt="License"></a>
  <img src="https://img.shields.io/badge/platforms-web%20%C2%B7%20Windows%20%C2%B7%20macOS%20%C2%B7%20Linux%20%C2%B7%20Android-ffc53d?style=flat-square&labelColor=1e1e2a" alt="Platforms">
  <a href="https://status.rookla.org/status/rookla"><img src="https://img.shields.io/website?url=https%3A%2F%2Fchat.rookla.org%2Fhealth&style=flat-square&labelColor=1e1e2a&label=rookla.org&up_message=online&up_color=ffc53d" alt="rookla.org status"></a>
</p>

<p align="center">
  <a href="https://rookla.org"><b>Website</b></a> ·
  <a href="https://chat.rookla.org"><b>Open the web app</b></a> ·
  <a href="https://rookla.org/#download"><b>Download</b></a> ·
  <a href="docs/SERVER_APP.md"><b>Run your own server</b></a> ·
  <a href="docs/ARCHITECTURE.md"><b>Architecture</b></a>
</p>

> **Status:** early development. Expect breaking changes, and don't rely on
> it for anything critical yet. The end-to-end encryption of direct
> messages builds on [OpenMLS](https://github.com/openmls/openmls) but has
> **not been independently audited**. See [SECURITY.md](SECURITY.md) for
> known limitations and how to report vulnerabilities.

## Features

- **Communities and channels:** text and voice channels, categories, roles
  and fine-grained permissions, mentions, search, link previews, file
  sharing and public communities anyone on the server can join.
- **Federated:** every server is independent. With one account you join
  communities and write to people on any other server.
- **Encrypted direct messages:** end-to-end encrypted with
  [MLS](https://www.rfc-editor.org/rfc/rfc9420), the IETF standard for group
  encryption.
- **Voice and video:** voice channels and direct calls with video and screen
  sharing, powered by [LiveKit](https://livekit.io).
- **Moderation built in:** kicks, bans, reports, an audit log and privacy
  settings for direct messages.
- **Everywhere:** web, desktop apps for Windows, macOS and Linux that update
  themselves, and an Android app with push notifications. English and German.
- **Easy to host:** a server app with a setup wizard for your PC, or one
  install script for a VPS or a Raspberry Pi.

## Get started

- **Just try it:** open [chat.rookla.org](https://chat.rookla.org) and
  create an account, or install one of the
  [apps](https://github.com/rookla/rookla/releases/latest).
- **Host it on your PC:** the server app sets up the database, voice, HTTPS
  and port forwarding, see [docs/SERVER_APP.md](docs/SERVER_APP.md).
- **Host it on a server:** see the
  [operator guide](docs/OPERATOR_GUIDE.md).

## Why

Large centralized platforms are single points of control. Rookla combines
the familiar community/channel model of Discord with federation in the
spirit of Matrix, but with a deliberately simpler model: **every community lives on one
server**, users from other servers join it with signed federation tokens.
See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). Open work is tracked in
[docs/open-points.html](docs/open-points.html).

## Repository layout

| Path                    | Content                                    |
|-------------------------|--------------------------------------------|
| `crates/rookla-proto`  | Shared protocol types                      |
| `crates/rookla-server` | Server (Rust, axum)                        |
| `client/`               | Web client (React, Vite), English + German |
| `client/src-tauri/`     | Desktop and Android app (Tauri) around the web client, see [docs/ANDROID.md](docs/ANDROID.md) |
| `crates/rookla-push`    | Push gateway: forwards encrypted push notifications to FCM, see [docs/PUSH.md](docs/PUSH.md) |
| `crates/rookla-host`    | Runs a whole instance on one PC (bundled PostgreSQL, LiveKit, HTTPS with Let's Encrypt, UPnP, backups) |
| `server-app/`           | Server app (Tauri): one-click self-hosting, see [docs/SERVER_APP.md](docs/SERVER_APP.md) |
| `website/`              | Project website (static, English + German) |
| `docs/`                 | Architecture and protocol specification    |

## Development

Requirements: Rust (stable), Node.js 24+, optionally Docker.

```sh
# Postgres (and NATS) for development
docker compose up -d postgres

# Server on http://localhost:8080 (runs migrations on start)
cargo run -p rookla-server

# Client on http://localhost:5173
cd client
npm install
npm run dev
```

Open http://localhost:5173, enter `http://localhost:8080` as server and
register an account. The UI language can be switched between English and
German. A name listed in `ROOKLA_ADMINS` needs an invite to register:
`cargo run -p rookla-server -- invite`.

Desktop app (needs the [Tauri prerequisites](https://tauri.app/start/prerequisites/)):

```sh
cd client
npm run tauri dev               # development window with hot reload
npm run tauri build             # installers in src-tauri/target/release/bundle
```

Android app: see [docs/ANDROID.md](docs/ANDROID.md).

Tests need Postgres from `docker compose up -d postgres`. Use `127.0.0.1`
rather than `localhost` in `DATABASE_URL`: on Windows, `localhost` tries IPv6
first and every new connection stalls for seconds.

Server configuration uses environment variables:

| Variable              | Default                | Meaning                          |
|-----------------------|------------------------|----------------------------------|
| `ROOKLA_SERVER_NAME` | `localhost:8080`       | Name used in user ids            |
| `ROOKLA_BIND`        | `127.0.0.1:8080`       | Listen address                   |
| `ROOKLA_PUBLIC_URL`  | `http://<server_name>` | Public base URL                  |
| `ROOKLA_DATA_DIR`    | `./data`               | Signing key, uploads (local storage) and other data |
| `DATABASE_URL`        | local compose Postgres | PostgreSQL connection string     |
| `ROOKLA_WORKER_ID`   | `0`                    | Id worker, unique per process    |
| `ROOKLA_REGISTRATION`| `open`                 | `open`, `invite` (invite links from operators) or `closed` |
| `ROOKLA_ADMINS`      | empty                  | Comma-separated usernames of server operators; registering one needs an invite from `rookla-server invite` |
| `ROOKLA_TRUSTED_PROXY` | none                 | IP of a reverse proxy whose `X-Forwarded-For` is trusted |
| `ROOKLA_RATE_LIMITS` | `on`                   | `off` disables rate limiting     |
| `ROOKLA_RATE_LIMIT_<KIND>` | see protocol doc | `<count>/<seconds>`; kinds `AUTH`, `REFRESH`, `LOGIN`, `WRITES`, `MESSAGES`, `INVITES`, `GUILDS`, `DMS`, `REPORTS`, `FEDERATION`, `GATEWAY`, `VOICE`, `KEYS`, `PREVIEWS`, `UPLOADS` |
| `ROOKLA_MAX_GATEWAY_CONNECTIONS` | `10`       | Concurrent gateway connections per user |
| `ROOKLA_LINK_PREVIEWS` | `on` | `off` stops fetching link previews for local users |
| `ROOKLA_STORAGE` | `local` | Where attachments and avatars live: `local` or `s3` |
| `ROOKLA_STORAGE_PATH` | `<data dir>/uploads` | Directory for `local` storage |
| `ROOKLA_S3_BUCKET`, `ROOKLA_S3_ACCESS_KEY_ID`, `ROOKLA_S3_SECRET_ACCESS_KEY` | – | Required for `s3` |
| `ROOKLA_S3_REGION` / `ROOKLA_S3_ENDPOINT` | `us-east-1` / AWS | Region and endpoint (e.g. `http://minio:9000` for MinIO) |
| `ROOKLA_S3_PATH_STYLE` | `on` | `off` uses virtual-hosted buckets (`bucket.endpoint`) |
| `ROOKLA_UPLOAD_MAX_MB` | `25` | Largest attachment |
| `ROOKLA_ATTACHMENT_MAX_AGE` | none | Files are deleted after this long at the latest, e.g. `1d`, `12h`; senders can choose shorter |
| `ROOKLA_UPLOAD_QUOTA_MB` | `1024` | Storage each user's attachments may use on this server (`off` = unlimited); operators can override it per user |
| `ROOKLA_STORAGE_QUOTA_GB` | none | Storage all attachments together may use |
| `ROOKLA_BACKUP_QUOTA_MB` | `256` | Size of each user's end-to-end encryption key backup in the database (`off` = unlimited) |
| `ROOKLA_REQUIRE_SIGNED_COMMITS` | `off` | `on` refuses changes to encrypted groups the server can't check. Apps up to 0.1.7 then can't add or remove devices in encrypted channels |
| `ROOKLA_REPORT_RETENTION` | `365d` | Closed reports are deleted this long after the decision (`off` keeps them) |
| `ROOKLA_REMOTE_USER_RETENTION` | `30d` | Users of other servers who are in no guild and no DM here anymore are forgotten this long after: sessions end, the row is deleted (or kept without profile data where messages, bans, reports or audit entries refer to it). `off` keeps them |
| `ROOKLA_PUSH_GATEWAY` | `off` | Push gateway URL for FCM pushes to the Android app, e.g. `https://push.rookla.org` (see [docs/PUSH.md](docs/PUSH.md)) |
| `ROOKLA_PUSH_UNIFIEDPUSH` | `on` | `off` refuses UnifiedPush devices |
| `ROOKLA_FEDERATION`  | `open`                 | `open`, `allowlist` or `closed`  |
| `ROOKLA_FEDERATION_ALLOWLIST` | empty         | Servers allowed in `allowlist` mode |
| `ROOKLA_FEDERATION_BLOCKLIST` | empty         | Servers never federated with     |
| `ROOKLA_FEDERATION_INSECURE_HTTP` | `false`  | Dev only: plain HTTP, private IPs |
| `ROOKLA_LIVEKIT_URL` | none (voice off)       | LiveKit URL for clients, `wss://…` |
| `ROOKLA_LIVEKIT_API_URL` | from `…_URL`       | LiveKit HTTP API as reachable from the server |
| `ROOKLA_LIVEKIT_API_KEY` / `…_API_SECRET` | – | LiveKit API key pair (secret ≥ 32 chars) |

Voice and video channels need a [LiveKit](https://livekit.io) server whose
webhooks point at `<public url>/api/v0/voice/webhook`. For development:

```sh
docker compose up -d livekit   # dev key pair from docker/livekit.yaml
ROOKLA_LIVEKIT_URL=ws://127.0.0.1:7880 \
ROOKLA_LIVEKIT_API_KEY=rookla-dev \
ROOKLA_LIVEKIT_API_SECRET=rookla-dev-only-livekit-secret-change-me \
cargo run -p rookla-server
```

By default LiveKit announces `127.0.0.1` for media, which works in Chrome
and the desktop app. Firefox ignores loopback ICE candidates, so for
Firefox announce this machine's LAN address instead: run
`docker/dev-lan-ip.sh` (or `docker\dev-lan-ip.ps1` on Windows), which
writes `ROOKLA_DEV_LAN_IP` to `.env`, then `docker compose up -d livekit`.
The media ports (UDP 50000–50060, TCP 7881) then listen on that address,
reachable from your network; signalling stays on loopback. Rerun the
script when the address changes.

Two federated servers plus Postgres, LiveKit and NATS:

```sh
docker compose up --build
# http://server-a.localhost:8081/.well-known/rookla
# http://server-b.localhost:8082/.well-known/rookla
```

The two servers reach each other under these names inside the Compose
network and use plain HTTP (`ROOKLA_FEDERATION_INSECURE_HTTP`, dev only).

To run a server on a VPS or Raspberry Pi with one command (Docker Compose,
automatic HTTPS, web client, optional voice): `deploy/install.sh`, see the
operator guide's "Quick install".

Running a server for other people (TLS, backups, upgrades, production
voice, legal duties): see [docs/OPERATOR_GUIDE.md](docs/OPERATOR_GUIDE.md).
Making releases (versions, installers, server image, desktop self-update):
see [docs/RELEASING.md](docs/RELEASING.md).

### Running behind a reverse proxy

- Forward requests **unchanged**: same path, no prefix stripping or
  rewriting. Server-to-server requests are signed over the request path, so
  a proxy that rewrites `/api/v0/...` breaks federation.
- Set `ROOKLA_TRUSTED_PROXY` to the proxy's IP so rate limits see real
  client addresses, and pass WebSocket upgrades for `/api/v0/gateway`.

### Server name on another host (delegation)

To use a short name like `example.org` while the server runs on
`chat.example.org`, set `ROOKLA_SERVER_NAME=example.org` and
`ROOKLA_PUBLIC_URL=https://chat.example.org`, and serve this file as
`https://example.org/.well-known/rookla` (with
`Access-Control-Allow-Origin: *` so web clients can read it):

```json
{"server_name": "example.org", "delegate_to": "chat.example.org"}
```

Servers and clients follow one such delegation and require the delegate's
own document to name the same server.

Checks (same as CI):

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
DATABASE_URL=postgres://rookla:rookla-dev-only@127.0.0.1:5432/rookla cargo test
cd client && npm run lint && npm run typecheck && npm test && npm run build
```

## Contributing

Contributions are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md)
first: open an issue before starting on anything big, and send one pull
request per feature or fix. Everyone taking part follows the
[Code of Conduct](CODE_OF_CONDUCT.md). Security problems go through
[SECURITY.md](SECURITY.md), not public issues.

## License

© keksi2k. The parts have different licenses:

| Part | License |
|------|---------|
| Server (`crates/rookla-server`, `crates/rookla-host`, `crates/rookla-push`, `server-app`, `migrations`, `deploy`, `docker`) and everything not listed below | [AGPL-3.0-or-later](LICENSE) |
| Protocol types (`crates/rookla-proto`) | [MIT](crates/rookla-proto/LICENSE-MIT) or [Apache-2.0](crates/rookla-proto/LICENSE-APACHE), at your option |
| E2EE library (`crates/rookla-e2ee`) | [MIT](crates/rookla-e2ee/LICENSE-MIT) or [Apache-2.0](crates/rookla-e2ee/LICENSE-APACHE), at your option |
| Web client and desktop app (`client`) | [MIT](client/LICENSE-MIT) or [Apache-2.0](client/LICENSE-APACHE), at your option |

The server is copyleft so that people who run a modified server share
their changes. The protocol, the E2EE library and the client are
permissive so that anyone can build their own clients, bots and servers on
them. Contributions are accepted under the license of the part they
change.
