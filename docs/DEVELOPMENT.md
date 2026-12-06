# Development

The repository holds the routing logic as a Rust workspace (`crates/`), the
Calagopus extension that runs it inside the panel (`extension/`), the
gateway kit (`deploy/`), and a Docker lab with real Gate instances and a real
Calagopus panel (`lab/`). The design is in [`STUDY.md`](STUDY.md), and what
was learned building it in [`FINDINGS.md`](FINDINGS.md).

Only Docker is needed: Rust builds run inside `rust:1-slim-bookworm`
(`scripts/cargo.sh`), and the extension compiles inside Calagopus's own
`:heavy` image.

## Layout

| Path | What |
|---|---|
| `crates/core` (`gate-routing-core`) | Pure logic with no I/O. It covers:<br>• the model and Lite route type<br>• graph validation (DAG, D12/D14, trust coverage)<br>• path computation and route rendering<br>• Gate config parsing<br>• the Cloudflare DNS planner (create, update, delete, adopt, convert, conflict)<br>• the import classifier |
| `crates/sync` (`gate-sync`) | One reconcile pass, run by the extension: probe, render, apply inner gateways first with ready-hop gating, then DNS for live hostnames. The caller persists what it learned about each gateway. |
| `crates/gate-client` | Client for a gateway: gate-agent (`/v1/status`, `/v1/config`, `/v1/routes`) or, for the earlier kit, Gate's ConnectRPC/JSON API (`GetStatus`, `GetConfig`, `ApplyConfig`), detected per gateway. Also the API URL rules and LAN TLS (D17). |
| `crates/cloudflare` | Cloudflare v4 DNS records client: list by comment/name, CRUD, batch. |
| `crates/cf-mock` | In-memory fake of the Cloudflare endpoints used. It enforces CNAME exclusivity and all-or-nothing batches. |
| `crates/mctools` | Two lab tools:<br>• `mc-echo`, a fake Minecraft backend that reports the hostname and client IP it sees and honours PROXY v1/v2<br>• `mcping`, a status/login client that can prepend a PROXY v2 header |
| `extension/` | The Calagopus extension, in the archive layout: `Metadata.toml`, `backend/` (Rust; the admin API is `src/routes/admin/`, one file per area), `frontend/` (React; the admin page is `src/AdminPage.tsx` over `src/admin/<Tab>.tsx`), `migrations/`. |
| `scripts/package-extension.py` | Builds `dist/dev_felix920506_gaterouting.c7s.zip`, vendoring the four shared crates into `backend/vendor/`. |
| `scripts/ext-dev-build.sh` | Dev loop: compiles the panel with the extension in a container made from the heavy image (about a minute per change). |
| `deploy/` | Operations runbook, plus gateway host templates: Gate config for ingress and inner gateways, gate-agent (`deploy/gate/agent`: edits `lite.routes` in place; token on the tailnet, mutual TLS on a LAN), compose, nftables and a tailnet policy fragment. |
| `lab/` | Compose lab, Gate bootstrap configs, panel seed, and the `lab.sh`, `ext-e2e.sh` and other check scripts. |

## Build and test

All builds run in Docker, so no local Rust or Node toolchain is needed.

