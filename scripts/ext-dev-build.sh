#!/usr/bin/env bash
# Dev loop: compile the panel with the extension inside a container made from
# the heavy image (which ships a prebuilt target dir, so only the extension and
# the panel binary rebuild). Usage: scripts/ext-dev-build.sh [frontend]
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
C=gcp-ext-dev
"$ROOT/scripts/package-extension.py" >/dev/null
if ! docker inspect $C >/dev/null 2>&1; then
  docker run -d --name $C -e APP_ENCRYPTION_KEY=dev --entrypoint sleep calagopus/panel:heavy infinity >/dev/null
fi
docker cp "$ROOT/dist/dev_felix920506_gaterouting.c7s.zip" $C:/tmp/ext.c7s.zip
docker exec $C sh -c 'cd /app/repo && rm -rf backend-extensions/dev_felix920506_gaterouting && panel-rs extensions add /tmp/ext.c7s.zip >/dev/null'
if [ "${1:-}" = frontend ] || ! docker exec $C test -f /app/repo/frontend/dist/index.html; then
  docker exec $C sh -c 'cd /app/repo/frontend && pnpm install --no-frozen-lockfile >/dev/null && NODE_OPTIONS=--max-old-space-size=3072 pnpm build:ci 2>&1 | grep -E "error|✓ built" || true'
fi
docker exec $C sh -c 'cd /app/repo && env -u DATABASE_URL -u REDIS_URL CARGO_BUILD_JOBS=4 cargo build --profile heavy-release -p panel-rs 2>&1' \
  | grep -E "^(error|warning)|^ *--> backend-extensions|^ *[0-9]+ \||Finished|could not compile" | grep -v "^warning: .*generated" || true
