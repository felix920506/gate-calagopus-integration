#!/usr/bin/env bash
# End-to-end checks for the Calagopus extension: configures the lab topology
# through the extension's admin API (the same network gatectl.yaml describes),
# then checks routing, DNS, the pending queue, limits and the user API.
#
# Needs the extension installed in the lab panel (./lab.sh ext).
set -uo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
cd "$LAB"
compose() { docker compose -f "$LAB/compose.yml" "$@"; }
psql_panel() { docker compose -f "$LAB/panel/compose.yml" exec -T db psql -U panel -d panel -qtAc "$1"; }
ping() { compose exec -T player /opt/bin/mcping "$@" 2>&1; }
PANEL=http://127.0.0.1:18000
JAR="$LAB/.run/ext-e2e.cookies"
A=/api/admin/gate-routing

PASS=0; FAIL=0
check() { # name, haystack, needle
  if [[ "$2" == *"$3"* ]]; then PASS=$((PASS+1)); echo "  ok   $1"; else FAIL=$((FAIL+1)); echo "  FAIL $1"; echo "       expected to contain: $3"; echo "       got: ${2:0:500}"; fi
}
check_not() {
  if [[ "$2" != *"$3"* ]]; then PASS=$((PASS+1)); echo "  ok   $1"; else FAIL=$((FAIL+1)); echo "  FAIL $1 (unexpected: $3)"; echo "       got: ${2:0:500}"; fi
}
# api METHOD PATH [JSON] -> body (with HTTP status appended as "\nHTTP <code>")
api() {
  curl -sS -b "$JAR" -c "$JAR" -X "$1" "$PANEL$2" -H 'Content-Type: application/json' -H 'Accept: application/json' \
    ${3:+--data "$3"} -w '\nHTTP %{http_code}'
}
body() { api "$@" | sed '$d'; }
jqr() { jq -r "$1"; }

echo "== reset lab"
./lab.sh up >/dev/null 2>&1 || { echo "lab up failed"; exit 1; }
mkdir -p .run && rm -f "$JAR"
# the seed reset the extension's settings rows; restart so the panel drops
# its cached copy (it would otherwise write the old values back)
docker restart gcp-panel-web-1 >/dev/null
sleep 3; until curl -fs -o /dev/null $PANEL/api/settings; do sleep 2; done
psql_panel "update servers set suspended=false"
docker exec gcp-panel-web-1 panel-rs users create --username labadmin --email labadmin@example.invalid \
  --name-first Lab --name-last Admin --password 'lab-admin-password' --admin true >/dev/null 2>&1 || true
login=$(api POST /api/auth/login '{"user":"labadmin","password":"lab-admin-password"}')
check "admin login" "$login" "HTTP 200"
st=$(api GET $A/status)
check "extension routes are mounted" "$st" "HTTP 200"
check "fresh install is unconfigured" "$st" '"setup_state":"unconfigured"'

echo "== settings"
r=$(api PUT $A/settings '{"cloudflare_api_token":"lab-cf-token","general":{"cloudflare_api_base":"http://10.50.0.5:8787/client/v4","hostname_grace_minutes":0,"sync_interval_secs":5,"persist":true,"setup_state":"x","render":{"reserved_names":["panel.example.com"]}}}')
check "settings saved" "$r" "HTTP 200"
check "token stored (not returned)" "$(body GET $A/settings)" '"has_cloudflare_api_token":true'

echo "== gateways"
FRA=00000000-0000-4000-8000-000000000010
AMS=00000000-0000-4000-8000-000000000011
gw() { body POST $A/gateways "$1" | jqr .uuid; }
IN1=$(gw '{"name":"gw-in-1","api_url":"http://10.50.0.11:8443","api_token":"lab-token-gw-in-1","upstream_address":"10.20.0.11:25565","egress_ips":["10.20.0.11"],"reach_mode":"none"}')
IN2=$(gw '{"name":"gw-in-2","api_url":"http://10.50.0.12:8080","upstream_address":"10.20.0.12:25565","egress_ips":["10.20.0.12"],"reach_mode":"none"}')
IN3=$(gw "{\"name\":\"gw-in-3\",\"api_url\":\"http://10.50.0.13:8080\",\"upstream_address\":\"10.40.0.13:25565\",\"egress_ips\":[\"10.40.0.13\"],\"reach_mode\":\"some\",\"reach_locations\":[\"$AMS\"]}")
FA=$(gw "{\"name\":\"gw-fra-a\",\"api_url\":\"http://10.50.0.21:8080\",\"upstream_address\":\"10.20.0.21:25565\",\"egress_ips\":[\"10.30.0.21\"],\"reach_mode\":\"some\",\"reach_locations\":[\"$FRA\"]}")
FB=$(gw "{\"name\":\"gw-fra-b\",\"api_url\":\"http://10.50.0.22:8080\",\"upstream_address\":\"10.20.0.22:25565\",\"egress_ips\":[\"10.30.0.22\"],\"reach_mode\":\"some\",\"reach_locations\":[\"$FRA\"]}")
gws=$(body GET $A/gateways)
check "five gateways registered" "$(echo "$gws" | jq length)" "5"
check "gw-in-1 probed through its token-protected API" "$(echo "$gws" | jq -c '.[]|select(.name=="gw-in-1").detected')" '"inbound_mode":"direct"'
check "gw-fra-a detected as PROXY-mode" "$(echo "$gws" | jq -c '.[]|select(.name=="gw-fra-a").detected')" '"inbound_mode":"proxy"'
check "token is not exposed" "$gws" '"has_token":true'
check_not "...and not its ciphertext" "$gws" 'api_token'
check "new gateways start in observe mode" "$(echo "$gws" | jq -r '[.[].mode]|unique|join(",")')" "observe"

