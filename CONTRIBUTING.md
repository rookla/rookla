# Contributing to Rookla

Thanks for your interest in Rookla! Bug reports, fixes, translations and
features are all welcome. Rookla is a spare-time project, so reviews can
take a few days.

By taking part you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Before you start

- **Security problems:** please don't open an issue. Report them
  privately as described in [SECURITY.md](SECURITY.md).
- **Small fixes** (typos, obvious bugs, small UI fixes): just open a pull
  request.
- **Anything bigger** (a new feature, a change to the protocol, the
  database or the architecture): open an issue first and describe what you
  want to do. Rookla has a few fixed design decisions (every guild and DM
  lives on exactly one server, DMs are end-to-end encrypted, servers talk
  only through signed requests), and agreeing on the approach first saves
  you work that might not be merged.

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and
[docs/PROTOCOL.md](docs/PROTOCOL.md) describe how things fit together.

## One thing per pull request

Each pull request should do one thing: one feature, one fix or one
refactoring. If you have several changes, open a separate pull request for
each, even if they touch the same files. A pull request with five features
in it will be sent back to be split.

- Unrelated cleanups, renames or formatting changes go into their own pull
  request, not into a feature.
- If a feature needs groundwork (for example a refactoring or a new
  protocol type), the groundwork can be its own pull request first.
- If one change depends on another, say so in the description and link
  the other pull request.

Small, focused pull requests are reviewed faster, are easier to test, and
can be reverted on their own if something goes wrong.

## Development setup

Requirements: Rust (stable), Node.js 24+, Docker (for PostgreSQL) and,
for the end-to-end encryption, [wasm-pack](https://rustwasm.github.io/wasm-pack/).
The [README](README.md#development) shows how to run the server and the
client.

On Windows, use `127.0.0.1` rather than `localhost` in `DATABASE_URL`:
`localhost` tries IPv6 first and every connection stalls.

## Checks

Run the checks before you open a pull request:

```sh
docker compose up -d postgres
scripts/check.sh              # everything CI runs except the Android build
scripts/check.sh client       # or only some parts: server, deny, client, desktop, server-app
```

On Windows, run it from Git Bash. CI runs the same checks on every pull
request, but its minutes are limited, so please make sure they pass
locally first. CI for first-time contributors starts once a maintainer
approves it.

## Guidelines

**General**

- Code, comments, commit messages and documentation are in English.
- Add tests for what you change. Server integration tests live in
  `crates/rookla-server/tests` and run against a real database; client
  tests sit next to the code (`*.test.ts`).
- Write commit messages that say what changed and why, with a short first
  line.

**Server**

- Wire types (REST payloads, gateway events, federation types) live in
  `crates/rookla-proto`. Change them there first, then mirror the change by
  hand in `client/src/api/types.ts`.
- Migrations in `/migrations` are append-only: never edit one that has
  been merged, add a new one.
- Errors use stable `code` values (`error.rs`), which the client
  translates.
- Resources a user can't see return 404, never 403.
- Anything that changes permissions (roles, channel overwrites) must
  enforce the role hierarchy and must not let anyone grant permissions
  they don't have. Add a test that a lower-ranked member is refused.

**Client**

- Every UI text goes through i18next, in both `client/src/locales/en.json`
  and `de.json`. A test checks that both have the same keys. If you don't
  speak German, add the English text to both files and say so in the pull
  request.
- Icons come from `components/icons.tsx` (Lucide), not emoji or Unicode
  symbols.
- Use the shared `Modal` and the dialogs in `components/dialogs.tsx`, not
  `window.confirm` or `window.alert`.

**Dependencies**

- New dependencies must pass `cargo deny check` (license allowlist and
  advisories in `deny.toml`).
- `rookla-proto`, `rookla-e2ee` and `client` are MIT OR Apache-2.0 and
  must never depend on the server or on other copyleft code.

## AI-assisted contributions

You may use AI tools. You are responsible for everything you submit: read
it, test it, and be ready to explain it in the review. Pull requests that
look generated without being understood will be closed.

## License

Contributions are accepted under the license of the part they change:
AGPL-3.0-or-later for the server and everything not listed otherwise, MIT
OR Apache-2.0 for `rookla-proto`, `rookla-e2ee` and the client (see
[License](README.md#license)). There is no contributor license agreement
and no sign-off is required.
