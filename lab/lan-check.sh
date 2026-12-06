#!/usr/bin/env bash
# The LAN control channel (STUDY D17) on a Docker LAN, using the real gateway
# kit in deploy/gate unchanged: its compose.yml, gate-agent, lan-tls.sh and
# nftables.conf, set up the way INSTALL.md describes.
#
# Run after lab/ext-e2e.sh. Layout:
#   gcp_lan 10.70.0.0/24   the private LAN: the panel at 10.70.0.3, the gateway
#                          host at 10.70.0.10, an intruder at 10.70.0.99
#   dc-fra                 the gateway host also reaches the FRA node there
# The "gateway host" is a container whose network namespace Gate and gate-agent
# share (the kit uses network_mode: host; a small override points it at that
# container instead), with the kit's nftables rules loaded in it.
#
#   lab/lan-check.sh         run the checks, then remove everything it made
#   lab/lan-check.sh keep    leave it running;  lab/lan-check.sh down  to remove
set -uo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
cd "$LAB"
KIT="$LAB/.run/lan-kit"
compose() { docker compose -f "$LAB/compose.yml" "$@"; }
kit() { (cd "$KIT" && docker compose "$@"); }
psql_panel() { docker compose -f "$LAB/panel/compose.yml" exec -T db psql -U panel -d panel -qtAc "$1"; }
PANEL=http://127.0.0.1:18000
JAR="$LAB/.run/lan-check.cookies"
A=/api/admin/gate-routing
FRA=00000000-0000-4000-8000-000000000010
CREA=aa020000-0000-4000-8000-000000000041
GW_IP=10.70.0.10; PANEL_IP=10.70.0.3; BAD_IP=10.70.0.99

PASS=0; FAIL=0
check() {
  if [[ "$2" == *"$3"* ]]; then PASS=$((PASS+1)); echo "  ok   $1"; else FAIL=$((FAIL+1)); echo "  FAIL $1"; echo "       expected to contain: $3"; echo "       got: ${2:0:500}"; fi
}
check_not() {
  if [[ "$2" != *"$3"* ]]; then PASS=$((PASS+1)); echo "  ok   $1"; else FAIL=$((FAIL+1)); echo "  FAIL $1 (unexpected: $3)"; echo "       got: ${2:0:500}"; fi
}
api() {
  curl -sS -b "$JAR" -c "$JAR" -X "$1" "$PANEL$2" -H 'Content-Type: application/json' -H 'Accept: application/json' \
    ${3:+--data "$3"} -w '\nHTTP %{http_code}'
}
body() { api "$@" | sed '$d'; }
# a machine on the LAN (curl image), optionally with extra docker args first
on_lan() { docker run --rm --network gcp_lan --ip "$BAD_IP" -v "$KIT:/kit:ro" curlimages/curl:8.11.1 "$@"; }
mcping_lan() { docker run --rm --network gcp_lan -v "$LAB/.run/bin":/opt/bin:ro debian:bookworm-slim /opt/bin/mcping "$@" 2>&1; }

down() {
  local g; g=$(body GET $A/gateways 2>/dev/null | jq -r '.[]?|select(.name=="gw-lan").uuid' 2>/dev/null)
  if [ -n "$g" ]; then
    api POST $A/gateways/$g/mode '{"mode":"observe"}' >/dev/null
    for h in $(body GET $A/hostnames | jq -r '.[]|select(.hostname=="lan.play.example.com").uuid'); do api DELETE $A/hostnames/$h >/dev/null; done
    for t in $(body GET $A/targets | jq -r '.[]|select(.name=="edge-lan.play.example.com").uuid'); do api DELETE $A/targets/$t >/dev/null; done
    api DELETE $A/gateways/$g >/dev/null
  fi
  [ -f "$KIT/compose.yml" ] && kit down -v >/dev/null 2>&1
  docker rm -f gcp-lan-gw >/dev/null 2>&1
  docker network disconnect gcp_lan gcp-panel-web-1 >/dev/null 2>&1
  docker network rm gcp_lan >/dev/null 2>&1
  rm -rf "$KIT"
  true
}

rm -f "$JAR"
r=$(api POST /api/auth/login '{"user":"labadmin","password":"lab-admin-password"}')
[[ "$r" == *"HTTP 200"* ]] || { echo "admin login failed (run lab/ext-e2e.sh first)"; exit 1; }
if [ "${1:-}" = down ]; then down; echo removed; exit 0; fi
down

echo "== the LAN and the gateway host"
docker network create --subnet 10.70.0.0/24 gcp_lan >/dev/null
docker network connect --ip $PANEL_IP gcp_lan gcp-panel-web-1
docker run -d --name gcp-lan-gw --cap-add NET_ADMIN --network gcp_lan --ip $GW_IP alpine:3.20 sleep infinity >/dev/null
docker network connect --ip 10.30.0.50 gcp-lab_dc-fra gcp-lan-gw
docker exec gcp-lan-gw apk add --no-cache nftables >/dev/null

