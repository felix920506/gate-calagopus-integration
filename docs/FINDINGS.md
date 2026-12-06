# Gate × Calagopus: findings log

Dated notes from building and testing the integration: prototype and
extension findings (`F1`…), hardening, the control-channel experiments, the
outside review, and the scope changes. The design itself is in
[`STUDY.md`](STUDY.md); decisions (`D1`…) are listed in its §0, and §0–§14 below mean its sections.

## 15. Prototype findings (2026-12-02)

The prototype (`crates/`, `lab/`, see `DEVELOPMENT.md`) ran against Gate v0.83.4, Calagopus panel 1.2.11 and a Cloudflare API mock. The end-to-end lab scenario passes 32/32 checks.

| # | Finding | Consequence / change made |
|---|---|---|
| F1 | `servers.allocation_uuid` references **`server_allocations.uuid`**, not `node_allocations.uuid`. | Every query resolving a server's primary allocation must join `server_allocations` (fixed in `gatectl/src/panel.rs`). |
| F2 | Gate's Lite ping cache key is `(backend, protocol)` with no hostname. In the lab, `creative` answered with `survival`'s MOTD through the ingress gateways. | Hop routes now use `cachePingTTL: -1s`; only the last hop caches. Worth reporting upstream (the cache key should include the virtual host). |
| F3 | A `proxyProtocol: true` Gate accepts headerless connections from **any** peer, rejects headers from untrusted peers, and honours trusted ones. | D12 stays as a policy. Proxy-mode gateways must be firewalled to upstream egress IPs, or players can bypass the ingress. |
| F4 | Gate fails over across `sequential` backends only on dial errors. A next hop that lacks the hostname closes the connection and Gate does not fail over. | Hop backend lists contain only next hops that already carry the hostname. Liveness is decided at the ingress. |
| F5 | An unreachable gateway API made the whole apply refuse ("not probed"). | The last known `detected` and carried hosts are persisted per gateway (`known_hosts`). An unreachable gateway is skipped and its known hosts are used for gating. |
| F6 | Committing an import with **blocked** rows silently drops those routes, because the panel owns the whole list. | The import refuses to write while blocked rows exist (`--force` overrides, for the demo only). The extension's wizard must do the same. |
| F7 | Logins to suspended, installing or unknown hostnames just get the connection closed. Gate shows fallback MOTDs on pings only. | This is a UX gap; an upstream feature request could add a disconnect message per route. Status pings do show the reason. |
| F8 | `persist: true` rewrites the gateway's config file in expanded form. | Documented for operators (§3). |
| F9 | Import of a legacy setup worked: multi-host routes were split, case normalised, globs and unknown backends kept as static routes, and shadowed routes flagged. DNS: CNAMEs adopted, A records converted atomically, foreign records reported as conflicts, edge records untouched. | Confirms §4.2. Still missing: prompting to raise `hostname_limit` when a server imports more hostnames than its limit (e.g. `creative` + `build`). |
| F10 | Failover through the second inner gateway works. The steady state is about 3.5 s with the default `connectionTimeout`. | Recommend `connectionTimeout: 1-2s` on ingress gateways. Measure on real hosts (§14). |

## 16. Extension findings (2026-12-02)

The extension (`extension/`, see `DEVELOPMENT.md`) is installed through the panel's own `:heavy` image (1.2.11) and passes 58/58 checks in `lab/ext-e2e.sh`. The gatectl scenario still passes 32/32 against the same panel. Differences from §7:

- **Package name:** `dev.felix920506.gaterouting`. Calagopus requires `<tld>.<author>.<name>`, and the name segment allows no underscores.
- **Columns:**
  - `servers.gate_hostname_limit` is prefixed to avoid clashing with other extensions; the API field is still `feature_limits.hostnames`.
  - Gateway tokens are stored as panel-encrypted base64 text.
  - The inbound mode lives inside `detected` rather than in its own column.
  - Zones get `is_default`, which picks the zone for generated names.
  - Hostnames have no `zone_name`; the zone is resolved when rendering.
  - Catch-alls have their own table.
- **Admin API:** registered as plain routes under `/api/admin/gate-routing/`, outside the OpenAPI document.

| # | Finding | Consequence / change made |
|---|---|---|
| F11 | An extension compiles inside the panel's Cargo workspace, so its dependencies' features unify with the panel's. `uuid/v5` (used only to derive ids for gatectl's YAML hostnames) made Cargo rebuild `uuid` and everything above it: `shared`, `mongodb`, the AWS SDK. That turns a 2-minute install into a long rebuild. | v5 moved out of the shared crates into gatectl. Extensions should add no features to crates the panel already uses; `cargo tree -e features -i <crate>` inside the heavy image shows who enables what. `ipnet/serde` was already enabled by the panel. |
| F12 | sqlx 0.9 rejects non-literal SQL at compile time (`SqlSafeStr`). | Shared query fragments are a `macro_rules!` literal joined with `concat!`. |
| F13 | reqwest 0.13 loads the platform CA store when a client is built, and `build()` fails without one. Slim images have none. `GateClient::new` panics on that failure, and a panic in a panel background task stops it until restart. | The lab mounts the host CA store into its tool containers; the heavy image has certificates. The constructors are now fallible (§17); a gateway without a client shows as unreachable. |
| F14 | The panel caches settings for 60 s and writes the whole cached set back on the next save. Settings rows changed directly in the DB can be overwritten. | The lab seed deletes the extension's settings rows and `ext-e2e.sh` restarts the panel afterwards. |
| F15 | The panel's client-server middleware answers 409 for suspended or installing servers. | The users' Hostnames page is unavailable while a server is suspended, which matches the rest of the server pages. |
| F16 | The heavy supervisor keeps serving the stock binary while it compiles, then restarts onto the new one and applies extension migrations. | No downtime during install beyond the restart itself. |
| F17 | An import may give a server more hostnames than its limit (F9). | `import/commit` raises `gate_hostname_limit` to the imported count. |

