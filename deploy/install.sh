#!/bin/sh
# Installs a Rookla server with Docker Compose on a Linux machine (VPS,
# Raspberry Pi 4/5 with a 64-bit OS, home server):
#
#   PostgreSQL, the Rookla server, the web client behind Caddy with
#   automatic HTTPS certificates, and optionally LiveKit for voice/video.
#
# Usage (as root or a user in the docker group):
#   sh install.sh                 asks a few questions
#   ROOKLA_DOMAIN=chat.example.org ROOKLA_ADMIN=alice sh install.sh --yes
#
# The server name in user ids can be shorter than the domain the server
# runs on (ROOKLA_SERVER_NAME=example.org for @alice:example.org): Caddy then
# also serves example.org with the delegation document, and the website in
# $DIR/site if there is one (otherwise it redirects to the web client).
# More sites and services: put Caddyfile snippets into $DIR/sites/*.caddy.
#
# Needs Docker with the compose plugin, a domain whose DNS points at this
# machine, and ports 80 and 443 reachable from the internet (plus 7881/tcp
# and 50000-50100/udp for voice). Running it again keeps the existing
# settings and secrets and updates the files and images.
set -eu

DIR="${ROOKLA_DIR:-/opt/rookla}"
YES=false
PULL=true
for arg in "$@"; do
  case "$arg" in
    --yes | -y) YES=true ;;
    # For testing locally built images.
    --no-pull) PULL=false ;;
    --dir=*) DIR="${arg#--dir=}" ;;
    -h | --help)
      echo "Usage: sh install.sh [--yes] [--dir=/opt/rookla]"
      echo "Settings may be given as ROOKLA_DOMAIN, ROOKLA_SERVER_NAME, ACME_EMAIL, ROOKLA_ADMIN, ROOKLA_REGISTRATION,"
      echo "ROOKLA_VOICE (yes/no) and ROOKLA_VERSION; missing ones are asked for."
      echo "Push notifications for the Android app (not asked): ROOKLA_PUSH_GATEWAY (push gateway URL, default off)"
      echo "and ROOKLA_PUSH_UNIFIEDPUSH (on/off, default on)."
      exit 0
      ;;
    *) echo "Unknown option: $arg" >&2; exit 2 ;;
  esac
done

say() { printf '%s\n' "$*"; }
die() { printf 'Error: %s\n' "$*" >&2; exit 1; }

# Reads a value: keeps an existing/given one, otherwise asks (or uses the
# default with --yes).
ask() { # name prompt default
  eval "current=\${$1:-}"
  if [ -n "$current" ]; then return; fi
  if $YES || [ ! -r /dev/tty ]; then
    eval "$1=\$3"
    return
  fi
  printf '%s [%s]: ' "$2" "$3" > /dev/tty
  read -r answer < /dev/tty || answer=""
  eval "$1=\${answer:-\$3}"
}

secret() { # random URL-safe string of $1 bytes
  head -c "$1" /dev/urandom | base64 | tr -d '\n=' | tr '+/' '-_'
}

# Whether a Docker volume exists. Docker not answering is not a "no".
volume_exists() { # name
  volumes=$(docker volume ls -q) || die "Docker couldn't list its volumes; nothing was changed."
  printf '%s\n' "$volumes" | grep -qxF "$1"
}

# ------------------------------------------------------------- checks

command -v docker > /dev/null 2>&1 || die "Docker is not installed. See https://docs.docker.com/engine/install/ (on a Raspberry Pi: curl -fsSL https://get.docker.com | sh)."
docker compose version > /dev/null 2>&1 || die "The Docker compose plugin is missing (package docker-compose-plugin)."
docker info > /dev/null 2>&1 || die "Cannot talk to Docker. Run as root or add your user to the docker group."
case "$(uname -m)" in
  x86_64 | amd64 | aarch64 | arm64) ;;
  *) die "Unsupported architecture $(uname -m): Rookla images exist for amd64 and arm64 (use a 64-bit OS on a Raspberry Pi)." ;;
