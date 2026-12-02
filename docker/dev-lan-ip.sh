#!/bin/sh
# Writes this machine's LAN address to .env as ROOKLA_DEV_LAN_IP, so the
# dev LiveKit announces it for media (Firefox ignores 127.0.0.1).
# Usage: docker/dev-lan-ip.sh [address]; then `docker compose up -d livekit`.
set -eu

cd "$(dirname "$0")/.."

ip="${1:-}"
if [ -z "$ip" ]; then
  # The source address of the default route.
  if command -v ip >/dev/null 2>&1; then
    ip=$(ip -4 route get 1.1.1.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p' | head -n 1)
  elif command -v route >/dev/null 2>&1 && command -v ipconfig >/dev/null 2>&1; then
    # macOS
    iface=$(route -n get default 2>/dev/null | awk '/interface:/ {print $2}')
    ip=$(ipconfig getifaddr "$iface" 2>/dev/null || true)
  fi
fi
if [ -z "$ip" ]; then
  echo "Could not find the LAN address; pass it as an argument." >&2
  exit 1
fi

touch .env
grep -v '^ROOKLA_DEV_LAN_IP=' .env > .env.tmp || true
echo "ROOKLA_DEV_LAN_IP=$ip" >> .env.tmp
mv .env.tmp .env
echo "ROOKLA_DEV_LAN_IP=$ip written to .env; restart LiveKit: docker compose up -d livekit"