## 17. Hardening for a trial deployment (2026-12-03)

An independent review of the extension and the sync pass, plus a browser run of every page, led to these changes. The runbook is [`deploy/README.md`](../deploy/README.md), and the gateway host templates are in `deploy/gate/`.

| # | Finding | Change |
|---|---|---|
| F18 | The DNS ownership tag (`calagopus-gate:<id>`) was shared by every installation. A staging panel pointed at the production zone would delete production's records as orphans. | Tags are `calagopus-gate:<instance>:<id>`, with the instance id in `gate_meta` (random, created by migration). Another instance's records are foreign: never modified, and a conflict at an assigned name. |
| F19 | A hostname that became Invalid (for example an edge target created at a name above it, or a newly reserved name) was dropped from routes and its record deleted as an orphan, silently. | Edge target names are reserved exactly, not their subtree. Invalid hostnames keep their live routes (`kept_invalid`) and their records until fixed or deleted. |
| F20 | Nothing bounded how much one pass could remove. | Removal limit (default 10): more hostname removals from one gateway, or record deletions in one zone, are held until an admin confirms (`allow_removals`). |
| F21 | Switching a gateway to managed dropped its unknown routes without asking (contrary to §10.2). | The switch probes the gateway, and answers 409 listing the routes it would drop unless `confirm_dropped` is set. An unreachable gateway cannot be switched. |
| F22 | Admins with infrastructure rights could change a gateway's API URL or the Cloudflare API base and have the stored token sent there. | Changing either requires entering the token again. |
| F23 | The limit check ran outside the insert's transaction, generation could race an admin's assignment, and links were written before validation. | `SELECT … FOR UPDATE` on the server row; generation inserts only while the pending row still exists; links are validated in memory first. |
| F24 | `dns_phase` looked up every live hostname by name on every pass, which hits Cloudflare's rate limit around a few hundred hostnames at a 30 s interval. | A lookup by name happens only for live hostnames without a record of their own. A failed lookup plans nothing for that name. |
| F25 | Gateways were probed one after another (a 10 s timeout each when down), and passes from two panel processes could overlap. | Probes run concurrently; a pass holds a transaction-scoped advisory lock. |
| F26 | Import kept servers in the pending queue, and generation ran before setup was finished. | Imported servers leave the queue; generation waits for `setup_state = done`. |
| F27 | The frontend can add a route to the admin server page (`pages.admin.servers.view.subNavigation`), but there is no slot for a field in the create-server form that would reach the create hook. | Hostnames are assigned on the new **Hostnames** tab of the admin server page; a new server waits in the queue meanwhile. |

Later in the trial preparation:

| # | Finding | Resolution |
|---|---|---|
| F28 | Transfers: the panel moves the server and its primary allocation, deletes the source allocations and emits `TransferCompleted`. Routes follow within a second; a stale allocation pin falls back to the primary; a move out of the edge target's reach leaves the hostname unroutable (routes removed, record kept) until it is retargeted. | Documented in the runbook ("Server transfers"); `lab/transfer-check.sh` (19 checks) drives the panel's real completion endpoints. |
| F29 | Gate rejects a hot reload of `proxyProtocolTrustedProxies` ("unsupported"): adding an upstream to an inner gateway needs its restart, which drops its connected players. | Runbook: plan the list ahead (CIDR) or restart inner gateways one at a time. |
| F30 | Behind Caddy, a stopped Gate shows as an empty "HTTP 502", and a disallowed source IP as a token error. | Clearer messages for 502–504 from the API front and for 401. |
| F31 | Real deployment: a Tokyo VPS running `deploy/gate` as an ingress, linked to the lab's inner gateways through a reverse tunnel, with a real Cloudflare zone. TLS, the token and IP allowlist, persistence across restarts and the player's public IP across the hop all worked; a downed gateway kept its last routes and recovered by itself. | — |

Tests: core 26 unit tests; `lab/ext-e2e.sh` 82 checks; `lab/e2e.sh` 32; `lab/ui-smoke.sh` drives every page in Chromium, including an assignment through the server tab.

## 18. Connection options for the control channel and hops (2026-12-03)

**The question:** can gateways be reached without exposing a control port, and can hops cross NAT? There are two kinds of traffic:
- **Control:** the panel calls Gate's API, which has no authentication of its own.
- **Data:** Minecraft TCP between gateways, carrying PROXY headers. The receiving gateway trusts a header only if it comes from a listed source IP.

### Tailcat: tested

