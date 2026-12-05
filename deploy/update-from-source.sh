#!/bin/sh
# Updates an install made with install.sh from a git clone instead of
# released images (e.g. a private repository): pulls the clone, builds the
# server and web images locally, copies the website, and re-runs
# install.sh with the built images.
#
# Usage (as the user owning the install, in the docker group):
#   sh /opt/rookla/src/deploy/update-from-source.sh [--branch=main]
#
# Expects the clone in $DIR/src (DIR defaults to /opt/rookla) and an
# existing .env. Images are tagged ghcr.io/<owner>/rookla-*:local.
set -eu
# Run from a neutral directory: the caller's may not be readable for the
# service user (find and docker would fail).
cd /

DIR="${ROOKLA_DIR:-/opt/rookla}"
BRANCH=main
for arg in "$@"; do
  case "$arg" in
    --branch=*) BRANCH="${arg#--branch=}" ;;
    *) echo "Unknown option: $arg" >&2; exit 2 ;;
  esac
done

SRC="$DIR/src"
[ -d "$SRC/.git" ] || { echo "No clone in $SRC" >&2; exit 1; }
[ -f "$DIR/.env" ] || { echo "No $DIR/.env: run install.sh first" >&2; exit 1; }
OWNER=$(sed -n 's/^ROOKLA_IMAGE_OWNER=//p' "$DIR/.env")
OWNER="${OWNER:-rookla}"

echo "Updating $SRC ($BRANCH)…"
git -C "$SRC" fetch --quiet origin "$BRANCH"
git -C "$SRC" checkout --quiet --detach "origin/$BRANCH"
echo "At $(git -C "$SRC" log --oneline -1)"

echo "Building images…"
docker build --quiet -t "ghcr.io/$OWNER/rookla-server:local" "$SRC"
docker build --quiet -f "$SRC/deploy/web-source.Dockerfile" \
  -t "ghcr.io/$OWNER/rookla-web:local" "$SRC"

# The website for the server name (served by Caddy when it differs from
# the domain).
if [ -d "$SRC/website" ]; then
  mkdir -p "$DIR/site"
  find "$DIR/site" -mindepth 1 -delete
  cp -R "$SRC/website/." "$DIR/site/"
fi

# install.sh keeps the settings in .env, so switch the version there.
sed -i 's/^ROOKLA_VERSION=.*/ROOKLA_VERSION=local/' "$DIR/.env"
sh "$SRC/deploy/install.sh" --yes --no-pull --dir="$DIR"
# The push gateway, if this install runs one (see deploy/push/install.sh).
if [ -d "$DIR/push" ]; then
  ROOKLA_DIR="$DIR" sh "$SRC/deploy/push/install.sh"
fi
docker image prune --force --filter "until=168h" > /dev/null
