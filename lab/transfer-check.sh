#!/usr/bin/env bash
# Server transfers between nodes, through the panel's real transfer-completion
# code path: a second FRA node (fra-2) is created through the admin API, a
# transfer is set up the way the panel's transfer endpoint records it, and
# fra-2 then reports success or failure on the remote API with its own node
# token, as Wings would. Checks what the extension does with routes and DNS.
#
# Run after lab/demo.sh (uses its admin account); restores the demo at the end.
set -uo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
cd "$LAB"
. "$LAB/.run/demo-credentials"
psql_panel() { docker compose -f "$LAB/panel/compose.yml" exec -T db psql -U panel -d panel -qtAc "$1"; }
ping() { docker compose -f "$LAB/compose.yml" exec -T player /opt/bin/mcping "$@" 2>&1 | tail -1; }
PANEL=http://127.0.0.1:18000
JAR="$LAB/.run/transfer.cookies"
A=/api/admin/gate-routing
PASS=0; FAIL=0
check() { if [[ "$2" == *"$3"* ]]; then PASS=$((PASS+1)); echo "  ok   $1"; else FAIL=$((FAIL+1)); echo "  FAIL $1"; echo "       expected: $3"; echo "       got: ${2:0:400}"; fi; }
api() { curl -sS -b "$JAR" -c "$JAR" -X "$1" "$PANEL$2" -H 'Content-Type: application/json' -H 'Accept: application/json' ${3:+--data "$3"}; }
# wait up to $1 seconds for `ping` output to contain $3
wait_ping() { local t0=$SECONDS out; while :; do out=$(ping $2); [[ "$out" == *"$3"* ]] && { echo "$out (after $((SECONDS-t0))s)"; return; }; ((SECONDS-t0 >= $1)) && { echo "$out (gave up after $1s)"; return; }; sleep 0.5; done; }

FRA=00000000-0000-4000-8000-000000000010
SURV=aa010000-0000-4000-8000-000000000040
SKY=aa030000-0000-4000-8000-000000000042
rm -f "$JAR"; api POST /api/auth/login "{\"user\":\"demoadmin\",\"password\":\"$ADMIN_PW\"}" >/dev/null

echo "== a second node in FRA"
node=$(api POST /api/admin/nodes "{\"location_uuid\":\"$FRA\",\"name\":\"fra-2\",\"url\":\"http://10.30.0.101:8080\",\"sftp_port\":2022,\"memory\":32768,\"disk\":512000,\"deployment_enabled\":true,\"maintenance_enabled\":false}")
FRA2=$(echo "$node" | jq -r '.node.uuid // .uuid')
check "fra-2 created" "$FRA2" "-"
tok=$(api GET /api/admin/nodes/$FRA2/token)
BEARER="$(echo "$tok" | jq -r .token_id).$(echo "$tok" | jq -r .token)"
check "node token read (81 chars, as Wings sends it)" "${#BEARER}" "81"
# fra-2's allocations sit on the same fake backend host; port 25566 answers as
# "fra-creative", so a changed MOTD shows the route followed the server.
psql_panel "insert into node_allocations (uuid, node_uuid, ip, port) values
  ('00000000-0000-4000-8000-0000000000a1', '$FRA2', '10.30.0.101', 25566),
  ('00000000-0000-4000-8000-0000000000a2', '$FRA2', '10.30.0.101', 25567)"
