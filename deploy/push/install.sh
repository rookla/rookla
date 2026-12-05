#!/bin/sh
# Installs or updates the push gateway (crates/rookla-push) next to an
# install made with install.sh, from the git clone in $DIR/src:
#
#   - builds the image rookla-push:local,
#   - runs it from $DIR/push (compose project "rookla-push") in the
#     install's internal network,
#   - adds $DIR/sites/push.caddy so Caddy serves https://$PUSH_DOMAIN,
#   - uses $DIR/push/secrets/fcm-service-account.json if it exists (the
#     Firebase service account key; without it the gateway answers 503).
#
# Usage (as the user owning the install, in the docker group):
#   PUSH_DOMAIN=push.example.org sh /opt/rookla/src/deploy/push/install.sh
# Later runs remember the domain. update-from-source.sh runs this too when
# $DIR/push exists.
set -eu
cd /

DIR="${ROOKLA_DIR:-/opt/rookla}"
SRC="$DIR/src"
PUSH="$DIR/push"
[ -d "$SRC/.git" ] || { echo "No clone in $SRC" >&2; exit 1; }
[ -f "$DIR/docker-compose.yml" ] || { echo "No install in $DIR: run install.sh first" >&2; exit 1; }

mkdir -p "$PUSH/secrets"
chmod 700 "$PUSH/secrets"
if [ -z "${PUSH_DOMAIN:-}" ] && [ -f "$PUSH/.env" ]; then
  PUSH_DOMAIN=$(sed -n 's/^PUSH_DOMAIN=//p' "$PUSH/.env")
fi
[ -n "${PUSH_DOMAIN:-}" ] || { echo "Set PUSH_DOMAIN (e.g. push.example.org)" >&2; exit 2; }
VALIDATE_ONLY=off
if [ -f "$PUSH/.env" ]; then
  VALIDATE_ONLY=$(sed -n 's/^ROOKLA_PUSH_FCM_VALIDATE_ONLY=//p' "$PUSH/.env")
fi
VALIDATE_ONLY="${ROOKLA_PUSH_FCM_VALIDATE_ONLY:-${VALIDATE_ONLY:-off}}"

KEY="$PUSH/secrets/fcm-service-account.json"
CREDENTIALS=""
if [ -f "$KEY" ]; then
  chmod 600 "$KEY"
  CREDENTIALS=/secrets/fcm-service-account.json
else
  echo "Note: no $KEY yet; pushes are refused until it exists (then run this again)."
fi

umask 077
cat > "$PUSH/.env" <<EOF
# Written by deploy/push/install.sh.
PUSH_DOMAIN=$PUSH_DOMAIN
PUSH_UID=$(id -u)
PUSH_GID=$(id -g)
ROOKLA_PUSH_FCM_CREDENTIALS=$CREDENTIALS
ROOKLA_PUSH_FCM_VALIDATE_ONLY=$VALIDATE_ONLY
EOF
umask 022
cp "$SRC/deploy/push/docker-compose.yml" "$PUSH/docker-compose.yml"

echo "Building rookla-push…"
docker build --quiet -f "$SRC/deploy/push/Dockerfile" -t rookla-push:local "$SRC" > /dev/null
docker compose --project-directory "$PUSH" -f "$PUSH/docker-compose.yml" up -d --remove-orphans

mkdir -p "$DIR/sites"
cat > "$DIR/sites/push.caddy" <<EOF
# Push gateway, written by deploy/push/install.sh.
$PUSH_DOMAIN {
	header {
		X-Content-Type-Options nosniff
		Strict-Transport-Security "max-age=31536000"
		-Server
	}
	@push path /v1/push /health
	handle @push {
		reverse_proxy rookla-push:8090
	}
	handle {
		respond 404
	}
}
EOF
docker compose --project-directory "$DIR" -f "$DIR/docker-compose.yml" exec -T caddy \
  caddy reload --config /etc/caddy/Caddyfile --adapter caddyfile
echo "Push gateway running at https://$PUSH_DOMAIN (validate only: $VALIDATE_ONLY)."
