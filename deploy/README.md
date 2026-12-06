# Operating Gate Routing

What to know once the extension runs: the safety nets, how to step back,
what to watch, and the known limits of the trial build.

- Installing, from scratch or onto an existing setup, and upgrading: [`INSTALL.md`](../INSTALL.md).
- Setting up a gateway host, its channel and its credentials: [`gate/README.md`](gate/README.md).
- The design: [`docs/STUDY.md`](../docs/STUDY.md).

Nothing changes for players until you switch a gateway to *managed*, and
you can step back at any point (see [Rolling back](#rolling-back)).

## The panel host on the tailnet

Install Tailscale on the panel's host (not in the container) and join it with a `tag:gate-panel` auth key. The panel container reaches `100.x` addresses through the host: Docker masquerades the container's traffic onto `tailscale0`, so the gateways see the panel host's tailnet address. Merge [`tailscale/policy.hujson`](tailscale/policy.hujson) into your tailnet policy. With Headscale, use the same `acls` block and `headscale preauthkeys create --tags tag:gate`.

## LAN: self-signed TLS, trusted both ways

No CA is involved. Each side keeps a list of the other's certificates, and only certificates on that list are accepted:

- **The panel trusts the gateway's certificate.** It is pasted or fetched into the gateway's **Gateway certificate (LAN TLS)** field. On that URL the panel accepts nothing else, including certificates from public CAs.
- **The gateway trusts the panel's client certificate.** The panel creates it on first use; download it under **Settings → LAN client certificate**. The gateway's gate-agent refuses any TLS client that doesn't present it, before any HTTP is exchanged.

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

Certificates are valid for 10 years. Trusting a new gateway certificate in the panel requires re-entering that gateway's API token, as changing its URL does (FINDINGS F22).

## Safety nets

- **Removal limit.** A pass that would remove more than *N* hostnames from one gateway, or delete more than *N* records in one zone, removes nothing. It reports the removals on the Overview tab, where **Sync and allow removals** carries them out after you have checked them.
- **Invalid hostnames are kept.** A hostname that becomes invalid (for example a newly reserved name) keeps its existing routes and record until you fix or delete it.
- **DNS ownership.**
  - The panel modifies only records tagged with its own installation id. Records from another panel (say staging) or made by hand are never touched.
  - An existing record at a name you assign is reported as a **conflict**, not overwritten.
  - If you clone the production database into a staging panel, change `gate_meta.instance_id` there **before** its first sync.
- **Plain `http://`** API URLs are accepted only for tailnet, private and loopback addresses.
- **Secrets.** Changing a gateway's API URL or trusted certificate, or the Cloudflare API base, requires entering the token again, so a stored secret is never sent somewhere new. Redirects are never followed.
- **Gateway down,** or its channel: that gateway keeps its last routes, and the panel applies again once it answers. Other gateways and DNS carry on, using its last known state. Hop routes only point at inner gateways that already carry the hostname.

## Rolling back

| Step back to | Do |
|---|---|
| Panel stops changing a gateway | Gateways → **Observe**. Its routes stay as they are. |
| Panel stops changing DNS | Clear the Cloudflare token in Settings. Records stay. |
| Remove the extension | Remove it (Admin → Extensions, or `panel-rs extensions remove`). Gateways keep the routes in their config files and DNS keeps its records. The tables stay unless you pass `--remove-migrations`, which runs the down migrations and deletes the extension's data. |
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
  - The kit has run on a real VPS, as an ingress gateway in another region linked to inner gateways: the token, the firewall, restarts, and a public player's IP kept across the hop.
  - Tailscale has run against that VPS, from the panel container through the host: a tailnet outage (the gateway kept its routes), recovery on the next pass, and a reboot (back on the tailnet with no manual step). Headscale was not tried separately: it replaces only the coordination server, and the clients are the same Tailscale.
  - A real Calagopus Wings node in the lab (`lab/wings-check.sh`): servers created, installed, started, stopped and deleted through the panel, and a real Minecraft server reached through two gateway hops.
  - The LAN channel with the gateway kit unchanged, on a Docker LAN (`lab/lan-check.sh`), including the kit's firewall and refused intruders.
- **Hostname rename:** remove the hostname and add the new one.
- **Not built yet:** a path inspector and a graph view of the topology (STUDY §7.5).
- **Moving a hostname to another edge target** (or a transfer to a node only another region's gateways reach) is not make-before-break. The old gateways drop the route in the same pass in which the new ones add it, and the CNAME follows once the new target carries the hostname. Players whose resolver still has the old CNAME cached (up to Cloudflare's automatic TTL, 5 minutes) get the connection closed by the old gateways until it expires. Do it at a quiet time.

## Server transfers

When a transfer completes, Calagopus moves the server to the new node and its new primary allocation, and the extension re-routes its hostnames on the next pass: about a second later, because the panel announces the transfer. `lab/transfer-check.sh` runs this through the panel's real transfer-completion endpoint.

- **During the transfer** players still reach the server on the source node. A failed transfer changes nothing.
- **A pinned allocation** stays on the source node and is ignored after the move: the hostname follows the new primary allocation. Pin again if needed.
- **A move to a node the hostname's edge target can't reach** (for example to another region) makes the hostname *unroutable*: its routes are removed and its DNS record is kept, and the Hostnames tab says which gateway can't reach which node. Change the hostname's edge target to one that reaches the new node, and the routes and CNAME follow. Check the target before moving a server between regions.
- **Several panel processes:** if Wings reports the completion to a process other than the primary, the change waits for the periodic pass (30 s by default).
- While a server is being transferred, the panel rejects user API calls for it, including the user's Hostnames page.