echo "== the gateway kit, as INSTALL.md path A (LAN primary)"
mkdir -p "$KIT" && cp -r "$LAB/../deploy/gate/." "$KIT/"
mkdir -p "$KIT/gate" && cp "$KIT/ingress.yml" "$KIT/gate/config.yml"
TOKEN=$(openssl rand -hex 32)
sed -e "s/^GATE_API_TOKEN=.*/GATE_API_TOKEN=$TOKEN/" -e "s/^#LAN_LISTEN=/LAN_LISTEN=/" \
    -e "s|^#LAN_PANEL_IPS=.*|LAN_PANEL_IPS=$PANEL_IP/32|" "$KIT/env.example" > "$KIT/.env"
# lab only: the kit's host networking -> the gateway host container
cat >> "$KIT/.env" <<EOF
COMPOSE_PROJECT_NAME=gcp-lan-kit
COMPOSE_FILE=compose.yml:lab-host.override.yml
EOF
cat > "$KIT/lab-host.override.yml" <<EOF
services:
  gate: { network_mode: "container:gcp-lan-gw" }
  agent: { network_mode: "container:gcp-lan-gw" }
EOF
chmod 600 "$KIT/.env"
out=$(cd "$KIT" && ./lan-tls.sh init $GW_IP)
GFP=$(echo "$out" | sed -n 's/^Gateway certificate (gateway.crt): //p')
check "lan-tls.sh init makes the gateway certificate" "$out" "IP Address:$GW_IP"
# the kit's firewall: LAN line uncommented, the panel's address in panel_lan
sed -e "s|# tcp dport 8446 ip saddr @panel_lan accept|tcp dport 8446 ip saddr @panel_lan accept|" \
    -e "s|set panel_lan { type ipv4_addr; flags interval; elements = { [^}]* } }|set panel_lan { type ipv4_addr; flags interval; elements = { $PANEL_IP/32 } }|" \
    "$KIT/nftables.conf" > "$KIT/nftables.lan.conf"
docker exec -i gcp-lan-gw nft -f - < "$KIT/nftables.lan.conf"
check "the kit's nftables rules load" "$(docker exec gcp-lan-gw nft list chain inet gate input)" "tcp dport 8446 ip saddr @panel_lan accept"

echo "== trust, both ways"
lan=$(body GET $A/lan)
PFP=$(echo "$lan" | jq -r .current.fingerprint)
echo "$lan" | jq -r .current.pem > "$KIT/panel-client.pem"
out=$(cd "$KIT" && ./lan-tls.sh trust-panel panel-client.pem)
check "the panel's client certificate is trusted on the gateway" "$out" "trusted panel certificate $PFP"
check "the LAN channel is on in .env" "$(cat "$KIT/.env")" "LAN_LISTEN=0.0.0.0:8446"
kit up -d --build >/dev/null 2>&1
up() { docker exec gcp-lan-gw nc -z 127.0.0.1 8446 && docker exec gcp-lan-gw nc -z 127.0.0.1 8080; }
for _ in $(seq 1 30); do up && break; sleep 1; done
check "Gate and gate-agent run from the kit's compose file" "$(kit ps --format '{{.Service}} {{.State}}' | sort | tr '\n' ' ')" "agent running gate running"

f=$(body POST $A/lan/fetch "{\"url\":\"https://$GW_IP:8446\"}")
check "the panel fetches the gateway certificate over the LAN" "$(echo "$f" | jq -r .fingerprint)" "$GFP"
CERT=$(echo "$f" | jq -r .pem)
check "...and it is the file lan-tls.sh wrote" "$(cat "$KIT/lan/gateway.crt")" "$(echo "$CERT" | sed -n 2p)"

echo "== the gateway in the panel"
r=$(api POST $A/gateways "$(jq -nc --arg u "https://$GW_IP:8446" --arg t "$TOKEN" --arg c "$CERT" --arg fra "$FRA" \
  '{name:"gw-lan",api_url:$u,api_token:$t,lan_certs:$c,upstream_address:"10.70.0.10:25565",egress_ips:["10.30.0.50"],reach_mode:"some",reach_locations:[$fra]}')")
check "gateway added with the LAN URL" "$r" "HTTP 200"
GW=$(echo "$r" | sed '$d' | jq -r .uuid)
g=$(body GET $A/gateways | jq -c '.[]|select(.name=="gw-lan")')
check "probed over mutual TLS: Gate version" "$(echo "$g" | jq -c .detected)" '"inbound_mode":"direct"'
check "...with no error" "$(echo "$g" | jq -r '.last_error // "none"')" "none"

