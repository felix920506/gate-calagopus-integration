# Gate × Calagopus hostname routing: prototype and extension

This repository implements [`docs/STUDY.md`](docs/STUDY.md) in two phases:

1. **Core first:** a Rust workspace with the routing logic and API clients, plus `gatectl`, a command-line controller, tested in a Docker lab against real Gate instances and a real Calagopus database.
2. **Extension:** a Calagopus panel extension (`dev.felix920506.gaterouting`) that runs the same logic inside the panel, with the configuration in the panel database, an admin page, a read-only page for users, and a background reconcile loop.

Only Docker is needed: Rust builds run inside `rust:1-slim-bookworm` (`scripts/cargo.sh`), and the extension compiles inside Calagopus's own `:heavy` image.

## Layout

| Path | What |
|---|---|
| `crates/core` (`gate-routing-core`) | Pure logic with no I/O. It covers:<br>• the model and Lite route type<br>• graph validation (DAG, D12/D14, trust coverage)<br>• path computation and route rendering<br>• Gate config parsing<br>• the Cloudflare DNS planner (create, update, delete, adopt, convert, conflict)<br>• the import classifier |
| `crates/sync` (`gate-sync`) | One reconcile pass, shared by `gatectl` and the extension: probe, render, apply inner gateways first with ready-hop gating, then DNS for live hostnames. The caller persists what it learned about each gateway. |
| `crates/gate-client` | ConnectRPC/JSON client for `GetStatus`, `GetConfig` and `ApplyConfig`, with a primary and an optional fallback endpoint (D15) and the API URL rules. |
| `crates/cloudflare` | Cloudflare v4 DNS records client: list by comment/name, CRUD, batch. |
| `crates/gatectl` | Command-line controller reading a YAML file instead of the extension's tables. |
| `crates/cf-mock` | In-memory fake of the Cloudflare endpoints used. It enforces CNAME exclusivity and all-or-nothing batches. |
| `crates/mctools` | Two lab tools:<br>• `mc-echo`, a fake Minecraft backend that reports the hostname and client IP it sees and honours PROXY v1/v2<br>• `mcping`, a status/login client that can prepend a PROXY v2 header |
| `extension/` | The Calagopus extension, in the archive layout: `Metadata.toml`, `backend/` (Rust), `frontend/` (React), `migrations/`. |
| `scripts/package-extension.py` | Builds `dist/dev_felix920506_gaterouting.c7s.zip`, vendoring the four shared crates into `backend/vendor/`. |
| `scripts/ext-dev-build.sh` | Dev loop: compiles the panel with the extension in a container made from the heavy image (about a minute per change). |
| `deploy/` | Trial runbook, plus gateway host templates: Gate config for ingress and inner gateways, Caddy (token on the tailnet, tunnel and public doors), compose with an optional cloudflared, nftables, a tailnet policy fragment, the Cloudflare Tunnel setup script, and the Tailcat alternative. |
| `lab/` | Compose lab, Gate bootstrap configs, panel seed, `gatectl.yaml`, and the `lab.sh`, `e2e.sh`, `ext-e2e.sh` and `import-demo.sh` scripts. |

## The extension

### Install

```
scripts/package-extension.py      # -> dist/dev_felix920506_gaterouting.c7s.zip
```

Upload the archive on a Calagopus `:heavy` deployment (Admin → Extensions), or drop it into the heavy image's `extensions/` directory and restart. The panel compiles it (about 2.5 minutes on the 8-core ARM lab host), applies the migration and restarts onto the new binary. `panel_version` is `>=1.2.11`.

### What it adds

- **Tables** (migrations under `extension/migrations`): gateways, reach, links, edge targets, zones, hostnames, static routes, imported catch-alls, the pending queue, and per-egg and per-server routing overrides (D16). It also adds `servers.gate_hostname_limit` (default 1, D6) and `nodes.gate_backend_host`.
- **`feature_limits.hostnames`** on the server API structs, settable through the panel's normal create and update server endpoints.
- **Permissions:**
  - admin `gate-routing.read`, `gate-routing.manage` (hostnames, pending queue, sync) and `gate-routing.infrastructure` (gateways, graph, zones, tokens, import);
  - server `hostnames.read`.
