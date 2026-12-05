#!/usr/bin/env bash
# End-to-end checks for the prototype. Rebuilds the lab state from scratch
# (gateway configs, DNS, gatectl state) and asserts routing, PROXY
# behaviour, failover, readiness gating, DNS and panel-driven changes.
set -uo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
cd "$LAB"
compose() { docker compose -f "$LAB/compose.yml" "$@"; }
psql_panel() { docker compose -f "$LAB/panel/compose.yml" exec -T db psql -U panel -d panel -qtAc "$1"; }
CFG=/lab/.run/e2e.yaml
gatectl() { compose exec -T gatectl /opt/bin/gatectl -c "$CFG" "$@"; }
ping() { compose exec -T player /opt/bin/mcping "$@" 2>&1; }
trusted_ping() { docker run --rm --network container:gcp-lab-gw-in-1-1 -v "$LAB/.run/bin":/opt/bin:ro debian:bookworm-slim /opt/bin/mcping "$@" 2>&1; }

PASS=0; FAIL=0
check() { # name, haystack, needle
  if [[ "$2" == *"$3"* ]]; then PASS=$((PASS+1)); echo "  ok   $1"; else FAIL=$((FAIL+1)); echo "  FAIL $1"; echo "       expected to contain: $3"; echo "       got: ${2:0:400}"; fi
}
check_not() {
  if [[ "$2" != *"$3"* ]]; then PASS=$((PASS+1)); echo "  ok   $1"; else FAIL=$((FAIL+1)); echo "  FAIL $1 (unexpected: $3)"; fi
}

echo "== reset lab"
./lab.sh up >/dev/null 2>&1 || { echo "lab up failed"; exit 1; }
rm -f .run/e2e-state.json
psql_panel "update servers set suspended=false"
{ cat gatectl.yaml; echo "state_file: /lab/.run/e2e-state.json"; } > .run/e2e.yaml

echo "== initial apply"
out=$(gatectl apply)
check "applies every gateway"            "$out" "gw-in-3: applied"
check "3 hostnames live (broken is unroutable)" "$out" "3 hostname(s) live"
check "creates DNS for survival"         "$out" '"name":"survival.play.example.com","type":"CNAME","content":"edge-eu.play.example.com","proxied":false'
plan=$(gatectl plan)
check "broken flagged unroutable"        "$plan" "UNROUTABLE (allocation 0.0.0.0:25570"
out=$(gatectl apply)
check_not "second apply is a no-op"      "$out" "applied"

echo "== routing"
check "survival via gw-in-1 keeps player IP through 2 hops" "$(ping 10.10.0.11:25565 --host survival.play.example.com --login)" "fra-survival host=survival.play.example.com client=10.10.0.2"
check "survival via gw-in-2"             "$(ping 10.10.0.12:25565 --host survival.play.example.com --login)" "client=10.10.0.2"
check "status ping reaches survival"     "$(ping 10.10.0.11:25565 --host survival.play.example.com)" "fra-survival"
check "creative status is not survival's (hop ping cache off)" "$(ping 10.10.0.11:25565 --host creative.play.example.com)" "fra-creative host=creative.play.example.com"
check "skyblock direct via gw-in-3"      "$(ping 10.10.0.13:25565 --host skyblock.play.example.com --login)" "ams-skyblock host=skyblock.play.example.com"
check "unknown host: closed, no answer"    "$(ping 10.10.0.11:25565 --host nope.play.example.com)" "unexpected end of file"
check "skyblock not served by EU ingress" "$(ping 10.10.0.11:25565 --host skyblock.play.example.com)" "unexpected end of file"
check "Forge-style handshake host still matches" "$(ping 10.10.0.11:25565 --host $'survival.play.example.com\0FML3\0' --login)" "fra-survival"