echo "== graph"
bad=$(api PUT $A/links "[{\"from_gateway\":\"$IN1\",\"to_gateway\":\"$IN3\",\"priority\":0}]")
check "link into a direct gateway is refused" "$bad" "HTTP 400"
check "...with the D14 reason" "$bad" "D14"
check "refused links were rolled back" "$(body GET $A/links)" "[]"
r=$(api PUT $A/links "[{\"from_gateway\":\"$IN1\",\"to_gateway\":\"$FA\",\"priority\":0},{\"from_gateway\":\"$IN1\",\"to_gateway\":\"$FB\",\"priority\":1},{\"from_gateway\":\"$IN2\",\"to_gateway\":\"$FA\",\"priority\":1},{\"from_gateway\":\"$IN2\",\"to_gateway\":\"$FB\",\"priority\":0}]")
check "lab links saved" "$r" "HTTP 200"
EU=$(body POST $A/targets "{\"name\":\"edge-eu.play.example.com\",\"gateways\":[\"$IN1\",\"$IN2\"]}" | jqr .uuid)
AMST=$(body POST $A/targets "{\"name\":\"edge-ams.play.example.com\",\"gateways\":[\"$IN3\"]}" | jqr .uuid)
z=$(api POST $A/zones "{\"name\":\"play.example.com\",\"default_target_uuid\":\"$EU\",\"is_default\":true}")
check "zone id looked up through the Cloudflare API" "$z" '"cf_zone_id":"zone-example"'

echo "== setup from scratch (D10)"
check "scratch queues every existing server" "$(body POST $A/setup/scratch)" '"queued":5'
pend=$(body GET $A/pending)
check "pending servers get no deadline (wait for an admin)" "$(echo "$pend" | jq -r '[.[].deadline]|unique|join(",")')" ""
check "generation preview uses the short id" "$pend" '"would_generate":"0a050000.play.example.com"'

echo "== hostnames"
SURV=aa010000-0000-4000-8000-000000000040; CREA=aa020000-0000-4000-8000-000000000041
SKY=aa030000-0000-4000-8000-000000000042; BROK=aa040000-0000-4000-8000-000000000043; NEWB=aa050000-0000-4000-8000-000000000044
r=$(api POST $A/hostnames "{\"server\":\"$SURV\",\"hostname\":\"Survival.Play.Example.com\",\"route_overrides\":{\"proxyProtocol\":true}}")
check "admin assigns a hostname (normalized)" "$r" "HTTP 200"
check "default zone target applied" "$(body GET "$A/hostnames?server=$SURV")" '"target":"edge-eu.play.example.com"'
r=$(api POST $A/hostnames "{\"server\":\"$SURV\",\"hostname\":\"survival2.play.example.com\"}")
check "second hostname refused by the default limit of 1 (D6)" "$r" "HTTP 400"
check "...naming the limit" "$r" "1 of 1"
api PUT $A/servers/$SURV/limit '{"limit":2}' >/dev/null
r=$(api POST $A/hostnames "{\"server\":\"$SURV\",\"hostname\":\"survival2.play.example.com\"}")
check "allowed after an admin raises the limit" "$r" "HTTP 200"
S2=$(echo "$r" | sed '$d' | jqr .uuid)
check "limit visible as feature_limits.hostnames" "$(psql_panel "select gate_hostname_limit from servers where uuid='$SURV'")" "2"
check "reserved names are refused" "$(api POST $A/hostnames "{\"server\":\"$CREA\",\"hostname\":\"panel.example.com\"}")" "HTTP 400"
check "duplicate hostnames are refused" "$(api POST $A/hostnames "{\"server\":\"$CREA\",\"hostname\":\"survival.play.example.com\"}")" "already assigned"
api POST $A/hostnames "{\"server\":\"$CREA\",\"hostname\":\"creative.play.example.com\"}" >/dev/null
api POST $A/hostnames "{\"server\":\"$SKY\",\"hostname\":\"skyblock.play.example.com\",\"target_uuid\":\"$AMST\"}" >/dev/null
api POST $A/hostnames "{\"server\":\"$BROK\",\"hostname\":\"broken.play.example.com\",\"target_uuid\":\"$AMST\"}" >/dev/null
check "pending entry cleared when assigned" "$(body GET $A/pending | jq -r '[.[].server_name]|join(",")')" "newbie"
check "generate from the pending queue" "$(api POST $A/pending/$NEWB/generate)" "HTTP 200"
check "generated name is <uuid_short>.<default zone>" "$(body GET "$A/hostnames?server=$NEWB")" '"hostname":"0a050000.play.example.com"'
check "queue is empty" "$(body GET $A/pending)" "[]"