esac

mkdir -p "$DIR"
cd "$DIR"

# Settings from an earlier run. Those given to this run win over them (not
# the secrets, which the running installation depends on).
SETTINGS="ROOKLA_DOMAIN ROOKLA_SERVER_NAME ACME_EMAIL ROOKLA_ADMIN ROOKLA_REGISTRATION ROOKLA_VOICE
  ROOKLA_VERSION ROOKLA_IMAGE_OWNER ROOKLA_PUSH_GATEWAY ROOKLA_PUSH_UNIFIEDPUSH"
for name in $SETTINGS; do
  eval "GIVEN_$name=\${$name:-}"
  unset "$name"
done
if [ -f .env ]; then
  say "Updating the installation in $DIR (settings kept from .env)."
  set -a
  # shellcheck disable=SC1091
  . ./.env
  set +a
fi
PREVIOUS_VERSION=${ROOKLA_VERSION:-}
PREVIOUS_NAME=${ROOKLA_SERVER_NAME:-}
for name in $SETTINGS; do
  eval "given=\$GIVEN_$name"
  # shellcheck disable=SC2154
  if [ -n "$given" ]; then eval "$name=\$given"; fi
done
if [ -n "$PREVIOUS_NAME" ] && [ "$ROOKLA_SERVER_NAME" != "$PREVIOUS_NAME" ]; then
  die "The server name can't be changed ($PREVIOUS_NAME, now given: $ROOKLA_SERVER_NAME): it is part of every user id."
fi
IMAGE_OWNER="${ROOKLA_IMAGE_OWNER:-rookla}"
case "$IMAGE_OWNER" in *[!A-Za-z0-9-]*) die "Not an image owner: $IMAGE_OWNER" ;; esac

# ------------------------------------------------------------- questions

ask ROOKLA_DOMAIN "Domain of this server (DNS must point here), e.g. chat.example.org" ""
[ -n "$ROOKLA_DOMAIN" ] || die "A domain is required (ROOKLA_DOMAIN)."
case "$ROOKLA_DOMAIN" in
  *[!A-Za-z0-9.-]* | .* | *. ) die "Not a domain name: $ROOKLA_DOMAIN" ;;
esac
ask ROOKLA_SERVER_NAME "Server name in user ids (@alice:NAME): this domain, or a shorter one whose DNS also points here (cannot be changed later)" "$ROOKLA_DOMAIN"
case "$ROOKLA_SERVER_NAME" in
  "" | *[!A-Za-z0-9.-]* | .* | *. ) die "Not a domain name: $ROOKLA_SERVER_NAME" ;;
esac
ask ACME_EMAIL "E-mail for Let's Encrypt notices (optional)" ""
case "$ACME_EMAIL" in
  *[!A-Za-z0-9@._+-]*) die "Not an e-mail address: $ACME_EMAIL" ;;
  "" | ?*@?*.?*) ;;
  *) die "Not an e-mail address: $ACME_EMAIL" ;;
esac
ask ROOKLA_ADMIN "Username of the first operator (register it right after setup)" "admin"
case "$ROOKLA_ADMIN" in "" | *[!A-Za-z0-9._-]*) die "Not a username: $ROOKLA_ADMIN" ;; esac
ask ROOKLA_REGISTRATION "Registration: open (anyone can sign up), invite (invite links from operators) or closed" "open"
case "$ROOKLA_REGISTRATION" in open | invite | closed) ;; *) die "Registration must be open, invite or closed." ;; esac
ask ROOKLA_VOICE "Enable voice and video (LiveKit; needs UDP ports 50000-50100 and TCP 7881)? yes/no" "yes"
case "$ROOKLA_VOICE" in yes | no) ;; *) die "Answer yes or no for voice." ;; esac
ask ROOKLA_VERSION "Version to run (latest or e.g. 0.2.0)" "latest"
case "$ROOKLA_VERSION" in "" | *[!A-Za-z0-9.-]*) die "Not a version: $ROOKLA_VERSION" ;; esac

