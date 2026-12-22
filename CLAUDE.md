# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Rookla is a federated, Discord-style chat platform: a Rust server (axum + sqlx/Postgres) and a React/Vite client that also ships as a Tauri desktop app. Specs live in `docs/ARCHITECTURE.md` and `docs/PROTOCOL.md`; open work is tracked in `docs/open-points.html` (edit the `ITEMS` array at the bottom and keep it current after each milestone).

## Commands

Postgres must be running for server tests: `docker compose up -d postgres`. Use `127.0.0.1`, never `localhost`, in `DATABASE_URL` — on Windows `localhost` tries IPv6 first and every new connection stalls for seconds.

```sh
export DATABASE_URL=postgres://rookla:rookla-dev-only@127.0.0.1:5432/rookla

cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test                                   # all crates
cargo test -p rookla-server --test federation           # one integration test file
cargo test -p rookla-server --test api auth_lifecycle   # one test
cargo run -p rookla-server                  # server on 127.0.0.1:8080, runs migrations on start

cd client
npm run wasm                                 # build the E2EE WebAssembly (needs wasm-pack; dev/build run it too)
npm run lint && npm run typecheck && npm test && npm run build
npx vitest run src/store/chat.test.ts        # one client test file
npm run dev                                  # Vite on 5173 (if taken: npx vite --port 5180 --strictPort)
npm run tauri dev | npm run tauri build      # desktop app (client/src-tauri, own Cargo project)
npx tauri android build --debug --apk --target x86_64   # Android (needs SDK/NDK, JDK 21, JAVA_HOME/ANDROID_HOME/NDK_HOME), see docs/ANDROID.md

cd server-app                                # server app (one-click self-hosting, M7)
npm run sidecars -- --debug                  # fetch PostgreSQL + LiveKit, build rookla-server + web client into src-tauri/sidecars
npm run lint && npm run typecheck && npm test
npm run tauri dev                            # Vite on 5174
cargo run -p rookla-host -- --data <dir> --bin server-app/src-tauri/sidecars setup lan <ip> --admin admin --https-port 8443
cargo run -p rookla-host -- --data <dir> --bin server-app/src-tauri/sidecars run --admin-password <pw>   # headless
```

The desktop and server-app crates are excluded from the root workspace; check them with `cargo fmt --check` / `cargo clippy` inside `client/src-tauri` and `server-app/src-tauri`. CI (`.github/workflows/ci.yml`) runs server (with Postgres service), client, desktop, Android and `cargo-deny` (advisories + license allowlist in `deny.toml`), but only on pull requests and by hand (`gh workflow run ci.yml`): Actions minutes are limited, so pushes to main don't trigger it. Run `scripts/check.sh` (all of CI except Android; or parts: `server deny client desktop server-app`) before every push to main.

Server config is env-only (`crates/rookla-server/src/config.rs`; table in README): `ROOKLA_SERVER_NAME`, `ROOKLA_PUBLIC_URL`, `DATABASE_URL`, `ROOKLA_REGISTRATION`, `ROOKLA_FEDERATION*`, `ROOKLA_ADMINS`, `ROOKLA_RATE_LIMIT_*`, `ROOKLA_TRUSTED_PROXY`, …

## Architecture

**Crates.** `rookla-proto` holds every wire type (REST payloads, gateway events, federation and moderation types, `Snowflake`, `UserId`, `Permissions`). Change wire formats there first; the client mirrors them by hand in `client/src/api/types.ts`. `rookla-server` is a library (`lib.rs`: `init`, `build_state`, `MIGRATOR`) plus a thin `main.rs`, so integration tests build the full app in-process.

**Federation model (guild-owned).** Every guild and DM lives on exactly one server; nothing is replicated. Users of other servers get a local `users` row (`home_server` set, no password) and talk to the hosting server directly with *that* server's tokens, obtained via `/federation/session` with a federation token from their home server. Servers talk to each other only through signed S2S requests (`federation/s2s.rs`). Outbound fetches go through `federation/http.rs` (SSRF guards, https only unless `ROOKLA_FEDERATION_INSECURE_HTTP`).

