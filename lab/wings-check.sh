#!/usr/bin/env bash
# A real Calagopus Wings node in the lab: the panel creates, installs, starts,
# changes and deletes servers on it through its normal API, and the extension
# routes a real Minecraft Java server through the lab gateways.
#
# Run after lab/ext-e2e.sh (it leaves the topology configured and managed):
#   lab/wings-check.sh          run the checks, then remove everything it made
#   lab/wings-check.sh keep     ... and leave the node and servers running
#   lab/wings-check.sh down     remove what a kept run left behind
#
# Wings uses the host's Docker daemon (as on a real node). Its data lives in
# lab/.run/wings (bind-mounted at the same path, so the daemon can mount
# server volumes), and game containers use their own network, 10.60.0.0/24.
# Allocations are on 10.30.0.1, the host's address on the dc-fra network, which
# the FRA gateways reach. The server jar comes from Mojang (internet access).
set -uo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
cd "$LAB"
RUN="$LAB/.run/wings"
WINGS_IMAGE=calagopus/wings:latest
compose() { docker compose -f "$LAB/compose.yml" "$@"; }
psql_panel() { docker compose -f "$LAB/panel/compose.yml" exec -T db psql -U panel -d panel -qtAc "$1"; }
ping() { compose exec -T player /opt/bin/mcping "$@" 2>&1; }
PANEL=http://127.0.0.1:18000
JAR="$LAB/.run/wings-check.cookies"
A=/api/admin/gate-routing
FRA=00000000-0000-4000-8000-000000000010
OWNER=00000000-0000-4000-8000-000000000001
JAVA_EGG=00000000-0000-4000-8000-0000000000e1
APP_NEST=00000000-0000-4000-8000-0000000000e2
APP_EGG=00000000-0000-4000-8000-0000000000e3
NODE_NAME=fra-wings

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
# wait_for SECONDS DESCRIPTION COMMAND...: until the command succeeds
wait_for() {
  local t=$1 what=$2; shift 2
  for _ in $(seq 1 "$t"); do "$@" >/dev/null 2>&1 && return 0; sleep 1; done
  echo "  .. timed out after ${t}s waiting for $what"; return 1
}

down() {
  # servers on the node: delete through the panel while Wings is up, so Wings
  # removes their containers and files; then the node and the lab eggs
  local node; node=$(psql_panel "select uuid from nodes where name='$NODE_NAME'")
  if [ -n "$node" ]; then
    for s in $(psql_panel "select uuid from servers where node_uuid='$node'"); do
      api DELETE /api/admin/servers/$s '{"force":true,"delete_backups":true}' >/dev/null 2>&1
    done
    psql_panel "delete from servers where node_uuid='$node'" >/dev/null
    psql_panel "delete from node_allocations where node_uuid='$node'" >/dev/null
    psql_panel "delete from nodes where uuid='$node'" >/dev/null
  fi
  psql_panel "delete from nest_eggs where uuid in ('$JAVA_EGG','$APP_EGG'); delete from nests where uuid='$APP_NEST'" >/dev/null
  docker rm -f gcp-wings >/dev/null 2>&1
  # containers Wings made (named after server uuids) and its network
  for c in $(docker ps -aq --filter name=calagopus-wings- 2>/dev/null) $(docker ps -aq --filter network=gcp_wings_nw 2>/dev/null); do
    docker rm -f "$c" >/dev/null 2>&1
  done
  docker network rm gcp_wings_nw >/dev/null 2>&1
  # Wings writes as root; remove through a container
  [ -d "$RUN" ] && docker run --rm -v "$LAB/.run:/r" alpine:3.20 rm -rf /r/wings
  true
}

login() {
  rm -f "$JAR"
  local r; r=$(api POST /api/auth/login '{"user":"labadmin","password":"lab-admin-password"}')
  [[ "$r" == *"HTTP 200"* ]] || { echo "admin login failed (run lab/ext-e2e.sh first): ${r:0:200}"; exit 1; }
}

if [ "${1:-}" = down ]; then login; down; echo "removed"; exit 0; fi
login
[ "$(body GET $A/gateways | jq -r '[.[]|select(.name=="gw-fra-a")][0].mode')" = managed ] ||
  { echo "the lab topology is not set up; run lab/ext-e2e.sh first"; exit 1; }
