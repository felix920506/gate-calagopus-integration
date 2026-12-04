#!/usr/bin/env bash
# Certificates for the LAN control channel (STUDY D17): self-signed, no CA.
# Run in the gateway's compose directory (e.g. /opt/gate); files go to ./lan/.
#
#   lan-tls.sh init ADDRESS...        gateway certificate for these IPs / DNS
#                                     names (the host in the panel's API URL
#                                     must be one of them); prints what the
#                                     panel should trust
#   lan-tls.sh trust-panel FILE|-     trust a panel client certificate (PEM,
#                                     from the panel: Settings -> LAN client
#                                     certificate); several may be trusted
#   lan-tls.sh untrust-panel FINGERPRINT
#   lan-tls.sh renew ADDRESS...       stage a new gateway certificate; add it in
#                                     the panel, then: lan-tls.sh activate
#   lan-tls.sh activate               switch Caddy to the staged certificate
#   lan-tls.sh show                   fingerprints on both sides
#
# Each change reloads Caddy when it is running. Certificates are ECDSA P-256,
# valid 10 years; fingerprints are SHA-256, as the panel shows them.
set -euo pipefail
# file arguments are relative to where the script was run, not to lan/
abs() { case "$1" in -|/*) echo "$1" ;; *) echo "$PWD/$1" ;; esac; }
[ "${1:-}" = trust-panel ] && [ $# -ge 2 ] && set -- "$1" "$(abs "$2")" "${@:3}"
D=${LAN_TLS_DIR:-$PWD/lan}
mkdir -p "$D"; cd "$D"; D=$PWD
usage() { sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
fp() { openssl x509 -noout -fingerprint -sha256 -in "$1" | sed 's/^.*=//'; }

reload() {
  # compose directory = parent of lan/ unless LAN_TLS_DIR points elsewhere
  local dir; dir=$(dirname "$D")
  if [ -f "$dir/compose.yml" ] && (cd "$dir" && docker compose ps --status running caddy 2>/dev/null | grep -q caddy); then
    (cd "$dir" && docker compose exec -T caddy caddy reload --force --config /etc/caddy/Caddyfile >/dev/null) &&
      echo "caddy reloaded" || echo "caddy reload failed; check: docker compose logs caddy" >&2
  fi
}

# ADDRESS... -> subjectAltName value
sans() {
  local out="" a
  for a in "$@"; do
    if [[ "$a" =~ ^[0-9.]+$ || "$a" == *:* ]]; then out+="IP:$a,"
    elif [[ "$a" =~ ^[A-Za-z0-9.-]+$ ]]; then out+="DNS:$a,"
    else echo "not an IP address or DNS name: $a" >&2; exit 2; fi
  done
  echo "${out%,}"
}

# new_cert CERT KEY ADDRESS...
new_cert() {
  local crt=$1 key=$2; shift 2
  [ $# -ge 1 ] || { echo "give the address(es) the panel uses to reach this gateway"; exit 2; }
  local cfg; cfg=$(mktemp); trap 'rm -f "$cfg"' RETURN
  cat > "$cfg" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = gate-api $(hostname -s 2>/dev/null || echo gateway)
[ext]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = serverAuth
subjectKeyIdentifier = hash
subjectAltName = $(sans "$@")
EOF
  (umask 077; openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 3653 \
    -config "$cfg" -keyout "$key" -out "$crt" 2>/dev/null)
  chmod 644 "$crt"
  # Caddy runs as root in its image; keep the key private on the host
  chmod 600 "$key"
}

show_gateway() {
  echo "Gateway certificate ($1): $(fp "$1")"
  openssl x509 -noout -ext subjectAltName -in "$1" 2>/dev/null | tail -n +2 | sed 's/^ */  names: /'
}

