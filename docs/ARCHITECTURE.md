# Rookla Architecture

Rookla is a federated chat platform with Discord-style communities
("guilds", channels, roles). Anyone can run a server and join the network.
Design goals, in priority order: **security**, **scalability**, **simplicity
of self-hosting**.

## Federation model: guild-owned

Each guild lives on exactly **one authoritative server**. That server is the
single source of truth for its members, roles, permissions, channels and
messages. Users have an account on a **home server** and an id of the form
`@alice:chat.example.org`.

When Alice (home server A) uses a guild on server B:

1. A issues Alice a short-lived **federation token** signed with A's server
   key; its audience is B.
2. Alice's client presents the token to B.
3. B fetches `https://A/.well-known/rookla`, caches A's public key and
   verifies the token.
4. B now treats Alice as `@alice:A` and applies the guild's permissions.
5. B issues Alice its own access and refresh tokens; from then on her
   client talks to B directly, with one gateway connection per server.

DMs between users of different servers live on the server of the user who
started them; that server notifies the other one with a signed S2S request.
See [PROTOCOL.md](PROTOCOL.md#federation--implemented) for tokens, S2S
signatures, invite format and the federation policy settings.

Unlike Matrix, rooms are **not** replicated across servers, so there is no
event DAG and no state resolution. This keeps the protocol small, makes
permissions unambiguous and lets a guild scale like a centralized service.
The trade-off: if a guild's server is offline, that guild is offline.
Account migration between home servers (planned) and guild backups mitigate
this.

## Components

| Component        | Technology                                              |
|------------------|---------------------------------------------------------|
| Server           | Rust, tokio, axum (REST + WebSocket gateway), sqlx      |
| Database         | PostgreSQL (bundled with the one-click server app)       |
| Event bus        | In-process; NATS once clusters are supported            |
| Client           | TypeScript, React, Vite; Tauri for desktop              |
| Voice/video      | LiveKit SFU, one per server (or shared, rooms namespaced) |
| E2E encryption   | MLS, RFC 9420, via OpenMLS (Rust, WebAssembly in the client) |

**One server process per database.** The event bus, the session guard, the
rate limits and some locks (e.g. for DMs with other servers) live in the
process, so running several `rookla-server` processes on one database is not
supported. Clusters would need these moved to NATS/Redis first.

### Crates

- `crates/rookla-proto` – wire types shared by everything: ids, user ids,
  discovery document, later events and API payloads.
- `crates/rookla-server` – the server binary.
- `crates/rookla-e2ee` – MLS for clients (OpenMLS), built natively for
  tests and as WebAssembly (`npm run wasm`) for the web and desktop app.
- `crates/rookla-host` – the engine of the server app (M7): supervises a
  bundled PostgreSQL, `rookla-server` and LiveKit as child processes and
  serves HTTPS in front of them (Let's Encrypt via TLS-ALPN-01, or a
  self-signed certificate in LAN mode), forwards router ports with UPnP,
  runs the reachability self-test and makes one-file backups. The Tauri
  app in `server-app/` is its UI. See [SERVER_APP.md](SERVER_APP.md).

### Self-hosting on a PC (M7)

The server app keeps one code path: the same `rookla-server` binary and
PostgreSQL as every other install, only bundled. Reachability is direct
(UPnP port forwarding, IPv6 pinholes where the router offers them, or
manual forwarding) or LAN-only; the project runs no relay, tunnel or
subdomain service. Users bring their own domain or DynDNS name; whether
the server is reachable is checked without project infrastructure: DNS
against the router's public address, the forwarding, and Let's Encrypt
itself, which only issues a certificate after reaching the server on
port 443.

## Identity and keys

- Every server has an **Ed25519 signing key**, generated on first start and
  stored in `<data_dir>/signing.key`. Its public half is published in the
  discovery document. `rookla-server keys rotate` replaces it; retired
  keys stay published (marked `retired_at`) for the certificates they signed
  and the server re-certifies its devices on start.
- User passwords: Argon2id. Sessions: short-lived access tokens plus
  rotating refresh tokens (planned, M1).
- Every device has its own MLS signature key, certified by the user's home
  server (device certificate). See
  [PROTOCOL.md](PROTOCOL.md#end-to-end-encryption--implemented-dms).

## Scalability

- **Stateless gateway nodes** hold WebSocket connections; any node can serve
  any user. Scale horizontally behind a load balancer.
- **Event bus** fans events out per guild/channel subject.
- **Snowflake ids** (time-ordered 64-bit) for all entities; message history
  is paginated by id and partitioned by channel.
- Message storage sits behind a `MessageStore` trait so a wide-column store
  (ScyllaDB) can replace Postgres for very large deployments.
- Delivery to remote home servers uses a **federation outbox** with retries
  and exponential backoff. Notifications are queued in the transaction of
  the change they announce and are never dropped for being undeliverable:
  after about two days they are parked and resent once the peer is back.

## Security principles

- Server is authoritative only for what it hosts; remote claims are always
  verified by signature.
- Public endpoints allow CORS without credentials; authenticated endpoints
  use bearer tokens, never cookies across origins.
- Strict Content-Security-Policy in the client build.
- `cargo-deny` checks advisories and licenses in CI; `unsafe` is forbidden
  in our crates.
- Operators get moderation tools (bans, reports, defederation blocklists)
  from milestone M3. Federation spreads responsibility, it does not remove
  it: each operator is responsible for what their server hosts.

## Milestones

| | Scope |
|-|-|
| **M0** | Scaffolding, discovery endpoint, client shell with EN/DE, CI |
| **M1** | Accounts, guilds, channels, roles/permissions, messages, gateway, chat UI |
| **M2** | Federation: discovery, federation tokens, remote guilds, federated DMs |
| **M3** | Moderation and hardening: bans, reports, defederation, audit log |
| **M4** | Voice and video (LiveKit) |
| **M5** | End-to-end encryption for DMs and private channels (MLS) |
| **M6** | Mobile clients, account migration |
| **M7** | One-click self-hosting: server app for Windows (and macOS/Linux) with setup wizard, bundled PostgreSQL and voice, direct reachability (UPnP/IPv6 with self-test) or LAN-only mode, own domain with ACME; no project-run relay or subdomain service |