echo "== nothing else gets in"
r=$(on_lan -sk -o /dev/null -w '%{http_code}' https://$GW_IP:8446/ ; echo " exit=$?")
check_not "an intruder on the LAN (not in panel_lan) can't connect: firewall" "$r" "200"
docker exec gcp-lan-gw nft add element inet gate panel_lan "{ $BAD_IP }"
r=$(on_lan -sk -o /dev/null -w '%{http_code}' https://$GW_IP:8446/ 2>&1; echo " exit=$?")
check_not "...with the firewall opened, gate-agent still refuses it (not in LAN_PANEL_IPS)" "$r" "200"
check_not "...(the connection is closed)" "$r" "exit=0"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 1 -subj /CN=intruder \
  -addext extendedKeyUsage=clientAuth -keyout "$KIT/intruder.key" -out "$KIT/intruder.crt" 2>/dev/null
chmod 644 "$KIT/intruder.key"
r=$(on_lan -sk --cert /kit/intruder.crt --key /kit/intruder.key -o /dev/null -w '%{http_code}' https://$GW_IP:8446/ 2>&1; echo " exit=$?")
check_not "...a self-made client certificate is refused too" "$r" "200"
check_not "...(handshake, not HTTP)" "$r" "exit=0"
docker exec gcp-lan-gw nft delete element inet gate panel_lan "{ $BAD_IP }"
r=$(on_lan -s --max-time 4 -o /dev/null -w '%{http_code}' http://$GW_IP:8080/ 2>&1; echo " exit=$?")
check "Gate's API port is not reachable from the LAN" "$r" "exit=28"
r=$(on_lan -s --max-time 4 -o /dev/null -w '%{http_code}' http://$GW_IP:8444/ 2>&1; echo " exit=$?")
check "the tailnet port is not reachable from the LAN" "$r" "exit=28"

echo "== managing and routing over the LAN"
T=$(body POST $A/targets "{\"name\":\"edge-lan.play.example.com\",\"gateways\":[\"$GW\"]}" | jq -r .uuid)
r=$(api POST $A/hostnames "{\"server\":\"$CREA\",\"hostname\":\"lan.play.example.com\",\"target_uuid\":\"$T\"}")
check "hostname on the LAN gateway's edge target" "$r" "HTTP 200"
check "switch to managed" "$(api POST $A/gateways/$GW/mode '{"mode":"managed"}')" "HTTP 200"
s=$(body POST $A/sync)
check "routes applied over the LAN channel" "$(echo "$s" | jq -r '.gateways["gw-lan"].action')" "applied"
check "...live" "$(echo "$s" | jq -r '.live_hostnames|join(",")')" "lan.play.example.com"
check "a player on the LAN reaches the server through it" "$(mcping_lan $GW_IP:25565 --host lan.play.example.com --login)" "fra-creative"
check "gate-agent wrote the panel's routes into the kit's gate/config.yml" "$(cat "$KIT/gate/config.yml")" "- host: lan.play.example.com"
check "...keeping the template's comments" "$(cat "$KIT/gate/config.yml")" "# Gate refuses an empty list, so this route only fills it"
check "...and Gate's config stays read-only to Gate" "$(docker inspect gcp-lan-kit-gate-1 --format '{{range .Mounts}}{{.Destination}}:{{.RW}} {{end}}')" "/etc/gate:false"

echo "== restarts"
kit restart agent >/dev/null 2>&1; sleep 3
check "after a gate-agent restart" "$(body POST $A/gateways/$GW/probe | jq -r '.ok')" "true"
docker restart gcp-panel-web-1 >/dev/null; sleep 3; until curl -fs -o /dev/null $PANEL/api/settings; do sleep 2; done
rm -f "$JAR"; api POST /api/auth/login '{"user":"labadmin","password":"lab-admin-password"}' >/dev/null
check "after a panel restart (client key kept, encrypted, in the database)" "$(body POST $A/gateways/$GW/probe | jq -r '.ok')" "true"
check "...the stored key is not plain PEM" "$(psql_panel "select position('PRIVATE KEY' in lan_client_key) from gate_meta" 2>&1)" "0"

echo "== the certificate alone is not enough"
on_lan_panel() { docker run --rm --network gcp_lan --ip 10.70.0.98 -v "$KIT:/kit:ro" curlimages/curl:8.11.1 "$@"; }
docker exec gcp-lan-gw nft add element inet gate panel_lan "{ 10.70.0.98 }"
sed -i "s#^LAN_PANEL_IPS=.*#LAN_PANEL_IPS=$PANEL_IP/32 10.70.0.98/32#" "$KIT/.env"; kit up -d agent >/dev/null 2>&1; sleep 3
r=$(on_lan_panel -sk -o /dev/null -w '%{http_code}' https://$GW_IP:8446/ 2>&1; echo " exit=$?")
check "from an allowed address, no client certificate: no HTTP answer" "$r" "000 exit="
check_not "...the handshake fails (curl 35/55/56), not the connection (7)" "$r" "exit=7"
r=$(on_lan_panel -sk --cert /kit/panel-client.pem --key /kit/no-key -o /dev/null -w '%{http_code}' https://$GW_IP:8446/ 2>&1; echo " exit=$?")
check_not "without the panel's private key its certificate is useless" "$r" "exit=0"
docker exec gcp-lan-gw nft delete element inet gate panel_lan "{ 10.70.0.98 }"

if [ "${1:-}" = keep ]; then echo; echo "kept; remove with lab/lan-check.sh down"; else down; fi
echo
echo "passed: $PASS  failed: $FAIL"
[ "$FAIL" -eq 0 ]
