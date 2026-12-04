#!/usr/bin/env bash
# Sets up (or removes) the HTTPS fallback control channel for one gateway:
# a Cloudflare Tunnel to the gateway's API front, behind Cloudflare Access
# with a service token only the panel holds (STUDY D15).
#
#   CF_API_TOKEN_FILE=FILE deploy/cloudflare/gate-api-tunnel.sh create GATEWAY HOSTNAME
#   CF_API_TOKEN_FILE=FILE deploy/cloudflare/gate-api-tunnel.sh delete GATEWAY
#
# create makes:
#   - tunnel `gate-api-GATEWAY` (remotely managed), routing HOSTNAME to the
#     gateway's Caddy at http://127.0.0.1:8445. cloudflared there also checks
#     the Access JWT, so the API stays closed even if the Access app is removed;
#   - Access service token `gate-panel GATEWAY`, policy and app on HOSTNAME;
#   - a proxied CNAME HOSTNAME -> <tunnel>.cfargotunnel.com.
# and writes, 0600, into ./GATEWAY.tunnel/:
#   gateway.env   CF_TUNNEL_TOKEN=... for the gateway's .env
#   panel.env     the fallback URL and Access client id/secret for the panel
#
# HOSTNAME must be one label below the zone (api-gw1.example.com, not
# api.gw1.example.com): Cloudflare's free certificate covers only *.zone.
#
# This token is for setup only; the panel's own token stays zone-scoped. It needs:
#   Account: Cloudflare Tunnel Edit, Access: Apps and Policies Edit,
#            Access: Service Tokens Edit
#   Zone:    DNS Edit, Zone Read (the zone of HOSTNAME)
# The Access team name is read with Access: Organizations Read, or set CF_ACCESS_TEAM.
set -euo pipefail
B=https://api.cloudflare.com/client/v4
usage() { sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
[ $# -ge 2 ] || usage
CMD=$1 GW=$2 HOST=${3:-}
[[ "$GW" =~ ^[A-Za-z0-9_-]{1,64}$ ]] || { echo "gateway name: letters, digits, - and _"; exit 2; }
T=$(tr -d '[:space:]' < "${CF_API_TOKEN_FILE:?set CF_API_TOKEN_FILE}")
cf() { # METHOD PATH [JSON]: prints .result, fails with Cloudflare's message
  local out; out=$(curl -sS -X "$1" "$B$2" -H "Authorization: Bearer $T" -H 'Content-Type: application/json' ${3:+--data "$3"})
  if [ "$(jq -r .success <<<"$out")" != true ]; then echo "cloudflare: $1 $2: $(jq -c '.errors' <<<"$out")" >&2; return 1; fi
  jq -c .result <<<"$out"
}
TUNNEL="gate-api-$GW" LABEL="gate-panel $GW" TAG="gate-api-tunnel:$GW"

zone_of() { # longest zone the token can see that HOST ends with
  local z; for z in $(cf GET "/zones?per_page=50" | jq -r '.[].name' | awk '{print length, $0}' | sort -rn | cut -d' ' -f2); do
    [[ "$1" == *".$z" ]] && { echo "$z"; return; }
  done
  echo "no zone visible to this token contains $1" >&2; return 1
}

if [ "$CMD" = create ]; then
  [ -n "$HOST" ] || usage
  ZONE=$(zone_of "$HOST")
  if [[ "${HOST%."$ZONE"}" == *.* ]]; then
    sub=${HOST%."$ZONE"}
    echo "$HOST is more than one label below $ZONE: the free edge certificate covers only *.$ZONE." >&2
    echo "Use e.g. ${sub//./-}.$ZONE, or Advanced Certificate Manager." >&2; exit 1
  fi
  Z=$(cf GET "/zones?name=$ZONE"); ZID=$(jq -r '.[0].id' <<<"$Z"); ACC=$(jq -r '.[0].account.id' <<<"$Z")
  [ "$(cf GET "/accounts/$ACC/cfd_tunnel?name=$TUNNEL&is_deleted=false" | jq length)" = 0 ] || { echo "tunnel $TUNNEL exists; delete it first"; exit 1; }
  [ "$(cf GET "/zones/$ZID/dns_records?name=$HOST" | jq length)" = 0 ] || { echo "a DNS record for $HOST exists; refusing to replace it"; exit 1; }
  TEAM=${CF_ACCESS_TEAM:-}
  [ -n "$TEAM" ] || TEAM=$({ cf GET "/accounts/$ACC/access/organizations" 2>/dev/null || true; } | jq -r '.auth_domain // empty' | sed 's/\.cloudflareaccess\.com$//')
  [ -n "$TEAM" ] || { echo "cannot read the Access team name; set CF_ACCESS_TEAM (Zero Trust -> Settings -> Custom pages, <team>.cloudflareaccess.com)"; exit 1; }

  OUT="./$GW.tunnel"; mkdir -p "$OUT"; chmod 700 "$OUT"; umask 077
  ST=$(cf POST "/accounts/$ACC/access/service_tokens" "$(jq -nc --arg n "$LABEL" '{name:$n,duration:"8760h"}')")
  POL=$(cf POST "/accounts/$ACC/access/policies" "$(jq -nc --arg n "$LABEL" --arg t "$(jq -r .id <<<"$ST")" \
    '{name:$n,decision:"non_identity",include:[{service_token:{token_id:$t}}]}')")
  APP=$(cf POST "/accounts/$ACC/access/apps" "$(jq -nc --arg n "$TUNNEL" --arg h "$HOST" --arg p "$(jq -r .id <<<"$POL")" \
    '{name:$n,domain:$h,type:"self_hosted",session_duration:"24h",app_launcher_visible:false,service_auth_401_redirect:true,policies:[{id:$p,precedence:1}]}')")
  TUN=$(cf POST "/accounts/$ACC/cfd_tunnel" "$(jq -nc --arg n "$TUNNEL" '{name:$n,config_src:"cloudflare"}')"); TID=$(jq -r .id <<<"$TUN")
  cf PUT "/accounts/$ACC/cfd_tunnel/$TID/configurations" "$(jq -nc --arg h "$HOST" --arg team "$TEAM" --arg aud "$(jq -r .aud <<<"$APP")" \
    '{config:{ingress:[{hostname:$h,service:"http://127.0.0.1:8445",originRequest:{access:{required:true,teamName:$team,audTag:[$aud]}}},{service:"http_status:404"}]}}')" >/dev/null
  cf POST "/zones/$ZID/dns_records" "$(jq -nc --arg n "$HOST" --arg c "$TID.cfargotunnel.com" --arg tag "$TAG" \
    '{type:"CNAME",name:$n,content:$c,proxied:true,ttl:1,comment:$tag}')" >/dev/null
  printf 'CF_TUNNEL_TOKEN=%s\n' "$(cf GET "/accounts/$ACC/cfd_tunnel/$TID/token" | jq -r .)" > "$OUT/gateway.env"
  printf 'API_FALLBACK_URL=https://%s\nACCESS_CLIENT_ID=%s\nACCESS_CLIENT_SECRET=%s\n' \
    "$HOST" "$(jq -r .client_id <<<"$ST")" "$(jq -r .client_secret <<<"$ST")" > "$OUT/panel.env"
  echo "created tunnel $TUNNEL ($TID), Access app and service token for https://$HOST"
  echo "  $OUT/gateway.env -> append to the gateway's .env, then: cp cloudflare-tunnel.caddy enabled/ && docker compose --profile tunnel up -d"
  echo "  $OUT/panel.env   -> the gateway's Fallback API URL and Access client id/secret in the panel"
  echo "The service token expires in a year; renew it in Zero Trust -> Access -> Service auth."
elif [ "$CMD" = delete ]; then
  ACC=$(cf GET "/accounts?per_page=50" | jq -r '.[0].id // empty')
  [ -n "$ACC" ] || ACC=$(cf GET "/zones?per_page=1" | jq -r '.[0].account.id')
  TID=$(cf GET "/accounts/$ACC/cfd_tunnel?name=$TUNNEL&is_deleted=false" | jq -r '.[0].id // empty')
  for a in $(cf GET "/accounts/$ACC/access/apps" | jq -r --arg n "$TUNNEL" '.[]|select(.name==$n).id'); do
    cf DELETE "/accounts/$ACC/access/apps/$a" >/dev/null && echo "deleted Access app $TUNNEL"; done
  for p in $(cf GET "/accounts/$ACC/access/policies" | jq -r --arg n "$LABEL" '.[]|select(.name==$n).id'); do
    cf DELETE "/accounts/$ACC/access/policies/$p" >/dev/null && echo "deleted Access policy $LABEL"; done
  for s in $(cf GET "/accounts/$ACC/access/service_tokens" | jq -r --arg n "$LABEL" '.[]|select(.name==$n).id'); do
    cf DELETE "/accounts/$ACC/access/service_tokens/$s" >/dev/null && echo "deleted service token $LABEL"; done
  for z in $(cf GET "/zones?per_page=50" | jq -r '.[].id'); do
    # zones this token may list but not edit are skipped
    for r in $({ cf GET "/zones/$z/dns_records?per_page=500" 2>/dev/null || echo '[]'; } | jq -r --arg t "$TAG" '.[]|select(.comment==$t).id'); do
      cf DELETE "/zones/$z/dns_records/$r" >/dev/null && echo "deleted DNS record ($TAG)"; done
  done
  if [ -n "$TID" ]; then
    cf DELETE "/accounts/$ACC/cfd_tunnel/$TID/connections" >/dev/null || true
    cf DELETE "/accounts/$ACC/cfd_tunnel/$TID" >/dev/null && echo "deleted tunnel $TUNNEL"
  fi
  echo "on the gateway: docker compose stop cloudflared && rm enabled/cloudflare-tunnel.caddy && docker compose restart caddy; clear its fallback in the panel"
else
  usage
fi