**Auth.** Access tokens are PASETO v4.public signed with the server's Ed25519 key (`keys.rs`, `auth/tokens.rs`), 15 min, stateless; each token type is bound by a distinct implicit assertion (access vs. federation) so they can't be swapped. Refresh tokens are opaque, stored hashed, single-use with family revocation on reuse. Because access tokens are stateless, revocation (logout, password change, suspension) goes through the in-memory `guard.rs`, which the `AuthUser`/`AuthSession` extractors consult and which also closes gateway sessions.

**Permissions.** `api/mod.rs` `guild_access` computes guild permissions (owner/ADMINISTRATOR = all); `api/perms.rs` applies channel overwrites (@everyone → roles → member, only `CHANNEL_SCOPED` bits). Channels inherit their category's overwrites per target and bit (`merge_overwrites`): always evaluate `GuildOverwrites::effective` / `effective_overwrites`, the raw rows are only for display and edits. Resources a caller can't see must return 404, never 403. Role/overwrite edits enforce hierarchy (only below your top role) and no-escalation (can't grant bits you lack). Every path that changes someone's effective permissions needs both checks: role create/edit *and* assignment, role *and* member overwrite targets, PUT *and* DELETE (an upsert also counts the bits of the row it replaces). Channel-level edits compare against the caller's permissions in that channel, not guild-wide ones. `perms::compute_access` is the single definition of guild access; don't duplicate it. Each check gets a test that a lower-ranked MANAGE_ROLES member is refused.

**Real-time.** Handlers publish `ServerEvent`s to `events.rs` `EventBus` on a `Topic` (`Guild` or `User`); events are serialized once. `gateway.rs` keeps a per-connection `Session` that filters events by topic *and* by channel visibility, re-sending channel events with the receiver's own `my_permissions` and emitting `CHANNEL_CREATE/DELETE` when visibility changes (for `CATEGORIES_UPDATE` by diffing all channels of the guild). Publish order matters: e.g. `GUILD_CREATE` to the user before `MEMBER_ADD` to the guild, so the new subscription sees it. Never fail silently in the gateway: if a session's view can't be recomputed (DB error), close with `RESYNC` rather than keep or drop state. Socket sends must have a timeout, and per-connection work per event must not hit the DB (share it via the envelope's `GuildSnapshot`). Event bus, guard and rate limiter (`ratelimit.rs`, behind a `RateLimiter` trait) are per-process today; clustering needs NATS/Redis.

**Server conventions.** Errors use `error.rs` `ApiError` → `{code, message}` (also for axum rejections via `routes.rs`); `code` is stable and translated by the client (`errors.*` locale keys). Snowflakes are `i64` in Postgres (`state::db_id` / `state::sf`) and decimal strings in JSON. Queries are runtime `sqlx::query_as` with `FromRow` structs. Moderation actions call `audit::record`. Migrations are append-only, timestamp-named files in `/migrations`, embedded at compile time.

**E2EE (M5).** DMs are MLS-encrypted. `rookla-e2ee` wraps OpenMLS (device state, certificates, membership validation, backup sealing) and compiles to WASM into `client/src/e2ee/pkg` (gitignored). Server side is `api/e2ee.rs`: home server certifies devices and stores key packages, hosting server orders commits by epoch (409 `stale_epoch`), stores ciphertext as `messages.mls_*`, delivers welcomes, fetches remote keys via `/s2s/keys/*`. Client side is `store/e2ee.ts`: one device per browser profile; the tab holding the Web Lock runs it and other tabs follow over a BroadcastChannel (`store/e2eeTabs.ts`: mirrored state, calls forwarded to the leader, a follower takes over when it closes), per-channel queue, state persisted to encrypted IndexedDB *before* ciphertext leaves.

