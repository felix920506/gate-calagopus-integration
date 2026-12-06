# Installing Gate Routing

There are three paths. Pick the one that matches what you run today:

| You have | Follow |
|---|---|
| A Calagopus panel, but no Gate gateways yet | [A. Start from scratch](#a-start-from-scratch) |
| A Calagopus panel and Gate gateways already carrying players, with routes and DNS records made by hand or by another tool | [B. Add to an existing setup](#b-add-to-an-existing-setup) |
| An earlier build of this extension | [C. Upgrade an earlier build](#c-upgrade-an-earlier-build) |

Complete example files (the panel's compose file, a gateway's `.env`, compose and Gate configs, and what the panel writes into them) are at the end: [Sample files](#sample-files).

Every path ends the same way. Gateways join in **observe** mode, so the panel only shows what it would change. Nothing changes for players or in DNS until you switch a gateway to **managed**. Gateway hosts are set up with the gateway guide, [`deploy/gate/README.md`](deploy/gate/README.md); safety nets, rollback and monitoring are in [`deploy/README.md`](deploy/README.md).

## Requirements

- **Panel:** Calagopus **1.2.11 or newer**, with the `:heavy` image, which compiles extensions. With several panel processes, only the primary one (`APP_PRIMARY`) runs the background sync.
- **Gateways:** Gate **v0.83.4 or newer** in Lite mode, with Docker Compose on each gateway host.
- **DNS:** a Cloudflare zone and a custom API token with `Zone → DNS → Edit` and `Zone → Zone → Read` on that zone.
- **Control channel:** one of these, so the panel can reach gate-agent on each gateway:
  - a tailnet (Tailscale or Headscale) joining the panel host and the gateways; or
  - a private network that the panel and the gateways share (LAN, mutual TLS).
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

Follow the gateway guide, [`deploy/gate/README.md`](deploy/gate/README.md), steps 1 to 6 on each host: copy the kit, pick `ingress.yml` or `inner.yml`, create the API token, set up the channel (the tailnet, or the LAN), load the firewall, then start and verify. Keep each token: you enter it in the panel. Complete example files are in [Sample files](#sample-files).

For the LAN channel, the gateway trusts the panel's client certificate, which you download from the panel once the extension is installed (A2); finish that step afterwards.

### A2. Install the extension

1. **Back up the panel database.**
2. Upload the archive under **Admin → Extensions**, or put it in the heavy image's `extensions/` directory and restart. The panel keeps serving the old binary while it compiles (1–3 minutes), then restarts onto it.
3. For the tailnet channel, also install Tailscale on the panel's **host** with a `tag:gate-panel` key. The container reaches the tailnet through the host ([details](deploy/README.md#the-panel-host-on-the-tailnet)).

### A3. Configure the panel

Go to Admin → Extensions → Gate Routing → Configure.

1. **Settings:**
   - Enter the Cloudflare token, the reserved names, and the removal limit (default 10, see [Safety nets](deploy/README.md#safety-nets)).
   - The grace period is how long a new server waits for an admin before a `<short id>.<default zone>` name is generated; 0 waits forever.
   - Note the **installation id**: every DNS record the panel creates carries it.
2. **Server types:**
   - Check that the eggs that aren't Minecraft Java are excluded: Bedrock, other games and bots.
   - Override any egg that is classified wrongly.
3. **Gateways:** add each one with:
   - its API URL and token;
   - its upstream address (the `host:port` other gateways dial to reach it), egress IPs, and the nodes or locations it reaches.

   The panel probes it on creation and records its Gate version, inbound mode and trusted proxies. For a LAN gateway, click **Fetch from gateway** and accept only if the fingerprint matches what `lan-tls.sh init` printed.
4. **Topology:**
   - Add the links between gateways (inner gateways behind ingress ones). A link is refused if it would form a cycle, point at a direct-mode gateway (D14), or come from an upstream the target doesn't trust.
   - Add the edge targets: your A/AAAA names pointing at the ingress gateways. You manage those records; the panel never touches them.
   - Add the zones (the Cloudflare zone id is looked up if left empty), and mark one as the default for generated names.
   - Add node addresses wherever an allocation uses `0.0.0.0` or a private address.
5. **Overview → Start from scratch.** Every routed server joins the pending queue. Excluded servers don't.

### A4. Go live

1. Assign hostnames from the pending queue, or on a server's **Hostnames** tab.
2. Check **Overview → Preview next pass** and **Gateways → Diff**.
3. Switch the gateways to **managed**: inner gateways first, then one ingress gateway. If a gateway has routes the panel doesn't know about, the switch stops and lists them: import them, or confirm that they can go.
4. Test with a Minecraft client: join through the managed ingress (`/etc/hosts` or the edge record) and check the server list MOTDs.
5. Switch the remaining ingress gateways.

DNS changes only for hostnames that are live, meaning every ingress gateway of the hostname's edge target is managed and carries it. The panel then creates DNS-only CNAMEs tagged `calagopus-gate:<installation id>:<hostname id>`. Changes reach the gateways within seconds, and a background pass runs every 30 s.

---

## B. Add to an existing setup

You already have Gate gateways carrying players, and DNS records for their hostnames. The goal is to take them over without a gap: the panel first learns what is there, then shows a diff, and replaces routes only when you switch a gateway to managed.

### B1. Check the existing gateways

For each existing Gate instance:

- **Version:** Gate **v0.83.4 or newer** (v0.83.4 is the release the lab tested). The panel shows a warning on older ones. Update in your normal maintenance window, before starting.
- **Lite mode:** `config.lite.enabled: true`. The panel manages only `lite.routes`, and leaves the rest of the config alone. Gate's full proxy mode isn't supported.
- **API (recommended, not required):** gate-agent reads Gate's API on loopback to report Gate's version and to confirm that Gate loaded each change. Never expose 8080: Gate's API has no authentication.

  ```yaml
  api:
    enabled: true
    bind: 127.0.0.1:8080
  ```

  Add it at the top level of `config.yml`, next to `config:` ([before and after](#existing-gate-the-config-edit)). If the API isn't on yet, turning it on needs **one Gate restart**, which drops the players connected to it: Gate rejects it as a live reload (its log says `config reload rejected {"reason": "unsupported"}`). Until then, run gate-agent with `GATE_API=` (empty) in its `.env`: it edits the file the same way, and the panel trusts the file alone, without Gate's version or a load confirmation. Restart in a maintenance window, then remove that line.
- **Auto config reload** must be on (it is by default: Gate logs `auto config reload enabled` at start). gate-agent only edits the file; Gate loading it is what changes the routes.
- **The config file stays yours.** gate-agent replaces the list under `config.lite.routes` and nothing else: comments, order and every other setting stay as written. It refuses (and writes nothing) if the file has no `config.lite.routes` list, or uses YAML anchors there.
- **Inner gateways** (PROXY protocol behind another gateway): `proxyProtocolTrustedProxies` must list the egress IPs of every gateway that links to them. Gate doesn't hot-reload this list, so set it up now, with a CIDR wide enough for future upstreams.

### B2. Put gate-agent next to Gate, without touching Gate

Gate itself keeps running throughout this step. gate-agent is published as the image `ghcr.io/felix920506/gate-agent` (amd64 and arm64); its guide is [`deploy/gate/agent/README.md`](deploy/gate/agent/README.md#set-it-up-next-to-gate). If Gate already runs from a compose file, add the `agent` service from [`deploy/gate/compose.yml`](deploy/gate/compose.yml) next to it, pointing at your Gate's config directory. Otherwise run the kit's compose file with gate-agent alone:

```sh
sudo mkdir -p /opt/gate-agent && sudo cp -r deploy/gate/. /opt/gate-agent/ && cd /opt/gate-agent
cp env.example .env && chmod 600 .env       # set GATE_API_TOKEN (openssl rand -hex 32)
# point the agent at your Gate's config directory: in compose.yml, under agent,
# replace ./gate:/etc/gate with /path/to/your/gate/config/dir:/etc/gate
docker compose up -d agent                  # gate-agent only; your existing Gate keeps running
```

A sample compose file with gate-agent added next to an existing Gate is in [Sample files](#existing-gate-adding-gate-agent-next-to-it). gate-agent uses host networking and reads Gate's API on `127.0.0.1:8080`, which is wherever your Gate's API listens. If your config file isn't named `config.yml`, set `GATE_CONFIG=/etc/gate/<name>` in `.env`. Then choose the channel as in [A1](#a1-set-up-each-gateway-host).

**Firewall:** merge the API lines from [`nftables.conf`](deploy/gate/nftables.conf) into your existing rules, rather than loading the example as it is. Its input chain drops everything it doesn't list. In nftables, a drop in any table wins, so loading it next to your current rules would also block whatever else the host serves.

### B3. Install the extension

Same as [A2](#a2-install-the-extension): back up the database, upload the archive, and put the panel host on the tailnet if you use one.

### B4. Configure, then import (don't start from scratch)

1. Fill in **Settings**, **Server types**, **Gateways** and **Topology** as in [A3](#a3-configure-the-panel).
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

Same order as [A4](#a4-go-live): inner gateways first, then one ingress gateway, test, then the rest.

- If a gateway has routes the panel doesn't know about when you switch it, the switch stops and lists them. Import them, or confirm that they can go.
- The removal limit (default 10) holds back any pass that would drop many hostnames at once.

To step back at any point, set the gateway to **Observe**. Its routes stay as they are. See [Rolling back](deploy/README.md#rolling-back).

---

## C. Upgrade an earlier build

### Panel

1. **Back up the database.**
2. **Move off the HTTPS fallbacks first.** Builds up to 0.1.2 could reach a gateway through a Cloudflare Tunnel or a public HTTPS port, as a fallback or as its only channel. This build reaches gateways over the tailnet or a LAN only, and its `…_drop_fallbacks` migration deletes the fallback URLs and Access credentials. Before upgrading, switch every gateway whose API URL is a public HTTPS address to the tailnet or a LAN ([A1](#a1-set-up-each-gateway-host)), and check it with **Probe**.
3. Build and upload the new archive under **Admin → Extensions**. The new migrations run on restart:
   - `…_kinds`: the server-type overrides;
   - `…_lan`: the LAN certificates;
   - `…_known_routes`: the route each gateway last carried for each hostname, used while that gateway is unreachable;
   - `…_drop_fallbacks`: removes the fallback columns.

   Apart from the fallbacks, they only add tables and columns, with defaults that keep today's behaviour.
4. After the restart:
   - **Server types:** check the classification. Servers on excluded eggs leave the pending queue.
     - Hostnames on a server that is excluded only by detection keep routing, and are flagged.
     - Hostnames on a server that an admin excluded (on the egg or the server) stop routing; their DNS records are kept. Earlier builds kept routing them, so check the flagged hostnames before upgrading.
     - Egg names alone (Paper, Forge, Velocity, …) now count only in a Minecraft nest or with "minecraft" in the egg name, so an app such as Paperless-ngx is no longer routed.

### Gateways

Gateways set up with the earlier kit (Caddy in front of Gate's API) keep working after the panel upgrade: the panel detects, per gateway, whether gate-agent or Gate's API answers at the API URL, and uses either. Move each gateway to gate-agent when convenient, without a Gate restart and with no change in the panel: [Move a gateway from Caddy to gate-agent](deploy/gate/agent/README.md#move-a-gateway-from-caddy-to-gate-agent). Until then:

1. **Remove the HTTPS fallback entry points**, once the panel reaches the gateway over the tailnet or the LAN: delete `enabled/public-https.caddy` and `enabled/cloudflare-tunnel.caddy` if present, and close ports 80 and 8443 in the firewall. Restart Caddy (`docker compose up -d --remove-orphans caddy && docker compose restart caddy`; `--remove-orphans` stops cloudflared if it ran), and delete the tunnel and its Access app in the Cloudflare dashboard.
2. **Gateways → Probe** in the panel should report no error.

Gate itself isn't touched, so players aren't affected by any of these steps.

### Turning features off after upgrading

- **Hostname routing for a kind of server:** set its egg, or a single server, to **Exclude** in Server types.
- **The LAN channel on a gateway host:** remove `LAN_LISTEN` from `.env` and run `docker compose up -d --force-recreate agent`.

---

## Sample files

Complete files for an example setup. Replace the example values (addresses from the documentation ranges `192.0.2.0/24`, `198.51.100.0/24` and `203.0.113.0/24`, and `example.com`) with yours.

The example has two gateways:

| Gateway | Role | Where | Reaches |
|---|---|---|---|
| `gw-eu` | ingress: players connect here (`eu.play.example.com` → `198.51.100.10`) | a VPS | `gw-home` |
| `gw-home` | inner: only `gw-eu` connects, with PROXY protocol | next to the Wings node, at home | the node at `192.168.1.20` |

The panel reaches both over the tailnet.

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
├── .env                     yours (chmod 600)
├── gate/
│   └── config.yml           from ingress.yml or inner.yml; gate-agent edits only its lite.routes
├── lan/                     LAN channel only (lan-tls.sh writes it)
├── lan-tls.sh, nftables.conf
└── ...
```

### Gateway: `.env`

`gw-eu`:

```sh
# openssl rand -hex 32; the same value goes in the panel's API token field
GATE_API_TOKEN=3f1c...64 hex characters...9a0b
```

`gw-home`:

```sh
GATE_API_TOKEN=8d2e...a different 64 hex characters...41c7
```

The LAN channel adds two lines, as in [`env.example`](deploy/gate/env.example):

```sh
LAN_LISTEN=0.0.0.0:8446                     # LAN channel: mutual TLS
LAN_PANEL_IPS=192.168.1.5/32                # the panel's LAN address
```

### Gateway: `compose.yml`

The kit's file, used unchanged on every gateway. Start it with `docker compose up -d`.

```yaml
services:
  gate:
    image: ghcr.io/minekube/gate:latest
    network_mode: host
    command: ["--config", "/etc/gate/config.yml"]
    volumes: ["./gate:/etc/gate:ro"]                # read-only: only gate-agent writes the file
    restart: unless-stopped
    stop_grace_period: 30s

  agent:                                            # the only way the panel changes routes
    image: ghcr.io/felix920506/gate-agent:latest
    network_mode: host
    env_file: .env
    volumes:
      - ./gate:/etc/gate                            # edits config.yml in place
      - ./lan:/etc/gate-agent/lan:ro
    restart: unless-stopped
```

Host networking matters: Gate sees the players' real addresses, gate-agent sees the tailnet interface, and Gate's API on `127.0.0.1:8080` is reachable by gate-agent but not from outside.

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

Once a gateway is managed, gate-agent replaces the list under `lite.routes` with the panel's routes; every other line of the file, comments included, stays as you wrote it, and Gate reloads it. With one server, `survival` (allocation `192.168.1.20:25565` on the home node), and the hostname `survival.play.example.com`:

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
  bind: 127.0.0.1:8080               # loopback only: gate-agent reads it
```

Then restart Gate once (`docker compose restart gate`, which drops connected players): Gate doesn't turn its API on through a live reload. Until you do, gate-agent works without it (`GATE_API=` in its `.env`, see [B1](#b1-check-the-existing-gateways)).

- **`bind`:** without one, Gate listens on `0.0.0.0:25565`. Keep whatever you have.
- **The file stays yours:** once the gateway is managed, gate-agent rewrites only the `routes:` list; your comments and the rest stay. You can still edit everything outside `lite.routes` by hand.
- **An inner gateway** (other gateways connect to it with PROXY protocol) also needs `proxyProtocol: true` and `proxyProtocolTrustedProxies` under `config:`, as in the [inner sample](#gate-gateconfigyml-for-an-inner-gateway). If it already takes PROXY connections, it already has both.

What import makes of these routes: each one whose `backend` is a server's allocation in the panel (here `192.168.1.100:20000`) becomes a hostname on that server. `proxyProtocol: true` is kept as that hostname's setting, so the server keeps receiving PROXY headers. If the panel lists the allocation under a different address (`0.0.0.0`, or a public IP), set the node's address in **Topology → Node addresses** first, or import reports the route as static rather than as the server's hostname.

After you switch the gateway to managed, the panel writes the same routes back in its own form, and everything outside `routes:` stays as above. It adds the offline MOTD and ping caching, which a hand-written route usually leaves out, and no catch-all, so Gate closes connections for unknown hostnames without answering:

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

### Existing Gate: adding gate-agent next to it

For [path B](#b-add-to-an-existing-setup): if Gate already runs from its own compose file, add gate-agent to it rather than starting a second Gate. Gate keeps running; only the new service starts.

```yaml
services:
  gate:                                             # your existing service, unchanged
    image: ghcr.io/minekube/gate:latest
    network_mode: host
    command: ["--config", "/etc/gate/config.yml"]
    volumes: ["./gate:/etc/gate"]                   # may become :ro at the next Gate restart
    restart: unless-stopped

  agent:                                            # added
    image: ghcr.io/felix920506/gate-agent:latest
    network_mode: host                              # reads Gate's API on 127.0.0.1:8080
    env_file: .env                                  # GATE_API_TOKEN; LAN_LISTEN and LAN_PANEL_IPS for the LAN
    volumes:
      - ./gate:/etc/gate                            # the same directory Gate reads
      - ./lan:/etc/gate-agent/lan:ro
    restart: unless-stopped
```

```sh
docker compose up -d agent                          # starts gate-agent only; Gate is not recreated
```

If your Gate config has no `api` block yet, add `GATE_API=` to `.env` until Gate's next restart (see [B1](#b1-check-the-existing-gateways)).
