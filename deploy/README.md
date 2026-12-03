# Trial deployment runbook

How to put the Gate Routing extension and its gateways into a production
panel for a trial. The design is in [`docs/STUDY.md`](../docs/STUDY.md); the
code layout in [`PROTOTYPE.md`](../PROTOTYPE.md).

The rollout is built so nothing changes for players until you switch a
gateway to *managed*, and so you can step back at any point (see
[Rolling back](#rolling-back)).

## What you need

| | |
|---|---|
| Panel | Calagopus **1.2.11 or newer**, `:heavy` image (it compiles extensions). One primary process runs the background sync (`APP_PRIMARY`); others only serve the API. |
| Gateways | Gate **v0.83.4** (pinned in [`gate/compose.yml`](gate/compose.yml); older versions get a warning in the panel) in Lite mode. |
| DNS | A Cloudflare zone, and a [custom API token](#cloudflare-token). |
| Network | Every gateway can reach the node addresses of the servers it routes to (or a set `gate_backend_host`), and the panel can reach each gateway's API port. |

## 1. Gateways

For each gateway host, copy [`gate/`](gate/) and:

1. **Choose the role.**
   - `ingress.yml` for gateways players connect to. Your edge DNS records point at these.
   - `inner.yml` for gateways behind other gateways. They take only PROXY-protocol connections, and their `proxyProtocolTrustedProxies` must list the egress IPs of every gateway that links to them.
     - Gate does not hot-reload this list: a change needs a restart of the inner gateway, which drops the players connected through it. List future upstreams ahead of time (a CIDR covering your ingress hosts), or restart inner gateways one at a time while the other carries new connections. Re-probe them in the panel afterwards.
   - Copy the one you chose to `gate/config.yml`.
2. **Configure the API front.**
   - Fill in `.env` from `env.example`: the API hostname, a random token (`openssl rand -hex 32`), and the panel's IPs.
   - Caddy terminates TLS, checks the bearer token and the source IP, and forwards to Gate's API on `127.0.0.1:8080`. Gate's API has no authentication of its own, so never expose port 8080.
3. **Firewall the host.** Adapt `nftables.conf`:
   - The API port is reachable from the panel only.
   - Inner gateways take Minecraft traffic only from their upstream gateways. Anyone who can reach an inner gateway directly can claim any player IP in the PROXY header.
4. **Start it:** `docker compose up -d`. Check with `docker compose logs gate`; it should log `running in lite mode` and `auto config reload enabled`.

Gate rewrites `config.yml` whenever the panel applies routes (`persist`, on by default), so a restarted gateway comes back with its last routes. The file is written in expanded form with comments removed: keep your template elsewhere. Only `lite.routes` is ever changed by the panel.

### Option: API over Tailcat (no inbound API port)

Instead of Caddy on a public port, the gateway can offer its API through [Tailcat](https://github.com/tailscale/tailcat) (WireGuard with NAT traversal, no account or control plane). The gateway dials out, so it needs no open API port and may sit behind NAT. Templates are in [`tailcat/`](tailcat/).

1. **Panel host, once:** `tailcat genkey --client --key=panel-client`. Its `nodekey:…` is the only key the gateways will accept.
2. **Each gateway:**
   - Run `tailcat genkey --key=default`. It prints the gateway's address, which is a secret.
   - Install `tailcat-gate-api.service` with the panel's nodekey.
   - Remove the API port (8443) and port 80 from the firewall, and stop Caddy.
3. **Panel host, per gateway:**
   - Create `/etc/gate-tailcat/<name>.env` with `TC_ADDR`, `BIND` and `PORT`.
   - Enable `tailcat-forward@<name>` and `tailcat-watchdog@<name>.timer`.
   - In the panel, set the gateway's API URL to `http://BIND:PORT` and clear its token.

Tested with a VPS gateway (tailcat v0.8.0). The keys are saved, so addresses and access survive restarts and reboots on both sides without pairing again.
- **Reboot recovery:** a forwarder that is already running did not recover when its gateway rebooted, but a new one connected at once. The watchdog therefore restarts it when the API stops answering, and the panel reached the gateway again about 30 s after its reboot.
- **Caveats:**
  - Tailcat is young (open-sourced in August 2026) and makes no stability promises.
  - Its public relays are rate-limited, have no SLA, and keep metadata logs. You can run your own `derper` instead.
  - Use it for the control channel only, not for player traffic.

## 2. Install the extension

1. Build the archive: `scripts/package-extension.py` → `dist/dev_felix920506_gaterouting.c7s.zip`.
2. Upload it under **Admin → Extensions**, or put it in the heavy image's `extensions/` directory and restart.
   - The panel keeps serving the old binary while it compiles, then restarts onto the new one: 1–3 minutes on an 8-core host.
   - The migrations add the `gate_*` tables and two columns: `servers.gate_hostname_limit` and `nodes.gate_backend_host`.
3. **Back up the database first.** The extension's state lives there, including the installation id that tags its DNS records.

## 3. Configure (Admin → Extensions → Gate Routing → Configure)

Nothing below changes a gateway or DNS: new gateways start in **observe** mode.

1. **Settings.**
   - Cloudflare token.
   - Grace period: how long a new server waits for an admin before a `<short id>.<default zone>` name is generated. 0 waits forever.
   - Removal limit (default 10, see [Safety nets](#safety-nets)).
   - Reserved names.
   - Note the **installation id**: every DNS record the panel creates carries it.
2. **Gateways.** Add each one:
   - The API URL, e.g. `https://gw-in-1.api.example.com:8443`, and its token.
   - The **upstream address**: the `host:port` other gateways dial to reach this one.
   - Its **egress IPs**.
   - Which nodes or locations it reaches directly.

   The panel probes the gateway on creation and records its Gate version, inbound mode and trusted proxies.
3. **Topology.**
   - **Links** (gateway → gateway). Refused if they would form a cycle, point at a direct-mode gateway (D14), or come from an upstream the target doesn't trust.
   - **Edge targets:** your DNS names whose A/AAAA records point at ingress gateways. You manage those records; the panel never touches them.
   - **Zones:** the Cloudflare zone id is looked up if left empty. Mark one zone as default for generated names.
   - **Node addresses:** for nodes whose allocations use `0.0.0.0` or a private address.
4. **Choose how to start (Overview banner).**
   - **Import** reads the gateways' current routes. Hostnames matching a server allocation become hostnames, other routes become static routes kept verbatim, and anything ambiguous is listed as blocked. Imported names adopt existing CNAMEs and convert A/AAAA records that point at the edge target into a CNAME (D13).
   - **Start from scratch** puts every existing server in the pending queue, without a deadline.
5. **Review.**
   - **Overview → Preview next pass** and **Gateways → Diff** show exactly what would be applied.
   - Fix every issue before managing anything. Unknown nodes and `0.0.0.0` allocations show up here as "unroutable".

## 4. Go live, one gateway at a time

1. **Switch the inner gateways first, then one ingress gateway** (Gateways → Manage).
   - If the gateway has routes the panel doesn't know about, the switch stops and lists them. Import them, or confirm that they should go.
   - The next pass replaces that gateway's `lite.routes`.
2. **Test with a client.** Join through the managed ingress (`/etc/hosts` or the edge record) and check the server list MOTDs.
3. **DNS changes only for hostnames that are live**, meaning every ingress gateway of the hostname's edge target is managed and carries it. While one ingress of a target is still in observe mode, that target's hostnames get no new records.
4. **Switch the remaining ingress gateways.** Records are created as DNS-only CNAMEs tagged `calagopus-gate:<installation id>:<hostname id>`.

From then on:
- **Admins** assign hostnames on the server's admin page (**Hostnames** tab), or from the pending queue.
- **Users** see their addresses on the server's **Hostnames** page (read-only).
- **Changes** reach the gateways within seconds. A background pass also runs every 30 s.

## Safety nets

- **Removal limit.** A pass that would remove more than *N* hostnames from one gateway, or delete more than *N* records in one zone, removes nothing. It reports the removals on the Overview tab, where **Sync and allow removals** carries them out after you have checked them.
- **Invalid hostnames are kept.** A hostname that becomes invalid (for example a newly reserved name) keeps its existing routes and record until you fix or delete it.
- **DNS ownership.**
  - The panel modifies only records tagged with its own installation id. Records from another panel (say staging), from gatectl, or made by hand are never touched.
  - An existing record at a name you assign is reported as a **conflict**, not overwritten.
  - If you clone the production database into a staging panel, change `gate_meta.instance_id` there **before** its first sync.
- **Secrets.** Changing a gateway's API URL or the Cloudflare API base requires entering the token again, so a stored token is never sent somewhere new.
- **Gateway down.** That gateway keeps its last routes. Other gateways and DNS carry on, using its last known state. Hop routes only point at inner gateways that already carry the hostname.

## Rolling back

| Step back to | Do |
|---|---|
| Panel stops changing a gateway | Gateways → **Observe**. Its routes stay as they are. |
| Panel stops changing DNS | Clear the Cloudflare token in Settings. Records stay. |
| Remove the extension | Remove it (Admin → Extensions, or `panel-rs extensions remove`). Gateways keep their persisted routes and DNS keeps its records. The tables stay unless you pass `--remove-migrations`, which runs the down migrations and deletes the extension's data. |
| Remove the panel's DNS records | In Cloudflare, filter on comment `calagopus-gate:<installation id>:`. |

## Monitoring

- **Overview tab:**
  - the last pass and its duration;
  - each gateway's mode, Gate version and last error;
  - held removals and issues.
- **Hostnames tab:** routing (live / not live) and DNS state (synced, pending with the reason, conflict, error) for each hostname.
- **Panel log:** look for warnings prefixed `gate routing:`.
- **Gate:** `docker compose logs gate` on the gateway host.

## Cloudflare token

Create a custom token (My Profile → API Tokens) with:
- **Permissions:** `Zone → DNS → Edit` and `Zone → Zone → Read`.
- **Zone resources:** only the zones the panel manages.

Records are always DNS-only, because Cloudflare's proxy doesn't carry Minecraft TCP without Spectrum.

A pass costs one record listing per zone, plus one lookup for each hostname that has no record yet. That stays far below Cloudflare's rate limit even with short sync intervals.

## Known limits of the trial build

- **Server creation:** the create-server form has no hostname field. New servers wait in the pending queue, where the server's admin page shows them; assign there.
- **Changes the panel doesn't announce:** node, allocation and primary-allocation changes made outside a server update are picked up by the periodic pass, not instantly.
- **Testing:**
  - Real Cloudflare has been exercised with `lab/demo.sh` against a test zone: zone lookup, tagged DNS-only CNAMEs, create, delete, retarget and conflicts. Start the trial on a subdomain anyway.
  - The kit has run on a real VPS, as an ingress gateway in another region linked to inner gateways: Let's Encrypt for the API, the token and IP allowlist, the firewall, restarts, and a public player's IP kept across the hop.
- **Hostname rename:** remove the hostname and add the new one.

## Server transfers

When a transfer completes, Calagopus moves the server to the new node and its new primary allocation, and the extension re-routes its hostnames on the next pass: about a second later, because the panel announces the transfer. `lab/transfer-check.sh` runs this through the panel's real transfer-completion endpoint.

- **During the transfer** players still reach the server on the source node. A failed transfer changes nothing.
- **A pinned allocation** stays on the source node and is ignored after the move: the hostname follows the new primary allocation. Pin again if needed.
- **A move to a node the hostname's edge target can't reach** (for example to another region) makes the hostname *unroutable*: its routes are removed and its DNS record is kept, and the Hostnames tab says which gateway can't reach which node. Change the hostname's edge target to one that reaches the new node, and the routes and CNAME follow. Check the target before moving a server between regions.
- **Several panel processes:** if Wings reports the completion to a process other than the primary, the change waits for the periodic pass (30 s by default).
- While a server is being transferred, the panel rejects user API calls for it, including the user's Hostnames page.
