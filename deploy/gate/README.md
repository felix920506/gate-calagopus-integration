# Setting up a Gate gateway

This directory is the kit for one gateway host: Gate in Lite mode, and
**gate-agent**, a small Python daemon that changes Gate's routes for the
panel. This guide covers the gateway side from an empty host to a gateway
the panel can manage, including how the panel authenticates on each channel.

- Installing the extension and configuring the panel: [`INSTALL.md`](../../INSTALL.md).
- A Gate that already carries players: put gate-agent next to it without
  restarting it, as in [INSTALL.md B2](../../INSTALL.md#b2-put-gate-agent-next-to-gate-without-touching-gate),
  then come back here for the channel and its checks.
- A gateway still on the older Caddy kit: [Moving from the Caddy kit](#moving-from-the-caddy-kit).
- Rollout order, safety nets and rollback: the [runbook](../README.md).

## Contents

1. [What runs on a gateway](#what-runs-on-a-gateway)
2. [How the panel authenticates](#how-the-panel-authenticates)
3. [Set up the host](#1-set-up-the-host)
4. [Choose the role: ingress or inner](#2-choose-the-role-ingress-or-inner)
5. [Create the API token](#3-create-the-api-token)
6. [Set up the channel](#4-set-up-the-channel)
7. [Firewall](#5-firewall)
8. [Start and verify](#6-start-and-verify)
9. [Register the gateway in the panel](#7-register-the-gateway-in-the-panel)
10. [Updating](#updating)
11. [Rotating credentials](#rotating-credentials)
12. [Moving from the Caddy kit](#moving-from-the-caddy-kit)
13. [Troubleshooting](#troubleshooting)

## What runs on a gateway

```
 players ──► :25565  Gate (Lite mode) ◄── reloads gate/config.yml when it changes
                      │                          ▲
                      └─ API 127.0.0.1:8080      │ edits config.lite.routes only
                               ▲ (read only)     │
 panel ──► channel ──► gate-agent ───────────────┘
                      checks who is calling, then the bearer token
```

gate-agent replaces the `lite.routes` list in `gate/config.yml`, in place,
and nothing else: your comments, key order and every other setting stay as
you wrote them, so the file stays easy to read and to edit by hand. Gate's
auto config reload loads the change, usually within a second. The agent
reads Gate's own API on loopback only to report Gate's version and to
confirm that Gate loaded the new routes; it never writes through it, and
Gate mounts its config directory read-only.

| File | What it is |
|---|---|
| `compose.yml` | Gate and gate-agent, both on host networking |
| `agent/` | gate-agent: `gate-agent.py` (Python 3.10+, PyYAML) and its `Dockerfile` |
| `ingress.yml`, `inner.yml` | Gate config templates; one becomes `gate/config.yml` |
| `env.example` | Copied to `.env`: the API token and the channel settings |
| `lan-tls.sh` | Certificates for the LAN channel, written to `lan/` |
| `nftables.conf` | Host firewall example |

gate-agent listens only on the ports you give it (`:8444`, and `:8446` for
the LAN channel). It opens nothing else, so it sits next to other web
servers or proxies on the same host without conflicts.

## How the panel authenticates

Gate's API has no authentication of its own, so it only listens on loopback.
gate-agent is the only way in, and every request has to pass **two** checks:

1. **Who is calling**, decided by the channel, before any HTTP is read.
2. **The bearer token** (`Authorization: Bearer <GATE_API_TOKEN>`). Each
   gateway should have its own token.

A source address that isn't allowed gets the connection closed; a wrong or
missing token gets `401`. Only requests that pass both can read the config
or change the routes.

| Channel | Port on the gateway | Check 1: who is calling | Encryption |
|---|---|---|---|
| **Tailnet** | `:8444` (`TAILNET_LISTEN`), on `tailscale0` | The tailnet policy lets only `tag:gate-panel` devices reach `tag:gate:8444`. gate-agent also requires a tailnet source address (`TAILNET_IPS`). | WireGuard |
| **LAN** | `:8446` (`LAN_LISTEN`) | Mutual TLS: the panel must present a client certificate this gateway trusts (`lan/panel-clients.pem`), and come from `LAN_PANEL_IPS`. The panel in turn accepts only this gateway's own certificate. | TLS, both certificates pinned |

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
catch-all, so unknown addresses get no answer), and Gate's API on
`127.0.0.1:8080`. Once the panel manages the gateway, gate-agent replaces the
list under `routes:` and leaves the rest of the file, comments included, as
it is. You can keep editing everything outside `lite.routes` by hand.

## 3. Create the API token

```sh
cp env.example .env && chmod 600 .env
sed -i "s/^GATE_API_TOKEN=.*/GATE_API_TOKEN=$(openssl rand -hex 32)/" .env
grep ^GATE_API_TOKEN= .env         # you enter this value in the panel, in step 7
```

Treat it like a password: with it, and a way through the channel,
anyone can change this gateway's routes. Don't reuse it across gateways.

## 4. Set up the channel

Pick **one**: the tailnet when the panel and the gateway are on different
networks, the LAN when they share a private network.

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

The tailnet channel is on by default (`TAILNET_LISTEN=0.0.0.0:8444`), so there
is nothing to enable. Plain `http://` is fine here: WireGuard encrypts and
authenticates both ends, and the panel accepts plain HTTP only for tailnet,
private and loopback addresses.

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
   step 7.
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
4. **Turn the LAN channel on.** In `.env`, uncomment `LAN_LISTEN` and set
   `LAN_PANEL_IPS` to the panel's LAN address (CIDRs, separated by spaces).
   To serve the LAN only, also set `TAILNET_LISTEN=` (empty).

The panel's API URL is `https://<LAN address>:8446`. gate-agent picks up
changes `lan-tls.sh` makes to `lan/` on the next connection, without a
restart.

## 5. Firewall

Adapt [`nftables.conf`](nftables.conf) and load it:

- Fill in the sets: `upstreams` (inner gateways), `panel_lan` (LAN channel).
- For the LAN channel, uncomment its line. The tailnet port is open on
  `tailscale0` only.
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

## 6. Start and verify

```sh
docker compose up -d               # builds the gate-agent image the first time
docker compose logs gate | grep -E 'lite mode|auto config reload'
docker compose logs agent          # the channels it listens on, and the file it edits
ss -ltnp | grep -E ':(8080|8444|8446)\b'
```

Expect 8080 on `127.0.0.1` only, 8444, and 8446 with the LAN channel.

Then check that gate-agent lets only the panel in. Run these on the gateway
(`T` is the token):

```sh
T=$(sed -n 's/^GATE_API_TOKEN=//p' .env)
api() { curl -s -o /dev/null -w '%{http_code}\n' "$@"; }

api -X POST -H 'Content-Type: application/json' -d '{}' \
    http://127.0.0.1:8080/minekube.gate.v1.GateService/GetStatus   # 200: Gate itself, loopback only
api http://127.0.0.1:8444/v1/status -H "Authorization: Bearer $T"  # 000: not a tailnet address, connection closed
```

From the **panel host**, on the channel you set up:

```sh
# tailnet
api http://<tailnet ip>:8444/v1/status                                # 401: no token
curl -s http://<tailnet ip>:8444/v1/status -H "Authorization: Bearer $T"   # {"agent": "gate-agent", ... "gate": {"version": ...}}
# LAN (trust the gateway's certificate; the panel's client certificate is only in the panel)
curl -sk https://<LAN address>:8446/v1/status                         # fails: no client certificate
```

And from a machine that is neither: the API ports should time out (closed by
the firewall) or close the connection. Never 200.

## 7. Register the gateway in the panel

**Admin → Extensions → Gate Routing → Configure → Gateways → Add**:

| Field | Value |
|---|---|
| API URL | `http://<tailnet ip>:8444` or `https://<LAN address>:8446` |
| API token | `GATE_API_TOKEN` from `.env` |
| Gateway certificate (LAN TLS) | LAN only: click **Fetch from gateway**, and accept only if the fingerprint matches what `lan-tls.sh init` printed |
| Upstream address | `host:port` that other gateways dial to reach this one (inner gateways) |
| Egress IPs | The source addresses of this gateway's outgoing connections; the panel checks them against inner gateways' trusted proxies |
| Reaches nodes directly / Nodes / Locations | The nodes this gateway can reach without another hop |

The token is stored encrypted and never shown again.
On save, the panel probes the gateway and records its version, inbound mode
(direct or PROXY) and trusted proxies; the Gateways tab shows
"gate-agent (edits config.yml)" under the URL. A new gateway starts in
**observe** mode: the panel shows what it would change and touches nothing
until you switch it to managed (see [INSTALL.md](../../INSTALL.md)).

## Updating

`compose.yml` uses the `latest` tag of Gate, and builds gate-agent on Alpine's
Python. Docker doesn't fetch a newer image by itself: a gateway keeps the
version it pulled until you pull again.

```sh
cp <new kit>/agent/* agent/        # when the kit has a new gate-agent
docker compose build --pull agent && docker compose up -d agent
```

That updates gate-agent without touching players. Updating Gate recreates its
container, which drops the players connected to it, so do it in a maintenance
window, one gateway at a time:

```sh
docker compose pull gate && docker compose up -d gate
```

Afterwards, **Gateways → Probe** in the panel should report the new version
and no error. To go back, set a version tag (for example
`ghcr.io/minekube/gate:v0.83.4`) in `compose.yml` and run `docker compose up -d`.

## Rotating credentials

- **API token.** Generate a new one in `.env`, recreate gate-agent so it reads
  the file again (a plain `restart` keeps the old environment), then enter
  the new token in the panel (Gateways → Edit):

  ```sh
  sed -i "s/^GATE_API_TOKEN=.*/GATE_API_TOKEN=$(openssl rand -hex 32)/" .env
  docker compose up -d --force-recreate agent
  ```

  Passes in between get 401 for this gateway; Gate keeps its routes meanwhile.
- **LAN certificates.** Either side can be rotated without an outage; see
  [the runbook](../README.md#lan-self-signed-tls-trusted-both-ways).
- **Tailnet.** Removing the gateway's device from the tailnet cuts the
  channel at once. Rejoin with a new `tag:gate` key; the 100.x address
  changes, so update the API URL in the panel.

## Moving from the Caddy kit

Earlier builds of this kit put Caddy in front of Gate's API, and the panel
changed routes through Gate's `ApplyConfig`, which rewrote `config.yml` in
expanded form. The panel still supports such gateways, and tells the two
apart by itself: it asks `GET /v1/status` first, which only gate-agent
answers. So a gateway moves over by swapping Caddy for gate-agent behind the
same URL and token, with nothing to change in the panel and no Gate restart:

1. **Tidy the config file (optional).** Gate's rewrites expanded it with
   every default. gate-agent edits it as it is, so you can keep it. To get a
   short file back, write the settings you actually use into a new
   `gate/config.yml` (start from `ingress.yml` or `inner.yml`) and copy the
   current `lite.routes` list into it; check with **Gateways → Diff** that
   nothing else changed. Gate reloads it on save; settings that need a
   restart (the bind address, the trusted proxies, the API) must stay as they
   are until the next restart.
2. **Copy the new kit files** next to your `.env`, `gate/` and `lan/`,
   keeping the old compose file for a way back:

   ```sh
   cd /opt/gate && cp compose.yml compose.caddy.yml
   cp -r <new kit>/{agent,compose.yml,env.example,lan-tls.sh} /opt/gate/
   ```

3. **Port the LAN setting.** If `enabled/lan-https.caddy` exists, add
   `LAN_LISTEN=0.0.0.0:8446` to `.env` (`LAN_PANEL_IPS` is already there).
   The certificates in `lan/` are used as they are.
4. **Swap Caddy for gate-agent.** `--remove-orphans` stops Caddy, which is no
   longer in `compose.yml`; Gate isn't recreated unless its service changed:

   ```sh
   docker compose up -d --remove-orphans agent
   docker volume rm gate_caddy-data gate_caddy-config 2>/dev/null   # Caddy's state, no longer used
   rm -f Caddyfile lan-https.caddy && rm -rf enabled
   ```

   The kit's `compose.yml` mounts Gate's config read-only; that takes effect
   when Gate is next recreated (`docker compose up -d gate`, which drops its
   players), so do it in your next maintenance window.
5. **Probe** the gateway in the panel. The Gateways tab shows
   "gate-agent (edits config.yml)" under the URL.

To go back before step 4's `rm`, run `docker compose -f compose.caddy.yml up -d
--remove-orphans caddy`; the panel switches back to Gate's API by itself.

## Troubleshooting

| Symptom in the panel | Likely cause |
|---|---|
| `401` | Wrong token. After editing `.env`, recreate gate-agent (`docker compose up -d --force-recreate agent`). |
| Connection closed or reset, no HTTP status | The source address isn't allowed: on the tailnet, a non-tailnet source; on the LAN, an address outside `LAN_PANEL_IPS`. `docker compose logs agent` names the refused address. |
| TLS error on the LAN: certificate not trusted | The certificate in the panel's field isn't the one the gateway serves, for example after `lan-tls.sh renew` + `activate` without adding the new one in the panel first. |
| TLS handshake refused on the LAN | The gateway doesn't trust the panel's current client certificate: run `lan-tls.sh trust-panel` with it, or check `lan-tls.sh show`. |
| Connection refused or timeout | gate-agent isn't listening on that port (`LAN_LISTEN` unset, or not recreated after editing `.env`), the firewall blocks it, or on the tailnet the policy or the panel host's `tag:gate-panel` is missing. |
| `gate-agent: Gate's API (http://127.0.0.1:8080) is not answering` | Gate is down, or its API is off or elsewhere: check `docker compose logs gate` and that `api.bind` is `127.0.0.1:8080`. A Gate older than v0.83.4 lacks `GetConfig`: update it, or set `GATE_API=` (empty) in `.env` so the panel trusts the file alone. |
| `gate-agent wrote the routes … but Gate did not load them` | Gate rejected the file on reload: `docker compose logs gate` shows `config reload rejected`. `parse_failed` means a hand edit broke the YAML; `unsupported` means a hand edit changed a setting that needs a restart (Gate then ignores the whole file until it restarts). Fix or restart, and the next pass applies again. |
| Warning: `Gate is not running the routes in its config file` | The same as above, found while reading: the file and what Gate runs differ. |
| `gate-agent cannot edit Gate's config file: …` | gate-agent can't edit the file safely: `config.lite.routes` is missing, not a list, written with anchors, or the file isn't valid YAML. The message says which; nothing was written. |
| `404` (`unexpected response (HTTP 404)`) | The URL reaches neither gate-agent nor Gate's API, or (Caddy kit) Gate is older than v0.83.4 and lacks the calls the panel uses. |
| `the API URL redirects (HTTP 308) to …` | The API URL points at something other than gate-agent, for example another web server on port 80. Use the channel's URL: `http://<tailnet ip>:8444` or `https://<LAN address>:8446`. |
| A route you deleted from `gate/config.yml` comes back | The gateway is managed, so the panel writes its whole route list on every pass. A route kept from an import (a glob, another backend, your own catch-all) is removed in the panel under **Gateways → Kept routes**. |
| Players can't get through an inner gateway | The upstream gateway's egress IP isn't in `proxyProtocolTrustedProxies` (Gate rejects its PROXY headers), or the link doesn't send PROXY protocol. The panel reports both as topology problems; after editing the trusted list, restart the inner gateway and probe it again. |
