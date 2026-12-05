#!/usr/bin/env bash
# Lab driver for the Gate × Calagopus prototype.
#
#   ./lab.sh build            build binaries (in Docker) into .run/bin
#   ./lab.sh up               reset gateway configs, start lab, seed panel DB + DNS
#   ./lab.sh down             stop the lab (panel stack is left running)
#   ./lab.sh gatectl ARGS...  run gatectl in the lab
#   ./lab.sh ping ARGS...     run mcping from the player container
#   ./lab.sh dns              dump cf-mock records
#   ./lab.sh seed-dns JSON    add a record to cf-mock (zone_id, name, type, content, comment)
#   ./lab.sh e2e              run the end-to-end scenario (see e2e.sh)
#   ./lab.sh ext              package the extension and install it in the panel
#                             (the heavy image compiles it on restart)
set -euo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$LAB/.." && pwd)"
cd "$LAB"

compose() { docker compose -f "$LAB/compose.yml" "$@"; }
panel() { docker compose -f "$LAB/panel/compose.yml" "$@"; }
# add a record to cf-mock directly (as an operator or another tool would)
seed() { compose exec -T gatectl bash -c "exec 3<>/dev/tcp/10.50.0.5/8787 && printf 'POST /_mock/records HTTP/1.0\r\nContent-Type: application/json\r\nContent-Length: %s\r\n\r\n%s' \"\${#1}\" \"\$1\" >&3 && cat <&3 >/dev/null" _ "$1"; }

cmd="${1:-}"; shift || true
case "$cmd" in
  build)
    "$ROOT/scripts/cargo.sh" build --release --workspace
    mkdir -p .run/bin
    docker run --rm -v gcp-cargo-target:/target -v "$LAB/.run/bin":/out -u "$(id -u):$(id -g)" debian:bookworm-slim \
      sh -c 'cp --remove-destination /target/release/gatectl /target/release/cf-mock /target/release/mc-echo /target/release/mcping /out/'
    ls -la .run/bin
    ;;
  up)
    panel up -d
    until panel exec -T db pg_isready -U panel >/dev/null 2>&1; do sleep 1; done
    # wait until the panel has created its schema
    until panel exec -T db psql -U panel -d panel -tAc "select to_regclass('public.server_allocations')" | grep -q server_allocations; do sleep 2; done
    panel exec -T db psql -q -U panel -d panel -v ON_ERROR_STOP=1 < seed.sql
    compose down --remove-orphans >/dev/null 2>&1 || true
    rm -rf .run/gates .run/caddy-enabled .run/lan && mkdir -p .run/gates .run/caddy-enabled .run/lan/gw-in-1
    for f in gates/*.yml; do n=$(basename "$f" .yml); mkdir -p ".run/gates/$n"; cp "$f" ".run/gates/$n/config.yml"; done
    compose up -d
    # the panel (and so the extension) reaches gateway APIs and cf-mock on mgmt
    docker network connect --ip 10.50.0.3 gcp-lab_mgmt gcp-panel-web-1 2>/dev/null || true
    # operator-managed edge records (D8): the panel never touches these
    for i in 1 2; do
      until compose exec -T player true 2>/dev/null; do sleep 1; done
    done
    until compose exec -T gatectl bash -c 'exec 3<>/dev/tcp/10.50.0.5/8787' 2>/dev/null; do sleep 1; done
    seed '{"zone_id":"zone-example","name":"edge-eu.play.example.com","type":"A","content":"10.10.0.11","comment":"operator"}'
    seed '{"zone_id":"zone-example","name":"edge-eu.play.example.com","type":"A","content":"10.10.0.12","comment":"operator"}'
    seed '{"zone_id":"zone-example","name":"edge-ams.play.example.com","type":"A","content":"10.10.0.13","comment":"operator"}'
    for g in gw-in-2:10.50.0.12:8080 gw-in-3:10.50.0.13:8080 gw-fra-a:10.50.0.21:8080 gw-fra-b:10.50.0.22:8080 gw-in-1:10.50.0.11:8443; do
      ip=${g#*:}; ip=${ip%:*}; port=${g##*:}
      until compose exec -T gatectl bash -c "exec 3<>/dev/tcp/$ip/$port" 2>/dev/null; do sleep 1; done
    done
    echo "lab is up"
    ;;
  down)
    compose down --remove-orphans
    ;;
  gatectl)
    compose exec -T gatectl /opt/bin/gatectl "$@"
    ;;
  ping)
    compose exec -T player /opt/bin/mcping "$@"
    ;;
  seed-dns)
    seed "$1"
    ;;
  dns)
    compose exec -T gatectl bash -c 'exec 3<>/dev/tcp/10.50.0.5/8787 && printf "GET /_mock/records HTTP/1.0\r\n\r\n" >&3 && sed "1,/^\r$/d" <&3'
    echo
    ;;
  e2e)
    exec "$LAB/e2e.sh"
    ;;
  ext)
    "$ROOT/scripts/package-extension.py" >/dev/null
    mkdir -p panel/build/extensions
    # the unversioned local build only: two archives of one extension conflict
    rm -f panel/build/extensions/*.c7s.zip
    cp "$ROOT"/dist/dev_felix920506_gaterouting.c7s.zip panel/build/extensions/
    since=$(date -u +%Y-%m-%dT%H:%M:%SZ)
    panel up -d
    panel restart web
    echo "waiting for the panel to compile the extension and restart onto it (a few minutes)..."
    # The supervisor logs its decision first: a cached binary, or
    # "FallbackAndBuild" (serve the old binary, build, then restart onto it).
    # (logs are captured first: with pipefail, `docker logs | grep -q` fails
    # whenever grep exits before docker logs has written everything)
    logs() { local l; l=$(docker logs --since "$since" gcp-panel-web-1 2>&1); printf '%s\n' "$l"; }
    has() { local l; l=$(logs); [[ "$l" == *"$1"* ]]; }
    fail_if_broken() {
      local l; l=$(logs)
      if grep -qiE "build failed|failed to start" <<<"$l"; then tail -40 <<<"$l"; exit 1; fi
    }
    until has "cache key"; do fail_if_broken; sleep 2; done
    decision=$(logs | grep "cache key" | tail -1)
    if [[ "$decision" == *FallbackAndBuild* ]]; then
      until has "restarting the panel onto"; do fail_if_broken; sleep 5; done
      until logs | sed -n '/restarting the panel onto/,$p' | grep "database migrations complete" >/dev/null; do fail_if_broken; sleep 2; done
    else
      until has "database migrations complete"; do fail_if_broken; sleep 2; done
    fi
    until curl -fs -o /dev/null http://127.0.0.1:18000/api/settings; do sleep 2; done
    docker network connect --ip 10.50.0.3 gcp-lab_mgmt gcp-panel-web-1 2>/dev/null || true
    echo "extension installed"
    ;;
  *)
    sed -n '2,10p' "$0"; exit 1
    ;;
esac