echo "== PROXY protocol on proxy-mode gateways (Gate v0.83.4 behaviour)"
check "spoofed header from untrusted host is rejected" "$(ping 10.20.0.21:25565 --host survival.play.example.com --proxy-v2 1.2.3.4:5555 --login)" "error"
check "trusted upstream header is honoured" "$(trusted_ping 10.20.0.21:25565 --host survival.play.example.com --proxy-v2 1.2.3.4:5555 --login)" "client=1.2.3.4"
check "headerless direct connection is ALSO accepted (firewall needed)" "$(ping 10.20.0.21:25565 --host survival.play.example.com --login)" "client=10.20.0.99"

echo "== graph validation (D14)"
{ cat .run/e2e.yaml | sed 's/^links:/links:\n  - { from: gw-in-1, to: gw-in-3, priority: 9 }/'; } > .run/e2e-bad.yaml
bad=$(compose exec -T gatectl /opt/bin/gatectl -c /lab/.run/e2e-bad.yaml apply 2>&1)
check "link into a direct gateway refuses apply" "$bad" "refusing to apply"
check "...with a D14 explanation"        "$bad" "(D14)"

echo "== failover and degraded add"
compose stop gw-fra-a >/dev/null 2>&1
# Docker bridge churn right after a container stops can disturb the first
# connections on this host (even player -> ingress), so allow a few tries.
fo=""; for i in 1 2 3 4; do fo=$(ping 10.10.0.11:25565 --host survival.play.example.com --login --timeout 20); [[ "$fo" == *client=10.10.0.2* ]] && break; sleep 3; done
check "gw-in-1 fails over to gw-fra-b"   "$fo" "client=10.10.0.2"
python3 - <<'EOF'
p='.run/e2e.yaml'; s=open(p).read()
s=s.replace("hostnames:\n", "hostnames:\n  - hostname: newbie.play.example.com\n    server: newbie\n", 1)
open(p,'w').write(s)
EOF
out=$(gatectl apply)
check "unreachable gateway does not block apply" "$out" "gw-fra-a: unreachable, using last known routes"
check "new hostname uses ready hop only" "$out" "newbie.play.example.com (1/2 hops)"
check "new hostname gets DNS once ingress carries it" "$out" '"name":"newbie.play.example.com"'
nb=""; for i in 1 2 3; do nb=$(ping 10.10.0.11:25565 --host newbie.play.example.com --login --timeout 20); [[ "$nb" == *fra-newbie* ]] && break; sleep 3; done
check "newbie reachable while fra-a is down" "$nb" "fra-newbie"
compose start gw-fra-a >/dev/null 2>&1; sleep 3
out=$(gatectl apply)
check "fra-a gets newbie when back"      "$out" "gw-fra-a: applied"
check "ingress re-adds fra-a as next hop" "$(gatectl render gw-in-1)" "- 10.20.0.21:25565"
check_not "converged after one pass"     "$(gatectl apply)" "applied"

echo "== panel-driven changes"
psql_panel "update servers set suspended=true where name='creative'"
gatectl apply >/dev/null
check "suspended server shows suspended MOTD" "$(ping 10.10.0.11:25565 --host creative.play.example.com)" "suspended"
psql_panel "update servers set suspended=false where name='creative'"
gatectl apply >/dev/null
check "unsuspended server is back"       "$(ping 10.10.0.11:25565 --host creative.play.example.com --login)" "fra-creative"

echo "== DNS state"
dns=$(./lab.sh dns)
check "operator edge records untouched"  "$dns" '"name":"edge-eu.play.example.com","proxied":false,"ttl":1,"type":"A","zone_id":"zone-example"'
check "hostname records are tagged"      "$dns" '"comment":"calagopus-gate:'
check_not "no proxied records"           "$dns" '"proxied":true'

echo "== persistence"
compose restart gw-in-2 >/dev/null 2>&1; sleep 3
check_not "restarted gateway kept its routes" "$(gatectl apply)" "gw-in-2: applied"

echo
echo "passed: $PASS  failed: $FAIL"
[ "$FAIL" -eq 0 ]