- **Admin page** (Admin → Extensions → Gate Routing → Configure), with tabs:
  - **Overview:** setup banner (import or start from scratch), counts, per-gateway status, *Sync now*, *Preview next pass*.
  - **Hostnames:** the pending queue (assign, or generate `<uuid_short>.<default zone>`), assigning a hostname with an optional edge target and pinned allocation, the per-server limit, the hostname list with routing and DNS state.
  - **Server types:** every egg with its detected kind (Minecraft Java or not, and why) and an override: Automatic, Route or Exclude (D16).
  - **Gateways:** add or edit (tailnet or LAN primary with a pinned certificate, optional fallback), probe (inbound mode and trusted proxies read from Gate), live-vs-next-pass diff, observe/managed switch.
  - **Topology:** links (refused if they break a graph rule, e.g. D14), edge targets, zones (the Cloudflare zone id is looked up if left empty), node addresses.
  - **Import:** scan the live gateways, review the classification, commit (blocked rows need an explicit override, F6).
  - **Settings:** the LAN client certificate (download, staged rotation), Cloudflare token (stored encrypted) and API base, grace period, sync interval, persist, reserved names, MOTDs.
- **Server page** "Hostnames" for users: read-only (D5); shows each address and whether it is routed. A server that is not routed by hostname says players use its address and port.
- **Admin server page** "Hostnames" tab: assign, generate, remove, the limit, and the server's routing override (D16).
- **Background task** `gate-routing-sync`: one pass every `sync_interval_secs` (default 30 s), and about a second after any change made through the extension or to a server (update hook and server events). It expires pending entries whose grace period passed, stores each gateway's last probe and carried hosts (F5), and records each hostname's DNS state.
- **Server create hook:** every new Minecraft Java server enters the pending queue; servers on excluded eggs are left out (D16). Changing a server's egg re-checks it: it joins or leaves the queue if its kind changed. With a grace period set (default 15 minutes) a hostname is generated after it; with 0 it waits for an admin (D4, D10).

### HTTP API

Admin endpoints live under `/api/admin/gate-routing/` and serve the extension's page, so they are not in the panel's OpenAPI document:

- `status`, `plan`, `sync`, `settings`
- `gateways`, `gateways/{id}`, `gateways/{id}/probe`, `gateways/{id}/diff`, `gateways/{id}/mode`
- `links`, `targets`, `zones`, `nodes`
- `servers`, `servers/{id}/limit`, `servers/{id}/routing`, `eggs`, `eggs/{id}/routing`
- `lan`, `lan/next`, `lan/promote`, `lan/fetch` (the panel's LAN client certificate, and fetching a gateway's, D17)
- `settings` also carries `general.fallbacks` (which fallback kinds may be used, D18); gateways take `fallback_enabled`
- `hostnames`, `hostnames/{id}`, `pending`, `pending/{server}/generate`
- `setup/scratch`, `import/scan`, `import/commit`

The user endpoint `GET /api/client/servers/{server}/gate-routing` is documented in OpenAPI.

## gatectl

```
gatectl probe     # status, inbound mode (direct/proxy) and trusted proxies of every gateway
gatectl plan      # validate graph + hostnames, show per-gateway route diffs and the DNS plan
gatectl apply     # apply inner gateways first (ready-hop gating), then DNS; --watch N to loop
gatectl render GW # desired lite.routes of one gateway
gatectl import    # classify live routes into hostnames / static / blocked; --write FILE
gatectl pending   # servers without a hostname and the <uuid_short>.<zone> they would get
```

`gatectl.yaml` stands in for the extension's tables. Servers, nodes, locations and allocations are read from the Calagopus Postgres database, and nothing is written to it.

## Lab

```
lab/lab.sh build      # compile gatectl and the lab tools into lab/.run/bin
lab/lab.sh up         # start the panel (heavy image) and the lab; seed the panel DB and the operator's edge records
lab/lab.sh ext        # package the extension and install it in the lab panel (compiles on restart)
lab/e2e.sh            # gatectl scenario (32 checks)
lab/ext-e2e.sh        # extension scenario through its HTTP API (165 checks)
lab/wings-check.sh    # after ext-e2e: a real Wings node and a real Minecraft server (30 checks)
lab/lan-check.sh      # after ext-e2e: the LAN channel with deploy/gate unchanged (25 checks)
lab/ui-smoke.sh       # after ext-e2e: every page in Chromium (Playwright), screenshots in lab/.run/ui/
lab/import-demo.sh scan|commit   # gatectl import of a hand-written legacy setup
lab/lab.sh ping 10.10.0.11:25565 --host survival.play.example.com --login
```