# Push notifications (see docs/PUSH.md); not asked, kept in .env.
ROOKLA_PUSH_GATEWAY="${ROOKLA_PUSH_GATEWAY:-}"
case "$ROOKLA_PUSH_GATEWAY" in "" | off | https://* | http://*) ;; *) die "ROOKLA_PUSH_GATEWAY must be a URL or off." ;; esac
ROOKLA_PUSH_UNIFIEDPUSH="${ROOKLA_PUSH_UNIFIEDPUSH:-on}"
case "$ROOKLA_PUSH_UNIFIEDPUSH" in on | off) ;; *) die "ROOKLA_PUSH_UNIFIEDPUSH must be on or off." ;; esac

if [ -z "${POSTGRES_PASSWORD:-}" ]; then
  # The database keeps the password it was created with: a new one here
  # would lock the server out.
  if volume_exists rookla_pgdata || volume_exists rookla_postgres; then
    die "There is a database, but no POSTGRES_PASSWORD in $DIR/.env. Put that file back from a backup or run again with POSTGRES_PASSWORD=<password>."
  fi
  POSTGRES_PASSWORD=$(secret 24)
fi
LIVEKIT_API_KEY="${LIVEKIT_API_KEY:-rookla}"
LIVEKIT_API_SECRET="${LIVEKIT_API_SECRET:-$(secret 36)}"
if [ "$ROOKLA_VOICE" = yes ]; then
  ROOKLA_LIVEKIT_URL="wss://$ROOKLA_DOMAIN"
  COMPOSE_PROFILES=voice
else
  ROOKLA_LIVEKIT_URL=""
  COMPOSE_PROFILES=""
fi

# Written beside and moved into place: a full disk or an abort must not cost
# the secrets.
umask 077
rm -f .env.new
cat > .env.new <<EOF || die "Couldn't write $DIR/.env.new; the settings are unchanged."
# Rookla settings, written by install.sh. Edit, then: docker compose up -d
ROOKLA_DOMAIN=$ROOKLA_DOMAIN
ROOKLA_SERVER_NAME=$ROOKLA_SERVER_NAME
ACME_EMAIL=$ACME_EMAIL
ROOKLA_ADMIN=$ROOKLA_ADMIN
ROOKLA_REGISTRATION=$ROOKLA_REGISTRATION
ROOKLA_VOICE=$ROOKLA_VOICE
ROOKLA_VERSION=$ROOKLA_VERSION
ROOKLA_IMAGE_OWNER=$IMAGE_OWNER
POSTGRES_PASSWORD=$POSTGRES_PASSWORD
LIVEKIT_API_KEY=$LIVEKIT_API_KEY
LIVEKIT_API_SECRET=$LIVEKIT_API_SECRET
ROOKLA_LIVEKIT_URL=$ROOKLA_LIVEKIT_URL
COMPOSE_PROFILES=$COMPOSE_PROFILES
# Push notifications: gateway URL (e.g. https://push.rookla.org) or off;
# UnifiedPush on/off. See docs/PUSH.md.
ROOKLA_PUSH_GATEWAY=$ROOKLA_PUSH_GATEWAY
ROOKLA_PUSH_UNIFIEDPUSH=$ROOKLA_PUSH_UNIFIEDPUSH
EOF
sync .env.new 2> /dev/null || true
mv -f .env.new .env
umask 022

# ------------------------------------------------------- PostgreSQL 17