down

echo "== a real Wings node"
psql_panel "
INSERT INTO nest_eggs (uuid, nest_uuid, author, name, config_files, config_startup, config_stop, config_script,
                       startup_commands, features, docker_images, file_denylist) VALUES
  ('$JAVA_EGG', '00000000-0000-4000-8000-000000000002', 'lab@example.invalid', 'Vanilla (Wings lab)', '[]',
   '{\"done\":[\")! For help, type \"]}', '{\"type\":\"command\",\"value\":\"stop\"}',
   json_build_object('container','alpine:3.20','entrypoint','ash','content',
     'set -e; apk add --no-cache curl jq >/dev/null; cd /mnt/server; '
     || 'm=\$(curl -fsS https://piston-meta.mojang.com/mc/game/version_manifest_v2.json | jq -r ''.versions[]|select(.id==\"1.21.4\").url''); '
     || 'curl -fsSL \"\$(curl -fsS \"\$m\" | jq -r .downloads.server.url)\" -o server.jar; '
     || 'echo eula=true > eula.txt; printf ''motd=wings-real\\nonline-mode=true\\nview-distance=4\\nsimulation-distance=4\\n'' > server.properties'),
   '{\"Default\":\"java -Xms128M -Xmx{{SERVER_MEMORY}}M -jar server.jar --nogui --port {{SERVER_PORT}}\"}',
   '{eula,java_version}', '{\"Java 21\":\"ghcr.io/pterodactyl/yolks:java_21\"}', '{}')
ON CONFLICT (uuid) DO NOTHING;
INSERT INTO nests (uuid, author, name) VALUES ('$APP_NEST', 'lab@example.invalid', 'Generic') ON CONFLICT (uuid) DO NOTHING;
INSERT INTO nest_eggs (uuid, nest_uuid, author, name, config_files, config_startup, config_stop, config_script,
                       startup_commands, features, docker_images, file_denylist) VALUES
  ('$APP_EGG', '$APP_NEST', 'lab@example.invalid', 'Java bot (Wings lab)', '[]', '{\"done\":[\"ready\"]}',
   '{\"type\":\"stop\"}', '{\"container\":\"alpine:3.20\",\"entrypoint\":\"ash\",\"content\":\"true\"}',
   '{\"Default\":\"java -jar bot.jar\"}', '{}', '{\"Java 21\":\"ghcr.io/pterodactyl/yolks:java_21\"}', '{}')
ON CONFLICT (uuid) DO NOTHING;" >/dev/null

r=$(api POST /api/admin/nodes "{\"location_uuid\":\"$FRA\",\"name\":\"$NODE_NAME\",\"deployment_enabled\":true,\"maintenance_enabled\":false,\"url\":\"http://gcp-wings:8080\",\"sftp_port\":2022,\"memory\":4096,\"disk\":20480}")
check "node created through the panel API" "$r" "HTTP 200"
NODE=$(echo "$r" | sed '$d' | jq -r .node.uuid)
tok=$(body GET /api/admin/nodes/$NODE/token)
check "the panel hands out the node's token" "$tok" '"token_id"'
r=$(api POST /api/admin/nodes/$NODE/allocations '{"ip":"10.30.0.1","ports":[25601,25602]}')
check "allocations on the host's dc-fra address" "$r" "HTTP 200"

mkdir -p "$RUN/etc"
cat > "$RUN/etc/config.yml" <<EOF
uuid: $NODE
token_id: $(echo "$tok" | jq -r .token_id)
token: $(echo "$tok" | jq -r .token)
remote: http://gcp-panel-web-1:8000
api:
  host: 0.0.0.0
  port: 8080
system:
  root_directory: $RUN/lib
  log_directory: /var/log/calagopus-wings
  sftp:
    bind_port: 2022
docker:
  network:
    name: gcp_wings_nw
    mode: gcp_wings_nw
    interface: 10.60.0.1
    interfaces:
      v4:
        subnet: 10.60.0.0/24
        gateway: 10.60.0.1