Tested with tailcat v0.8.0, the Tokyo VPS gateway and the lab panel.
- **Setup:** the gateway serves `127.0.0.1:8080` with `--allow=<panel nodekey>`. The panel host runs `tailcat forward` to a local port.
- **What worked:**
  - Direct path at 38 ms after starting over the Tokyo relay.
  - A client with a different key got no response at all.
  - Syncs and probes ran over it with the VPS's API port closed.
- **Restarts:**
  - Saved keys keep the addresses and the allowlist stable across restarts and reboots, so no pairing is needed again.
  - A running forwarder hung after the gateway *rebooted*; it had survived a service restart.
  - A watchdog that restarts the forwarder when the probe fails brings it back within one probe interval (F32).
- **Verdict:** fine for the control channel in a trial (its templates were removed later; a tailnet is the supported path). It is too young, with no stability promise and public relays without an SLA, to be the only path in production without your own `derper`. It is not meant for player traffic.

### Other options: from documentation, not tested here

- **Tailscale / Headscale:**
  - Routed overlay with a stable 100.x IP per node, direct when possible and DERP otherwise.
  - The control channel is ACL'd by tags.
  - A hop between gateways keeps a stable source IP, so a PROXY trust list can name the upstream's tailnet IP.
  - Enrollment can be automated (OAuth client → tagged, pre-authorized auth keys; Headscale pre-auth keys).
  - Identity survives reboots; the client is BSD-3, and Headscale (BSD-3) self-hosts the control server.
  - **The most suitable option for both the control channel and NAT-crossing hops.**
- **ZeroTier:**
  - Routed peer-to-peer overlay with stable member IPs, which also suits hops.
  - Enrollment through the controller API; identity survives reboots.
  - Since 1.16 the self-hosted controller is under a source-available licence that allows only non-commercial use, and the API on ZeroTier Central needs a paid plan.
  - **A licensing blocker for a commercial host.**
- **Pangolin (Newt / Gerbil):**
  - A self-hosted tunnelled reverse proxy. Gateways run an outbound-only connector, with an API for creating sites.
  - Raw TCP resources are unauthenticated pipes on the Pangolin server, and the connector rewrites the source address.
  - The receiving gateway would trust Pangolin's address for *any* sender, which breaks the PROXY trust model.
  - **Usable for the control channel at most, and heavier than the alternatives.**

| # | Finding | Resolution |
|---|---|---|
| F32 | A running `tailcat forward` does not recover when the serving peer reboots (v0.8.0); a new one connects immediately. | A watchdog timer probed the API through the forwarder and restarted it (templates since removed). |
| F33 | For hops across NAT, the overlay must keep a stable source IP per peer, or the PROXY-protocol trust list loses its meaning. | Prefer routed overlays (Tailscale/Headscale, ZeroTier) to relaying proxies (Pangolin) for gateway hops. |

## 19. Control channels: tailnet first, HTTPS fallback (2026-12-03)

D15 follows from §18: a routed overlay gives the panel an authenticated path to every gateway with no inbound port, and an HTTPS fallback keeps routes changeable when that path is down.

### Design

**One front, several doors.** Gate's API listens on `127.0.0.1:8080` and is unauthenticated. Caddy on the gateway is the only way in, and every door checks the same per-gateway bearer token:

| Door | Listener | Who gets there |
|---|---|---|
| Tailnet (primary) | `:8444`, source must be in `100.64.0.0/10` or `fd7a:115c:a1e0::/48`, and the firewall opens 8444 only on `tailscale0` | Tailnet policy: `tag:gate-panel → tag:gate:8444` |
| Cloudflare Tunnel (fallback A) | `127.0.0.1:8445`, reached only by cloudflared on the host | Cloudflare Access with a service token, then cloudflared checks the Access JWT again (`originRequest.access`) |
| Public HTTPS (fallback B) | `:8443` with TLS | Source-IP allowlist |

The token stays on every door as a second layer: a tailnet policy that is too broad (the default policy allows everything) or an Access app removed by mistake does not open the API.

**Panel side.**
- A gateway has `api_url` (primary), an optional `api_fallback_url`, and an optional Access client ID and secret, sent only to the fallback. The bearer token goes to both.
- `GateClient` tries the primary and moves to the fallback only on a transport error (connect failure, timeout). Any HTTP answer from the primary is final: falling back on a 401 or 502 would hide a misconfiguration and send the token somewhere it was not needed.
- After a transport error, the client skips the primary for the rest of the pass (one connect timeout per pass, not per call). The next pass tries the primary first again.
- Replaying `ApplyConfig` on the fallback after a timeout is safe: if the primary did apply it, the `if_match` version no longer matches, and the usual stale-version path re-reads and re-applies the same routes.
- The channel that answered is stored per gateway (`api_channel`) and shown as **via fallback**. The panel logs a warning with the primary's error. When the fallback fails too, the error names both.
- `http://` URLs are refused unless the host is loopback, private, CGNAT (tailnet), ULA, a single-label name or `*.ts.net`. Redirects are never followed, so the token can't be redirected elsewhere. Changing either URL requires re-entering the token, and changing the fallback URL also requires re-entering the Access secret (extends F22).

**Why the tailnet is primary.** It is end-to-end encrypted, needs no inbound port, and survives NAT. Its policy gives per-tag access control, and tagged devices keep their address with no key expiry. The same overlay can later carry NAT-crossing hops with stable source IPs (F33). A Cloudflare Tunnel needs no port either, but Cloudflare terminates TLS and sees the API traffic and the token, so it is the fallback, not the default.