# Installations from before PostgreSQL 18 keep the database in the volume
# rookla_postgres; the compose file below uses rookla_pgdata. Without moving
# the data over, the server would start on an empty database. The old
# database is dumped here (by a throwaway PostgreSQL 17 container, server
# stopped) and imported after the new database started; the old volume
# stays untouched.
#
# v0.1.0's installer already switched to rookla_pgdata without moving the
# data, so both volumes may exist. Then the old data is moved over only if
# the new database is empty; if both hold accounts and the new one doesn't
# descend from the old one, ROOKLA_PG17=import (replace the new database
# with the old one) or ROOKLA_PG17=keep (keep the new one) decides. A
# database that can't be read stops the installer instead of counting as
# empty, and a replaced one is always dumped first.
PG_MIGRATION=.pg17-migration
PG_CHECKED=.pg17-checked
# Set once the PostgreSQL 18 database was saved and is being replaced: a
# retry then sees a partial import, which needs no saving.
PG18_REPLACING=.pg18-replacing
PG_DUMP=postgres17.dump
PG17=rookla-pg17-export
ROOKLA_PG17="${ROOKLA_PG17:-}"
case "$ROOKLA_PG17" in "" | import | keep) ;; *) die "ROOKLA_PG17 must be import or keep." ;; esac
# The dump holds the whole database: readable by the owner only (also one
# that an earlier run left with the default permissions).
[ -f "$PG_DUMP" ] && chmod 600 "$PG_DUMP"

pg17_start() {
  docker rm -f "$PG17" > /dev/null 2>&1 || true
  docker run -d --name "$PG17" -v rookla_postgres:/var/lib/postgresql/data postgres:17-alpine > /dev/null \
    || die "Couldn't start PostgreSQL 17 for the old volume rookla_postgres; nothing was changed."
  tries=0
  until docker exec "$PG17" pg_isready -h 127.0.0.1 -U rookla > /dev/null 2>&1; do
    tries=$((tries + 1))
    if [ "$tries" -ge 60 ]; then
      docker rm -f "$PG17" > /dev/null 2>&1 || true
      die "The PostgreSQL 17 database didn't start; nothing was changed."
    fi
    sleep 2
  done
}

pg17_stop() {
  docker rm -f "$PG17" > /dev/null 2>&1 || true
}

# Prints a query's single value from the old database (empty on error).
pg17_value() {
  docker exec "$PG17" psql -U rookla -d rookla -tAc "$1" 2> /dev/null || true
}

# Prints a query's single value from the new database (empty on error).
pg18_value() {
  docker compose exec -T postgres psql -U rookla -d rookla -tAc "$1" 2> /dev/null || true
}

# Prints how many accounts the new database holds: 0 if the server never
# created its tables, empty if it can't be read.
pg18_users() {
  case "$(pg18_value "SELECT to_regclass('public.users') IS NOT NULL")" in
    t) pg18_value "SELECT count(*) FROM users" ;;
    f) echo 0 ;;
  esac
}

pg17_dump() {
  say "Moving the database from PostgreSQL 17 to 18: dumping it to $DIR/$PG_DUMP…"
  # A temporary file left by an interrupted run would keep its permissions.
  rm -f "$PG_DUMP.tmp"
  if ! (umask 077 && docker exec "$PG17" pg_dump -U rookla -Fc rookla > "$PG_DUMP.tmp"); then
    pg17_stop
    rm -f "$PG_DUMP.tmp"
    die "Dumping the PostgreSQL 17 database failed; nothing was changed."
  fi
  pg17_stop
  mv "$PG_DUMP.tmp" "$PG_DUMP"
  # From here on a rerun imports the dump again, even if rookla_pgdata exists.
  : > "$PG_MIGRATION"
}