The panel is at http://127.0.0.1:18000. `ext-e2e.sh` creates the admin `labadmin` / `lab-admin-password`. Each script resets the lab first: the seed empties the extension's tables and settings, so `gatectl` and the extension never manage the gateways at the same time.

Topology:
- `player` connects to the ingress gateways `gw-in-1` (whose API sits behind Caddy with a bearer token) and `gw-in-2`. Both are direct-mode and forward over PROXY to the proxy-mode inner gateways `gw-fra-a` and `gw-fra-b`, which reach node `fra-1`.
- `gw-in-3` is a direct ingress that reaches node `ams-1` without any hop.
- Edge targets are `edge-eu` (gw-in-1, gw-in-2) and `edge-ams` (gw-in-3), as operator-managed A records in the mock zone.
- The panel container joins the lab's management network (10.50.0.3), so the extension can reach the gateway APIs and the Cloudflare mock.

`e2e.sh` checks:
- **Routing:** the real player IP survives two hops; MOTDs don't mix; unknown hosts are closed without an answer; Forge handshakes still match.
- **PROXY behaviour:** spoofed headers are rejected, trusted ones honoured, and headerless connections accepted.
- **Validation:** a link into a direct gateway is refused (D14).
- **Inner gateway down:**
  - failover to the other inner gateway works;
  - an unreachable API doesn't block the apply;
  - a new hostname goes live through the remaining hop;
  - the gateway is re-added once it's back.
- **Panel changes:** suspend and unsuspend from the panel DB.
- **DNS:** records are tagged and DNS-only, and the edge records are untouched.
- **Persistence:** a restarted gateway keeps its routes.

`ext-e2e.sh` builds the same network through the extension's API, then checks:
- **Setup:** admin login and settings; gateways probed on creation (through the token-protected API too); tokens never returned.
- **Graph:** a D14 link is refused and rolled back; the Cloudflare zone id is looked up.
- **From scratch (D10):** every existing server is queued, with no deadline.
- **Hostnames:**
  - names are normalized; the default target comes from the zone;
  - the limit of 1 is enforced, and raising it works;
  - reserved and duplicate names are refused;
  - generation uses `<uuid_short>.<default zone>`.
- **Observe mode:** nothing is written and no DNS is created; the diff shows what would be applied.
- **Managed:**
  - inner gateways are applied first;
  - hostnames go live, and `broken` (on a 0.0.0.0 allocation) explains why it is not;
  - DNS records are DNS-only, tagged CNAMEs.
- **Routing:** the player IP survives two hops; generated hostnames route; direct ingress works; unknown hosts are closed without an answer.
- **Server types (D16):**
  - the seeded Paper egg is detected as Java; the Bedrock and Rust eggs are excluded, with reasons;
  - "start from scratch" leaves their servers out of the queue, and assigning them a hostname is refused;
  - a server override and an egg override each join or leave the queue; a hostname kept on an excluded server is flagged;
  - changing a server's egg through the panel's own API queues it, and changing it back removes it.
- **LAN channel (D17):** gw-in-1 is switched to mutual TLS with the production `lan-https.caddy` and `lan-tls.sh`. The checks cover the fingerprint comparison, token re-entry, probing, syncing and routing over it, both staged rotations, and the hints for an untrusted certificate on either side.
- **User view:** the server API lists hostnames, their live state and the limit, and `feature_limits.hostnames` appears on the server object.
- **Background loop:** suspension shows its MOTD; deleting a hostname removes its record without a manual sync.
- **Import scan:** the managed setup classifies cleanly.
- **Permissions:** admin endpoints need a session.

## Not done yet

See [`deploy/README.md`](deploy/README.md) for running a trial, and its "Known limits" section:

- **Create-server form:** there is no hostname field in it; the panel offers no form slot that would reach the create hook (STUDY F27). Admins assign on the server's **Hostnames** tab, and new servers wait in the queue meanwhile.
- **The create hook is untested in the lab.** Creating a server needs Wings.
- **Path inspector and graph view** (§7.5).
- **Hostname rename:** remove and add instead.
- **Node and allocation changes** are picked up by the interval pass.
- **Externally tested:** a real Cloudflare zone (`lab/demo.sh` with `DEMO_CF_ZONE`), a real VPS gateway with TLS (STUDY F31), and the control channels on that VPS: Tailscale as the primary, a Cloudflare Tunnel behind Access as the fallback, failover and reboot (STUDY §19).