| Task | Command |
|---|---|
| Unit tests | `scripts/cargo.sh test --workspace`, and for gate-agent `python3 -m unittest discover -s deploy/gate/agent` (needs PyYAML) |
| Build the lab tools (Cloudflare mock, fake backends, ping client) | `lab/lab.sh build` |
| Start the lab: a panel, five Gate instances, a Cloudflare mock and fake backends | `lab/lab.sh up` |
| Install the extension in the lab panel (http://127.0.0.1:18000) | `lab/lab.sh ext` |
| Run the extension's end-to-end checks through its HTTP API | `lab/ext-e2e.sh` |
| Open every page in Chromium and take screenshots (run after `ext-e2e`) | `lab/ui-smoke.sh` |
| Fast extension compile loop | `scripts/ext-dev-build.sh` |
| Install the archive into a fresh heavy-image container and build the panel with it, as the panel does on upload (what CI runs on x64 and Arm64) | `scripts/ext-build-check.sh` |
| Server transfers through the panel's real completion endpoint (run after `demo.sh`) | `lab/transfer-check.sh` |
| A real Calagopus Wings node: create, install, route, stop, exclude and delete a real Minecraft server (run after `ext-e2e`; downloads the server jar) | `lab/wings-check.sh` |
| The LAN channel on a Docker LAN, using the gateway kit from `deploy/gate` unchanged (run after `ext-e2e`) | `lab/lan-check.sh` |
| Ping or log in through a gateway, from the player container | `lab/lab.sh ping 10.10.0.11:25565 --host survival.play.example.com --login` |
| Click-through demo: a configured setup with demo accounts, exposed on `DEMO_BIND` for a browser and a Minecraft client | `DEMO_BIND=<ip> lab/demo.sh` (add `DEMO_CF_TOKEN_FILE` and `DEMO_CF_ZONE` for a real Cloudflare zone) |

## Releasing

Create the release in GitHub's web interface with a new tag such as `v1.2.0` (or `v1.2`, which becomes 1.2.0). The tag is the version: nothing in the repository needs bumping. Publishing the release runs CI on the tagged commit, which stamps that version into the package and attaches `dev_felix920506_gaterouting-1.2.0.c7s.zip` (the version in the name) and its `.sha256` to the release once the x64 and Arm64 builds pass (a few minutes). A tag that isn't a version fails at once and attaches nothing. To attach to a release that already exists, run the **Extension** workflow by hand (Actions → Extension → Run workflow) with its tag. Local builds are versioned `0.0.0-dev`, named without a version; `scripts/package-extension.py --version v1.2` stamps one and puts it in the name.

The gate-agent image is published by the **gate-agent image** workflow (`.github/workflows/gate-agent.yml`) to `ghcr.io/felix920506/gate-agent`, for amd64 and arm64, after its unit tests pass inside the built image on both architectures. Every push to `main` publishes `:latest-dev` and `:dev-<short commit>`. Pushing a `v*` tag, which creating a release does, publishes `:<tag>` (for example `:v0.3.2`) and moves `:latest`; a tag with a `-` (a prerelease) gets only its own tag. For a tag whose run is missing, run the workflow by hand with that tag. The first publish creates the package as private: make it public once under the package's settings on GitHub, or gateways can't pull it without logging in.

## Lab

The panel is at http://127.0.0.1:18000. `ext-e2e.sh` creates the admin `labadmin` / `lab-admin-password`. Each script resets the lab first: the seed empties the extension's tables and settings.

Topology:
- `player` connects to the ingress gateways `gw-in-1` (managed through gate-agent with a bearer token, built from `deploy/gate/agent`) and `gw-in-2`. The other four gateways expose Gate's own API on mgmt, so the lab covers both ways the panel reaches a gateway. Both are direct-mode and forward over PROXY to the proxy-mode inner gateways `gw-fra-a` and `gw-fra-b`, which reach node `fra-1`.
- `gw-in-3` is a direct ingress that reaches node `ams-1` without any hop.
- Edge targets are `edge-eu` (gw-in-1, gw-in-2) and `edge-ams` (gw-in-3), as operator-managed A records in the mock zone.
- The panel container joins the lab's management network (10.50.0.3), so the extension can reach the gateway APIs and the Cloudflare mock.

`lab/ext-e2e.sh` builds the same network through the extension's API, then checks:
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
- **LAN channel (D17):** gw-in-1's gate-agent is switched to mutual TLS with certificates from the production `lan-tls.sh`. The checks cover the fingerprint comparison, token re-entry, probing, syncing and routing over it, both staged rotations, and the hints for an untrusted certificate on either side.
- **User view:** the server API lists hostnames, their live state and the limit, and `feature_limits.hostnames` appears on the server object.
- **Background loop:** suspension shows its MOTD; deleting a hostname removes its record without a manual sync.
- **Import scan:** the managed setup classifies cleanly.
- **Permissions:** admin endpoints need a session.

## What the extension adds

- **Tables** (migrations under `extension/migrations`): gateways, reach, links, edge targets, zones, hostnames, static routes, imported catch-alls, the pending queue, and per-egg and per-server routing overrides (D16). It also adds `servers.gate_hostname_limit` (default 1, D6) and `nodes.gate_backend_host`.
- **`feature_limits.hostnames`** on the server API structs, settable through the panel's normal create and update server endpoints.
- **Permissions:**
  - admin `gate-routing.read`, `gate-routing.manage` (hostnames, pending queue, sync) and `gate-routing.infrastructure` (gateways, graph, zones, tokens, import);
  - server `hostnames.read`.
- **Admin page** (Admin → Extensions → Gate Routing → Configure), with tabs:
  - **Overview:** setup banner (import or start from scratch), counts, per-gateway status, *Sync now*, *Preview next pass*.
  - **Hostnames:** the pending queue (assign, or generate `<uuid_short>.<default zone>`), assigning a hostname with an optional edge target and pinned allocation, the per-server limit, the hostname list with routing and DNS state.
  - **Server types:** every egg with its detected kind (Minecraft Java or not, and why) and an override: Automatic, Route or Exclude (D16).
  - **Gateways:** add or edit (tailnet, or LAN with a pinned certificate), probe (inbound mode and trusted proxies read from Gate), live-vs-next-pass diff, observe/managed switch.
  - **Topology:** links (refused if they break a graph rule, e.g. D14), edge targets, zones (the Cloudflare zone id is looked up if left empty), node addresses.
  - **Import:** scan the live gateways, review the classification, commit (blocked rows need an explicit override, FINDINGS F6).
  - **Settings:** the LAN client certificate (download, staged rotation), Cloudflare token (stored encrypted) and API base, grace period, sync interval, persist, reserved names, MOTDs.
- **Server page** "Hostnames" for users: read-only (D5); shows each address and whether it is routed. A server that is not routed by hostname says players use its address and port.
- **Admin server page** "Hostnames" tab: assign, generate, remove, the limit, and the server's routing override (D16).
- **Background task** `gate-routing-sync`: one pass every `sync_interval_secs` (default 30 s), and about a second after any change made through the extension or to a server (update hook and server events). It expires pending entries whose grace period passed, stores each gateway's last probe and carried hosts (FINDINGS F5), and records each hostname's DNS state.
- **Server create hook:** every new Minecraft Java server enters the pending queue; servers on excluded eggs are left out (D16). Changing a server's egg re-checks it: it joins or leaves the queue if its kind changed. With a grace period set (default 15 minutes) a hostname is generated after it; with 0 it waits for an admin (D4, D10).

## HTTP API

Admin endpoints live under `/api/admin/gate-routing/` and serve the extension's page, so they are not in the panel's OpenAPI document:

- `status`, `plan`, `sync`, `settings`
- `gateways`, `gateways/{id}`, `gateways/{id}/probe`, `gateways/{id}/diff`, `gateways/{id}/mode`
- `links`, `targets`, `zones`, `nodes`
- `servers`, `servers/{id}/limit`, `servers/{id}/routing`, `eggs`, `eggs/{id}/routing`
- `lan`, `lan/next`, `lan/promote`, `lan/fetch` (the panel's LAN client certificate, and fetching a gateway's, D17)
- `hostnames`, `hostnames/{id}`, `pending`, `pending/{server}/generate`
- `setup/scratch`, `import/scan`, `import/commit`

The user endpoint `GET /api/client/servers/{server}/gate-routing` is documented in OpenAPI.