if [ ! -f "$PG_MIGRATION" ] && [ ! -f "$PG_CHECKED" ] && volume_exists rookla_postgres; then
  # Nothing may write to the database while it is copied.
  [ -f docker-compose.yml ] && { docker compose stop rookla > /dev/null 2>&1 || true; }
  if ! volume_exists rookla_pgdata; then
    [ -f docker-compose.yml ] && { docker compose stop postgres > /dev/null 2>&1 || true; }
    pg17_start
    pg17_dump
  else
    [ -f docker-compose.yml ] || die "Found the volumes rookla_postgres and rookla_pgdata but no docker-compose.yml in $DIR."
    say "Found the databases of PostgreSQL 17 (rookla_postgres) and 18 (rookla_pgdata), checking which one is in use…"
    pg17_start
    old_users=$(pg17_value "SELECT count(*) FROM users")
    old_newest=$(pg17_value "SELECT coalesce(max(id), 0) FROM users")
    case "$old_newest" in '' | *[!0-9]*) old_newest=0 ;; esac
    docker compose up -d postgres > /dev/null 2>&1 || true
    tries=0
    until docker compose exec -T postgres pg_isready -h 127.0.0.1 -U rookla > /dev/null 2>&1; do
      tries=$((tries + 1))
      if [ "$tries" -ge 60 ]; then
        pg17_stop
        die "The PostgreSQL 18 database didn't start; nothing was changed."
      fi
      sleep 2
    done
    new_users=$(pg18_users)
    new_has_old=$(pg18_value "SELECT count(*) FROM users WHERE id = $old_newest")
    docker compose stop postgres > /dev/null 2>&1 || true
    case "$old_users" in '' | *[!0-9]*) pg17_stop; die "Couldn't read the PostgreSQL 17 database in rookla_postgres; nothing was changed." ;; esac
    case "$new_users" in '' | *[!0-9]*) pg17_stop; die "Couldn't read the PostgreSQL 18 database in rookla_pgdata; nothing was changed." ;; esac
    if [ "$ROOKLA_PG17" = import ]; then
      # Asked for: the PostgreSQL 18 database is dumped before it is replaced.
      pg17_dump
    elif [ "$ROOKLA_PG17" = keep ] || [ "$old_users" -eq 0 ] || [ "$new_has_old" = 1 ]; then
      # Nothing in the old one, or the new one already holds its newest
      # account (snowflake ids don't repeat): keeping changes nothing.
      pg17_stop
      say "Keeping the PostgreSQL 18 database. Once everything works, remove the old volume"
      say "(docker volume rm rookla_postgres)."
      : > "$PG_CHECKED"
    elif [ "$new_users" -eq 0 ]; then
      pg17_dump
    else
      pg17_stop
      die "Both databases hold accounts: PostgreSQL 17 (rookla_postgres, $old_users) and 18 (rookla_pgdata, $new_users). Run again with ROOKLA_PG17=import to replace the PostgreSQL 18 database with the old one, or ROOKLA_PG17=keep to keep the PostgreSQL 18 database."
    fi
  fi
fi

# ------------------------------------------------------------- files

cat > docker-compose.yml <<'EOF'
# Written by install.sh; settings live in .env.
name: rookla

