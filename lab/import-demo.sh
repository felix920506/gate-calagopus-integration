#!/usr/bin/env bash
# Import demo: load a hand-written "existing" Gate setup plus Cloudflare
# records into the lab, run `gatectl import`, then commit the result and
# switch the gateways to managed.
#
#   ./import-demo.sh scan     reset gateways to legacy/*.yml + legacy DNS, run import
#   ./import-demo.sh commit   merge the import into a config, plan, apply
set -euo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
cd "$LAB"
compose() { docker compose -f "$LAB/compose.yml" "$@"; }
gatectl() { compose exec -T gatectl /opt/bin/gatectl -c "$CFG" "$@"; }
cfmock() { # METHOD PATH [JSON]
  compose exec -T gatectl bash -c 'b="$3"; exec 3<>/dev/tcp/10.50.0.5/8787; printf "%s %s HTTP/1.0\r\nContent-Type: application/json\r\nContent-Length: %s\r\n\r\n%s" "$1" "$2" "${#b}" "$b" >&3; cat <&3 >/dev/null' _ "$1" "$2" "${3:-}"
}
seed() { cfmock POST /_mock/records "{\"zone_id\":\"zone-example\",$1}"; }

# Same topology as gatectl.yaml, no hostnames, every gateway in observe mode.
sed -e '/^hostnames:/,$d' -e 's/mode: managed/mode: observe/' gatectl.yaml > .run/gatectl-import.yaml
echo 'state_file: /lab/.run/import-state.json' >> .run/gatectl-import.yaml

case "${1:-scan}" in
  scan)
    CFG=/lab/.run/gatectl-import.yaml
    # also empties the extension's tables, so it does not manage the gateways
    ./lab.sh up >/dev/null
    rm -f .run/import-state.json
    for f in legacy/*.yml; do n=$(basename "$f" .yml); cp "$f" ".run/gates/$n/config.yml"; done
    compose restart gw-in-1 gw-in-2 gw-in-3 gw-fra-a gw-fra-b >/dev/null 2>&1
    sleep 3
    cfmock DELETE /_mock/records
    seed '"name":"edge-eu.play.example.com","type":"A","content":"10.10.0.11","comment":"operator"'
    seed '"name":"edge-eu.play.example.com","type":"A","content":"10.10.0.12","comment":"operator"'
    seed '"name":"edge-ams.play.example.com","type":"A","content":"10.10.0.13","comment":"operator"'
    # existing hostname records, as an operator might have created them by hand
    seed '"name":"survival.play.example.com","type":"A","content":"10.10.0.11"'
    seed '"name":"survival.play.example.com","type":"A","content":"10.10.0.12"'
    seed '"name":"creative.play.example.com","type":"CNAME","content":"edge-eu.play.example.com"'
    seed '"name":"skyblock.play.example.com","type":"CNAME","content":"edge-ams.play.example.com"'
    seed '"name":"sky.play.example.com","type":"A","content":"198.51.100.9"'
    echo "== gatectl import"
    gatectl import --write /lab/.run/import-fragment.yaml || { echo "(re-running with --force for the demo)"; gatectl import --write /lab/.run/import-fragment.yaml --force >/dev/null; }
    ;;
  commit)
    CFG=/lab/.run/gatectl-imported.yaml
    { sed 's/mode: observe/mode: managed/' .run/gatectl-import.yaml; cat .run/import-fragment.yaml; } > .run/gatectl-imported.yaml
    echo "== plan (gateways now managed)"
    gatectl plan
    echo "== apply"
    gatectl apply
    ;;
esac
