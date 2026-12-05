# Installing Gate Routing

There are three paths. Pick the one that matches what you run today:

| You have | Follow |
|---|---|
| A Calagopus panel, but no Gate gateways yet | [A. Start from scratch](#a-start-from-scratch) |
| A Calagopus panel and Gate gateways already carrying players, with routes and DNS records made by hand or by another tool | [B. Add to an existing setup](#b-add-to-an-existing-setup) |
| An earlier build of this extension | [C. Upgrade an earlier build](#c-upgrade-an-earlier-build) |

Complete example files (the panel's compose file, a gateway's `.env`, compose and Gate configs, and what the panel writes into them) are at the end: [Sample files](#sample-files).

Every path ends the same way. Gateways join in **observe** mode, so the panel only shows what it would change. Nothing changes for players or in DNS until you switch a gateway to **managed**. The details behind each step (channels, firewall, safety nets, rollback) are in the runbook, [`deploy/README.md`](deploy/README.md).

## Requirements

- **Panel:** Calagopus **1.2.11 or newer**, with the `:heavy` image, which compiles extensions.
- **Gateways:** Gate **v0.83.4 or newer** in Lite mode, with Docker Compose on each gateway host.
- **DNS:** a Cloudflare zone and a custom API token with `Zone → DNS → Edit` and `Zone → Zone → Read` on that zone.
- **Control channel:** one of these, so the panel can reach each gateway's API:
  - a tailnet (Tailscale or Headscale) joining the panel host and the gateways; or
  - a private network that the panel and the gateways share (LAN, mutual TLS); or
  - a public HTTPS port on the gateway, with an IP allowlist.

  A Cloudflare Tunnel or a public HTTPS port can also serve as an optional fallback.
- **Build machine:** Python 3.11+. The panel does the compiling.

## Get the archive (all paths)

Download `dev_felix920506_gaterouting-<version>.c7s.zip` (for example `dev_felix920506_gaterouting-0.1.2.c7s.zip`) from the [latest release](https://github.com/felix920506/gate-calagopus-integration/releases/latest). It is the same file for x64 and Arm64 panels: the panel compiles it on upload. Or build it yourself (Python 3.11+):

```sh
git clone https://github.com/felix920506/gate-calagopus-integration
cd gate-calagopus-integration
scripts/package-extension.py      # -> dist/dev_felix920506_gaterouting.c7s.zip
```

---

## A. Start from scratch

### A1. Set up each gateway host

The full gateway guide, with how the panel authenticates on each channel and how to check it, is [`deploy/gate/README.md`](deploy/gate/README.md); complete example files are in [Sample files](#sample-files). The short version, on each gateway host:

```sh
sudo mkdir -p /opt/gate && sudo cp -r deploy/gate/. /opt/gate/ && cd /opt/gate
mkdir -p gate && cp ingress.yml gate/config.yml        # or inner.yml for a gateway behind another gateway
cp env.example .env && chmod 600 .env
sed -i "s/^GATE_API_TOKEN=.*/GATE_API_TOKEN=$(openssl rand -hex 32)/" .env
```

Keep a copy of the token: you enter it in the panel.

Then choose the primary channel. Do **one** of the following:

- **Tailnet:**
  1. Merge [`deploy/tailscale/policy.hujson`](deploy/tailscale/policy.hujson) into your tailnet policy.
  2. On the gateway, run `tailscale up --auth-key=<tag:gate key> --hostname=<name>`.
  3. The panel's API URL is `http://<tailscale ip -4>:8444`.

  Nothing else to enable: `:8444` is in the base Caddyfile.
- **LAN** (the panel is on the same private network):
  1. Run `./lan-tls.sh init <gateway LAN address>` and note the fingerprint it prints.
  2. In the panel, download the client certificate from **Settings → LAN client certificate**. This is possible once the extension is installed (step A3).
  3. Run `./lan-tls.sh trust-panel panel-client.pem`.
  4. Set `LAN_PANEL_IPS` in `.env`, then run `cp lan-https.caddy enabled/`.
  5. The panel's API URL is `https://<LAN address>:8446`.
- **Public HTTPS only:**
  1. Run `cp public-https.caddy enabled/`.
  2. Set `API_HOSTNAME` and `PANEL_IPS` in `.env`.
  3. The panel's API URL is `https://<API_HOSTNAME>:8443`.

Optionally, add a fallback:

- **Cloudflare Tunnel:**
  1. Run `deploy/cloudflare/gate-api-tunnel.sh create <gateway> api-<gateway>.<zone>` with a setup token.
  2. Append the `gateway.env` it writes to `.env`, and keep `panel.env` for step A4.
  3. Run `cp cloudflare-tunnel.caddy enabled/`.
- **Public HTTPS:** as in the public HTTPS option above, but enter its URL as the *fallback* URL in the panel.

### A2. Firewall and start the gateway

1. Adapt [`nftables.conf`](deploy/gate/nftables.conf): uncomment the lines for the channels you chose, and for an inner gateway, restrict 25565 to `@upstreams`.
2. Run `nft -f nftables.conf`.
3. Start the gateway:

   ```sh
   docker compose up -d                     # add --profile tunnel for the Cloudflare Tunnel fallback
   docker compose logs gate | grep -E 'lite mode|auto config reload'
   ```

### A3. Install the extension

1. **Back up the panel database.**
2. Upload the archive under **Admin → Extensions**. The panel compiles it in the background (1–3 minutes) and restarts onto it.
3. For the tailnet channel, also install Tailscale on the panel's **host** with a `tag:gate-panel` key. The container reaches the tailnet through the host.

### A4. Configure the panel

Go to Admin → Extensions → Gate Routing → Configure.

1. **Settings:**
   - Enter the Cloudflare token, grace period, removal limit and reserved names.
   - Under **Fallback channels**, switch off any fallback kind you will never use.
2. **Server types:**
   - Check that the eggs that aren't Minecraft Java are excluded: Bedrock, other games and bots.
   - Override any egg that is classified wrongly.
3. **Gateways:** add each one with:
   - its API URL and token;
   - its fallback, if any. For a tunnel, the Access client ID and secret come from `panel.env`;
   - its upstream address, egress IPs, and the nodes or locations it reaches.

   For a LAN gateway, click **Fetch from gateway** and accept only if the fingerprint matches what `lan-tls.sh init` printed.
4. **Topology:**
   - Add the links between gateways (inner gateways behind ingress ones).
   - Add the edge targets: your A/AAAA names pointing at the ingress gateways.
   - Add the zones, and mark one as the default.
   - Add node addresses wherever an allocation uses `0.0.0.0` or a private address.
5. **Overview → Start from scratch.** Every routed server joins the pending queue. Excluded servers don't.

### A5. Go live

1. Assign hostnames from the pending queue, or on a server's **Hostnames** tab.
2. Check **Overview → Preview next pass** and **Gateways → Diff**.
3. Switch the gateways to **managed**: inner gateways first, then one ingress gateway.
4. Test with a Minecraft client.
5. Switch the remaining ingress gateways.

From that point, the panel creates the DNS records (DNS-only CNAMEs) for hostnames that are live on every ingress gateway of their edge target.

---

## B. Add to an existing setup

You already have Gate gateways carrying players, and DNS records for their hostnames. The goal is to take them over without a gap: the panel first learns what is there, then shows a diff, and replaces routes only when you switch a gateway to managed.

### B1. Check the existing gateways

For each existing Gate instance:

- **Version:** Gate **v0.83.4 or newer** (v0.83.4 is the release the lab tested). The panel shows a warning on older ones. Update in your normal maintenance window, before starting.
- **Lite mode:** `config.lite.enabled: true`. The panel manages only `lite.routes`, and leaves the rest of the config alone. Gate's full proxy mode isn't supported.
- **API:** enable it on loopback only. Never expose 8080: Gate's API has no authentication.

  ```yaml
  api:
    enabled: true
    bind: 127.0.0.1:8080
  ```

  Add it at the top level of `config.yml`, next to `config:` ([before and after](#existing-gate-the-config-edit)). If the API isn't on yet, adding this block needs **one Gate restart**, which drops the players connected to it: Gate rejects it as a live reload (its log says `config reload rejected {"reason": "unsupported"}`) and keeps running without the API. Do it in a maintenance window, before B2. Leave `persist` on (the default), so that applied routes survive later restarts.
- **The config file is rewritten.** Once managed, Gate writes `config.yml` back in expanded form, without comments, after each apply. Keep a copy of your hand-written file elsewhere.
- **Inner gateways** (PROXY protocol behind another gateway): `proxyProtocolTrustedProxies` must list the egress IPs of every gateway that links to them. Gate doesn't hot-reload this list, so set it up now, with a CIDR wide enough for future upstreams.

### B2. Put the API front in place, without touching Gate

Gate itself keeps running throughout this step. If Gate already runs from a compose file, add the `caddy` service (and `cloudflared`, for a tunnel) from [`deploy/gate/compose.yml`](deploy/gate/compose.yml) next to it. Otherwise run the template's compose file with Caddy alone:

```sh
sudo mkdir -p /opt/gate-api && sudo cp -r deploy/gate/. /opt/gate-api/ && cd /opt/gate-api
cp env.example .env && chmod 600 .env       # set GATE_API_TOKEN (openssl rand -hex 32)
docker compose up -d caddy                  # Caddy only; your existing Gate keeps running
```

A sample compose file with Caddy added next to an existing Gate is in [Sample files](#existing-gate-adding-the-api-front-next-to-it). Caddy uses host networking and proxies to `127.0.0.1:8080`, which is wherever your Gate's API listens. Then choose the channel and fallback as in [A1](#a1-set-up-each-gateway-host).

**Firewall:** merge the API lines from [`nftables.conf`](deploy/gate/nftables.conf) into your existing rules, rather than loading the example as it is. Its input chain drops everything it doesn't list. In nftables, a drop in any table wins, so loading it next to your current rules would also block whatever else the host serves.

### B3. Install the extension

Same as [A3](#a3-install-the-extension): back up the database, upload the archive, and put the panel host on the tailnet if you use one.

### B4. Configure, then import (don't start from scratch)

1. Fill in **Settings**, **Server types**, **Gateways** and **Topology** as in [A4](#a4-configure-the-panel).
   - When you add each gateway, the panel probes it and records its version, inbound mode and trusted proxies. The gateway stays in observe mode.
   - Edge targets must name your existing A/AAAA records that point at the ingress gateways. The panel never edits those records.
2. **Import** tab (also reached from **Overview → Import existing setup**). This scans every gateway's current `lite.routes` and shows the plan before you commit it:

   | Existing route | Becomes |
   |---|---|
   | Host matching a server's allocation | A hostname on that server. An excluded server keeps it, and it is flagged. |
   | Any other route (another backend, a glob, a fallback MOTD) | A static route, kept verbatim |
   | Your own catch-all (`host: '*'`) | Kept, last in the list. The panel adds none, and drops the "Unknown server address" catch-all that its own templates used to suggest. |
   | A route the panel can't reproduce, for example: no edge target holds every gateway that carries it; the live path differs from the one your links compute; a hop without PROXY protocol | Listed as **blocked** with the reason. Fix the topology and scan again. |

   - **DNS:** an existing CNAME at an imported name is adopted. An A/AAAA record at that name that points at the edge target is converted to a CNAME (STUDY D13). Any other record at that name is reported as a **conflict** and left alone.
   - **Records the panel didn't create** are never edited or deleted, apart from that adoption.
   - **Removing a kept route later:** use **Gateways → Kept routes**. Deleting it from the gateway's `config.yml` has no effect once the gateway is managed, because the panel writes its whole route list back on every pass.
3. **Review until the diff is empty or expected:**
   - **Gateways → Diff** for each gateway;
   - **Overview → Preview next pass**;
   - the Hostnames tab, for conflicts and unroutable hostnames.

   Fix the topology, node addresses or blocked routes until switching a gateway would change nothing you don't want.
4. **Servers without a hostname** can now be assigned one from the pending queue. Import queues routed servers that have no hostname, without a deadline, so nothing is generated behind your back.

### B5. Go live one gateway at a time

Same order as [A5](#a5-go-live): inner gateways first, then one ingress gateway, test, then the rest.

- If a gateway has routes the panel doesn't know about when you switch it, the switch stops and lists them. Import them, or confirm that they can go.
- The removal limit (default 10) holds back any pass that would drop many hostnames at once.

To step back at any point, set the gateway to **Observe**. Its routes stay as they are. See [Rolling back](deploy/README.md#rolling-back).

---

## C. Upgrade an earlier build

### Panel

1. **Back up the database.**
2. Build and upload the new archive under **Admin → Extensions**. The new migrations run on restart:
   - `…_channels`: the fallback URL and the Access credentials;
   - `…_kinds`: the server-type overrides;
   - `…_lan`: the LAN certificates;
   - `…_fallback_switch`: the per-gateway fallback switch;
   - `…_known_routes`: the route each gateway last carried for each hostname, used while that gateway is unreachable.

   They only add tables and columns, with defaults that keep today's behaviour.
3. After the restart:
   - **Server types:** check the classification. Servers on excluded eggs leave the pending queue.
     - Hostnames on a server that is excluded only by detection keep routing, and are flagged.
     - Hostnames on a server that an admin excluded (on the egg or the server) stop routing; their DNS records are kept. Earlier builds kept routing them, so check the flagged hostnames before upgrading.
     - Egg names alone (Paper, Forge, Velocity, …) now count only in a Minecraft nest or with "minecraft" in the egg name, so an app such as Paperless-ngx is no longer routed.
   - **Fallbacks:** both kinds stay allowed, and every existing fallback stays on, until you change it.

### Gateways

The gateway kit changed shape. The base `Caddyfile` now serves only the tailnet port `:8444`; every other entry point is a file in `enabled/`. When you update a gateway:

1. **Copy the new files** next to your `.env` and `gate/`, keeping both:

   ```sh
   cp deploy/gate/{Caddyfile,compose.yml,*.caddy,lan-tls.sh} /opt/gate/
   mkdir -p /opt/gate/enabled /opt/gate/lan
   ```

   The new `compose.yml` mounts `./enabled` and `./lan` into Caddy. If you keep your own compose file, add both mounts:

   ```yaml
   - ./enabled:/etc/caddy/enabled:ro
   - ./lan:/etc/caddy/lan:ro
   ```

2. **Re-enable the entry points this gateway used before**, or they stop listening:

   | The gateway was deployed from | Using | Run |
   |---|---|---|
   | The first published kit (`{$API_HOSTNAME}:8443` in the Caddyfile) | Public HTTPS as its only channel | `cp public-https.caddy enabled/`. `.env` already has `API_HOSTNAME` and `PANEL_IPS`. |
   | The tailnet kit (D15) | A Cloudflare Tunnel fallback | `cp cloudflare-tunnel.caddy enabled/` |
   | The tailnet kit (D15) | A public HTTPS fallback | Nothing: `enabled/public-https.caddy` is already there |

3. **Restart Caddy and check it:**

   ```sh
   cd /opt/gate && docker compose up -d caddy && docker compose restart caddy
   ss -ltnp | grep -E ':(8443|8444|8445|8446)\b'    # each channel you use is listening
   ```

   Then **Gateways → Probe** in the panel, which should report no error.
4. **Optionally, move a gateway that was on public HTTPS** to the tailnet or a LAN:
   1. Set up the new channel as in [A1](#a1-set-up-each-gateway-host).
   2. In the panel, set the new API URL as primary and re-enter the token.
   3. Keep the public URL as the fallback, or remove `enabled/public-https.caddy` and close 8443.

Gate itself isn't touched, so players aren't affected by any of these steps: only Caddy restarts.

### Turning features off after upgrading

- **Fallbacks:**
  - for every gateway, use **Settings → Fallback channels**;
  - for one gateway, use **Use the fallback** in its form;
  - on a gateway host, remove the file from `enabled/` and restart Caddy.
- **Hostname routing for a kind of server:** set its egg, or a single server, to **Exclude** in Server types.

---

## Sample files

Complete files for an example setup. Replace the example values (addresses from the documentation ranges `192.0.2.0/24`, `198.51.100.0/24` and `203.0.113.0/24`, and `example.com`) with yours.

The example has two gateways:

| Gateway | Role | Where | Reaches |
|---|---|---|---|
| `gw-eu` | ingress: players connect here (`eu.play.example.com` → `198.51.100.10`) | a VPS | `gw-home` |
| `gw-home` | inner: only `gw-eu` connects, with PROXY protocol | next to the Wings node, at home | the node at `192.168.1.20` |

The panel reaches both over the tailnet; `gw-eu` also has a Cloudflare Tunnel fallback.

### Panel: `compose.yml`

This is Calagopus's own [`compose.heavy.yml`](https://github.com/calagopus/panel/blob/release-1.2.11/compose.heavy.yml) (1.2.11). The extension needs nothing beyond the heavy image; the comments mark what it depends on.

```yaml
services:
  web:
    image: calagopus/panel:heavy                    # heavy: compiles extensions
    restart: unless-stopped
    stop_grace_period: 40s
    environment:
      - TZ=Europe/Berlin
      - REDIS_URL=redis://cache
      - DATABASE_URL=postgresql://panel:panel@db/panel
      - DATABASE_MIGRATE=true                       # also runs the extension's migrations
      - PORT=8000
      - APP_DEBUG=false
      - APP_LOG_DIRECTORY=/var/log/calagopus
      - APP_PRIMARY=true                            # the primary instance runs the routing passes
      - APP_ENABLE_WINGS_PROXY=true
      - APP_ENCRYPTION_KEY=CHANGEME                 # also encrypts the gateway tokens: never change it
      - APP_USE_DECRYPTION_CACHE=true
      - APP_USE_INTERNAL_CACHE=true
      - APP_DISABLE_EXTENSION_MANAGEMENT=false      # true blocks uploading extensions in the web interface
    dns:
      - 1.1.1.1
      - 8.8.8.8
      - 9.9.9.9
    volumes:
      - ./data:/var/lib/calagopus
      - ./logs:/var/log/calagopus
      - ./build/binaries:/app/binaries              # the compiled panel, kept across restarts
      - ./build/translations:/app/translations
      - ./build/extensions:/app/extensions          # uploaded archives
      - ./build/extension-migrations:/app/repo/database/extension-migrations
    ports:
      - 8000:8000
    extra_hosts:
      - "host.docker.internal:host-gateway"
    depends_on:
      - db
      - cache

  db:
    image: calagopus/pgautoupgrade:18-alpine
    restart: unless-stopped
    environment:
      - TZ=Europe/Berlin
      - POSTGRES_USER=panel
      - POSTGRES_PASSWORD=panel
      - POSTGRES_DB=panel
      - PGDATA=/data
    volumes:
      - ./postgres:/data

  cache:
    image: calagopus/valkey:latest
    restart: unless-stopped
    command: --protected-mode no --save 60 1
    environment:
      TZ: Europe/Berlin
    volumes:
      - ./cache:/data
```

The panel container reaches the gateways' `100.x` addresses through the host, so Tailscale runs on the **host**, not in this file:

```sh
sudo tailscale up --auth-key=<tag:gate-panel key> --hostname=panel
```

### Gateway: directory

Each gateway host has the kit from [`deploy/gate/`](deploy/gate/) in `/opt/gate`:

```
/opt/gate/
├── compose.yml              from the kit, unchanged
├── Caddyfile                from the kit, unchanged
├── .env                     yours (chmod 600)
├── gate/
│   └── config.yml           from ingress.yml or inner.yml; Gate rewrites it once managed
├── enabled/                 the optional entry points this gateway uses
│   └── cloudflare-tunnel.caddy
├── lan/                     LAN channel only (lan-tls.sh writes it)
├── lan-https.caddy, cloudflare-tunnel.caddy, public-https.caddy, lan-tls.sh, nftables.conf
└── ...
```

### Gateway: `.env`

`gw-eu`, tailnet with a Cloudflare Tunnel fallback:

```sh
# openssl rand -hex 32; the same value goes in the panel's API token field
GATE_API_TOKEN=3f1c...64 hex characters...9a0b
# from gate-api-tunnel.sh create gw-eu api-gw-eu.example.com (gw-eu.tunnel/gateway.env)
CF_TUNNEL_TOKEN=eyJh...
```

`gw-home`, tailnet only:

```sh
GATE_API_TOKEN=8d2e...a different 64 hex characters...41c7
```

Other channels add their own lines, as in [`env.example`](deploy/gate/env.example):

```sh
LAN_PANEL_IPS=192.168.1.5/32                # LAN channel: the panel's LAN address
API_HOSTNAME=gw-eu.api.example.com          # public HTTPS: this gateway's API name
PANEL_IPS=203.0.113.10/32                   # public HTTPS: the panel's public address
```

### Gateway: `compose.yml`

The kit's file, used unchanged on every gateway. Start it with `docker compose up -d`, or `docker compose --profile tunnel up -d` on a gateway with a Cloudflare Tunnel.

```yaml
services:
  gate:
    image: ghcr.io/minekube/gate:latest
    network_mode: host
    command: ["--config", "/etc/gate/config.yml"]
    volumes: ["./gate:/etc/gate"]                   # writable: Gate saves the panel's routes here
    restart: unless-stopped
    stop_grace_period: 30s

  caddy:                                            # the only way into Gate's API
    image: caddy:latest
    network_mode: host
    env_file: .env
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - ./enabled:/etc/caddy/enabled:ro
      - ./lan:/etc/caddy/lan:ro
      - caddy-data:/data
      - caddy-config:/config
    restart: unless-stopped

  cloudflared:                                      # only with --profile tunnel
    profiles: [tunnel]
    image: cloudflare/cloudflared:latest
    network_mode: host
    command: ["tunnel", "--no-autoupdate", "run"]
    environment:
      TUNNEL_TOKEN: ${CF_TUNNEL_TOKEN:-}
    restart: unless-stopped

volumes:
  caddy-data:
  caddy-config:
```

Host networking matters: Gate sees the players' real addresses, Caddy sees the tailnet interface, and Gate's API on `127.0.0.1:8080` is reachable by Caddy but not from outside.

### Gate: `gate/config.yml` for an ingress gateway

`gw-eu`, before the panel manages it:

```yaml
config:
  bind: 0.0.0.0:25565
  lite:
    enabled: true                    # Lite mode: the panel manages lite.routes only
    routes:
      # Gate needs at least one route; no player sends this host (.invalid
      # never resolves). No catch-all: Gate closes connections for unknown
      # hostnames without answering, so scanners learn nothing.
      - host: unrouted.invalid         # fills the list: Gate needs one route
        backend: 127.0.0.1:1
api:
  enabled: true
  bind: 127.0.0.1:8080               # loopback only: the API has no authentication
```

### Gate: `gate/config.yml` for an inner gateway

`gw-home`. Only `gw-eu` connects, so it takes PROXY protocol, and trusts only `gw-eu`'s egress address:

```yaml
config:
  bind: 0.0.0.0:25565
  proxyProtocol: true                # every connection must carry a PROXY header
  proxyProtocolTrustedProxies:       # egress IPs of the gateways that link here;
    - 198.51.100.10/32               # restart Gate after changing this list
  lite:
    enabled: true
    routes:
      - host: unrouted.invalid         # fills the list: Gate needs one route
        backend: 127.0.0.1:1
api:
  enabled: true
  bind: 127.0.0.1:8080
```

In the panel, `gw-home`'s upstream address is the one `gw-eu` dials (`100.x.y.z:25565` over the tailnet, or a public address), and `gw-eu`'s egress IPs must include `198.51.100.10`. The panel checks both.

### Gate: what the panel writes

Once a gateway is managed, the panel replaces `lite.routes` and Gate saves the whole file in expanded form, comments removed; everything outside `lite.routes` stays as you wrote it. With one server, `survival` (allocation `192.168.1.20:25565` on the home node), and the hostname `survival.play.example.com`:

On `gw-eu`, a hop to the inner gateway. With two inner gateways reaching the node, `backend` would list both, with `strategy: sequential` to try them in order.

```yaml
    routes:
      - host: survival.play.example.com
        backend: 100.64.0.12:25565   # gw-home's upstream address
        cachePingTTL: -1s
        fallback:
          motd: §7survival §8- §coffline
          version:
            protocol: -1
            name: Offline
        proxyProtocol: true          # pass the player's address to gw-home
```

On `gw-home`, the route to the server itself:

```yaml
    routes:
      - host: survival.play.example.com
        backend: 192.168.1.20:25565
        cachePingTTL: 10s
        fallback:
          motd: §7survival §8- §coffline
          version:
            protocol: -1
            name: Offline
```

The panel writes no catch-all (`host: '*'`): a player or scanner asking for any other address gets the connection closed with no answer, so the gateway doesn't advertise itself as a Minecraft server. A gateway with no hostnames gets only the `unrouted.invalid` route, because Gate refuses an empty list. To answer unknown addresses anyway, keep a catch-all in the gateway's config when you import it.

The offline MOTD, ping caching and PROXY protocol to the server can be changed per hostname in the panel. A suspended or installing server's route points at `127.0.0.1:1` with the matching MOTD.

### Existing Gate: the config edit

An existing `config.yml` needs **one addition**: the `api` block, at the top level (next to `config:`, not inside it). Everything else stays as it is, including your routes: the panel's import reads them.

Before:

```yaml
config:
  lite:
    enabled: true
    routes:
      - host: server1.example.com
        backend: 192.168.1.100:20000
        proxyProtocol: true
      - host: server2.example.com
        backend: 192.168.1.100:20001
```

After your edit:

```yaml
config:
  lite:
    enabled: true
    routes:                          # unchanged: import reads these
      - host: server1.example.com
        backend: 192.168.1.100:20000
        proxyProtocol: true
      - host: server2.example.com
        backend: 192.168.1.100:20001
api:                                 # added, at the top level
  enabled: true
  bind: 127.0.0.1:8080               # loopback only: Caddy is the way in
```

Then restart Gate once (`docker compose restart gate`, which drops connected players): Gate doesn't turn its API on through a live reload. After that, nothing in this file needs editing by hand.

- **`bind`:** without one, Gate listens on `0.0.0.0:25565`. Keep whatever you have.
- **Copy before the panel takes over:** once the gateway is managed, Gate rewrites this file (expanded, comments removed). Keep a copy of your version.
- **An inner gateway** (other gateways connect to it with PROXY protocol) also needs `proxyProtocol: true` and `proxyProtocolTrustedProxies` under `config:`, as in the [inner sample](#gate-gateconfigyml-for-an-inner-gateway). If it already takes PROXY connections, it already has both.

What import makes of these routes: each one whose `backend` is a server's allocation in the panel (here `192.168.1.100:20000`) becomes a hostname on that server. `proxyProtocol: true` is kept as that hostname's setting, so the server keeps receiving PROXY headers. If the panel lists the allocation under a different address (`0.0.0.0`, or a public IP), set the node's address in **Topology → Node addresses** first, or import reports the route as static rather than as the server's hostname.

After you switch the gateway to managed, the panel writes the same routes back in its own form. It adds the offline MOTD and ping caching, which a hand-written route usually leaves out, and no catch-all, so Gate closes connections for unknown hostnames without answering:

```yaml
config:
  lite:
    enabled: true
    routes:
      - host: server1.example.com
        backend: 192.168.1.100:20000
        cachePingTTL: 10s
        fallback:
          motd: §7Survival §8- §coffline   # "<server name> - offline", from the panel's settings
          version:
            protocol: -1
            name: Offline
        proxyProtocol: true
      - host: server2.example.com
        backend: 192.168.1.100:20001
        cachePingTTL: 10s
        fallback:
          motd: §7Creative §8- §coffline
          version:
            protocol: -1
            name: Offline
api:
  enabled: true
  bind: 127.0.0.1:8080
```

**Gateways → Diff** shows exactly these changes before you switch.

### Existing Gate: adding the API front next to it

For [path B](#b-add-to-an-existing-setup): if Gate already runs from its own compose file, add Caddy to it rather than starting a second Gate. Gate keeps running; only the new service starts.

```yaml
services:
  gate:                                             # your existing service, unchanged
    image: ghcr.io/minekube/gate:latest
    network_mode: host
    command: ["--config", "/etc/gate/config.yml"]
    volumes: ["./gate:/etc/gate"]
    restart: unless-stopped

  caddy:                                            # added
    image: caddy:latest
    network_mode: host                              # needs to reach Gate's API on 127.0.0.1:8080
    env_file: .env                                  # GATE_API_TOKEN, and the channel settings
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro         # copied from deploy/gate
      - ./enabled:/etc/caddy/enabled:ro
      - ./lan:/etc/caddy/lan:ro
      - caddy-data:/data
      - caddy-config:/config
    restart: unless-stopped

volumes:
  caddy-data:
  caddy-config:
```

```sh
docker compose up -d caddy                          # starts Caddy only; Gate is not recreated
```

Your Gate config needs the `api` block from the samples above (`bind: 127.0.0.1:8080`). If it isn't there yet, adding it needs one Gate restart (see [B1](#b1-check-the-existing-gateways)): Gate doesn't turn its API on through a live reload.