echo "== server types (D16)"
RUSTS=aa060000-0000-4000-8000-000000000045; BEDR=aa070000-0000-4000-8000-000000000046
PAPER=00000000-0000-4000-8000-000000000003; RUSTE=00000000-0000-4000-8000-000000000006
eggs=$(body GET $A/eggs)
check "Paper egg detected as Java" "$(echo "$eggs" | jq -c '.[]|select(.name=="Paper").detected')" '"routing":"route","reason":"egg feature \"eula\""'
check "Bedrock egg excluded" "$(echo "$eggs" | jq -c '.[]|select(.name=="Vanilla Bedrock").detected')" '"routing":"exclude","reason":"Bedrock edition'
check "Rust egg excluded" "$(echo "$eggs" | jq -c '.[]|select(.name=="Rust").detected.routing')" '"exclude"'
check "scratch did not queue rust-pvp or bedrock" "$(psql_panel "select count(*) from gate_pending_hostnames where server_uuid in ('$RUSTS','$BEDR')")" "0"
r=$(api POST $A/hostnames "{\"server\":\"$RUSTS\",\"hostname\":\"rust.play.example.com\"}")
check "assigning a hostname to a Rust server is refused" "$r" "HTTP 400"
check "...saying why" "$r" "excluded from hostname routing (no sign of a Minecraft Java server"
check "user API: Rust server is not routed" "$(body GET /api/client/servers/$RUSTS/gate-routing)" '"routed":false'
check "admin server list carries the decision" "$(body GET "$A/servers?search=$BEDR" | jq -c '.[0].routing')" '"routing":"exclude","source":"detected"'
r=$(body PUT $A/servers/$RUSTS/routing '{"routing":"route"}')
check "server override to route queues it (no deadline)" "$r" '"queued":1'
check "...it shows in the pending queue" "$(body GET $A/pending | jq -r '.[].server_name')" "rust-pvp"
check "...and can be assigned now" "$(api POST $A/hostnames "{\"server\":\"$RUSTS\",\"hostname\":\"rust.play.example.com\"}")" "HTTP 200"
RH=$(body GET "$A/hostnames?server=$RUSTS" | jqr '.[0].uuid')
r=$(body PUT $A/servers/$RUSTS/routing '{"routing":null}')
check "back to automatic: excluded again" "$(echo "$r" | jq -c .routing)" '"routing":"exclude"'
check "...its hostname stays, flagged" "$(body GET "$A/hostnames?server=$RUSTS" | jq -c '.[0]|{hostname,server_excluded}')" '{"hostname":"rust.play.example.com","server_excluded":true}'
api DELETE $A/hostnames/$RH >/dev/null
r=$(body PUT $A/eggs/$RUSTE/routing '{"routing":"route"}')
check "egg override routes every server on the egg" "$r" '"queued":1'
r=$(body PUT $A/eggs/$RUSTE/routing '{"routing":"auto"}')
check "...and back to automatic dequeues them" "$r" '"dequeued":1'
check "unknown routing value refused" "$(api PUT $A/eggs/$RUSTE/routing '{"routing":"maybe"}')" "HTTP 400"
r=$(api PATCH /api/admin/servers/$BEDR "{\"egg_uuid\":\"$PAPER\"}")
check "changing bedrock's egg to Paper (panel API)" "$r" "HTTP 200"
check "...queues it for a hostname" "$(body GET $A/pending | jq -r '.[].server_name')" "bedrock"
api PATCH /api/admin/servers/$BEDR '{"egg_uuid":"00000000-0000-4000-8000-000000000005"}' >/dev/null
check "...and changing it back dequeues it" "$(body GET $A/pending)" "[]"

echo "== observe mode writes nothing"
s=$(body POST $A/sync)
check "observe gateways are only compared" "$s" '"action":"observe: differs (not applied)"'
check "no DNS while no ingress is managed" "$(./lab.sh dns)" '"name":"edge-eu.play.example.com"'
check_not "...no hostname records yet" "$(./lab.sh dns)" 'calagopus-gate:'
diff=$(body GET $A/gateways/$IN1/diff)
check "diff shows the routes gw-in-1 would get" "$diff" '"survival.play.example.com"'

echo "== manage"
# a route the panel does not know about, as on a hand-configured gateway
gate_rpc() { docker run --rm --network gcp-lab_mgmt curlimages/curl:8.11.1 -sS -X POST "$1/minekube.gate.v1.GateService/$2" \
  -H 'Content-Type: application/json' -H 'Connect-Protocol-Version: 1' --data "$3"; }
