#!/usr/bin/env bash
# Installs the extension archive into a fresh Calagopus heavy-image container
# and builds the panel with it, the same way the panel does when an admin
# uploads the archive (`panel-rs extensions add`, then `extensions apply`).
# Fails if the panel rejects the archive or the frontend or backend does not
# compile. Used by CI on x64 and Arm64; works locally too.
#
#   scripts/ext-build-check.sh [ARCHIVE] [IMAGE]
#     ARCHIVE  default dist/dev_felix920506_gaterouting.c7s.zip (built if missing)
#     IMAGE    default calagopus/panel:heavy
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ARCHIVE="${1:-$ROOT/dist/dev_felix920506_gaterouting.c7s.zip}"
IMAGE="${2:-${PANEL_IMAGE:-calagopus/panel:heavy}}"
C="gcp-ext-check-$$"

[ -f "$ARCHIVE" ] || "$ROOT/scripts/package-extension.py" >/dev/null
# the newest build of the tag, falling back to the local copy when offline
docker pull -q "$IMAGE" >/dev/null 2>&1 || echo "== could not pull $IMAGE; using the local copy"
cleanup() { docker rm -f "$C" >/dev/null 2>&1 || true; }
trap cleanup EXIT

echo "== image $IMAGE ($(docker image inspect -f '{{.Architecture}}' "$IMAGE" 2>/dev/null || echo 'pulling'))"
docker run -d --name "$C" -e APP_ENCRYPTION_KEY=build-check --entrypoint sleep "$IMAGE" infinity >/dev/null
docker cp "$ARCHIVE" "$C:/tmp/ext.c7s.zip"
docker exec "$C" panel-rs version | sed -n 1p   # sed reads it all: no SIGPIPE under pipefail

echo "== inspect"
docker exec "$C" panel-rs extensions inspect /tmp/ext.c7s.zip
echo "== add"
docker exec -w /app/repo "$C" panel-rs extensions add /tmp/ext.c7s.zip
echo "== apply (frontend and backend build)"
docker exec -w /app/repo -e NODE_OPTIONS=--max-old-space-size=4096 "$C" \
  env -u DATABASE_URL -u REDIS_URL panel-rs extensions apply --profile balanced --skip-replace-binary
echo "== result"
docker exec -w /app/repo "$C" panel-rs extensions list
docker exec -w /app/repo "$C" sh -c 'bin=$(ls -t target/*/panel-rs | head -1); ls -l "$bin"; "$bin" version'