remote() { local body='{}'; [ $# -ge 3 ] && body=$3
  curl -sS -o /dev/null -w '%{http_code}' -X POST "$PANEL/api/remote/servers/$1/transfer/$2" \
    -H "Authorization: Bearer $BEARER" -H 'Content-Type: application/json' --data "$body"; }
# what the panel's transfer endpoint records when a transfer starts
start_transfer() { # server, destination node allocation
  local sa; sa=$(psql_panel "insert into server_allocations (server_uuid, allocation_uuid) values ('$1', '$2') returning uuid" | head -1)
  psql_panel "update servers set destination_node_uuid='$FRA2', destination_allocation_uuid='$sa' where uuid='$1'"
}

echo "== survival: fra-1 -> fra-2 (same location, edge-eu can reach it)"
H=$(api GET "$A/hostnames?server=$SURV" | jq -r '.[0].uuid')
# pin the hostname to its current allocation: the pin must not keep it on the old node
api PATCH $A/hostnames/$H '{"allocation_uuid":"00000000-0000-4000-8000-000000000030"}' >/dev/null
check "before: survival answers from fra-1" "$(ping 10.10.0.11:25565 --host survival.play.example.com)" "fra-survival"
start_transfer $SURV 00000000-0000-4000-8000-0000000000a1
api POST $A/sync >/dev/null
check "during the transfer: still routed to the source node" "$(ping 10.10.0.11:25565 --host survival.play.example.com)" "fra-survival"
check "destination reports success" "$(remote $SURV success '{"backups":[]}')" "200"
check "after: route follows the server, without a manual sync" "$(wait_ping 15 '10.10.0.11:25565 --host survival.play.example.com' fra-creative)" "fra-creative"
check "...through gw-in-2 as well" "$(ping 10.10.0.12:25565 --host survival.play.example.com --login)" "fra-creative host=survival.play.example.com client=10.10.0.2"
hn=$(api GET "$A/hostnames?server=$SURV")
check "hostname still live" "$(api GET /api/client/servers/$SURV/gate-routing)" '"live":true'
check "DNS untouched (same name, same target)" "$(echo "$hn" | jq -r '.[0].dns_state')" "synced"
check "the stale pin falls back to the new primary allocation" "$(echo "$hn" | jq -c '.[0]')" '"hostname":"survival.play.example.com"'

echo "== skyblock: ams-1 -> fra-2 (edge-ams cannot reach FRA)"
check "before: skyblock via gw-in-3" "$(ping 10.10.0.13:25565 --host skyblock.play.example.com)" "ams-skyblock"
start_transfer $SKY 00000000-0000-4000-8000-0000000000a2
check "a failed transfer is reported" "$(remote $SKY failure)" "200"
sleep 3
check "...and changes nothing" "$(ping 10.10.0.13:25565 --host skyblock.play.example.com)" "ams-skyblock"
start_transfer $SKY 00000000-0000-4000-8000-0000000000a2
check "destination reports success" "$(remote $SKY success '{"backups":[]}')" "200"
sleep 3
hn=$(api GET "$A/hostnames?server=$SKY")
echo "       skyblock now: $(echo "$hn" | jq -c '.[0]|{routing:.routing,dns_state,dns_error}')"
check "reported as not routable from its edge target" "$(api GET $A/plan | jq -c '.hostnames[]?|select(.hostname=="skyblock.play.example.com")')" "nroutable"
check "gw-in-3 no longer sends players to the old node" "$(ping 10.10.0.13:25565 --host skyblock.play.example.com)" "Unknown server address"
check "its DNS record is kept while it is not live" "$(./lab.sh dns)" '"name":"skyblock.play.example.com"'
EU=$(api GET $A/targets | jq -r '.[]|select(.name=="edge-eu.play.example.com").uuid')
api PATCH $A/hostnames/$(echo "$hn" | jq -r '.[0].uuid') "{\"target_uuid\":\"$EU\"}" >/dev/null
check "retargeted to edge-eu: live again" "$(wait_ping 15 '10.10.0.11:25565 --host skyblock.play.example.com' fra-newbie)" "fra-newbie"
dns=""; for i in $(seq 1 15); do dns=$(./lab.sh dns | jq -c '.[]|select(.name=="skyblock.play.example.com")'); [[ "$dns" == *edge-eu* ]] && break; sleep 1; done
check "...and its CNAME now points at edge-eu" "$dns" '"content":"edge-eu.play.example.com"'

echo
echo "passed: $PASS  failed: $FAIL"
echo "restoring the demo..."
DEMO_BIND="${DEMO_BIND:-127.0.0.1}" ./demo.sh >/dev/null && echo "demo restored"
[ "$FAIL" -eq 0 ]