EOF
chmod 600 "$RUN/etc/config.yml"
docker run -d --name gcp-wings --network gcp-panel_default --pid host --cgroupns host --restart unless-stopped \
  -e WINGS_UID=988 -e WINGS_GID=988 -e WINGS_USERNAME=calagopus \
  -v /var/run/docker.sock:/var/run/docker.sock -v /var/lib/docker/containers/:/var/lib/docker/containers/ \
  -v "$RUN/etc:/etc/calagopus-wings" -v "$RUN/lib:$RUN/lib" -v "$RUN/log:/var/log/calagopus-wings" \
  "$WINGS_IMAGE" >/dev/null
wings_up() { docker exec gcp-panel-web-1 sh -c 'exec 3<>/dev/tcp/gcp-wings/8080' 2>/dev/null || curl -fs -o /dev/null --max-time 2 "http://$(docker inspect -f '{{(index .NetworkSettings.Networks "gcp-panel_default").IPAddress}}' gcp-wings):8080/api/system"; }
wait_for 60 "Wings to listen" bash -c "docker logs gcp-wings 2>&1 | grep -qiE 'listening|started|http server'"
sys=$(body GET /api/admin/nodes/$NODE/system/overview)
check "the panel reaches Wings with the node token" "$sys" '"version"'
[[ "$sys" == *'"version"'* ]] || { echo "--- wings log"; docker logs --tail 40 gcp-wings 2>&1; }

echo "== creating servers on Wings"
mk() { # name egg port start
  local alloc; alloc=$(psql_panel "select uuid from node_allocations where node_uuid='$NODE' and port=$3")
  api POST /api/admin/servers "$(jq -nc --arg n "$1" --arg node "$NODE" --arg o "$OWNER" --arg e "$2" --arg a "$alloc" --argjson start "$4" \
    '{node_uuid:$node, owner_uuid:$o, egg_uuid:$e, allocation_uuid:$a, allocation_uuids:[], start_on_completion:$start,
      skip_installer:false, name:$n, limits:{cpu:200, memory:1536, memory_overhead:0, swap:0, disk:4096},
      pinned_cpus:[], startup:"java -Xms128M -Xmx{{SERVER_MEMORY}}M -jar server.jar --nogui --port {{SERVER_PORT}}",
      image:"ghcr.io/pterodactyl/yolks:java_21", feature_limits:{allocations:0, databases:0, backups:0, schedules:0},
      variables:[], hugepages_passthrough_enabled:false, kvm_passthrough_enabled:false}')"
}
r=$(mk wings-java $JAVA_EGG 25601 true)
check "Java server created on Wings" "$r" "HTTP 200"
JS=$(echo "$r" | sed '$d' | jq -r '.server.uuid')
r=$(mk wings-bot $APP_EGG 25602 false)
check "a Java bot (not a Minecraft server) created on Wings" "$r" "HTTP 200"
BS=$(echo "$r" | sed '$d' | jq -r '.server.uuid')
pend=$(body GET $A/pending | jq -r '[.[].server_name]|join(",")')
check "the new Minecraft server waits for a hostname" "$pend" "wings-java"
check_not "the bot is not queued (D16: Java image outside the Minecraft nest)" "$pend" "wings-bot"
check "...because its egg is detected as excluded" "$(body GET $A/eggs | jq -r --arg e "$APP_EGG" '.[]|select(.uuid==$e).detected.routing')" "exclude"
check "assigning a hostname to the bot is refused" "$(api POST $A/hostnames "{\"server\":\"$BS\",\"hostname\":\"bot.play.example.com\"}")" "excluded from hostname routing"

echo "== install and start (downloads the server jar)"
state() { body GET /api/client/servers/$JS/resources | jq -r '.resources.state // .state // empty'; }
installed() { [ "$(psql_panel "select lower(coalesce(status::text,'done')) from servers where uuid='$JS'")" != installing ]; }
wait_for 600 "the install" installed
check "Wings installed the server" "$(psql_panel "select coalesce(status::text,'installed') from servers where uuid='$JS'")" "installed"
running() { [ "$(state)" = running ]; }
wait_for 400 "the server to start" running
check "Wings reports it running (done line seen)" "$(state)" "running"
[ "$(state)" = running ] || { echo "--- server log"; docker logs --tail 30 "$JS" 2>&1; }