**Client.** `store/session.ts` manages one `ApiClient` + `Gateway` per server (home + federated sessions; refresh tokens in localStorage with a cross-tab Web Lock because they're single-use). `store/chat.ts` (zustand) keys everything as `server|id` (`keyOf`/`serverOf`); API calls use the raw `.id`, store lookups the `.key`. `useApi()` returns the client for the selected guild/DM's server; "is this me" must use `useMyIdAt(key)` because user ids differ per server. All UI text goes through i18next with `en.json` and `de.json` (a test enforces identical keys); the German UI calls guilds "Community". Modals use `components/common.tsx` `Modal`; confirmations use `components/dialogs.tsx` (never `window.confirm/alert`). Icons go through `components/icons.tsx` (`<Icon name=…>`, Lucide), never emoji or Unicode symbols; the UI font is the bundled Atkinson Hyperlegible Next.

**Decorations.** Avatar frames, nameplates and banners (`api/decorations.rs`, client `store/decorations.ts`, `components/Decor.tsx`, `account/Decorations.tsx`). Users wear content hashes; a file lives as long as a `decorations` row or a local user refers to it, so anything that adds a reference takes `lock_hash` and anything that drops one calls `delete_unused` after the commit. Reviewers (`decoration_reviewers`) and operators decide about the gallery. The built-in set is seeded once per name by `init`; its art comes from `scripts/decorations/render.mjs`.

**Android app (M6).** Same client in Tauri (`client/src-tauri/gen/android`, package `org.rookla.app`; the updater plugin is desktop-only via `cfg`). Narrow screens show one pane at a time (`store/mobile.ts`: `opened` counter in the chat store, back via history and Tauri's back-button event). Push lives in the local plugin `client/src-tauri/plugins/rookla-push` (Kotlin: FCM + UnifiedPush connector, RFC 8291 decryption, native notifications); `store/push.ts` registers the endpoint with the home server and suppresses web notifications while pushes are active. See `docs/ANDROID.md`.

**Push (M6).** `push/` in the server: devices register with their home server (bound to the refresh token family), `push/notify.rs` on the hosting server mirrors the client's notification rules and sends `/s2s/push` to remote users' home servers, `push/mod.rs` encrypts per device (`push/webpush.rs`, RFC 8291 via `ring`) and posts to the gateway or UnifiedPush endpoints. `crates/rookla-push` is the stateless FCM gateway (deployed with `deploy/push/install.sh`). See `docs/PUSH.md`.

**Server app (M7).** `crates/rookla-host` runs a whole instance on one PC: bundled PostgreSQL (`initdb`/`pg_ctl`, loopback, generated password), `rookla-server` and LiveKit as child processes (Windows job object kills them with the host; pid files clean up leftovers), and an HTTPS edge (`edge.rs`: rustls-acme TLS-ALPN-01 or self-signed, serves `web/`, proxies `/api`, `/.well-known/rookla`, `/health` to the server and `/rtc` to LiveKit (never `/twirp`, its admin API), like install.sh's Caddyfile). Also UPnP (`upnp.rs`), the self-test (`selftest.rs`, codes translated by the app as `selftest.<code>`), one-file tar backups (`backup.rs`) and `settings.json` with generated secrets. `server-app/` is the Tauri UI (wizard, dashboard, tray, autostart, updater); the web view only calls the app's own commands. Registration there defaults to `ROOKLA_REGISTRATION=invite`; invites are rows in `registration_invites`.

**Tests.** Server integration tests use `#[sqlx::test(migrator = "rookla_server::MIGRATOR")]` (fresh DB per test) and `tests/common/mod.rs`, which spawns real servers on random ports (`127.0.0.1:<port>` server names; federation tests spawn two). Gateway tests drive real WebSockets via tokio-tungstenite.

## Repository rules

- Code, comments, docs and commit messages in English; UI in English + German.
- Never put personal data in the repo. Author/copyright: `keksi2k`, email `32579030+keksi2k@users.noreply.github.com` (check `git config user.email` before committing).
- Licenses: server (and everything else) AGPL-3.0-or-later; `rookla-proto`, `rookla-e2ee` and `client` are MIT OR Apache-2.0, so they must never depend on the server or other copyleft code. New dependencies must pass `deny.toml`.
