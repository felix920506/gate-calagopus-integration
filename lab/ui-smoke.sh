#!/usr/bin/env bash
# Browser click-through of the extension's admin and user pages (Playwright
# in Docker). Run after ext-e2e.sh, which leaves the lab configured.
# Screenshots go to lab/.run/ui/.
set -euo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$LAB/.run/ui" "$LAB/.run/ui-node"
docker run --rm --network host --user "$(id -u):$(id -g)" -e HOME=/tmp \
  -v "$LAB/ui":/ui:ro -v "$LAB/.run/ui":/out -v "$LAB/.run/ui-node":/work -w /work \
  -e SERVER=aa010000-0000-4000-8000-000000000040 -e SHORT=aa010000 \
  mcr.microsoft.com/playwright:v1.49.1-noble \
  bash -c 'test -d node_modules/playwright || npm i --silent playwright@1.49.1 >/dev/null; cp /ui/smoke.mjs . && node smoke.mjs'
