# Setting up a Gate gateway

This directory is the kit for one gateway host: Gate in Lite mode, and Caddy
in front of Gate's API so that only the panel can change its routes. This
guide covers the gateway side from an empty host to a gateway the panel can
manage, including how the panel authenticates on each channel.

- Installing the extension and configuring the panel: [`INSTALL.md`](../../INSTALL.md).
- A Gate that already carries players: put the API front next to it without
  restarting it, as in [INSTALL.md B2](../../INSTALL.md#b2-put-the-api-front-in-place-without-touching-gate),
  then come back here for the channel and its checks.
- Rollout order, safety nets and rollback: the [runbook](../README.md).

## Contents

1. [What runs on a gateway](#what-runs-on-a-gateway)
2. [How the panel authenticates](#how-the-panel-authenticates)
3. [Set up the host](#1-set-up-the-host)
4. [Choose the role: ingress or inner](#2-choose-the-role-ingress-or-inner)
5. [Create the API token](#3-create-the-api-token)
6. [Set up the primary channel](#4-set-up-the-primary-channel)
7. [Add a fallback (optional)](#5-add-a-fallback-optional)
8. [Firewall](#6-firewall)
9. [Start and verify](#7-start-and-verify)
10. [Register the gateway in the panel](#8-register-the-gateway-in-the-panel)
11. [Updating](#updating)
12. [Rotating credentials](#rotating-credentials)
13. [Troubleshooting](#troubleshooting)

## What runs on a gateway

```
 players ──► :25565  Gate (Lite mode)        routes from the panel, persisted in gate/config.yml
                      │
                      └─ API 127.0.0.1:8080  no authentication: never reachable from outside
                               ▲
 panel ──► channel ──► Caddy ──┘             checks who is calling, then the bearer token
```

| File | What it is |
|---|---|
| `compose.yml` | Gate, Caddy and (with `--profile tunnel`) cloudflared, all on host networking |
| `ingress.yml`, `inner.yml` | Gate config templates; one becomes `gate/config.yml` |
| `env.example` | Copied to `.env`: the API token and per-channel settings |
| `Caddyfile` | The API front. Always serves the tailnet port `:8444`; imports `enabled/*.caddy` |
| `lan-https.caddy`, `cloudflare-tunnel.caddy`, `public-https.caddy` | Optional entry points. Each is off until copied into `enabled/` |
| `lan-tls.sh` | Certificates for the LAN channel, written to `lan/` |
| `nftables.conf` | Host firewall example |

## How the panel authenticates

Gate's API has no authentication of its own, so it only listens on loopback,
and Caddy is the only way in. Every request has to pass **two** checks:

1. **Who is calling**, decided by the channel, before any HTTP is read.
2. **The bearer token** (`Authorization: Bearer <GATE_API_TOKEN>`), the same
   on every channel of a gateway. Each gateway should have its own token.

Anything that fails either check gets `401 unauthorized` (or no TLS session
at all, on the LAN channel). Only requests that pass both reach Gate.

| Channel | Port on the gateway | Check 1: who is calling | Encryption |
|---|---|---|---|
| **Tailnet** (primary) | `:8444`, on `tailscale0` | The tailnet policy lets only `tag:gate-panel` devices reach `tag:gate:8444`. Caddy also requires a tailnet source address. | WireGuard |
| **LAN** (primary) | `:8446` | Mutual TLS: the panel must present a client certificate this gateway trusts (`lan/panel-clients.pem`), and come from `LAN_PANEL_IPS`. The panel in turn accepts only this gateway's own certificate. | TLS, both certificates pinned |
| **Cloudflare Tunnel** (fallback) | none inbound; Caddy listens on `127.0.0.1:8445` for cloudflared | A Cloudflare Access service token, checked at Cloudflare's edge and again by cloudflared (the Access JWT). | TLS to Cloudflare, then the tunnel. **Cloudflare sees the traffic, token included.** |
| **Public HTTPS** (fallback, or primary when nothing else works) | `:8443` (and `:80` for the certificate) | Source IP in `PANEL_IPS`. | TLS (a public certificate from Let's Encrypt) |

The panel uses the fallback only when the primary can't be reached at all;
a 401 from the primary is reported, never retried on the fallback.

Two more trust boundaries are on the player side:

- **Inner gateways** accept connections only with a PROXY protocol header,
  and only from the egress IPs in `proxyProtocolTrustedProxies`. Anyone who
  can reach an inner gateway directly could claim any player address, so the
  firewall must let only the upstream gateways in.
- **Gate's API** must never be reachable from outside: keep
  `api.bind: 127.0.0.1:8080`, and never publish 8080.

## 1. Set up the host

Requirements: Linux with Docker Compose v2, `openssl`, and for the firewall,
`nft`. The gateway must reach the node addresses of the servers it routes to.

```sh
git clone https://github.com/felix920506/gate-calagopus-integration
sudo mkdir -p /opt/gate && sudo cp -r gate-calagopus-integration/deploy/gate/. /opt/gate/
cd /opt/gate
```

The rest of this guide runs in `/opt/gate`.

## 2. Choose the role: ingress or inner

```sh
mkdir -p gate
cp ingress.yml gate/config.yml     # players connect here; your edge DNS records point at it
# or
cp inner.yml gate/config.yml       # only other gateways connect here, with PROXY protocol
```

For an **inner** gateway, edit `proxyProtocolTrustedProxies` in
`gate/config.yml` to list the egress IPs of every gateway that links to it.
Gate doesn't reload this list without a restart, and a restart drops the
players connected through it, so use a range wide enough for future upstream
gateways.

Both templates already set what the panel needs: Lite mode on, one
placeholder route (Gate refuses an empty list; there is deliberately no
catch-all, so unknown addresses get no answer), and the API on
`127.0.0.1:8080`. Keep a copy of the template:
once the panel manages the gateway, Gate rewrites `gate/config.yml` (without
comments) after each change. The panel only ever changes `lite.routes`.

## 3. Create the API token

```sh
cp env.example .env && chmod 600 .env
sed -i "s/^GATE_API_TOKEN=.*/GATE_API_TOKEN=$(openssl rand -hex 32)/" .env
grep ^GATE_API_TOKEN= .env         # you enter this value in the panel, in step 8
```

Treat it like a password: with it, and a way through one of the channels,
anyone can change this gateway's routes. Don't reuse it across gateways.

## 4. Set up the primary channel

Pick **one**: the tailnet when the panel and the gateway are on different
networks, the LAN when they share a private network. Public HTTPS as the only
channel works too (see [step 5](#public-https)), but needs an open port.

### Tailnet (Tailscale or Headscale)

The tailnet decides who may connect; nothing is opened on the internet.

1. **Policy.** Merge [`../tailscale/policy.hujson`](../tailscale/policy.hujson)
   into your tailnet policy. It allows `tag:gate-panel` → `tag:gate:8444` and
   nothing else between those tags; its `tests` block fails the policy save if
   a later edit lets a gateway reach the panel, or the panel reach port 22 or
   8080 on a gateway.
2. **Keys.** Create an auth key with the tag `tag:gate` for the gateways, and
   one with `tag:gate-panel` for the panel host. Tagged devices don't expire,
   so the address stays the same. With Headscale, create them with
   `headscale preauthkeys create … --tags tag:gate` (see `--help` for the
   user flag your version needs); the clients are the same Tailscale clients.
3. **Join the gateway:**

   ```sh
   curl -fsSL https://tailscale.com/install.sh | sh
   sudo tailscale up --auth-key=<tag:gate key> --hostname=<gateway name>
   tailscale ip -4                  # the panel's API URL is http://<this address>:8444
   ```

   For Headscale, add `--login-server=https://<your headscale>`.
4. **Join the panel host** the same way with the `tag:gate-panel` key, on the
   host (not in the panel container). The container reaches the tailnet
   through the host.

`:8444` is in the base `Caddyfile`, so there is nothing to enable. Plain
`http://` is fine here: WireGuard encrypts and authenticates both ends, and
the panel accepts plain HTTP only for tailnet, private and loopback addresses.

### LAN (mutual TLS)

Self-signed certificates on both sides, no CA: each side accepts only the
certificates the other side gave it.

1. **Give the gateway a fixed LAN address.**
2. **Gateway certificate.** List every address or DNS name the panel might
   use in the URL:

   ```sh
   ./lan-tls.sh init 192.168.10.21
   ```

   It writes `lan/gateway.crt` and `lan/gateway.key` and prints the
   certificate's SHA-256 fingerprint. Note it: you check it in the panel in
   step 8.
3. **Trust the panel's client certificate.** In the panel (once the
   extension is installed): **Admin → Extensions → Gate Routing → Configure →
   Settings → LAN client certificate → Download panel-client.pem**. Copy `panel-client.pem` to
   the gateway, then:

   ```sh
   ./lan-tls.sh trust-panel panel-client.pem
   ./lan-tls.sh show                # fingerprints on both sides
   ```

   Compare the fingerprint with the one the panel shows. The file holds only
   the public certificate; the panel's private key never leaves the panel.
4. **Allow the panel's address and enable the entry point.** Set
   `LAN_PANEL_IPS` in `.env` to the panel's LAN address (CIDRs, separated by
   spaces), then:

   ```sh
   cp lan-https.caddy enabled/
   ```

The panel's API URL is `https://<LAN address>:8446`.

## 5. Add a fallback (optional)

A fallback lets the panel keep changing routes while the primary channel is
down. Without one, a gateway that can't be reached keeps its last routes,
which is enough for many setups. Fallbacks can also be switched off panel-wide
(Settings → Fallback channels).

### Cloudflare Tunnel

No inbound port: cloudflared on the gateway dials out to Cloudflare. The
panel authenticates three times: the Access service token at Cloudflare's
edge, the Access JWT checked again by cloudflared on the gateway (so the API
stays closed even if someone deletes the Access app), and the bearer token in
Caddy.

1. On any machine with `curl` and `jq`, with a **setup** Cloudflare token
   (the permissions are listed at the top of the script; this token is not
   the panel's DNS token and isn't needed afterwards):

   ```sh
   CF_API_TOKEN_FILE=~/cf-setup-token deploy/cloudflare/gate-api-tunnel.sh create <gateway> api-<gateway>.example.com
   ```

   The hostname must be one label below the zone (`api-gw1.example.com`, not
   `api.gw1.example.com`): Cloudflare's free certificate covers only
   `*.example.com`. The script creates the tunnel, an Access app with a
   service token only the panel holds, and the DNS record, and writes two
   files (mode 0600) into `./<gateway>.tunnel/`:
   - `gateway.env`: the tunnel's connector token;
   - `panel.env`: the fallback URL, Access client ID and Access client secret.
2. On the gateway, append `gateway.env` to `.env`, then:

   ```sh
   cp cloudflare-tunnel.caddy enabled/
   ```

   and start with `--profile tunnel` in step 7.
3. Keep `panel.env` for step 8, then delete it. `gate-api-tunnel.sh delete
   <gateway>` removes the tunnel, Access app, service token and record.

Cloudflare terminates TLS, so it can see the API traffic, including the
bearer token. The panel's form says so next to the field.

### Public HTTPS

An open port, restricted to the panel's public addresses, with a public
certificate.

1. Create a DNS name for the gateway's API (for example
   `gw1.api.example.com`) that resolves to this host, DNS-only (not proxied).
2. In `.env`, set `API_HOSTNAME` to that name and `PANEL_IPS` to the panel's
   public egress address(es).
3. Enable the entry point:

   ```sh
   cp public-https.caddy enabled/
   ```

Caddy gets the certificate from Let's Encrypt over port 80, so port 80 must
be open while it does. The URL is `https://<API_HOSTNAME>:8443`, as the
fallback or as the only channel.

## 6. Firewall

Adapt [`nftables.conf`](nftables.conf) and load it:

- Fill in the sets: `upstreams` (inner gateways), `panel_lan` (LAN channel),
  `panel` (public HTTPS).
- Uncomment the lines for the channels you enabled. The tailnet port is open
  on `tailscale0` only; the tunnel needs nothing.
- On an **inner** gateway, replace `tcp dport 25565 accept` with the line
  restricted to `@upstreams`.

```sh
sudo nft -f nftables.conf
```

It replaces only its own table, so Tailscale's and Docker's rules stay. Don't
add `flush ruleset`. On a host that already has a firewall, merge these lines
into it instead: a drop in any nftables table wins, so loading this example
next to existing rules would also block whatever else the host serves. To
keep it across reboots, include it from `/etc/nftables.conf`.

## 7. Start and verify

```sh
docker compose up -d                       # add --profile tunnel for the Cloudflare Tunnel fallback
docker compose logs gate | grep -E 'lite mode|auto config reload'
ss -ltnp | grep -E ':(8080|8443|8444|8445|8446)\b'
```

Expect 8080 on `127.0.0.1` only, 8444, and one port per file in `enabled/`.

Then check that the API front lets only the panel in. Run these on the
gateway (`T` is the token):

```sh
T=$(sed -n 's/^GATE_API_TOKEN=//p' .env)
api() { curl -s -o /dev/null -w '%{http_code}\n' -X POST -H 'Content-Type: application/json' -d '{}' "$@"; }
R=minekube.gate.v1.GateService/GetStatus

api http://127.0.0.1:8080/$R                                       # 200: Gate itself, loopback only
api http://127.0.0.1:8444/$R -H "Authorization: Bearer $T"         # 401: not a tailnet address
```

From the **panel host**, on the channel you set up:

```sh
# tailnet
api http://<tailnet ip>:8444/$R                                    # 401: no token
api http://<tailnet ip>:8444/$R -H "Authorization: Bearer $T"      # 200
# LAN (trust the gateway's certificate; the panel's client certificate is only in the panel)
curl -sk https://<LAN address>:8446/                               # fails: no client certificate
# public HTTPS
api https://<API_HOSTNAME>:8443/$R                                 # 401: no token
```

And from a machine that is neither: the API ports should time out (closed by
the firewall) or answer 401. Never 200.

## 8. Register the gateway in the panel

**Admin → Extensions → Gate Routing → Configure → Gateways → Add**:

| Field | Value |
|---|---|
| API URL | `http://<tailnet ip>:8444` or `https://<LAN address>:8446` (or the public HTTPS URL if that is the only channel) |
| API token | `GATE_API_TOKEN` from `.env` |
| Gateway certificate (LAN TLS) | LAN only: click **Fetch from gateway**, and accept only if the fingerprint matches what `lan-tls.sh init` printed |
| Fallback API URL, Access client ID and secret | From `panel.env` for a tunnel, or `https://<API_HOSTNAME>:8443` for public HTTPS |
| Upstream address | `host:port` that other gateways dial to reach this one (inner gateways) |
| Egress IPs | The source addresses of this gateway's outgoing connections; the panel checks them against inner gateways' trusted proxies |
| Reaches nodes directly / Nodes / Locations | The nodes this gateway can reach without another hop |

The token and the Access secret are stored encrypted and never shown again.
On save, the panel probes the gateway and records its version, inbound mode
(direct or PROXY) and trusted proxies. A new gateway starts in **observe**
mode: the panel shows what it would change and touches nothing until you
switch it to managed (see [INSTALL.md](../../INSTALL.md)).

## Updating

`compose.yml` uses the `latest` tag of Gate, Caddy and cloudflared. Docker
doesn't fetch a newer image by itself: a gateway keeps the version it pulled
until you pull again.

```sh
docker compose pull caddy cloudflared && docker compose up -d caddy cloudflared
```

That updates the API front without touching players. Updating Gate
recreates its container, which drops the players connected to it, so do it
in a maintenance window, one gateway at a time:

```sh
docker compose pull gate && docker compose up -d gate
```

Afterwards, **Gateways → Probe** in the panel should report the new version
and no error. To go back, set a version tag (for example
`ghcr.io/minekube/gate:v0.83.4`) in `compose.yml` and run `docker compose up -d`.

## Rotating credentials

- **API token.** Generate a new one in `.env`, recreate Caddy so it reads the
  file again (a plain `restart` keeps the old environment), then enter the
  new token in the panel (Gateways → Edit):

  ```sh
  sed -i "s/^GATE_API_TOKEN=.*/GATE_API_TOKEN=$(openssl rand -hex 32)/" .env
  docker compose up -d --force-recreate caddy
  ```

  Passes in between get 401 for this gateway; Gate keeps its routes meanwhile.
- **LAN certificates.** Either side can be rotated without an outage; see
  [the runbook](../README.md#lan-self-signed-tls-trusted-both-ways).
- **Tailnet.** Removing the gateway's device from the tailnet cuts the
  channel at once. Rejoin with a new `tag:gate` key; the 100.x address
  changes, so update the API URL in the panel.
- **Cloudflare Access.** `gate-api-tunnel.sh delete <gateway>` then `create`
  issues a new service token; update the Access fields in the panel.

## Troubleshooting

| Symptom in the panel | Likely cause |
|---|---|
| `401` | Wrong token, or the request comes from an address Caddy doesn't accept: on the tailnet, a non-tailnet source; on the LAN, an address outside `LAN_PANEL_IPS`; on public HTTPS, outside `PANEL_IPS`. After editing `.env`, recreate Caddy (`docker compose up -d --force-recreate caddy`). |
| `421 Misdirected Request` on the LAN | An old Caddyfile without the `strict_sni_host insecure_off` block at the top. Copy the current `Caddyfile`. |
| TLS error on the LAN: certificate not trusted | The certificate in the panel's field isn't the one the gateway serves, for example after `lan-tls.sh renew` + `activate` without adding the new one in the panel first. |
| TLS handshake refused on the LAN | The gateway doesn't trust the panel's current client certificate: run `lan-tls.sh trust-panel` with it, or check `lan-tls.sh show`. |
| Connection refused or timeout | The entry point isn't enabled (no file in `enabled/`, or Caddy not restarted after adding one), the firewall blocks it, or on the tailnet the policy or the panel host's `tag:gate-panel` is missing. |
| `404` (`unexpected response (HTTP 404)`, often `404 page not found`) | Gate is too old: its API lacks the calls the panel uses (`GetStatus`, `GetConfig`, `ApplyConfig`). Run Gate v0.83.4 or newer: `docker compose pull gate && docker compose up -d gate` (this drops connected players). `curl` from step 7 shows the version once it answers. |
| `the API URL redirects (HTTP 308) to …` | The API URL's port or scheme points at something other than the channel, typically port 80 where Caddy redirects plain HTTP to HTTPS. Use the channel's URL: `http://<tailnet ip>:8444`, `https://<LAN address>:8446`, or `https://<hostname>:8443`. |
| A route you deleted from `gate/config.yml` comes back | The gateway is managed, so the panel writes its whole route list on every pass. A route kept from an import (a glob, another backend, your own catch-all) is removed in the panel under **Gateways → Kept routes**. |
| `502` | Caddy is up but Gate's API isn't: check `docker compose logs gate` and that `api.bind` is `127.0.0.1:8080`. |
| **via fallback** next to the gateway | The primary was unreachable during the last pass. The panel logs why (`primary API unreachable … used the fallback`). |
| Players can't get through an inner gateway | The upstream gateway's egress IP isn't in `proxyProtocolTrustedProxies` (Gate rejects its PROXY headers), or the link doesn't send PROXY protocol. The panel reports both as topology problems; after editing the trusted list, restart the inner gateway and probe it again. |