services:
  postgres:
    image: postgres:18-alpine
    restart: unless-stopped
    environment:
      POSTGRES_USER: rookla
      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}
      POSTGRES_DB: rookla
    volumes:
      # PostgreSQL 18+ keeps its cluster in a versioned subdirectory
      # (18/docker), so a later major upgrade can run in place.
      - pgdata:/var/lib/postgresql
    healthcheck:
      test: ["CMD", "pg_isready", "-U", "rookla"]
      interval: 5s
      retries: 20
    networks: [internal]

  rookla:
    image: ghcr.io/${ROOKLA_IMAGE_OWNER}/rookla-server:${ROOKLA_VERSION}
    restart: unless-stopped
    environment:
      ROOKLA_SERVER_NAME: ${ROOKLA_SERVER_NAME}
      ROOKLA_PUBLIC_URL: https://${ROOKLA_DOMAIN}
      DATABASE_URL: postgres://rookla:${POSTGRES_PASSWORD}@postgres:5432/rookla
      ROOKLA_REGISTRATION: ${ROOKLA_REGISTRATION}
      ROOKLA_ADMINS: ${ROOKLA_ADMIN}
      # Caddy's fixed address below: rate limits see real client IPs.
      ROOKLA_TRUSTED_PROXY: 172.31.255.10
      ROOKLA_LIVEKIT_URL: ${ROOKLA_LIVEKIT_URL:-}
      ROOKLA_LIVEKIT_API_URL: http://livekit:7880
      ROOKLA_LIVEKIT_API_KEY: ${LIVEKIT_API_KEY}
      ROOKLA_LIVEKIT_API_SECRET: ${LIVEKIT_API_SECRET}
      ROOKLA_PUSH_GATEWAY: ${ROOKLA_PUSH_GATEWAY:-}
      ROOKLA_PUSH_UNIFIEDPUSH: ${ROOKLA_PUSH_UNIFIEDPUSH:-on}
    volumes:
      - data:/data
    depends_on:
      postgres: { condition: service_healthy }
    networks: [internal]

  # Web client, HTTPS certificates and the reverse proxy.
  caddy:
    image: ghcr.io/${ROOKLA_IMAGE_OWNER}/rookla-web:${ROOKLA_VERSION}
    restart: unless-stopped
    ports:
      - "80:80"
      - "443:443"
      - "443:443/udp"
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - ./sites:/etc/caddy/sites:ro
      - ./site:/srv/site:ro
      - caddy-data:/data
      - caddy-config:/config
    depends_on: [rookla]
    networks:
      internal:
        ipv4_address: 172.31.255.10

  livekit:
    image: livekit/livekit-server:v1.14
    profiles: [voice]
    restart: unless-stopped
    command: --config /etc/livekit.yaml
    environment:
      LIVEKIT_KEYS: "${LIVEKIT_API_KEY}: ${LIVEKIT_API_SECRET}"
    volumes:
      - ./livekit.yaml:/etc/livekit.yaml:ro
    ports:
      - "7881:7881"
      - "50000-50100:50000-50100/udp"
    networks: [internal]

volumes:
  pgdata:
  data:
  caddy-data:
  caddy-config:

networks:
  internal:
    # IPv6 too, so that Docker forwards IPv6 clients with their own address
    # (without it, a proxy makes them all appear as one internal address).
    enable_ipv6: true
    ipam:
      config:
        - subnet: 172.31.255.0/24
        - subnet: fd52:6f6f:6b6c:a::/64
EOF

