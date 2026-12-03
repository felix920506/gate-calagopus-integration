#!/usr/bin/env bash
# Starts a demo you can click through: resets the lab, configures the
# extension through its admin API (gateways, links, edge targets, zone),
# gives two servers live hostnames and leaves the others in the pending
# queue, then exposes the panel and the ingress edges on DEMO_BIND.
#
#   DEMO_BIND=100.65.99.4 lab/demo.sh       start (or reset) the demo
#   lab/demo.sh down                        stop the forwarders
#
# With a real Cloudflare zone instead of the lab's mock (names go under
# gate-test.<zone>; the edge A records point at DEMO_BIND, so on a tailnet a
# Minecraft client resolves them with no hosts file):
#   DEMO_CF_TOKEN_FILE=FILE DEMO_CF_ZONE=example.net DEMO_BIND=... lab/demo.sh
#   DEMO_CF_TOKEN_FILE=FILE DEMO_CF_ZONE=example.net lab/demo.sh cf-clean
#       deletes every record the demo made in that zone
#
# Needs the extension installed in the lab panel (lab/lab.sh ext).
set -euo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
cd "$LAB"
export DEMO_BIND="${DEMO_BIND:-127.0.0.1}"
fwd() { docker compose -f "$LAB/demo.compose.yml" "$@"; }
if [ "${1:-}" = down ]; then fwd down; exit; fi

CF_API=https://api.cloudflare.com/client/v4
if [ -n "${DEMO_CF_ZONE:-}" ]; then
  CF_TOKEN=$(tr -d '[:space:]' < "$DEMO_CF_TOKEN_FILE")
  cf() { curl -fsS -X "$1" "$CF_API$2" -H "Authorization: Bearer $CF_TOKEN" -H 'Content-Type: application/json' ${3:+--data "$3"}; }
  CF_ZID=$(cf GET "/zones?name=$DEMO_CF_ZONE" | jq -r '.result[0].id')
  [ "$CF_ZID" != null ] || { echo "zone $DEMO_CF_ZONE not found with this token"; exit 1; }
  # records the demo made: the operator's edge records and the panel's CNAMEs
  cf_clean() {
    local ids; ids=$(cf GET "/zones/$CF_ZID/dns_records?per_page=500" \
      | jq -r '.result[]|select((.comment // "")|startswith("gate-demo:") or startswith("calagopus-gate:"))|.id')
    for id in $ids; do cf DELETE "/zones/$CF_ZID/dns_records/$id" >/dev/null; done
    echo "deleted $(echo "$ids" | grep -c . || true) record(s) in $DEMO_CF_ZONE"
  }
  if [ "${1:-}" = cf-clean ]; then cf_clean; exit; fi
  BASE="gate-test.$DEMO_CF_ZONE"; ZONE="$DEMO_CF_ZONE"
else
  BASE=play.example.com; ZONE=play.example.com
fi

psql_panel() { docker compose -f "$LAB/panel/compose.yml" exec -T db psql -U panel -d panel -qtAc "$1"; }
PANEL=http://127.0.0.1:18000
JAR="$LAB/.run/demo.cookies"
A=/api/admin/gate-routing
api() { # METHOD PATH [JSON] -> body; fails on HTTP errors
  curl -fsS -b "$JAR" -c "$JAR" -X "$1" "$PANEL$2" -H 'Content-Type: application/json' -H 'Accept: application/json' ${3:+--data "$3"}
}

echo "resetting the lab..."
fwd down >/dev/null 2>&1 || true
./lab.sh up >/dev/null 2>&1
mkdir -p .run && rm -f "$JAR"
docker restart gcp-panel-web-1 >/dev/null   # drop the panel's cached extension settings
sleep 3; until curl -fs -o /dev/null $PANEL/api/settings; do sleep 2; done
docker network connect --ip 10.50.0.3 gcp-lab_mgmt gcp-panel-web-1 2>/dev/null || true
psql_panel "update servers set suspended=false"