ver=$(gate_rpc http://10.50.0.13:8080 GetConfig '{}' | jq -r .version)
patch='{"config":{"lite":{"routes":[{"host":"legacy.play.example.com","backend":"10.40.0.101:25565"},{"host":"*","backend":"127.0.0.1:1"}]}}}'
gate_rpc http://10.50.0.13:8080 ApplyConfig "$(jq -nc --arg p "$patch" --arg v "$ver" '{mergePatch:$p,ifMatch:$v,persist:false}')" >/dev/null
r=$(api POST $A/gateways/$IN3/mode '{"mode":"managed"}')
check "managing a gateway that would lose unknown routes needs confirmation" "$r" "HTTP 409"
check "...naming them" "$r" "legacy.play.example.com"
check "...and nothing changed" "$(body GET $A/gateways | jq -r '.[]|select(.name=="gw-in-3").mode')" "observe"
check "confirmed switch accepted" "$(api POST $A/gateways/$IN3/mode '{"mode":"managed","confirm_dropped":true}')" "HTTP 200"
for g in $IN1 $IN2 $FA $FB; do api POST $A/gateways/$g/mode '{"mode":"managed"}' >/dev/null; done
s=$(body POST $A/sync)
# the mode switches kick the background pass, which may apply first: then this
# sync finds the routes already there ("unchanged")
applied() { echo "$s" | jq -r --arg g "$1" '.gateways[$g].action|if startswith("applied") or startswith("unchanged") then "applied or unchanged" else . end'; }
check "inner gateways applied" "$(applied gw-fra-a)" "applied or unchanged"
check "ingress gateways applied" "$(applied gw-in-1)" "applied or unchanged"
live=$(echo "$s" | jq -r '.live_hostnames|join(",")')
check "survival live" "$live" "survival.play.example.com"
check "generated hostname live" "$live" "0a050000.play.example.com"
check_not "broken (0.0.0.0 allocation) not live" "$live" "broken.play.example.com"
hn=$(body GET $A/hostnames)
check "DNS synced for survival" "$(echo "$hn" | jq -r '.[]|select(.hostname=="survival.play.example.com").dns_state')" "synced"
check "broken explains why it is pending" "$(echo "$hn" | jq -r '.[]|select(.hostname=="broken.play.example.com").dns_error')" "unroutable"
dns=$(./lab.sh dns)
check "CNAME created, DNS-only, tagged" "$dns" '"name":"creative.play.example.com","proxied":false,"ttl":1,"type":"CNAME"'
check "ownership comment" "$dns" '"comment":"calagopus-gate:'

echo "== routing"
check "survival via gw-in-1 keeps the player IP through 2 hops" "$(ping 10.10.0.11:25565 --host survival.play.example.com --login)" "fra-survival host=survival.play.example.com client=10.10.0.2"
check "creative via gw-in-2" "$(ping 10.10.0.12:25565 --host creative.play.example.com --login)" "fra-creative"
check "generated hostname reaches newbie" "$(ping 10.10.0.11:25565 --host 0a050000.play.example.com --login)" "fra-newbie"
check "skyblock direct via gw-in-3" "$(ping 10.10.0.13:25565 --host skyblock.play.example.com --login)" "ams-skyblock"
check "unknown host: Gate closes the connection, no answer" "$(ping 10.10.0.11:25565 --host nope.play.example.com)" "unexpected end of file"
# an admin's exclusion (not detection) stops routing; the record stays
body PUT $A/servers/$CREA/routing '{"routing":"exclude"}' >/dev/null
s=$(body POST $A/sync)
check "admin exclusion: hostname becomes unroutable" "$(body GET $A/hostnames | jq -r '.[]|select(.hostname=="creative.play.example.com").dns_error')" "excluded from hostname routing by an admin"
check "...its route is gone" "$(ping 10.10.0.12:25565 --host creative.play.example.com)" "unexpected end of file"
check "...its DNS record stays" "$(./lab.sh dns)" '"name":"creative.play.example.com"'
body PUT $A/servers/$CREA/routing '{"routing":null}' >/dev/null
body POST $A/sync >/dev/null
check "...and routes again when the exclusion is lifted" "$(ping 10.10.0.12:25565 --host creative.play.example.com --login)" "fra-creative"

echo "== user view (read-only)"
u=$(body GET /api/client/servers/$SURV/gate-routing)
check "server API lists hostnames with live state" "$u" '"hostname":"survival.play.example.com","live":true'
check "server API reports the limit" "$u" '"limit":2'
check "feature_limits.hostnames on the server API" "$(body GET /api/client/servers/$SURV)" '"hostnames":2'

echo "== panel changes and the background loop"
psql_panel "update servers set suspended=true where name='creative'"
body POST $A/sync >/dev/null
check "suspended server shows the suspended MOTD" "$(ping 10.10.0.11:25565 --host creative.play.example.com)" "suspended"
psql_panel "update servers set suspended=false where name='creative'"
api DELETE $A/hostnames/$S2 >/dev/null
# no manual sync: the delete kicks the background task
gone=""; for i in $(seq 1 20); do gone=$(./lab.sh dns); [[ "$gone" != *survival2.play.example.com* ]] && break; sleep 1; done
check_not "removed hostname's record deleted by the background pass" "$gone" "survival2.play.example.com"
check "creative routable again after unsuspend (background pass)" "$(sleep 7; ping 10.10.0.11:25565 --host creative.play.example.com --login)" "fra-creative"

echo "== import scan of the managed setup"
imp=$(body POST $A/import/scan)
# broken has no live route (its allocation is 0.0.0.0), so 4 of the 5 are found
check "scan classifies the live routes" "$(echo "$imp" | jq -r '.plan.hostnames|length')" "4"
check "nothing blocked" "$(echo "$imp" | jq -r .committable)" "true"

echo "== kept routes: an imported glob and catch-all, removed in the panel"
# stored as an import stores them
psql_panel "insert into gate_static_routes (gateway_uuid, position, route, source) values ('$IN3', 0, '{\"host\":\"*.legacy.play.example.com\",\"backend\":\"10.40.0.101:25565\"}', 'imported')"
psql_panel "insert into gate_catch_alls (gateway_uuid, route) values ('$IN3', '{\"host\":\"*\",\"backend\":\"127.0.0.1:1\",\"fallback\":{\"motd\":\"own catch-all\"}}')"
body POST $A/sync >/dev/null
kept=$(body GET $A/gateways | jq -c '.[]|select(.name=="gw-in-3")|{s:.static_routes,c:.catch_all}')
check "gateway list shows the kept routes" "$kept" '"host":"*.legacy.play.example.com"'
check "...and the catch-all" "$kept" '"own catch-all"'
check "the glob routes" "$(ping 10.10.0.13:25565 --host old.legacy.play.example.com --login)" "ams-skyblock"
check "the operator's catch-all answers" "$(ping 10.10.0.13:25565 --host nope.play.example.com)" "own catch-all"
check "removing the static route" "$(api DELETE $A/gateways/$IN3/static-routes/0)" "HTTP 200"
check "...a second time is a 404" "$(api DELETE $A/gateways/$IN3/static-routes/0)" "HTTP 404"
check "removing the catch-all" "$(api DELETE $A/gateways/$IN3/catch-all)" "HTTP 200"
body POST $A/sync >/dev/null
check "the glob is gone from the gateway" "$(ping 10.10.0.13:25565 --host old.legacy.play.example.com)" "unexpected end of file"
check "...and so is the catch-all" "$(ping 10.10.0.13:25565 --host nope.play.example.com)" "unexpected end of file"
check "skyblock still routes" "$(ping 10.10.0.13:25565 --host skyblock.play.example.com --login)" "ams-skyblock"

echo "== safety: installation tags, secrets, invalid hostnames"
INST=$(body GET $A/settings | jqr .instance_id)
check "installation id is set" "${#INST}" "8"
check "records carry the installation id" "$(./lab.sh dns)" "\"comment\":\"calagopus-gate:$INST:"
./lab.sh seed-dns '{"zone_id":"zone-example","name":"staging.play.example.com","type":"CNAME","content":"edge-eu.play.example.com","comment":"calagopus-gate:staging:00000000-0000-4000-8000-0000000000ff"}'
./lab.sh seed-dns '{"zone_id":"zone-example","name":"taken.play.example.com","type":"CNAME","content":"edge-eu.play.example.com","comment":"calagopus-gate:staging:00000000-0000-4000-8000-0000000000fe"}'
api PUT $A/servers/$CREA/limit '{"limit":3}' >/dev/null
TAKEN=$(body POST $A/hostnames "{\"server\":\"$CREA\",\"hostname\":\"taken.play.example.com\"}" | jqr .uuid)
body POST $A/sync >/dev/null
dns=$(./lab.sh dns)
check "another installation's record is left alone" "$dns" '"name":"staging.play.example.com"'
check "...one at an assigned name is reported as a conflict" "$(body GET "$A/hostnames?server=$CREA" | jq -r '.[]|select(.hostname=="taken.play.example.com").dns_state')" "conflict"
check "...and not taken over" "$dns" 'calagopus-gate:staging:00000000-0000-4000-8000-0000000000fe'
api DELETE $A/hostnames/$TAKEN >/dev/null
check "an edge target's own name cannot be assigned" "$(api POST $A/hostnames "{\"server\":\"$CREA\",\"hostname\":\"edge-eu.play.example.com\"}")" "edge target name"
check "names under an edge target can" "$(api POST $A/hostnames "{\"server\":\"$CREA\",\"hostname\":\"mc.edge-eu.play.example.com\"}")" "HTTP 200"
check "a gateway's URL cannot change without its token" "$(api PATCH $A/gateways/$IN1 '{"api_url":"https://203.0.113.1:8443"}')" "re-enter the API token"
gen=$(body GET $A/settings | jq -c .general)
put_general() { api PUT $A/settings "{\"general\":$1}"; }
check "the Cloudflare API base cannot change without the token" "$(put_general "$(echo "$gen" | jq -c '.cloudflare_api_base="http://203.0.113.1/client/v4"')")" "re-enter the Cloudflare API token"
put_general "$(echo "$gen" | jq -c '.render.reserved_names += ["creative.play.example.com"]')" >/dev/null
s=$(body POST $A/sync)
check "a hostname made invalid by a settings change keeps its route" "$(echo "$s" | jq -c '.gateways["gw-in-1"].kept_invalid')" "creative.play.example.com"
check "...still routes" "$(ping 10.10.0.11:25565 --host creative.play.example.com --login)" "fra-creative"
check "...and keeps its DNS record" "$(./lab.sh dns)" '"name":"creative.play.example.com"'
put_general "$gen" >/dev/null

echo "== permissions"
check "status needs an admin session" "$(curl -sS -o /dev/null -w '%{http_code}' $PANEL$A/status)" "401"

echo "== control channels (D15)"
check "plain http to a public address is refused" "$(api PATCH $A/gateways/$IN2 '{"api_url":"http://198.51.100.7:8444"}')" "HTTP 400"
check "a tailnet address may use plain http" "$(api PATCH $A/gateways/$IN2 '{"api_fallback_url":"http://100.100.1.2:8444"}')" "HTTP 200"
# primary: an address nothing answers on; fallback: gw-in-2's real API
api PATCH $A/gateways/$IN2 '{"api_url":"http://10.50.0.99:8080","api_fallback_url":"http://10.50.0.12:8080"}' >/dev/null
p=$(body POST $A/gateways/$IN2/probe)
check "unreachable primary: the probe goes through the fallback" "$(echo "$p" | jq -c '{ok,channel}')" '{"ok":true,"channel":"fallback"}'
check "...and says why" "$(echo "$p" | jq -r .primary_error)" "10.50.0.99"
s=$(body POST $A/sync)
check "a pass over the fallback applies normally" "$(echo "$s" | jq -r '.gateways["gw-in-2"].error')" "false"
check "...the gateway row shows the channel" "$(body GET $A/gateways | jq -r '.[]|select(.name=="gw-in-2").api_channel')" "fallback"
check "...and still routes" "$(ping 10.10.0.12:25565 --host survival.play.example.com --login)" "fra-"
api PATCH $A/gateways/$IN2 '{"api_url":"http://10.50.0.98:8080","api_fallback_url":"http://10.50.0.97:8080"}' >/dev/null
check "both unreachable: the error names both" "$(body POST $A/gateways/$IN2/probe | jq -r .error)" "fallback unreachable too"
check "a token-protected gateway: a new fallback needs the token again" \
  "$(api PATCH $A/gateways/$IN1 '{"api_fallback_url":"https://elsewhere.example.com"}')" "re-enter the API token"
api PATCH $A/gateways/$IN2 '{"api_url":"http://10.50.0.12:8080","api_fallback_url":""}' >/dev/null
p=$(body POST $A/gateways/$IN2/probe)
check "back on the primary once it answers" "$(echo "$p" | jq -c '{ok,channel}')" '{"ok":true,"channel":"primary"}'
check "...with the fallback cleared" "$(body GET $A/gateways | jq -r '.[]|select(.name=="gw-in-2").api_fallback_url')" "null"

echo "== switching fallbacks off (D18)"
fb() { jq -nc --argjson c "$1" --argjson p "$2" --argjson g "$gen" '$g + {fallbacks:{cloudflare_tunnel:$c,public_https:$p}}'; }
in2() { body GET $A/gateways | jq -r ".[]|select(.name==\"gw-in-2\").$1"; }
api PATCH $A/gateways/$IN2 '{"api_url":"http://10.50.0.99:8080","api_fallback_url":"http://10.50.0.12:8080"}' >/dev/null
check "fallback in use while the primary is down" "$(body POST $A/gateways/$IN2/probe | jq -r .channel)" "fallback"
check "a fallback without an Access token counts as public HTTPS" "$(in2 fallback_kind)" "public_https"
check "turning it off for this gateway" "$(api PATCH $A/gateways/$IN2 '{"fallback_enabled":false}')" "HTTP 200"
p=$(body POST $A/gateways/$IN2/probe)
check "...the probe no longer tries it" "$(echo "$p" | jq -c '{ok,channel}')" '{"ok":false,"channel":null}'
check "...and reports only the primary's error" "$(echo "$p" | jqr .error)" "10.50.0.99"
check_not "...not a fallback error" "$(echo "$p" | jqr .error)" "fallback"
check "...the row says why" "$(in2 fallback_off_reason)" "turned off for this gateway"
check "...and keeps the URL" "$(in2 api_fallback_url)" "http://10.50.0.12:8080"
api PATCH $A/gateways/$IN2 '{"fallback_enabled":true}' >/dev/null
check "turned back on, it carries the probe again" "$(body POST $A/gateways/$IN2/probe | jq -r .channel)" "fallback"
check "public HTTPS fallbacks switched off in Settings" "$(put_general "$(fb true false)")" "HTTP 200"
check "...the gateway's fallback is not used" "$(body POST $A/gateways/$IN2/probe | jq -c '{ok,channel}')" '{"ok":false,"channel":null}'
check "...the row says it is the Settings switch" "$(in2 fallback_off_reason)" "public HTTPS fallbacks are turned off in Settings"
check "...a new public fallback is refused" "$(api PATCH $A/gateways/$IN2 '{"api_fallback_url":"http://10.50.0.96:8080"}')" "turned off in Settings"
check "...turning this gateway's fallback on is refused too" "$(api PATCH $A/gateways/$IN2 '{"fallback_enabled":true}')" "turned off in Settings"
check "...other fields can still be edited" "$(api PATCH $A/gateways/$IN2 '{"reach_mode":"none"}')" "HTTP 200"
check "a fallback with an Access token is a Cloudflare Tunnel, still allowed" \
  "$(api PATCH $A/gateways/$IN2 '{"access_client_id":"lab-id","access_client_secret":"lab-secret"}')" "HTTP 200"
check "...and used" "$(body POST $A/gateways/$IN2/probe | jq -r .channel)" "fallback"
put_general "$(fb false true)" >/dev/null
check "Cloudflare Tunnel fallbacks switched off: not used" "$(body POST $A/gateways/$IN2/probe | jq -c '{ok,channel}')" '{"ok":false,"channel":null}'
check "...the row names the kind" "$(in2 fallback_off_reason)" "Cloudflare Tunnel fallbacks are turned off in Settings"
put_general "$gen" >/dev/null
api PATCH $A/gateways/$IN2 '{"api_url":"http://10.50.0.12:8080","api_fallback_url":"","access_client_id":"","access_client_secret":""}' >/dev/null
check "back to the primary" "$(body POST $A/gateways/$IN2/probe | jq -c '{ok,channel}')" '{"ok":true,"channel":"primary"}'

echo "== LAN channel: self-signed mutual TLS (D17)"
# the gateway side runs the real deploy/gate/lan-tls.sh and lan-https.caddy
LT() { LAN_TLS_DIR="$LAB/.run/lan/gw-in-1" "$LAB/../deploy/gate/lan-tls.sh" "$@"; }
caddy_reload() { docker exec gcp-lab-gw-in-1-api-1 caddy reload --force --config /etc/caddy/Caddyfile >/dev/null 2>&1; }
lan_probe() { body POST $A/gateways/$IN1/probe; }
in1() { body GET $A/gateways | jq -r ".[]|select(.name==\"gw-in-1\").$1"; }
out=$(LT init 10.50.0.11)
check "lan-tls.sh makes a gateway certificate for the LAN address" "$out" "IP Address:10.50.0.11"
GWFP=$(echo "$out" | sed -n 's/^Gateway certificate[^:]*: //p')
lan=$(body GET $A/lan)
PFP=$(echo "$lan" | jqr .current.fingerprint)
check "the panel has a client certificate (created on first use)" "$PFP" ":"
check "...and only its public part is shown" "$(echo "$lan" | jq -r .current.pem)" "BEGIN CERTIFICATE"
check_not "...never the key" "$lan" "PRIVATE KEY"
check "lan-tls.sh trusts the panel's client certificate" "$(echo "$lan" | jq -r .current.pem | LT trust-panel -)" "trusted panel certificate $PFP"
check "...once" "$(echo "$lan" | jq -r .current.pem | LT trust-panel -)" "already trusted"
cp "$LAB/../deploy/gate/lan-https.caddy" .run/caddy-enabled/ && caddy_reload
r=$(curl -sk -o /dev/null -w '%{http_code}' https://10.50.0.11:8446/; echo " exit=$?")
check "a client without the panel's certificate gets no HTTP answer" "$r" "000 exit="
check_not "...because the handshake is refused, not the port (curl exit 7)" "$r" "exit=7"
f=$(body POST $A/lan/fetch '{"url":"https://10.50.0.11:8446"}')
check "the panel fetches the gateway's certificate" "$(echo "$f" | jqr .fingerprint)" "$GWFP"
PEM=$(echo "$f" | jqr .pem)
body_lan() { jq -nc --arg c "$1" --arg t "$2" '{api_url:"https://10.50.0.11:8446",lan_certs:$c} + (if $t=="" then {} else {api_token:$t} end)'; }
check "trusting a new gateway certificate needs the token again" "$(api PATCH $A/gateways/$IN1 "$(body_lan "$PEM" "")")" "re-enter the API token"
check "...with it, the switch to LAN TLS is saved" "$(api PATCH $A/gateways/$IN1 "$(body_lan "$PEM" lab-token-gw-in-1)")" "HTTP 200"
check "the row shows the pinned fingerprint" "$(in1 'lan_fingerprints[0]')" "$GWFP"
check "probe over LAN TLS" "$(lan_probe | jq -c '{ok,channel}')" '{"ok":true,"channel":"primary"}'
s=$(body POST $A/sync)
check "a pass over LAN TLS applies" "$(echo "$s" | jq -r '.gateways["gw-in-1"].error')" "false"
check "...and gw-in-1 still routes" "$(ping 10.10.0.11:25565 --host survival.play.example.com --login)" "fra-"
check "http:// with a pinned certificate is refused" "$(api PATCH $A/gateways/$IN1 '{"api_url":"http://10.50.0.11:8443","api_token":"lab-token-gw-in-1"}')" "needs an https:// API URL"

LT untrust-panel "$PFP" >/dev/null 2>&1; caddy_reload
check "gateway stops trusting the panel: the probe says so" "$(lan_probe | jqr .error)" "refused the panel's client certificate"
echo "$lan" | jq -r .current.pem | LT trust-panel - >/dev/null; caddy_reload

# gateway certificate rotation: stage, trust both in the panel, activate, drop the old one
NEWFP=$(LT renew 10.50.0.11 | sed -n 's/^Gateway certificate[^:]*: //p')
BOTH="$PEM$(cat .run/lan/gw-in-1/gateway.next.crt)"
check "adding the staged certificate in the panel (token re-entered)" "$(api PATCH $A/gateways/$IN1 "$(body_lan "$BOTH" lab-token-gw-in-1)")" "HTTP 200"
LT activate >/dev/null; caddy_reload
check "after activate the gateway presents the new certificate" "$(body POST $A/lan/fetch '{"url":"https://10.50.0.11:8446"}' | jqr .fingerprint)" "$NEWFP"
check "...and the panel still connects" "$(lan_probe | jqr .ok)" "true"
NEWPEM=$(cat .run/lan/gw-in-1/gateway.crt)
check "dropping the old certificate needs no token" "$(api PATCH $A/gateways/$IN1 "$(body_lan "$NEWPEM" "")")" "HTTP 200"
LT renew 10.50.0.11 >/dev/null; LT activate >/dev/null; caddy_reload
check "a gateway certificate the panel never saw is refused" "$(lan_probe | jqr .error)" "presented a certificate the panel does not trust"
check "...and the fallback is not involved (none configured)" "$(in1 api_channel)" "null"
GOOD=$(cat .run/lan/gw-in-1/gateway.crt)
api PATCH $A/gateways/$IN1 "$(body_lan "$GOOD" lab-token-gw-in-1)" >/dev/null
check "re-pinned" "$(lan_probe | jqr .ok)" "true"

# panel client certificate rotation: next, trust it on the gateway, promote, drop the old one
n=$(body POST $A/lan/next)
NFP=$(echo "$n" | jqr .next.fingerprint)
check "a next client certificate is created" "$NFP" ":"
echo "$n" | jq -r .next.pem | LT trust-panel - >/dev/null; caddy_reload
check "promote" "$(body POST $A/lan/promote | jqr .current.fingerprint)" "$NFP"
check "...the panel presents it and connects" "$(lan_probe | jqr .ok)" "true"
LT untrust-panel "$PFP" >/dev/null; caddy_reload
check "...still connects once the old one is removed on the gateway" "$(lan_probe | jqr .ok)" "true"
check "promote with nothing staged is refused" "$(api POST $A/lan/promote)" "HTTP 400"

echo "== removal limit"
put_general "$(echo "$gen" | jq -c '.removal_limit=1')" >/dev/null
# both at once (one statement): deleted one by one through the API, a
# background pass could run in between and see a single, allowed removal
psql_panel "delete from gate_hostnames where hostname in ('creative.play.example.com','0a050000.play.example.com')" >/dev/null
s=$(body POST $A/sync)
check "removing 2 routes at once is held back" "$(echo "$s" | jq -c .held)" "gw-in-1: 2 hostname routes"
check "...DNS deletions too" "$(echo "$s" | jq -c .held)" "record deletions"
check "...the routes keep working meanwhile" "$(ping 10.10.0.11:25565 --host creative.play.example.com --login)" "fra-creative"
check "...the records stay" "$(./lab.sh dns)" '"name":"creative.play.example.com"'
check "...and the gateway says why" "$(body GET $A/status | jq -r '.gateways[]|select(.name=="gw-in-1").last_error')" "held back"
s=$(body POST $A/sync '{"allow_removals":true}')
check "a confirmed sync carries them out" "$(echo "$s" | jq -c .held)" "[]"
check_not "...records deleted" "$(./lab.sh dns)" '"name":"creative.play.example.com"'
check "...route removed" "$(ping 10.10.0.11:25565 --host creative.play.example.com)" "unexpected end of file"
put_general "$gen" >/dev/null

echo
echo "passed: $PASS  failed: $FAIL"
[ "$FAIL" -eq 0 ]
