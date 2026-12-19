#!/usr/bin/env bash
# Runs the CI checks locally (everything in .github/workflows/ci.yml except
# the Android build). Run it before pushing; pushes to main don't trigger CI.
#
#   scripts/check.sh            all checks
#   scripts/check.sh server     only some parts: server, deny, client, desktop, server-app
#
# Server tests need Postgres: docker compose up -d postgres
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
export DATABASE_URL="${DATABASE_URL:-postgres://rookla:rookla-dev-only@127.0.0.1:5432/rookla}"

# The tests of one binary share a small database pool; with one thread per
# core they can starve each other into 30 s timeouts. Fewer are also faster.
export RUST_TEST_THREADS="${RUST_TEST_THREADS:-4}"

parts=("$@")
[ ${#parts[@]} -eq 0 ] && parts=(server deny client desktop server-app)

step() { printf '\n\033[1;34m==> %s\033[0m\n' "$*"; }

for part in "${parts[@]}"; do
  case "$part" in
    server)
      step "server: fmt, clippy, wasm clippy, tests"
      cargo fmt --all --check
      cargo clippy --all-targets --locked -- -D warnings
      cargo clippy -p rookla-e2ee --target wasm32-unknown-unknown --locked -- -D warnings
      cargo test --locked
      ;;
    deny)
      step "cargo-deny"
      cargo deny check
      ;;
    client)
      step "client: wasm, lint, typecheck, test, build"
      (cd client && npm run wasm && npm run lint && npm run typecheck && npm test && npm run build)
      ;;
    desktop)
      step "desktop: fmt, clippy"
      mkdir -p client/dist
      [ -f client/dist/index.html ] || touch client/dist/index.html
      (cd client/src-tauri &&
        cargo fmt --check &&
        cargo fmt --check --manifest-path plugins/rookla-push/Cargo.toml &&
        cargo clippy --locked -- -D warnings)
      ;;
    server-app)
      step "server-app: lint, typecheck, test, build, fmt, clippy"
      (cd server-app && npm run lint && npm run typecheck && npm test && npm run build)
      mkdir -p server-app/src-tauri/sidecars
      (cd server-app/src-tauri && cargo fmt --check && cargo clippy --locked -- -D warnings)
      ;;
    *)
      echo "unknown part: $part (server, deny, client, desktop, server-app)" >&2
      exit 2
      ;;
  esac
done

step "all checks passed"