# accounts: an admin, and a regular user owning two of the servers
CRED="$LAB/.run/demo-credentials"
if [ -f "$CRED" ]; then . "$CRED"; else
  ADMIN_PW=$(openssl rand -hex 8); USER_PW=$(openssl rand -hex 8)
  printf 'ADMIN_PW=%s\nUSER_PW=%s\n' "$ADMIN_PW" "$USER_PW" > "$CRED"; chmod 600 "$CRED"
fi
mkuser() {
  docker exec gcp-panel-web-1 panel-rs users create --username "$1" --email "$1@example.invalid" \
    --name-first Demo --name-last "$2" --password "$3" --admin "$4" >/dev/null 2>&1 || true
}
mkuser demoadmin Admin "$ADMIN_PW" true
mkuser demouser User "$USER_PW" false
psql_panel "update servers set owner_uuid=(select uuid from users where username='demouser') where name in ('survival','skyblock')"
api POST /api/auth/login "{\"user\":\"demoadmin\",\"password\":\"$ADMIN_PW\"}" >/dev/null
# the seeded nodes carry placeholder tokens; give them real (encrypted) ones,
# or panel code that talks to a node's Wings fails before it gets that far
for n in 20 21 22; do api POST /api/admin/nodes/00000000-0000-4000-8000-0000000000$n/reset-token >/dev/null; done

echo "configuring the extension..."
if [ -n "${DEMO_CF_ZONE:-}" ]; then
  # start from an empty slate: earlier demo runs used other hostname ids
  cf_clean >/dev/null
  for e in eu ams; do
    cf POST "/zones/$CF_ZID/dns_records" "{\"type\":\"A\",\"name\":\"edge-$e.$BASE\",\"content\":\"$DEMO_BIND\",\"ttl\":60,\"proxied\":false,\"comment\":\"gate-demo:operator edge record\"}" >/dev/null
  done
  settings=$(jq -nc --arg t "$CF_TOKEN" --arg b "$CF_API" --arg r "panel.$BASE" \
    '{cloudflare_api_token:$t,general:{cloudflare_api_base:$b,hostname_grace_minutes:0,sync_interval_secs:30,persist:true,setup_state:"x",render:{reserved_names:[$r]}}}')
else
  settings='{"cloudflare_api_token":"lab-cf-token","general":{"cloudflare_api_base":"http://10.50.0.5:8787/client/v4","hostname_grace_minutes":0,"sync_interval_secs":30,"persist":true,"setup_state":"x","render":{"reserved_names":["panel.play.example.com"]}}}'
fi
api PUT $A/settings "$settings" >/dev/null
FRA=00000000-0000-4000-8000-000000000010
AMS=00000000-0000-4000-8000-000000000011
gw() { api POST $A/gateways "$1" | jq -r .uuid; }
IN1=$(gw '{"name":"gw-in-1","api_url":"http://10.50.0.11:8443","api_token":"lab-token-gw-in-1","upstream_address":"10.20.0.11:25565","egress_ips":["10.20.0.11"],"reach_mode":"none"}')
IN2=$(gw '{"name":"gw-in-2","api_url":"http://10.50.0.12:8080","upstream_address":"10.20.0.12:25565","egress_ips":["10.20.0.12"],"reach_mode":"none"}')
IN3=$(gw "{\"name\":\"gw-in-3\",\"api_url\":\"http://10.50.0.13:8080\",\"upstream_address\":\"10.40.0.13:25565\",\"egress_ips\":[\"10.40.0.13\"],\"reach_mode\":\"some\",\"reach_locations\":[\"$AMS\"]}")
FA=$(gw "{\"name\":\"gw-fra-a\",\"api_url\":\"http://10.50.0.21:8080\",\"upstream_address\":\"10.20.0.21:25565\",\"egress_ips\":[\"10.30.0.21\"],\"reach_mode\":\"some\",\"reach_locations\":[\"$FRA\"]}")
FB=$(gw "{\"name\":\"gw-fra-b\",\"api_url\":\"http://10.50.0.22:8080\",\"upstream_address\":\"10.20.0.22:25565\",\"egress_ips\":[\"10.30.0.22\"],\"reach_mode\":\"some\",\"reach_locations\":[\"$FRA\"]}")
api PUT $A/links "[{\"from_gateway\":\"$IN1\",\"to_gateway\":\"$FA\",\"priority\":0},{\"from_gateway\":\"$IN1\",\"to_gateway\":\"$FB\",\"priority\":1},{\"from_gateway\":\"$IN2\",\"to_gateway\":\"$FA\",\"priority\":1},{\"from_gateway\":\"$IN2\",\"to_gateway\":\"$FB\",\"priority\":0}]" >/dev/null
EU=$(api POST $A/targets "{\"name\":\"edge-eu.$BASE\",\"gateways\":[\"$IN1\",\"$IN2\"]}" | jq -r .uuid)
AMST=$(api POST $A/targets "{\"name\":\"edge-ams.$BASE\",\"gateways\":[\"$IN3\"]}" | jq -r .uuid)
api POST $A/zones "{\"name\":\"$ZONE\",\"default_target_uuid\":\"$EU\",\"is_default\":true}" >/dev/null