echo "== routing a real server"
r=$(api POST $A/hostnames "{\"server\":\"$JS\",\"hostname\":\"wings.play.example.com\"}")
check "hostname assigned" "$r" "HTTP 200"
s=$(body POST $A/sync)
check "live after the pass" "$(echo "$s" | jq -r '.live_hostnames|join(",")')" "wings.play.example.com"
check "routed to the node's allocation through the FRA gateways" \
  "$(docker run --rm --network gcp-lab_mgmt curlimages/curl:8.11.1 -sS -X POST http://10.50.0.21:8080/minekube.gate.v1.GateService/GetConfig -H 'Content-Type: application/json' -H 'Connect-Protocol-Version: 1' --data '{}' | jq -r '.payload // .config // .' )" "10.30.0.1:25601"
p=""; for _ in $(seq 1 15); do p=$(ping 10.10.0.11:25565 --host wings.play.example.com); [[ "$p" == *wings-real* ]] && break; sleep 2; done
check "a player reaches the real server through gw-in-1 -> FRA (status MOTD)" "$p" "wings-real"
check "...and through gw-in-2" "$(ping 10.10.0.12:25565 --host wings.play.example.com)" "wings-real"
check "the client API shows it live" "$(body GET /api/client/servers/$JS/gate-routing)" '"live":true'

echo "== panel changes through Wings"
r=$(api POST /api/client/servers/$JS/power '{"action":"stop"}')
check "stop through the panel" "$r" "HTTP 20"
stopped() { [ "$(state)" = offline ]; }
wait_for 90 "the server to stop" stopped
check "the hostname stays assigned while the server is off" "$(body GET "$A/hostnames?server=$JS" | jq -r '.[0].hostname')" "wings.play.example.com"
api POST /api/client/servers/$JS/power '{"action":"start"}' >/dev/null
wait_for 400 "the server to start again" running
p=""; for _ in $(seq 1 15); do p=$(ping 10.10.0.11:25565 --host wings.play.example.com); [[ "$p" == *wings-real* ]] && break; sleep 2; done
check "back after a restart" "$p" "wings-real"

r=$(api PUT $A/servers/$JS/routing '{"routing":"exclude"}')
check "an admin excludes the running server" "$r" "HTTP 200"
body POST $A/sync >/dev/null
check "...its hostname is flagged" "$(body GET $A/hostnames | jq -r '.[]|select(.hostname=="wings.play.example.com").server_excluded')" "true"
check "...and no longer routed" "$(ping 10.10.0.11:25565 --host wings.play.example.com)" "unexpected end of file"
api PUT $A/servers/$JS/routing '{"routing":null}' >/dev/null
body POST $A/sync >/dev/null
check "...back when the exclusion is lifted" "$(ping 10.10.0.11:25565 --host wings.play.example.com)" "wings-real"

if [ "${1:-}" = keep ]; then
  echo; echo "kept: node $NODE_NAME, servers wings-java ($JS) and wings-bot ($BS); remove with lab/wings-check.sh down"
else
  echo "== deleting through the panel"
  r=$(api DELETE /api/admin/servers/$JS '{"force":false,"delete_backups":true}')
  check "the panel deletes the server on Wings" "$r" "HTTP 20"
  gone() { ! docker inspect "$JS" >/dev/null 2>&1; }
  wait_for 60 "the container to go" gone
  check "Wings removed its container" "$(docker inspect "$JS" >/dev/null 2>&1 && echo present || echo gone)" "gone"
  check "its hostname went with it" "$(psql_panel "select count(*) from gate_hostnames where hostname='wings.play.example.com'")" "0"
  rec=""; for _ in $(seq 1 20); do rec=$(./lab.sh dns); [[ "$rec" != *wings.play.example.com* ]] && break; sleep 1; done
  check_not "...and its DNS record (background pass)" "$rec" "wings.play.example.com"
  p=$(sleep 6; ping 10.10.0.11:25565 --host wings.play.example.com)
  check "...and its route" "$p" "unexpected end of file"
  down
fi

echo
echo "passed: $PASS  failed: $FAIL"
[ "$FAIL" -eq 0 ]