{
  if [ -n "$ACME_EMAIL" ]; then
    printf '{\n\temail %s\n}\n\n' "$ACME_EMAIL"
  fi
  cat <<EOF
$ROOKLA_DOMAIN {
	encode zstd gzip
	header {
		X-Content-Type-Options nosniff
		Referrer-Policy no-referrer
		Strict-Transport-Security "max-age=31536000"
		-Server
	}
	# Rookla API, gateway (WebSocket) and server discovery.
	@rookla path /api/* /.well-known/rookla /health
	handle @rookla {
		reverse_proxy rookla:8080
	}
EOF
  if [ "$ROOKLA_VOICE" = yes ]; then
    cat <<'EOF'
	# LiveKit signalling (voice/video): same domain, its own paths.
	# Not /twirp: LiveKit's admin API is only for the Rookla server.
	@livekit path /rtc /rtc/*
	handle @livekit {
		reverse_proxy livekit:7880
	}
EOF
  fi
  cat <<'EOF'
	# The web client (a single-page app).
	handle {
		root * /srv
		header Content-Security-Policy "default-src 'self'; connect-src 'self' https: wss:; img-src 'self' data: blob: https:; media-src 'self' blob: mediastream: https:; style-src 'self'; script-src 'self' 'wasm-unsafe-eval'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
		@assets path /assets/*
		header @assets Cache-Control "public, max-age=31536000, immutable"
		try_files {path} /index.html
		file_server
	}
}
EOF
  if [ "$ROOKLA_SERVER_NAME" != "$ROOKLA_DOMAIN" ]; then
    cat <<EOF

# The server name: delegates to $ROOKLA_DOMAIN, serves the website.
$ROOKLA_SERVER_NAME {
	encode zstd gzip
	header {
		X-Content-Type-Options nosniff
		Referrer-Policy no-referrer
		Strict-Transport-Security "max-age=31536000"
		-Server
	}
	handle /.well-known/rookla {
		header Content-Type application/json
		header Access-Control-Allow-Origin *
		respond \`{"server_name":"$ROOKLA_SERVER_NAME","delegate_to":"$ROOKLA_DOMAIN"}\` 200
	}
EOF
    if [ -f site/index.html ]; then
      cat <<'EOF'
	handle {
		root * /srv/site
		header Content-Security-Policy "default-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
		try_files {path} {path}/index.html {path}.html
		file_server
	}
}
EOF
    else
      cat <<EOF
	handle {
		redir https://$ROOKLA_DOMAIN{uri}
	}
}
EOF
    fi
  fi
  cat <<'EOF'

# More sites and services (see the comment at the top of install.sh).
import /etc/caddy/sites/*.caddy
EOF
} > Caddyfile # written in place: the container sees this very file

mkdir -p sites site

LIVEKIT_BEFORE=$(cat livekit.yaml 2> /dev/null || true)
cat > livekit.yaml <<EOF
# Written by install.sh. The API key pair comes from LIVEKIT_KEYS (.env).
port: 7880
rtc:
  tcp_port: 7881
  port_range_start: 50000
  port_range_end: 50100
  # Find the public address via STUN (works behind a router with port forwarding).
  use_external_ip: true
logging:
  level: info
webhook:
  # Signs webhooks with this key of the pair.
  api_key: $LIVEKIT_API_KEY
  urls:
    - http://rookla:8080/api/v0/voice/webhook
EOF

# ------------------------------------------------------------- start

if $PULL; then
  say "Pulling images…"
  docker compose pull
fi
if [ -f "$PG_MIGRATION" ]; then
  say "Importing $PG_DUMP into PostgreSQL 18…"
  docker compose up -d --remove-orphans postgres
  # Over TCP: the image's first-start setup runs a socket-only server.
  tries=0
  until docker compose exec -T postgres pg_isready -h 127.0.0.1 -U rookla > /dev/null 2>&1; do
    tries=$((tries + 1))
    [ "$tries" -ge 60 ] && die "PostgreSQL 18 didn't start. Run install.sh again to retry the import."
    sleep 2
  done
  # What the PostgreSQL 18 database held before (ROOKLA_PG17=import) is
  # kept in a dump; not again on a retry, which would see a partial import.
  if [ ! -f "$PG18_REPLACING" ]; then
    replaced_users=$(pg18_users)
    case "$replaced_users" in
      '' | *[!0-9]*) die "Couldn't read the PostgreSQL 18 database; nothing was changed. Run install.sh again to retry the import." ;;
    esac
    if [ "$replaced_users" -gt 0 ]; then
      PG18_DUMP="postgres18-replaced-$(date +%Y%m%d-%H%M%S).dump"
      say "Saving the PostgreSQL 18 database it replaces to $DIR/$PG18_DUMP…"
      rm -f "$PG18_DUMP.tmp"
      if ! (umask 077 && docker compose exec -T postgres pg_dump -U rookla -Fc rookla > "$PG18_DUMP.tmp"); then
        rm -f "$PG18_DUMP.tmp"
        die "Saving the PostgreSQL 18 database failed; nothing was changed."
      fi
      mv "$PG18_DUMP.tmp" "$PG18_DUMP"
    fi
    : > "$PG18_REPLACING"
  fi
  # A fresh database each time, so an interrupted import can be retried.
  docker compose exec -T postgres psql -q -U rookla -d postgres \
    -c "DROP DATABASE IF EXISTS rookla WITH (FORCE)" -c "CREATE DATABASE rookla" \
    || die "Preparing the PostgreSQL 18 database failed. Run install.sh again to retry the import."
  docker compose exec -T postgres pg_restore -U rookla -d rookla --no-owner --exit-on-error < "$PG_DUMP" \
    || die "Importing $PG_DUMP failed. Run install.sh again to retry; the old volume rookla_postgres is unchanged."
  : > "$PG_CHECKED"
  rm -f "$PG_MIGRATION" "$PG18_REPLACING"
  say "Database moved to PostgreSQL 18. Once everything works, remove the old volume"
  say "(docker volume rm rookla_postgres) and $DIR/$PG_DUMP."
fi
docker compose up -d --remove-orphans

# The server runs its database migrations on start; wait until it answers
# (asked from the Caddy container, the server image has no shell) so a
# failed start or migration is reported here instead of going unnoticed.
say "Waiting for the server to start…"
tries=0
until docker compose exec -T caddy wget -q -O /dev/null http://rookla:8080/health > /dev/null 2>&1; do
  tries=$((tries + 1))
  if [ "$tries" -ge 60 ]; then
    say ""
    say "The server didn't become ready within two minutes. Its last log lines:"
    docker compose logs --tail=40 rookla >&2 || true
    if [ -n "$PREVIOUS_VERSION" ] && [ "$PREVIOUS_VERSION" != "$ROOKLA_VERSION" ]; then
      say "To go back to $PREVIOUS_VERSION: restore the backup made before this update (a newer"
      say "version may already have migrated the database), set ROOKLA_VERSION=$PREVIOUS_VERSION"
      say "in $DIR/.env and run 'docker compose up -d' there."
    fi
    die "Rookla isn't running. See 'docker compose logs rookla' in $DIR."
  fi
  sleep 2
done

# `up` only recreates containers whose image or settings changed, not for a
# new Caddyfile or livekit.yaml (restarting LiveKit ends running calls).
docker compose exec -T caddy caddy reload --config /etc/caddy/Caddyfile --adapter caddyfile > /dev/null 2>&1 \
  || say "Warning: Caddy didn't accept its new configuration, see 'docker compose logs caddy' in $DIR."
if [ "$ROOKLA_VOICE" = yes ] && [ "$(cat livekit.yaml)" != "$LIVEKIT_BEFORE" ]; then
  docker compose restart livekit > /dev/null 2>&1 || say "Warning: LiveKit didn't restart, voice may not work."
fi

say ""
say "Rookla is running at https://$ROOKLA_DOMAIN (user ids: @name:$ROOKLA_SERVER_NAME)"
say "  1. First time: create an invite for yourself, the operator:"
say "       cd $DIR && docker compose exec rookla rookla-server invite"
say "     Open the printed link and register the user \"$ROOKLA_ADMIN\". Without such an"
say "     invite nobody can take that name."
if [ "$ROOKLA_REGISTRATION" = invite ]; then
  say "     Invite links for others: admin panel → Invites."
fi
if [ "$ROOKLA_REGISTRATION" = open ]; then
  say "  2. To stop public sign-ups later: set ROOKLA_REGISTRATION=closed in $DIR/.env and run"
  say "     'docker compose up -d' in $DIR."
fi
say ""
say "Back up $DIR/.env, the database and the 'data' volume (signing key!):"
say "see the operator guide. Update: run this script again, or"
say "  cd $DIR && docker compose pull && docker compose up -d"
say "Locked out (forgotten password or lost 2FA)? A reset link:"
say "  cd $DIR && docker compose exec rookla rookla-server reset-password <name> [--disable-2fa]"
if [ "$ROOKLA_VOICE" = yes ]; then
  say "Voice needs 7881/tcp and 50000-50100/udp reachable (router port forwarding at home)."
fi