**Panel host.** Tailscale runs on the host, not in the panel container. The container reaches `100.x` through the host, because Docker masquerades it onto `tailscale0`, so no change to the panel's compose file is needed. Gateways see the panel host's tailnet address.

**Enrollment (deferred).** Today an admin creates a `tag:gate` auth key and enters the gateway's `100.x` address. With a Tailscale OAuth client (`auth_keys` and `devices:core`), or a Headscale API key, the panel could mint a one-off key per gateway, show an install command, find the device's address itself, and remove the device when the gateway is deleted.

### Tested

On the Tokyo VPS, with the lab panel and the real `whyment.ai` zone:
- **Tailnet:** the panel container reached the gateway at 74 ms over a direct path (`tailscale ping`: 39 ms via the VPS's public address). From the public IP, port 8444 timed out, and a wrong token got 401.
- **Tunnel:** with the service token and the bearer token, 200. Without the service token, or with a wrong secret, Access answered 401. With the service token but no bearer token, Caddy answered 401. On a hostname without an Access app, cloudflared itself answered 403.
- **Failover:**
  - After `tailscale down` on the gateway, the probe answered over the fallback in 6.7 s (a 5 s connect timeout plus the tunnel).
  - A new hostname assigned meanwhile was on the gateway 13 s later.
  - After `tailscale up`, the next pass used the primary again, with the same address.
- **Both down:** the gateway kept its routes and the error named both channels.
- **Reboot:** the VPS answered on the tailnet again 136 s after `reboot` (mostly the VPS's own boot), with Tailscale, the firewall, Caddy, Gate and cloudflared all back with nothing done by hand.
- **Tests:** `gate-client` unit tests (fallback only on transport errors, Access headers only to the fallback, the URL rules); `lab/ext-e2e.sh` checks for the fallback, the URL rules and the secret re-entry (93 checks).
- **Setup script:** `deploy/cloudflare/gate-api-tunnel.sh create` and `delete` were run against the real account, with a temporary connector in between.

| # | Finding | Resolution |
|---|---|---|
| F34 | Cloudflare's free Universal SSL covers `zone` and `*.zone` only. A tunnel hostname two levels down (`api.gw.example.com`) fails the TLS handshake at the edge. | The setup script refuses such names and suggests `api-gw.example.com`. |
| F35 | With cloudflared stopped, Cloudflare answers HTTP 530 (error 1033), which is not a transport error. | Reported as "Cloudflare cannot reach the gateway's tunnel; is cloudflared running?". It is final, like any answer. |
| F36 | Access redirects requests without a valid service token to its login page (302), unless `service_auth_401_redirect` is set. | The script sets it. The client treats any 3xx as unauthorized and never follows redirects. |
| F37 | `flush ruleset` in a host firewall file removes Tailscale's and Docker's tables until they restart. | The template replaces only its own table (`table inet gate; delete table inet gate`). |
| F38 | Lab only: a reverse SSH tunnel whose client died left a server-side session holding the forwarded ports, so every reconnect failed with "remote port forwarding failed". | `ClientAliveInterval`/`ClientAliveCountMax` on the VPS's sshd. Another reason to carry hops on an overlay (F33). |
| F39 | Gate rejects a live reload that turns its API on ("unsupported"), as for the trusted proxies (F29): an existing Gate without the API needs one restart before the panel can reach it. | INSTALL.md B1 says to do it in a maintenance window, before putting Caddy in front. |
| F40 | Gate (v0.83.4 and newer) closes the connection, without a status response or a disconnect message, for a host no Lite route matches (logged as "could not resolve ping"), and refuses an empty route list ("No routes configured"). | D19: no default catch-all; a placeholder route only when a gateway would otherwise have none, and sync adds it when every route is deferred. |

## 20. Servers that are not Minecraft Java (2026-12-03)

A Calagopus panel hosts whatever its eggs describe: Bedrock servers, Rust, Terraria, Discord bots, databases. Gate Lite reads the Minecraft Java handshake over TCP, so a hostname on any of those servers can never work. Before D16, every new server entered the pending queue, and with a grace period set, each one got a generated hostname and a DNS record.

### Detection

`gate_routing_core::kind::detect` classifies each egg from columns the panel already has. The first matching rule wins:

| # | Signal | Result |
|---|---|---|
| 1 | Nest or egg name contains a Bedrock name (`bedrock`, `pocketmine`, `nukkit`, `geyser`, `bds`, `endstone`, `liteloaderbds`, `levilamina`, `dragonfly`) | excluded. This rule runs first, because Nukkit and Geyser standalone run on Java images. |
| 2 | `features` contains `eula` or `java_version`, which the Pterodactyl and Pelican Minecraft eggs carry and which drive the panel's own EULA and Java-version prompts | routed |
| 3 | `config_startup.done` contains `For help, type`, the vanilla, Paper and Forge "server ready" line | routed |
| 4 | A word of the egg name starts with a Java server or proxy name (Paper, Spigot, Purpur, Folia, Fabric, Forge, NeoForge, Quilt, Velocity, BungeeCord, Waterfall, …), and the nest or the egg name says Minecraft (§23: "Paperless-ngx" and "Forgejo" alone are not Minecraft) | routed |
| 5 | A Java image (`java`, `temurin`, `graalvm`, …), or a `-jar` startup command, in a nest named Minecraft | routed |
| 6 | Anything else | excluded: "no sign of a Minecraft Java server in the egg" |

Java proxies count as Java: Gate can forward to a Velocity or BungeeCord server like any other backend.

**Why the default excludes:** a Java egg that is missed only means its servers wait until an admin overrides the egg, which is one click on the Server types tab. A game server that was wrongly routed would get a generated hostname and a DNS record that can never work. Short names (`bds`, `leaf`, `ftb`) match whole words only.

### Overrides and effects

- **Precedence:** a server override (`gate_server_routing`) wins over an egg override (`gate_egg_routing`), which wins over detection. Each is `route` or `exclude`, and no row means automatic.
- **Effects of exclusion:**
  - new servers are not queued;
  - "start from scratch", and the queueing step after an import, skip them (hostnames an import finds are kept, like any existing hostname);
  - `expire_pending` never generates a hostname for them;
  - `POST hostnames` and `pending/{id}/generate` refuse them, giving the reason;
  - the user page says players use the address and port.
- **Existing hostnames stay:** they were set by an admin or an import, so excluding a server never deletes them or their DNS records. They are flagged ("server excluded") on the admin pages. While the exclusion comes from detection only, they keep routing (detection may be wrong about an egg that has always worked); an admin's exclusion of the server or its egg makes them unroutable: routes removed, record kept (§23).
- **Changes:** when an admin changes an override, or a server's egg is changed (the panel's `UpdateServerOptions.egg_uuid`, handled in the update hook in the same transaction), the affected servers are re-decided:
  - a server that became excluded leaves the pending queue;
  - a server that became routed and has no hostname joins it with no deadline, so nothing is generated without an admin.

  Edits to an egg's own fields (features, images) are not hooked. The pending list and generation re-check every server's kind, so a stale queue entry is hidden rather than acted on.

### Tested

- `kind` unit tests (4): Pterodactyl-style Paper, Velocity, custom and `-jar` eggs; Bedrock names winning over Java signals (PowerNukkitX on a Java image); Rust and a Java bot outside the Minecraft nest; override precedence.
- `lab/ext-e2e.sh`, section "server types (D16)": the seed now has realistic Paper egg data, plus a Vanilla Bedrock and a Rust egg with a server each. The checks cover detection, the queue, refusal, the user flag, both overrides, the flag on a kept hostname, and an egg change through the panel's own `PATCH /api/admin/servers/{id}`.

## 21. LAN control channel: self-signed TLS, trusted both ways (2026-12-04)

Some operators run the panel and the gateways on one private network: a rack, a home lab, or a provider's private VLAN. There, a tailnet is an extra moving part, and plain HTTP would put the API token on the wire. D17 adds HTTPS on the LAN without a CA. Each side trusts the other's certificates directly, and the operator copies only public certificates between them.

### Design

| | Gateway side | Panel side |
|---|---|---|
| Own certificate | `lan/gateway.crt`, made by `lan-tls.sh init <addresses>`: ECDSA P-256, `CA:FALSE`, serverAuth, SANs from the given addresses, 10 years | client certificate in `gate_meta`, made on first use with rcgen: ECDSA P-256, `CA:FALSE`, clientAuth, 10 years; the key is encrypted with the panel key |
| Trusts | `lan/panel-clients.pem`: Caddy `client_auth { mode require_and_verify; trust_pool file … }` | `gate_gateways.lan_certs`: reqwest `tls_certs_only`, so no public CA counts on that URL |
| How it gets there | `lan-tls.sh trust-panel panel-client.pem` (downloaded from Settings) | **Fetch from gateway** (trust on first use, confirmed against the fingerprint `init` printed), or paste `lan/gateway.crt` |

- **Defense in depth:** Caddy's `lan-https.caddy` site on `:8446` also checks `LAN_PANEL_IPS` and the bearer token, like every other channel.
- **Fingerprints:** SHA-256 of the DER certificate, in `openssl x509 -fingerprint -sha256` form. The script and the panel print them the same way, so they can be compared by eye.
- **Scope:** the pinned certificates apply only to the gateway's primary URL, which must be `https://` when they are set. A fallback keeps its own trust (public CAs, Cloudflare Access). A TLS failure on the primary counts as unreachable, so a configured fallback carries the pass, and the hint stays in the gateway's error.
- **Error hints:** the panel recognizes rustls' errors and says which side to fix:
  - an unknown gateway certificate: "fetch and save it again";
  - a name mismatch: "regenerate it with that address";
  - a refused client certificate: "run `lan-tls.sh trust-panel`".
- **F22 extended:** the token is sent to whatever certificate the panel trusts, so saving a gateway certificate the panel did not trust before requires re-entering the API token. Removing certificates does not.
- **Rotation:** both trust lists hold several certificates.
  - Gateway certificate: `renew` stages `gateway.next.crt`; the admin appends it in the panel; `activate` switches Caddy (the old one is kept as `gateway.old.crt`); then the old one is removed from the panel.
  - Panel certificate: **Rotate** creates the next certificate; the operator trusts it on every gateway; **Switch** makes the panel present it; then `untrust-panel` removes the old one.

  A gap between steps never cuts the channel.
- **Build cost:** rcgen is the one new dependency, together with its yasna. Every other crate it needs is already in the panel's lockfile. The panel downloads both from crates.io when it compiles the extension.

### Findings

- **F39: Caddy answers 421 to a mutual-TLS client that connects by IP address.**
  - Cause: with `client_auth`, Caddy turns on `strict_sni_host`, which requires the TLS SNI to equal the Host header. TLS clients send no SNI for an IP address (RFC 6066), so the two never match.
  - Fix: the gateway Caddyfile sets `servers :8446 { strict_sni_host insecure_off }`. That port serves one site with one client-auth policy, so there is no other site a client could reach with a certificate meant for a different one.
  - Alternative: a DNS name in the URL, which sends SNI, avoids the issue.
- **F40: a test that passed only because nothing was listening.** The first lab run reported "a client without the panel's certificate is refused" as passing because the port was closed. The check now requires a refused handshake (curl exit 35/55/56), not a refused connection (exit 7).
- **Two lab races predating this work.** Both showed up while this section added time to the run, and both are fixed:
  - Switching gateways to managed kicks a background pass, which may apply routes before the test's own sync sees them. The check now accepts "unchanged".
  - Deleting two hostnames one by one through the API lets a background pass run in between, see one allowed removal, and carry it out. The test now deletes both rows in one statement.

### Why not a CA

A private CA would let either side trust "anything the CA signed". That adds a key to guard, and a revocation problem that pinning doesn't have. With a handful of gateways, trusting each certificate directly is simpler, and the lists make rotation explicit. If an operator already has an internal CA, its root should work in the same field, because the panel accepts any chain that ends at a listed certificate. This is untested.

### Tested

- Unit tests (`gate_client::tls`):
  - identity generation, and that reqwest accepts it as a client identity;
  - PEM bundle parsing, duplicate removal and bad-input errors;
  - the error hints.
- `lab/ext-e2e.sh`, section "LAN channel". gw-in-1's lab Caddy runs the production `lan-https.caddy` with certificates from the production `lan-tls.sh`. The checks cover:
  - setup, and the handshake refused without a client certificate;
  - a fetched fingerprint equal to what the script printed;
  - token re-entry, then a probe, a sync and routing over LAN TLS;
  - `http://` refused while certificates are pinned;
  - the "refused the panel's client certificate" hint after `untrust-panel`;
  - the staged gateway rotation with no failed probe;
  - an unpinned new certificate refused, with its hint;
  - the staged panel rotation, including removing the old certificate from the gateway.

  The section leaves gw-in-1 on LAN TLS, so the rest of the run (managed mode, removals, import) also goes over it.

## 22. Switching fallbacks off (2026-12-04)

Some operators don't want the panel's API traffic to pass through Cloudflare at all, or don't want any public API port. D18 lets them switch fallbacks off without deleting what is configured.

| Level | Where | Effect |
|---|---|---|
| Panel, per kind | Settings → Fallback channels (`general.fallbacks.cloudflare_tunnel`, `.public_https`) | A switched-off kind is never used. Saving a new fallback of that kind, or turning one back on for a gateway, is refused with the reason. Stored fallbacks of that kind are kept, and other gateway fields stay editable. |
| Per gateway | gateway form, "Use the fallback" (`gate_gateways.fallback_enabled`) | That gateway's fallback is not used. Its URL and Access credentials are kept. |
| Gateway host | `enabled/cloudflare-tunnel.caddy`, `enabled/public-https.caddy`, plus the `tunnel` compose profile for cloudflared | Without the file, the entry point does not exist: no listener on 127.0.0.1:8445 or :8443. |

- **Kind:** a fallback with a Cloudflare Access service token counts as a Cloudflare Tunnel, and any other fallback counts as public HTTPS. `gate-api-tunnel.sh` always creates the Access token, so a tunnel set up with it is classified correctly.
- **Status:** the Gateways tab strikes out an unused fallback and says why ("turned off for this gateway", or "… fallbacks are turned off in Settings").
- **Errors:** a probe or pass then reports only the primary's error, as if no fallback were configured.
- **Gateway layout:** the cloudflared entry point used to be part of the base Caddyfile. It is now `cloudflare-tunnel.caddy`, opt-in like `public-https.caddy` and `lan-https.caddy`. The base Caddyfile serves only the tailnet entry point.

### Tested

- `lab/ext-e2e.sh`, section "switching fallbacks off". It covers:
  - the per-gateway switch, which leaves the probe with only the primary's error and keeps the URL;
  - each Settings switch, with the reason shown on the row;
  - saving and re-enabling refused while a kind is off, while other fields can still be edited;
  - the Access-token classification.
- **VPS gw-tyo:**
  - moved to the new layout, with `cloudflare-tunnel.caddy` in `enabled/`;
  - with the file removed, nothing listens on 8445 (curl exit 7); copied back, it answers again;
  - the live fallback still carries a pass when the tailnet entry point is blocked;
  - with the gateway's fallback switched off in the panel, that pass reports only the tailnet error.

## 23. Outside review and real-node tests (2026-12-04)

Two outside reviews (GPT 6.1 Sol, then DeepSeek V4.1 Flash, both static and given the code but not this study's conclusions; one by Grok 4.7 stopped early on a usage limit, with no findings) and two new lab checks before a production trial. R1–R10 are from the first review, R11–R12 from the second.

### Review findings and what changed

| # | Finding | Change |
|---|---|---|
| R1 | An admin's exclusion (D16) left a server's existing hostnames routing, so "exclude" did not mean "never routed"; import could also adopt a hostname onto an excluded server. | An exclusion set by an admin (on the server or its egg) now makes the server's hostnames unroutable: routes removed, DNS record kept, reason shown. Import blocks such rows. Exclusion by detection alone still keeps existing hostnames routing (flagged), because detection may be wrong about an egg that has always worked. |
| R2 | A gateway counted as carrying a hostname if the name was in its routes, whatever the route pointed at. After a failed apply (allocation change, suspension), an upstream gateway could keep hopping to a stale route. | `gate_sync` now counts a hostname as carried only if the gateway's route serves the current plan (`route_serves`: same options and fallback, backends among the wanted ones). Applies to failed, observe-mode and unreachable gateways; for unreachable ones the route is remembered per hostname (`gate_gateways.known_routes`). Deferred hostnames no longer count either. |
| R3 | After a `StaleVersion` answer (the gateway's config changed between probe and apply), the pass retried the same route list on the new version, which could drop routes added meanwhile without the removal limit seeing them. | No retry: the gateway reports "config changed during the pass" and the next pass re-plans. |
| R4 | Import adopted, or converted, a record at the name even when another installation's tag was on it. | Any record tagged `calagopus-gate:` by another installation is a conflict, never adopted or converted. |
| R5 | Import indexed allocations by address and port with one entry per key, so two nodes with the same private address made the result depend on hash order. | Every candidate is kept; a backend that matches allocations of more than one server blocks the row with the reason. |
| R6 | Switching a gateway to observe (the "stop" action) did not wait for a pass already running, which could still write the old plan to it. | Switching mode, deleting a gateway and saving settings (fallback switches) wait for a running pass and hold off the next one while they commit (`reconciler::hold_passes`). |
| R7 | Detection routed eggs whose names merely contain a Java product name ("Paperless-ngx", "Forgejo"). | Rule 4 needs a word starting with the name and a Minecraft context (nest or egg name). |
| R8 | `lan-tls.sh trust-panel panel-client.pem`, as documented, looked for the file inside `lan/`. | File arguments are resolved against the caller's directory. `lab/lan-check.sh` runs the documented command. |
| R9 | The certificate "fetch" sent an HTTPS GET to the URL with verification off, an SSRF-shaped request. | A bare TLS handshake (rustls, no client certificate, no HTTP); a unit test proves the server receives no bytes. |
| R10 | Moving a hostname to another edge target is not make-before-break. | Documented as a known limit in the runbook: players with the old CNAME cached get the connection closed by the old gateways for up to the TTL. |
| R11 | A server whose panel status was `BACKUP_RESTORE_FAILED` was routed to as if healthy, and a status unknown to this build was read as no status at all (the review named `REINSTALL_FAILED`, which Calagopus 1.2.11 does not have; its enum is the four statuses below). | Any panel status (installing, install failed, restoring a backup, restore failed) sends players to the unreachable backend with the installing MOTD. An unknown status parses as `Unknown`, is treated the same way, and is logged. |
| R12 | `liteloader` was on the Bedrock list, so a Java LiteLoader egg was excluded as Bedrock. | The Bedrock list names `liteloaderbds` (LiteLoaderBDS, now LeviLamina); a Java LiteLoader egg is classified by its other signals. |

### Real-node and LAN tests

- `lab/wings-check.sh` (30 checks): a real Calagopus Wings 1.2.11 node on the host's Docker, created through the panel's admin API. The panel creates, installs (Mojang's server jar), starts, stops and deletes servers on it. A vanilla 1.21.4 server is routed through gw-in-1/gw-in-2 → FRA inner gateways and answers a status ping with its own MOTD; a Java bot in a "Generic" nest is created on the same node and stays excluded; an admin exclusion removes and restores the route; deleting the server removes its container, hostname, route and record.
- `lab/lan-check.sh` (25 checks at the time): the gateway kit from `deploy/gate` unchanged (compose, Caddyfile, `lan-https.caddy`, `lan-tls.sh`, `nftables.conf`), on a Docker LAN with the panel, following INSTALL.md. Covers trust both ways, the fetched certificate matching the file, probing and applying over mutual TLS, a player routed through it, the kit's firewall stopping other LAN hosts, a missing or self-made client certificate refused at the handshake, Gate's API and the tailnet port unreachable from the LAN, Caddy and panel restarts, and the client key stored encrypted.
- Headscale was not tried: it replaces only the coordination server, and the gateways and the panel host run the same Tailscale client.

## 24. Scope narrowed (2026-12-05)

To keep the trial build small, three parts were removed:
- **The HTTPS fallbacks** (D15's fallback, D18): the Cloudflare Tunnel and public HTTPS entry points, the Access service token, the fallback switches and their columns (dropped by the `…_drop_fallbacks` migration). A gateway is reached over the tailnet or a LAN only; while that path is down it keeps its last routes.
- **`gatectl`**, the prototype command-line controller (§13), with its lab scenario and import demo. The extension covers everything it did.
- **The Tailcat templates** (§18). The findings above stay as the record of what was tested.

## 25. gate-agent replaces the Caddy front and ApplyConfig (2026-12-05)

Two problems with the earlier gateway kit, from operating it:

- **`ApplyConfig{persist}` wrecks the config file.** Gate writes back its full effective config: every default expanded, comments and order gone. A minimal Lite config grows into a long machine-written file that is hard to review or edit by hand (F8).
- **Caddy is the wrong tool for the auth layer.** Gateway hosts often run other proxies, other Caddy installs included, and a second Caddy brings its own ports, admin endpoint (`localhost:2019`) and configuration language for what is a token check and a client-certificate check.

**Change (D20).** gate-agent (`deploy/gate/agent/gate-agent.py`, Python 3.10+ and PyYAML, about 450 lines) runs next to Gate:

| | |
|---|---|
| Edits | Only `config.lite.routes`, located with PyYAML's node positions and replaced as text; the rest of the file is kept byte for byte. The result is parsed again and must equal the old document with only the routes swapped, or nothing is written. Anchors, flow-style parents, a missing list or several documents are refused with a message. |
| Writes | A temporary file in the same directory, `fsync`, rename; mode and owner kept. Optimistic concurrency: `PUT /v1/routes {routes, ifMatch}` with the sha256 of the file, 409 if it changed. |
| Loads | Gate's auto reload (`fsnotify`). Measured on v0.83.4: a rename is picked up in well under a second, repeatedly; a parse error or a restart-required change makes Gate reject the whole file and keep what it runs. Gate now mounts its config read-only. |
| Confirms | When Gate's API is on (loopback), the agent passes Gate's `GetStatus` and `GetConfig` through, and the panel polls until Gate runs the new routes (10 s), or reports that Gate rejected the file. Reading, the panel plans against what Gate runs and warns when the file differs. Gate down (its API silent) counts as the gateway being unreachable, as before. Without the API (`GATE_API=`), the file alone counts. |
| Channels | The same as before, on the same ports: plain HTTP on `:8444` from tailnet addresses, mutual TLS on `:8446` from `LAN_PANEL_IPS`, with the bearer token on both. The trusted panel certificates are self-signed leaves, so OpenSSL verifies with `VERIFY_X509_PARTIAL_CHAIN`; changes `lan-tls.sh` makes are picked up on the next connection. |

**Both kits in the panel.** `gate-client` asks `GET /v1/status` first: gate-agent answers it, Gate's API (behind Caddy or not) answers 404, and the client uses `GetStatus`/`GetConfig`/`ApplyConfig` as before. The answer is remembered for the pass. No migration and no new field: a gateway moves to gate-agent by swapping the daemon behind the same URL and token. The Gateways tab shows which one answered (`detected.api`).

**Tested:**
- `deploy/gate/agent/test_gate_agent.py`: the splice on the kit's templates and on block, indentless, flow, empty, CRLF and block-scalar layouts, the refusals, the token, stale versions, and closed connections for other sources.
- `gate-client` unit tests: detection both ways, an apply that waits for Gate's reload, a file Gate rejected, Gate down behind the agent.
- `lab/ext-e2e.sh` (158 checks) and `lab/lan-check.sh` (31): gw-in-1 and the LAN kit run gate-agent, the other four lab gateways Gate's API, in the same passes. Covered: detection both ways, the token and source checks, the routes written with the operator's comments kept and no defaults expanded, Gate's config mounted read-only, LAN mutual TLS with both certificate rotations picked up without restarts, and players routed through two hops.


### Migrating a gateway whose file Gate rewrote (2026-12-06)

Measured on Gate v0.83.4, starting from a short Lite config with the API on:

- After `ApplyConfig{persist: true}`, Gate's own file watcher rejects the file Gate just wrote (`config reload rejected {"reason": "unsupported"}`). Trying the expanded keys one at a time, the trigger is `config.status.motd`: the default MOTD, written out, counts as a change to a setting that needs a restart. The timeouts, quotas, `connect`, `healthService` and the rest reload fine. (`connectionTimeout: 1388h53m20s` and the other large durations are how Gate prints its defaults, in `GetConfig` too; a Gate started from the rewritten file runs the same values.)
- Gate logs the rejection once. Later rejected reloads of the same file, including gate-agent's edits of it, aren't logged, and the running routes stay as they were.
- So with the panel's persist setting on (the default), an old-kit gateway that hasn't restarted since its last apply would reject every gate-agent edit. Two ways out, both tested: restart Gate once (it then runs from the rewritten file and reloads edits of it), or replace the file with a short one holding the current routes. Gate reloads the short file at once when its other settings match the ones it started with.
- `gate-agent copy-routes SRC DEST` (new) does the second: it puts SRC's `config.lite.routes` into DEST with the same splice and checks as the panel's edits. The migration guide (`deploy/gate/agent/README.md`, step 2) decides between the two from Gate's log since its last start.

The agent is now published as a multi-arch image (`ghcr.io/felix920506/gate-agent`, amd64 and arm64; `.github/workflows/gate-agent.yml`), and the kit's `compose.yml` pulls it instead of building `agent/` on the host.