CMD=${1:-}; shift || true
case "$CMD" in
  init)
    [ ! -f gateway.crt ] || { echo "lan/gateway.crt exists; use renew + activate to replace it"; exit 1; }
    new_cert gateway.crt gateway.key "$@"
    touch panel-clients.pem
    show_gateway gateway.crt
    echo
    echo "In the panel: Gateways -> Edit -> API URL https://$1:8446, then 'Fetch' the"
    echo "certificate and check that its fingerprint is the one above (or paste lan/gateway.crt)."
    echo "Next: lan-tls.sh trust-panel <the panel's client certificate>"
    ;;
  trust-panel)
    [ $# -eq 1 ] || usage
    tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
    if [ "$1" = - ]; then cat > "$tmp/in.pem"
    else [ -r "$1" ] || { echo "cannot read $1"; exit 1; }; cat "$1" > "$tmp/in.pem"; fi
    # split the input into single certificates and check each one
    awk -v d="$tmp" '/-----BEGIN CERTIFICATE-----/{n++; f=d"/c"n".pem"} f{print > f} /-----END CERTIFICATE-----/{f=""}' "$tmp/in.pem"
    ls "$tmp"/c*.pem >/dev/null 2>&1 || { echo "no PEM certificate in the input"; exit 1; }
    touch panel-clients.pem
    have=$(awk -v d="$tmp" '/-----BEGIN CERTIFICATE-----/{n++; f=d"/h"n".pem"} f{print > f} /-----END CERTIFICATE-----/{f=""}' panel-clients.pem
           for h in "$tmp"/h*.pem; do if [ -f "$h" ]; then fp "$h"; fi; done)
    for c in "$tmp"/c*.pem; do
      openssl x509 -noout -in "$c" || { echo "not a valid certificate"; exit 1; }
      f=$(fp "$c")
      if grep -qx "$f" <<<"$have"; then echo "already trusted: $f"; continue; fi
      openssl x509 -noout -ext extendedKeyUsage -in "$c" 2>/dev/null | grep -q "Client Authentication" ||
        { echo "not a TLS client certificate (no clientAuth usage): $f"; exit 1; }
      cat "$c" >> panel-clients.pem; echo "trusted panel certificate $f"
    done
    chmod 644 panel-clients.pem
    reload
    ;;
  untrust-panel)
    [ $# -eq 1 ] || usage
    tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
    awk -v d="$tmp" '/-----BEGIN CERTIFICATE-----/{n++; f=d"/h"n".pem"} f{print > f} /-----END CERTIFICATE-----/{f=""}' panel-clients.pem
    want=$(tr '[:lower:]' '[:upper:]' <<<"$1"); : > "$tmp/out.pem"; found=0
    for h in "$tmp"/h*.pem; do
      [ -f "$h" ] || continue
      if [ "$(fp "$h")" = "$want" ]; then found=1; else cat "$h" >> "$tmp/out.pem"; fi
    done
    [ $found = 1 ] || { echo "no trusted panel certificate has fingerprint $want"; exit 1; }
    [ -s "$tmp/out.pem" ] || echo "warning: no panel certificate is trusted now; the LAN channel refuses every client" >&2
    cat "$tmp/out.pem" > panel-clients.pem; echo "removed $want"
    reload
    ;;
  renew)
    new_cert gateway.next.crt gateway.next.key "$@"
    show_gateway gateway.next.crt
    echo
    echo "Add it in the panel first (Gateways -> Edit -> Gateway certificate: keep the current"
    echo "one and append lan/gateway.next.crt, or Fetch after activating), then: lan-tls.sh activate"
    ;;
  activate)
    [ -f gateway.next.crt ] || { echo "nothing staged; run lan-tls.sh renew first"; exit 1; }
    mv gateway.crt gateway.old.crt; mv gateway.key gateway.old.key
    mv gateway.next.crt gateway.crt; mv gateway.next.key gateway.key
    show_gateway gateway.crt
    echo "the previous certificate is kept as lan/gateway.old.crt; remove it from the panel once it syncs"
    reload
    ;;
  show)
    if [ -f gateway.crt ]; then show_gateway gateway.crt; else echo "no gateway certificate yet (lan-tls.sh init)"; fi
    if [ -f gateway.next.crt ]; then show_gateway gateway.next.crt; fi
    echo "Trusted panel certificates:"
    tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
    [ ! -f panel-clients.pem ] || awk -v d="$tmp" '/-----BEGIN CERTIFICATE-----/{n++; f=d"/h"n".pem"} f{print > f} /-----END CERTIFICATE-----/{f=""}' panel-clients.pem
    n=0; for h in "$tmp"/h*.pem; do [ -f "$h" ] || continue; n=$((n+1)); echo "  $(fp "$h")  $(openssl x509 -noout -subject -in "$h" | sed 's/^subject=//')"; done
    [ $n -gt 0 ] || echo "  none (lan-tls.sh trust-panel)"
    ;;
  *) usage ;;
esac