api POST $A/setup/scratch >/dev/null
api POST $A/hostnames "{\"server\":\"aa010000-0000-4000-8000-000000000040\",\"hostname\":\"survival.$BASE\",\"route_overrides\":{\"proxyProtocol\":true}}" >/dev/null
api POST $A/hostnames "{\"server\":\"aa030000-0000-4000-8000-000000000042\",\"hostname\":\"skyblock.$BASE\",\"target_uuid\":\"$AMST\"}" >/dev/null
for g in $FA $FB $IN1 $IN2 $IN3; do api POST $A/gateways/$g/mode '{"mode":"managed","confirm_dropped":true}' >/dev/null; done
api POST $A/sync >/dev/null

echo "exposing on $DEMO_BIND..."
# on loopback the panel is already published at 127.0.0.1:18000
if [ "$DEMO_BIND" = 127.0.0.1 ]; then fwd up -d --force-recreate edge-eu edge-ams >/dev/null 2>&1
else fwd up -d --force-recreate >/dev/null 2>&1; fi
until curl -fs -o /dev/null "http://$DEMO_BIND:18000/api/settings"; do sleep 1; done

cat <<EOF

Demo is up.

  Panel     http://$DEMO_BIND:18000
            admin  demoadmin / $ADMIN_PW   (Admin -> Extensions -> Gate Routing -> Configure)
            user   demouser  / $USER_PW   (owns survival and skyblock; read-only Hostnames page)

$(if [ -n "${DEMO_CF_ZONE:-}" ]; then cat <<EOM
  Minecraft: real DNS in $DEMO_CF_ZONE (edge A records -> $DEMO_BIND), no hosts file needed
            survival.$BASE          edge-eu (gw-in-1 -> gw-fra-a -> node fra-1)
            skyblock.$BASE:25566    edge-ams (gw-in-3 -> node ams-1)
            New names take a moment to resolve (records are created by the next pass, TTL auto).
EOM
else cat <<EOM
  Minecraft: add to your hosts file, then add the servers in the client
            $DEMO_BIND  survival.$BASE creative.$BASE
            $DEMO_BIND  skyblock.$BASE
            survival.$BASE          edge-eu (gw-in-1 -> gw-fra-a -> node fra-1)
            skyblock.$BASE:25566    edge-ams (gw-in-3 -> node ams-1)
            Names you assign later need a hosts line too; use :25566 for edge-ams ones.
EOM
fi)
            The server list shows which backend answered; joining disconnects with the same text.

  Lab side  lab/lab.sh dns                                   Cloudflare mock records (mock mode)
            lab/lab.sh ping 10.10.0.11:25565 --host NAME     ping from the lab's player (real IP path)
  Reset     DEMO_BIND=$DEMO_BIND lab/demo.sh       Stop   lab/demo.sh down
EOF
