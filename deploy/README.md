# Trial deployment runbook

How to put the Gate Routing extension and its gateways into a production
panel for a trial. The design is in [`docs/STUDY.md`](../docs/STUDY.md); the
code layout in [`PROTOTYPE.md`](../PROTOTYPE.md).

For a shorter, step-by-step version (from scratch, onto an existing
Calagopus + Gate setup, or upgrading an earlier build), see
[`INSTALL.md`](../INSTALL.md).

The rollout is built so nothing changes for players until you switch a
gateway to *managed*, and so you can step back at any point (see
[Rolling back](#rolling-back)).

## What you need

| | |
|---|---|
| Panel | Calagopus **1.2.11 or newer**, `:heavy` image (it compiles extensions). One primary process runs the background sync (`APP_PRIMARY`); others only serve the API. |
| Gateways | Gate **v0.83.4 or newer** in Lite mode ([`gate/compose.yml`](gate/compose.yml) uses `latest`; older versions get a warning in the panel). |
| DNS | A Cloudflare zone, and a [custom API token](#cloudflare-token). |
| Network | Every gateway can reach the node addresses of the servers it routes to (or a set `gate_backend_host`). |
| Control channel | A tailnet ([Tailscale](https://tailscale.com) or self-hosted [Headscale](https://headscale.net)) with the panel host and every gateway on it. Optionally, for the fallback, a Cloudflare account with Zero Trust (free plan is enough), or a public port on each gateway. See [Control channels](#control-channels). |

## Control channels

The panel reaches each gateway's API (Gate's API is unauthenticated, so it
always sits behind Caddy on the gateway, which checks a bearer token) through
a primary channel and an optional fallback (STUDY D15, D17):

| | Primary: tailnet | Primary: LAN | Fallback A: Cloudflare Tunnel | Fallback B: public HTTPS |
|---|---|---|---|---|
| When | panel and gateway on different networks | panel and gateway on the same private network | | |
| URL in the panel | `http://100.x.y.z:8444` | `https://10.0.0.5:8446` | `https://api-gw1.example.com` | `https://gw1.api.example.com:8443` |
| Inbound port on the gateway | none (WireGuard, NAT traversal) | 8446 from the panel's LAN address | none (cloudflared dials out) | 8443 (+80 for ACME) from the panel's IPs |
| Who may connect | tailnet policy: `tag:gate-panel` → `tag:gate:8444` | holder of the panel's client certificate (mutual TLS), from `LAN_PANEL_IPS` | Cloudflare Access service token, checked at the edge and again by cloudflared | IP allowlist |
| Encryption | WireGuard, end to end | TLS with self-signed certificates, each side pinned by the other | TLS to Cloudflare, tunnel to the gateway; **Cloudflare sees the traffic** | TLS, end to end |
| Bearer token | checked | checked | checked | checked |

- **Fallback rule:** the panel uses the fallback only when the primary cannot be *reached* (connect error or timeout). Any answer from the primary, including 401 or 502, is final, so a misconfigured primary is reported rather than hidden.
- **One pass, one switch:** once the primary fails during a pass, the rest of that pass goes straight to the fallback. Each pass tries the primary first again.
- **Visibility:** the gateway shows **via fallback** in the Gateways tab, and the panel logs `primary API unreachable … used the fallback`. When both are down, the error names both.
- **Without a fallback**, a gateway whose tailnet path is down keeps its last routes (see [Safety nets](#safety-nets)), which is enough for many setups. The fallback is for when routes must keep changing while the tailnet path is down: tailscaled stopped on the gateway, a network that blocks WireGuard and the relays, or a tailnet misconfiguration.
- **Plain `http://`** is accepted only for tailnet, private and loopback addresses; the panel rejects it for public addresses.
- **Turning fallbacks off** (STUDY D18):
  - **Panel-wide, per kind:** Settings → Fallback channels has one switch for Cloudflare Tunnel fallbacks and one for public HTTPS. A fallback with an Access service token counts as a tunnel. A switched-off kind is never used and can't be configured, but stored fallbacks are kept for when it is switched back on.
  - **Per gateway:** "Use the fallback" in the gateway's form. The URL and credentials are kept.
  - **On the gateway:** remove `enabled/cloudflare-tunnel.caddy` or `enabled/public-https.caddy` and run `docker compose restart caddy`. For the tunnel, also `docker compose stop cloudflared`. The entry point then doesn't exist at all.

### LAN: self-signed TLS, trusted both ways

No CA is involved. Each side keeps a list of the other's certificates, and only certificates on that list are accepted:

- **The panel trusts the gateway's certificate.** It is pasted or fetched into the gateway's **Gateway certificate (LAN TLS)** field. On that URL the panel accepts nothing else, including certificates from public CAs.
- **The gateway trusts the panel's client certificate.** The panel creates it on first use; download it under **Settings → LAN client certificate**. The gateway's Caddy refuses any TLS client that doesn't present it, before any HTTP is exchanged.

Both lists may hold several certificates, so either side can be rotated without an outage. Add the new certificate on the other side first, switch, then remove the old one:

- **Gateway certificate:**
  1. Run `lan-tls.sh renew <address>`.
  2. Append `lan/gateway.next.crt` to the gateway's certificate field in the panel.
  3. Run `lan-tls.sh activate`.
  4. Remove the old certificate from the field.
- **Panel certificate:**
  1. Under **Settings → Rotate**, create the next certificate.
  2. Run `lan-tls.sh trust-panel` with it on every LAN gateway.
  3. Click **Switch to the next certificate**.
  4. Run `lan-tls.sh untrust-panel <old fingerprint>` on each gateway.

Certificates are valid for 10 years. Trusting a new gateway certificate in the panel requires re-entering that gateway's API token, as changing its URL does (F22).

### The panel host on the tailnet

Install Tailscale on the panel's host (not in the container) and join it with a `tag:gate-panel` auth key. The panel container reaches `100.x` addresses through the host: Docker masquerades the container's traffic onto `tailscale0`, so the gateways see the panel host's tailnet address. Merge [`tailscale/policy.hujson`](tailscale/policy.hujson) into your tailnet policy. With Headscale, use the same `acls` block and `headscale preauthkeys create --tags tag:gate`.

## 1. Gateways

The step-by-step gateway guide, including authentication on each channel, verification and credential rotation, is [`gate/README.md`](gate/README.md). In short, for each gateway host, copy [`gate/`](gate/) and:

1. **Choose the role.**
   - `ingress.yml` for gateways players connect to. Your edge DNS records point at these.
   - `inner.yml` for gateways behind other gateways. They take only PROXY-protocol connections, and their `proxyProtocolTrustedProxies` must list the egress IPs of every gateway that links to them.
     - Gate does not hot-reload this list: a change needs a restart of the inner gateway, which drops the players connected through it. List future upstreams ahead of time (a CIDR covering your ingress hosts), or restart inner gateways one at a time while the other carries new connections. Re-probe them in the panel afterwards.
   - Copy the one you chose to `gate/config.yml`.
2. **Choose the primary channel.**
   - **Tailnet:** install Tailscale on the host and run `tailscale up --auth-key=<tag:gate key> --hostname=<gateway name>`. Note `tailscale ip -4`: the panel's API URL is `http://<that address>:8444`. Tagged devices don't expire, so the address stays the same across reboots.
   - **LAN** (the panel is on the same private network):
     1. Give the gateway a fixed LAN address.
     2. In the compose directory, run [`gate/lan-tls.sh`](gate/lan-tls.sh) `init <LAN address>`. It creates `lan/gateway.crt` and prints its fingerprint.
     3. Download `panel-client.pem` from the panel (**Settings → LAN client certificate**) and run `lan-tls.sh trust-panel panel-client.pem`.
     4. Set `LAN_PANEL_IPS` in `.env`, then `cp lan-https.caddy enabled/`.
     5. In the panel, set the API URL to `https://<LAN address>:8446`. Click **Fetch from gateway** and accept only if the fingerprint matches what `init` printed.

     The gateway's certificate must name the address in the URL; give `init` every address or DNS name the panel might use.
3. **Configure the API front.** Fill in `.env` from `env.example` with a random token (`openssl rand -hex 32`). Caddy ([`gate/Caddyfile`](gate/Caddyfile)) serves:
   - `:8444` for the tailnet: tailnet source addresses only, plus the token.
   - Each optional entry point is a file you copy into `enabled/`; without it, nothing listens:
     - `lan-https.caddy`: `:8446` for a LAN, with mutual TLS, `LAN_PANEL_IPS` and the token;
     - `cloudflare-tunnel.caddy`: `127.0.0.1:8445` for cloudflared, with the token;
     - `public-https.caddy`: `:8443`, public HTTPS with an IP allowlist and the token.

   Gate's API has no authentication of its own, so never expose port 8080.
4. **Choose a fallback (optional).**
   - **Cloudflare Tunnel:** run [`cloudflare/gate-api-tunnel.sh`](cloudflare/gate-api-tunnel.sh) `create <gateway> <hostname>` with a setup token (the script lists the permissions it needs). It creates the tunnel, the Access app and the panel's service token, and writes `gateway.env` (append it to the gateway's `.env`) and `panel.env` (for the panel). The hostname must be one label below the zone, such as `api-gw1.example.com`, because Cloudflare's free certificate covers only `*.example.com`. Then `cp cloudflare-tunnel.caddy enabled/` and start with `docker compose --profile tunnel up -d`. `delete <gateway>` removes it all again.
   - **Public HTTPS:** `mkdir -p enabled && cp public-https.caddy enabled/`, then set `API_HOSTNAME` and `PANEL_IPS` in `.env`.
5. **Firewall the host.** Adapt `nftables.conf`. It replaces only its own table, so Tailscale's and Docker's rules stay; don't add `flush ruleset`.
   - The API port 8444 is open on `tailscale0` only; port 8446 only from the panel's LAN address, with the LAN channel; port 8443 only with the public fallback.
   - Inner gateways take Minecraft traffic only from their upstream gateways. Anyone who can reach an inner gateway directly can claim any player IP in the PROXY header.
6. **Start it:** `docker compose up -d` (add `--profile tunnel` for the Cloudflare fallback). Check with `docker compose logs gate`; it should log `running in lite mode` and `auto config reload enabled`.

Gate rewrites `config.yml` whenever the panel applies routes (`persist`, on by default), so a restarted gateway comes back with its last routes. The file is written in expanded form with comments removed: keep your template elsewhere. Only `lite.routes` is ever changed by the panel.

### Alternative: Tailcat

[Tailcat](https://github.com/tailscale/tailcat) also works for the control channel without an account or coordination server; templates are in [`tailcat/`](tailcat/). It was tested on a VPS gateway, but it is young (v0.8), its public relays have no SLA, and a running forwarder needs a watchdog to recover from a gateway reboot (STUDY F32). Prefer a tailnet; see STUDY §18.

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
   - The API URL, e.g. `http://100.101.102.103:8444` on the tailnet, and its token.
   - Optionally the **fallback API URL**, plus the **Access client ID and secret** for a Cloudflare Tunnel (from `panel.env`).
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
- **Secrets.** Changing a gateway's API URL or fallback URL, or the Cloudflare API base, requires entering the token again (and the Access secret, for the fallback URL), so a stored secret is never sent somewhere new. The Access secret is sent only to the fallback. Redirects are never followed.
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
  - **via fallback** on gateways whose primary channel was unreachable in the last pass;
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
  - The control channels have run against that VPS: Tailscale as the primary, from the panel container through the host, and a Cloudflare Tunnel behind Access as the fallback. Tested: a tailnet outage (the panel switched to the fallback and a new hostname reached the gateway in 13 s), both channels down (the gateway kept its routes), recovery to the primary on the next pass, and a reboot (back on the tailnet with no manual step). Headscale was not tried separately: it replaces only the coordination server, and the clients are the same Tailscale.
  - A real Calagopus Wings node in the lab (`lab/wings-check.sh`): servers created, installed, started, stopped and deleted through the panel, and a real Minecraft server reached through two gateway hops.
  - The LAN channel with the gateway kit unchanged, on a Docker LAN (`lab/lan-check.sh`), including the kit's firewall and refused intruders.
- **Hostname rename:** remove the hostname and add the new one.
- **Moving a hostname to another edge target** (or a transfer to a node only another region's gateways reach) is not make-before-break. The old gateways drop the route in the same pass in which the new ones add it, and the CNAME follows once the new target carries the hostname. Players whose resolver still has the old CNAME cached (up to Cloudflare's automatic TTL, 5 minutes) get the connection closed by the old gateways until it expires. Do it at a quiet time.

## Server transfers

When a transfer completes, Calagopus moves the server to the new node and its new primary allocation, and the extension re-routes its hostnames on the next pass: about a second later, because the panel announces the transfer. `lab/transfer-check.sh` runs this through the panel's real transfer-completion endpoint.

- **During the transfer** players still reach the server on the source node. A failed transfer changes nothing.
- **A pinned allocation** stays on the source node and is ignored after the move: the hostname follows the new primary allocation. Pin again if needed.
- **A move to a node the hostname's edge target can't reach** (for example to another region) makes the hostname *unroutable*: its routes are removed and its DNS record is kept, and the Hostnames tab says which gateway can't reach which node. Change the hostname's edge target to one that reaches the new node, and the routes and CNAME follow. Check the target before moving a server between regions.
- **Several panel processes:** if Wings reports the completion to a process other than the primary, the change waits for the periodic pass (30 s by default).
- While a server is being transferred, the panel rejects user API calls for it, including the user's Hostnames page.
