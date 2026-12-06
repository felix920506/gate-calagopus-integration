# Gate × Calagopus: hostname routing across Gate Lite gateways, with Cloudflare DNS

**Status:** scoped design, prototype built (see [FINDINGS §15](FINDINGS.md) and [`DEVELOPMENT.md`](DEVELOPMENT.md)) · **Date:** 2026-12-02
**Sources studied:** `minekube/gate` @ `75dd6b5`, `calagopus/panel` @ `4cf93e9`, `calagopus/wings` @ `62193b1`

## 0. Decisions

| # | Decision |
|---|---|
| D1 | Gate runs in **Lite mode** on operator-run hosts (VPSes etc.) that act as gateways. |
| D2 | Scope is **public hostname → backend server matching** only. |
| D3 | Gateways that are configured to reach nodes directly can reach the allocation addresses with no overlay network. |
| D4 | **Admins assign hostnames.** On server creation an admin is asked to set one. One is **generated only if no admin sets it in time**, using the **short server id** (`<uuid_short>.<zone>`). |
| D5 | **Users cannot create, rename or delete hostnames.** They get a read-only view. |
| D6 | A server has **one hostname by default** (`hostname_limit = 1`), and admins can raise it per server. |
| D7 | **Cloudflare** manages the DNS records for server hostnames. |
| D8 | **Edge records (A/AAAA) belong to the operator.** The operator tells the panel which record names point to which gateways. The panel only CNAMEs server hostnames to those names. |
| D9 | The extension supports **multiple ingress gateways** and **chained gateways**, where one Gate Lite instance sits behind another. |
| D10 | Setup is either **import an existing proxy setup** or **start from scratch**. Starting from scratch leaves every existing server **pending until an admin assigns a hostname**, with no auto-generation. |
| D11 | A hostname uses **exactly one edge target**. Geo steering, if wanted, is done by the operator behind a single target name. |
| D12 | **Each gateway accepts either only direct connections or only PROXY-protocol connections**, never both. Its *inbound mode* is `direct` or `proxy`. |
| D13 | Imported hostnames that use **A/AAAA records are converted to a CNAME** to their edge target. |
| D14 | **Gateways may only forward to `proxy`-mode gateways.** A link into a `direct` gateway is rejected, because every player would then appear to come from the upstream gateway's IP. So `direct` gateways are ingress-only and `proxy` gateways are inner-only, and every gateway-to-gateway hop carries the client IP in a PROXY header. |
| D15 | **Control channels:** the panel reaches each gateway's API over a **tailnet** (Tailscale or Headscale), or a LAN (D17). On the gateway, gate-agent (D20) is the only way in, and checks a bearer token on every channel. See [FINDINGS §19](FINDINGS.md) and [§25](FINDINGS.md). *The HTTPS fallback (a Cloudflare Tunnel behind Access, or a public port) was built and later removed to narrow the scope ([FINDINGS §24](FINDINGS.md)).* |
| D16 | **Only Minecraft Java servers get hostnames.** Each egg is classified automatically from what the panel stores about it, and admins can override the result per egg and per server. Excluded servers are not queued, never get a generated hostname, and cannot be assigned one. Hostnames they already have are flagged; they keep routing while the exclusion comes from detection alone, and stop routing (records kept) once an admin excludes the server or its egg ([FINDINGS §23](FINDINGS.md)). See [FINDINGS §20](FINDINGS.md). |
| D17 | **LAN control channel:** when the panel and a gateway share a private network, the primary channel may be HTTPS on the LAN with **self-signed certificates and no CA**. The panel pins the gateway's certificate(s), and the gateway's gate-agent accepts only the panel's client certificate(s) (mutual TLS). Each trust list holds several certificates, so either side rotates without an outage. See [FINDINGS §21](FINDINGS.md). |
| D18 | *Superseded ([FINDINGS §24](FINDINGS.md)): fallbacks could be switched off panel-wide per kind and per gateway; the fallbacks themselves are gone.* On the gateway, the LAN channel is off until `LAN_LISTEN` is set. |
| D19 | **No catch-all by default.** A `host: "*"` route with a MOTD answers any address, telling every scanner there is a Minecraft server. Without one, Gate closes the connection for an unknown host without answering. The panel keeps only a catch-all the operator imported; a gateway with nothing to route gets the placeholder `unrouted.invalid` (Gate refuses an empty list). See §5.3. |
| D20 | **gate-agent changes the routes, not Gate's API.** A small Python daemon next to Gate replaces `config.lite.routes` in Gate's config file in place, keeping every other line and comment, and Gate's auto reload loads it. It reads Gate's API on loopback only, to report Gate's version and confirm the reload. It replaces the Caddy front and `ApplyConfig{persist}`, which rewrote the file in expanded form without comments and brought a general-purpose web server (ports, admin endpoint) onto hosts that often run other proxies. The panel still reaches gateways on the earlier kit through Gate's API, detected per gateway. See [FINDINGS §25](FINDINGS.md). |

## 1. Scope

**In scope**

- Admin-assigned or generated hostname → server mapping.
- A gateway graph made of ingress gateways, inner (chained) gateways, links between them, and node reachability.
- Rendering and pushing Lite routes to every gateway on each hostname's path.
- CNAME records in Cloudflare that point at operator-declared edge record names.
- Importing an existing Gate Lite configuration together with its Cloudflare records.

**Out of scope for now**

- Classic mode, player forwarding, and `/server` networks.
- Gate running as a Calagopus server.
- A custom Gate build or plugin.
- DNS providers other than Cloudflare.
- Managing edge A/AAAA records (D8).
- Self-service hostnames for users.
- Importing from other proxies (Velocity, BungeeCord, TCPShield configs).
- PROXY protocol to *backend Minecraft servers* (§12). PROXY protocol *between gateways* **is** in scope (§5.4).
- Bedrock edition and other games: Gate Lite routes the Java handshake over TCP only. Such servers are recognized and left out (D16). Bedrock players can still reach a Java server through a Geyser plugin on its own UDP port.

## 2. Concepts

| Concept | Meaning |
|---|---|
| **Gateway** | One Gate Lite instance the panel manages through its API. It has:<br>• an `upstream_address` (how other gateways dial it) and `egress_ips` (where its outbound connections come from);<br>• an **inbound mode**, `direct` or `proxy` (D12), detected from its `config.proxyProtocol`;<br>• a **reach set**: the nodes it can dial directly, given as all nodes, selected nodes or locations, or none. |
| **Link** | `from → to`: gateway *from* may forward connections to gateway *to*, with a `priority`. Links must form a DAG, and **`to` must be a `proxy`-mode gateway** (D14). Every link therefore sends a PROXY header. |
| **Edge target** | An operator-managed DNS name (e.g. `edge-eu.play.example.com`) plus the set of **ingress gateways** its A/AAAA records point at (D8). Ingress gateways must have inbound mode `direct`, because players never send PROXY headers. |
| **Zone** | A Cloudflare zone, or a sub-name of one, where the panel creates hostname records, with a default edge target. |
| **Hostname** | `survival.play.example.com` → server (primary allocation or a pinned one) via an edge target. |

```
 players ── DNS: survival.play.example.com CNAME edge-eu.play.example.com (panel)
                 edge-eu.play.example.com  A  198.51.100.1, 198.51.100.2 (operator)
             │
             ▼
   ┌─ gw-eu-1 (ingress, direct) ─┐ ┌─ gw-eu-2 (ingress, direct) ─┐  reach: none
   └─────────┬───────────┘   └──────────┬──────────┘
             │ link (PROXY)             │ link (PROXY)
             ▼                          ▼
        ┌─ gw-dc-fra (inner, inbound: proxy; trusts gw-eu-* egress) ─┐  reach: location FRA
        └───────────────────────┬────────────────────────┘
                                ▼
                    Wings node fra-1 → allocation 10.0.0.5:25570
```

## 3. Relevant facts about Gate

| Fact | Consequence | Source |
|---|---|---|
| Lite routes have the form `{host, backend (string or list), strategy, fallback, cachePingTTL, proxyProtocol, tcpShieldRealIP, modifyVirtualHost}`. Matching is first-wins; hosts are case-insensitive globs. | Exact hosts go first and the catch-all goes last. A backend *list* plus `strategy: sequential` gives failover across next hops. | `lite/config/config.go:27-50`, `lite/strategy.go` |
| **The handshake hostname passes through unchanged** unless `modifyVirtualHost: true`, which rewrites it to the backend host. | An inner gateway can match the same hostname. The panel **forces `modifyVirtualHost: false` on every gateway-to-gateway hop**. | `lite/forward.go:356-366` |
| A route with `proxyProtocol: true` sends a PROXY v2 header carrying the client address the gateway saw. | Client IPs survive a chain. | `lite/forward.go:349-354` |
| An inbound `config.proxyProtocol: true` honours a header only from `proxyProtocolTrustedProxies` (default: private and loopback ranges). | **Design rule (D12): a gateway is either all-PROXY or all-direct.** Measured on v0.83.4 ([FINDINGS §15](FINDINGS.md)): a `proxyProtocol: true` instance *also* accepts headerless connections from anyone, so D12 is a policy the panel enforces, and `proxy` gateways **must** be firewalled to their upstreams. Inbound mode and trust are *restart-required* bootstrap config: the operator sets them, and the panel **reads and validates** them through `GetConfig`. | `proxy/proxy_protocol.go:55-75`, `proxy.go:783` |
| **Only `config.lite.routes` can change live.** | The panel patches only routes, per gateway. | `pkg/gate/gate.go:167-281` |
| `GetConfig` → `{payload (YAML), version}`. `ApplyConfig{mergePatch, ifMatch (required), persist}`. | Per-gateway drift detection, and the panel can import the current routes. gate-agent (D20) uses `GetConfig` to confirm a reload; only gateways on the earlier kit are changed through `ApplyConfig`. | `gate_service.proto`, `api_handlers.go:93-146` |
| `GetStatus` → `{version, mode, lite{connections, routes}}`. | Registering a gateway can check `mode == LITE`. | `gate_service.proto` |
| A full `config` payload is decoded without defaults, and RFC 7396 replaces arrays. | Always use `mergePatch`. The panel owns the **whole** route list of a *managed* gateway. | `api_handlers.go:148` |
| An empty `routes` list is invalid. A host no route matches gets its connection closed with no answer (status and login alike; F40). | No catch-all by default (D19). A gateway with nothing to route gets one placeholder route, `unrouted.invalid` → `127.0.0.1:1` with no fallback. | `lite/config/config.go:110` |
| **The Lite ping cache is keyed by `(backend address, protocol)`, not by virtual host.** | On a gateway-to-gateway hop, every hostname forwarded to the same next hops would share one cached MOTD. Hop routes use `cachePingTTL: -1s` (disabled); only the last hop caches ([FINDINGS §15](FINDINGS.md)). | `lite/forward.go:502-506, 602` |
| Lite dials each backend with the global `connectionTimeout` (default 5 s) and falls through `sequential` backends on dial errors only. A backend that answers (even by closing the connection for an unknown host) is final. | A hop list may only contain next hops that already carry the hostname (§8). Ingress gateways should lower `connectionTimeout`. | `session_client_handshake.go:130`, `lite/forward.go:322` |
| `persist: true` rewrites the gateway's `config.yml` with the **full effective config** (all defaults expanded, comments lost). | Reason for D20: gate-agent edits the routes in the file instead, and Gate mounts it read-only. | `api_handlers.go` persistConfig |
| With auto reload on, Gate reloads its config file when it changes, also when it is replaced by a rename. A file that fails to parse, or that changes a restart-required setting, is rejected as a whole (`config reload rejected`) and Gate keeps what it runs. | gate-agent writes atomically (temporary file + rename), and the panel confirms through `GetConfig` that Gate runs the new routes ([FINDINGS §25](FINDINGS.md)). | `reload/watch.go` |
| **The API has no auth or TLS.** | Every gateway runs the API on loopback only; the panel reaches gate-agent, with a bearer token (§9). | `internal/api/server.go:34-40` |

## 4. Setup modes (D10)

Setup is a first-run wizard on the extension's admin page. Both modes start the same way:

1. Register the gateways: API URL, token, upstream address and egress IPs. The panel calls `GetStatus` and `GetConfig`, checks for Lite mode, and records the detected inbound `proxyProtocol` and trusted proxies.
2. Define links, reach sets, edge targets and zones, then validate the graph (§5.5).

**Every gateway starts in `observe` mode.** The panel reads its config and shows the diff against what it would render, but **never writes**. This matters because the first `ApplyConfig` replaces the entire route list. A gateway only becomes `managed` when an admin explicitly confirms that diff.

### 4.1 Start from scratch

- The wizard shows the route diff for each gateway. Usually this is the bootstrap placeholder route being replaced by the panel's routes. Confirming switches the gateway to `managed`.
- **Every existing server is put in the pending queue with no deadline.** Nothing is generated for them. They wait for an admin.
- Servers **created after setup** follow the normal flow (§6.1): label → pending with a deadline → generated.

### 4.2 Import an existing proxy setup

**Sources, per gateway:** the live `GetConfig` (or pasted `config.yml` for gateways whose API isn't enabled yet), plus Cloudflare record listings for the configured zones.

**Route classification.** Each imported route falls into one of these:

| Imported route | Result |
|---|---|
| Exact host(s), one backend that resolves (IP, or a hostname resolved at import) to a node allocation `ip`/`ip_alias`/`gate_backend_host` + `port` that belongs to a server | **Hostname candidate** for that server. Multi-host routes are split into one candidate per host. Non-default options (`fallback`, `strategy`, `cachePingTTL`, `tcpShieldRealIP`, `proxyProtocol`) are kept in `route_overrides`. |
| Backend is another registered gateway's `upstream_address` | **Chain hop.** The hostname is matched by following the hop to the next gateway's route. If that differs from the path the panel would compute, it is flagged and the admin must fix the links before committing. A hop into a `direct` gateway, or one without `proxyProtocol: true`, is **blocked** (D14); the operator has to switch that gateway to `proxy` mode before the import can be committed. |
| Glob/wildcard, backends belonging to several servers, unknown backend, `modifyVirtualHost: true` to a non-gateway | **Static route**, kept verbatim on that gateway (§5.3, position preserved). |
| `host: "*"` catch-all | Kept for that gateway, last in its list (the panel renders none, D19). The catch-all older bootstrap templates and panel versions wrote (`127.0.0.1:1`, "§cUnknown server address") and the placeholder route are panel-owned and dropped. |
| Exact host that an *earlier* glob already matches (so it is dead) | Flagged as shadowed and skipped by default. |

**Server and DNS rules:**
- **Per-server limit:** if a server ends up with more candidates than `hostname_limit`, the wizard proposes raising its limit, because imports must not silently drop hostnames.
- **Servers with no candidate** go to the pending queue with **no deadline**, the same as starting from scratch.
- **DNS adoption:** each candidate in a configured zone is looked up in Cloudflare and handled as follows:
  - **A CNAME to the chosen edge target** is adopted by tagging it with a `calagopus-gate:<uuid>` comment (`PATCH`).
  - **A/AAAA records whose addresses all appear in the live resolution of the edge target's name** are **converted to a CNAME** (D13). One batch request deletes the A/AAAA records and creates the tagged CNAME, so there is no window where the name doesn't resolve.
    - The batch runs at commit time, but only after the hostname's carriers are `managed` and applied, so the reconciler's DNS phase is what performs it.
    - The address comparison uses the operator's real edge records, so it needs no list of gateway IPs.
  - **Records pointing anywhere else** are a **conflict** and are left untouched until an admin resolves them in Cloudflare.
  - The import preview shows each planned conversion.

**Commit:**
1. The admin reviews a per-row table (accept / make static / skip), then commits. Rows are written in one DB transaction.
2. Each gateway's newly rendered list is diffed against its imported config. The diff should be empty apart from ordering, normalisation and dropped shadowed routes.
3. The admin switches each gateway to `managed` individually.

The import can be re-run while gateways are still in `observe` mode.

## 5. Gateway graph and route rendering

### 5.1 Which gateways carry a hostname

For hostname `h` on server `S`, whose allocation is on node `N`, assigned to edge target `T`:

```
carriers(h) = ⋃_{g ∈ ingress(T)} path_gateways(g, N)
```

`path_gateways(g, N)` is the set of gateways that can carry traffic from `g` to `N`:
- `g` itself, if `N ∈ reach(g)`;
- otherwise `g` plus `path_gateways(x, N)` for every link `g → x` where `x` can eventually reach `N`.

### 5.2 Route on a carrier gateway `g`

| Case | Rendered route |
|---|---|
| `N ∈ reach(g)` | `backend: <alloc host>:<port>`, applying the server's `route_overrides`. |
| Otherwise | `backend: [upstream_address(x) …]` for every link `g → x` that reaches `N`, ordered by (hop distance to `N`, link priority), with `strategy: sequential` (failover). Also `proxyProtocol: true` (always, because every next hop is a `proxy` gateway per D14), `modifyVirtualHost: false`, and `cachePingTTL: -1s`: Gate's ping cache ignores the hostname, so caching on a hop would mix up MOTDs (§3). |
| Both | `fallback` = offline MOTD. On an ingress gateway this is what players see when everything behind it is down. |

The route on `g` depends only on `(g, N)`, so a gateway that sits on several paths always gets the same route for the same hostname.

Allocation address resolution and status handling are unchanged:
- The address is `node.gate_backend_host ?? alloc.ip_alias ?? host(alloc.ip)`. `0.0.0.0` / `::` makes the hostname *unroutable*.
- Suspended servers, and servers with any panel status (installing, install failed, restoring or failed restoring a backup, or a status this build does not know) get backend `127.0.0.1:1` plus the matching MOTD, rendered only on the gateway that reaches `N`. The other hops forward as normal.

### 5.3 Per-gateway route list order

1. Managed exact hostnames, sorted.
2. Static routes for this gateway, in their stored order (imported globs etc.).
3. The catch-all, only if one was imported (D19).
4. If the list is still empty: the placeholder `unrouted.invalid` → `127.0.0.1:1`, because Gate refuses an empty list.

Managed hostnames are always exact and are checked for uniqueness against static routes' exact hosts. Placing them first is therefore safe unless a static glob was *intended* to override one. That case is detected at assignment time and rejected ("hostname is shadowed by static route … on gw-x").

### 5.4 Chaining and client IPs (D12, D14)

Gateways fall into two roles:

| Inbound mode | Role | Receives | Can be in an edge target | Can be a link's `to` |
|---|---|---|---|---|
| `direct` | ingress | players only | yes | **no** |
| `proxy` | inner | other gateways only, with a PROXY header | no | yes |

- **Every forwarding route** (gateway → gateway) sets `proxyProtocol: true`. The client address the ingress gateway saw is therefore carried through every hop, and the gateway that reaches the node sees the real player IP.
- **A `proxy` gateway's `proxyProtocolTrustedProxies` must cover the `egress_ips` of every gateway that links to it.** The panel validates this against the `GetConfig` it last read and refuses links that aren't covered. A header from an untrusted peer is rejected, so otherwise every connection would be dropped.
- **Firewall:** `proxy` gateways are firewalled to their upstreams' egress IPs.
- **Changing a gateway's inbound mode** is a restart-required edit the operator makes. The panel notices it on the next probe or `GetConfig` and re-validates. If a gateway with incoming links becomes `direct`, or a gateway in an edge target becomes `proxy`, the graph is invalid: applies pause for that gateway and its upstreams until the operator fixes the config or the graph.
- **The default trusted ranges** are private and loopback. Chaining over the public internet needs explicit `proxyProtocolTrustedProxies`.
- **The last hop, gateway → Minecraft server,** does not yet carry the player IP. The backend sees the IP of whichever gateway reaches its node. Fixing that is the deferred backend PROXY work in §12, and the same reasoning makes it the natural next step.

### 5.5 Graph validation, run on every graph edit and before any apply

- The links must be acyclic; a cycle would loop connections forever. Path length is capped at 4 hops.
- `from != to`. Each gateway's `upstream_address` is unique and is not any node allocation.
- Every edge target has at least one ingress gateway, and **all of them have inbound mode `direct`**.
- **Every link's `to` gateway has inbound mode `proxy`** (D14), and its trusted proxies cover `from.egress_ips`. It follows that `proxy` gateways are never ingress and `direct` gateways never have incoming links.
- For every hostname, **every** ingress gateway of its target must reach `N`. If one can't, assigning that hostname is rejected (and an existing one becomes *unroutable on gw-x*). A partially reachable target would drop some players depending on DNS round-robin.
- **Warnings only:** gateways with no links and no reach; `direct` gateways not in any edge target (unreachable); `proxy` gateways with no incoming links; and edge targets whose name doesn't resolve.

## 6. Hostname lifecycle

### 6.1 New servers (D4)

1. **Label:** `labels["gate.hostname"]` set at creation (a full hostname, or a bare label in the default zone, optionally `@<edge-target>`) is validated and assigned. If it is invalid, the server goes to pending and the reason is noted.
2. **Pending:** otherwise the server is queued with `deadline = now + hostname_grace_period` (default 15 minutes). Admins are prompted by a banner on the admin server overview, a "Hostname" tab, and the pending list.
3. **Generation:** when the deadline passes, a cron task generates **`<uuid_short>.<default_zone>`** on the default zone's edge target. If that fails validation (the node is unreachable from that target's ingress gateways), the server stays pending and is flagged.

Pending rows created by setup or import (§4) have `deadline = NULL` and **never auto-generate**.

None of this applies to servers that are not Minecraft Java (D16, [FINDINGS §20](FINDINGS.md)): they are not queued, and generation and assignment refuse them.

### 6.2 Admin operations

- Add (up to `hostname_limit`), rename, delete, move to another edge target, pin an allocation, edit `route_overrides`.
- A rename or target move replaces the route on all carriers and replaces the DNS record.
- Everything is logged to `ServerActivity` (`server:gate.hostname.*`) and to admin activity.

### 6.3 Users (D5)

Users see a read-only "Hostname" panel with the connect address and a status:

| Status | Meaning |
|---|---|
| *live* | |
| *pending admin* | |
| *pending sync* | |
| *pending DNS* | |
| *unroutable* | |
| *DNS conflict* | |

There are no user mutation endpoints.

### 6.4 Validation

- **Format:** lowercase, punycode, RFC 1123, ≤ 253 characters. No glob characters, port or trailing dot.
- **Uniqueness:** globally unique, including against static routes' exact hosts on carriers.
- **Reserved names:** not equal to or under `reserved_names`, and never equal to an edge target name.
- **Zone:** the zone is the longest matching configured zone. With no match the hostname is *external*: routed, with the required CNAME shown to the admin.
- **Limit:** a new hostname must fit within `hostname_limit`.
- **Routing:** it passes the §5.5 reachability and shadowing checks.

## 7. Calagopus extension `dev.felix920506.gaterouting` (as built: see [FINDINGS §16](FINDINGS.md) for differences)

### 7.1 Settings

Settings use `settings_deserializer`, with secrets stored via `write_serde_encrypted_setting`:

- `cloudflare_api_token` (secret);
- `default_zone`, `hostname_grace_period` (15 minutes), `default_hostname_limit` (**1**);
- `gate_sync_interval` (30 s), `dns_sync_interval` (5 minutes);
- `offline_motd`, `reserved_names`;
- `setup_state`: `unconfigured | importing | done`.

Gateways, links, targets and zones are relational data (§7.2), not settings.

### 7.2 Schema (extension migrations)

```sql
CREATE TABLE gate_gateways (
  uuid uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  name varchar(64) UNIQUE NOT NULL,
  api_url varchar(255) NOT NULL,
  api_token_enc bytea NOT NULL,
  upstream_address varchar(255) UNIQUE NOT NULL,   -- host:port other gateways dial
  egress_ips inet[] NOT NULL DEFAULT '{}',
  inbound_mode varchar(6) NOT NULL,              -- direct | proxy (detected from config.proxyProtocol)
  reach_mode varchar(8) NOT NULL DEFAULT 'none',   -- all | some | none
  mode varchar(8) NOT NULL DEFAULT 'observe',      -- observe | managed
  detected jsonb NULL,       -- {gateVersion, liteEnabled, proxyProtocol, trustedProxies}
  last_hash bytea NULL, last_version varchar(128) NULL,
  known_hosts text[] NOT NULL DEFAULT '{}',        -- hostnames it last carried (used while its API is unreachable)
  last_sync_at timestamp NULL, last_error text NULL
);
CREATE TABLE gate_gateway_reach (           -- used when reach_mode = 'some'
  gateway_uuid uuid REFERENCES gate_gateways ON DELETE CASCADE,
  node_uuid uuid NULL REFERENCES nodes ON DELETE CASCADE,
  location_uuid uuid NULL REFERENCES locations ON DELETE CASCADE,
  CHECK ((node_uuid IS NULL) <> (location_uuid IS NULL))
);
CREATE TABLE gate_links (
  from_gateway uuid REFERENCES gate_gateways ON DELETE CASCADE,
  to_gateway   uuid REFERENCES gate_gateways ON DELETE CASCADE,
  priority int NOT NULL DEFAULT 0,
  PRIMARY KEY (from_gateway, to_gateway),
  CHECK (from_gateway <> to_gateway)
);
CREATE TABLE gate_edge_targets (            -- operator-managed DNS names (D8)
  uuid uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  name varchar(253) UNIQUE NOT NULL         -- e.g. edge-eu.play.example.com
);
CREATE TABLE gate_edge_target_gateways (
  target_uuid uuid REFERENCES gate_edge_targets ON DELETE CASCADE,
  gateway_uuid uuid REFERENCES gate_gateways ON DELETE RESTRICT,
  PRIMARY KEY (target_uuid, gateway_uuid)
);
CREATE TABLE gate_zones (
  name varchar(253) PRIMARY KEY,            -- may be below the CF zone apex
  cf_zone_id varchar(64) NOT NULL,
  default_target_uuid uuid NOT NULL REFERENCES gate_edge_targets
);
CREATE TABLE gate_hostnames (
  uuid uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  server_uuid uuid NOT NULL REFERENCES servers ON DELETE CASCADE,
  hostname varchar(253) UNIQUE NOT NULL,
  source varchar(10) NOT NULL,              -- admin | generated | imported
  target_uuid uuid NOT NULL REFERENCES gate_edge_targets,
  allocation_uuid uuid NULL,                -- NULL = primary
  zone_name varchar(253) NULL REFERENCES gate_zones,  -- NULL = external DNS
  route_overrides jsonb NOT NULL DEFAULT '{}',
  dns_record_id varchar(64) NULL,
  dns_state varchar(10) NOT NULL DEFAULT 'pending',   -- pending|synced|conflict|error|external
  dns_error text NULL,
  created timestamp NOT NULL DEFAULT now()
);
CREATE TABLE gate_static_routes (
  gateway_uuid uuid REFERENCES gate_gateways ON DELETE CASCADE,
  position int NOT NULL,
  route jsonb NOT NULL,                     -- verbatim Gate route
  is_catch_all bool NOT NULL DEFAULT false,
  source varchar(10) NOT NULL,              -- imported | admin
  PRIMARY KEY (gateway_uuid, position)
);
CREATE TABLE gate_pending_hostnames (
  server_uuid uuid PRIMARY KEY REFERENCES servers ON DELETE CASCADE,
  created timestamp NOT NULL DEFAULT now(),
  deadline timestamp NULL,                  -- NULL = wait for admin forever
  note text NULL
);
ALTER TABLE servers ADD COLUMN hostname_limit integer NOT NULL DEFAULT 1;
ALTER TABLE nodes   ADD COLUMN gate_backend_host varchar(255) NULL;
```

`hostname_limit` is exposed through `ApiServerFeatureLimits::extend` as `feature_limits.hostnames`.

### 7.3 Permissions

| Scope | Permission | Grants |
|---|---|---|
| Server | `gate.read` | the hostname panel |
| Admin | `gate_routing.read` | read access |
| Admin | `gate_routing.manage` | hostnames and the pending queue |
| Admin | `gate_routing.infrastructure` | gateways, links, targets, zones, tokens, import, switching to managed |

### 7.4 HTTP API

**Client**

| Endpoint | Perm |
|---|---|
| `GET /api/client/servers/{server}/gate` | `gate.read` |

**Admin** (`/api/admin/gate/...`)

| Area | Endpoints | Perm |
|---|---|---|
| Status | `GET status` (per-gateway status, mode, last sync/error, DNS summary) | read |
| | `POST sync` | manage |
| Pending | `GET pending`, `POST pending/{server}/generate` | read / manage |
| Hostnames | `GET/POST servers/{server}/hostnames`, `PATCH/DELETE …/{id}` | read / manage |
| | `GET hostnames?search=` | read |
| | `GET hostnames/{id}/path` (carriers and per-hop routes, for debugging) | read |
| Gateways | `GET/POST gateways`, `PATCH/DELETE gateways/{id}` | infrastructure |
| | `POST gateways/{id}/probe` (`GetStatus` + `GetConfig`, refresh `detected`) | infrastructure |
| | `GET gateways/{id}/diff` (rendered vs live) | read |
| | `POST gateways/{id}/manage` (switch observe → managed; body includes the diff hash the admin saw) | infrastructure |
| Graph | `GET/PUT links`, `GET/POST/PATCH/DELETE targets`, `…/zones` | infrastructure |
| | `POST graph/validate` | infrastructure |
| Setup | `POST setup/scratch` | infrastructure |
| | `POST setup/import/scan` (returns the classification table) | infrastructure |
| | `POST setup/import/commit` (rows + decisions) | infrastructure |

### 7.5 Frontend

- **Admin, extension page:** a setup wizard (§4); a Gateways view (status, mode badge, diff, probe) and a graph view (gateways, links, reach, targets); zones, the pending queue, hostname search with a path inspector, and settings.
- **Admin, per server:** an overview banner when pending, and a "Hostname" tab.
- **User:** the read-only hostname panel under Network.

## 8. Reconciler

The reconciler is one `add_task` loop on the primary panel instance, so there is a single writer. Hooks only `kick.notify_one()`.

```
loop on interval or kick:
  graph = load(); validate(graph)                     // invalid graph ⇒ no applies, error surfaced
  desired[g] = render(g) for each gateway g
  for g in reverse_topological_order(graph):          // inner gateways first, ingress last
      if g.mode == observe: record diff; continue
      if g's API is unreachable: carried[g] = g.known_hosts; continue
      for each hop route (g, h) in desired[g]:
          ready = next hops n with h ∈ carried[n]
          if ready is empty: defer h (keep g's existing route for h, if any)
          else backend = ready hops only            // a hop without h closes the connection; Gate won't fail over
      apply(g, desired[g])                            // read config → compare → gate-agent PUT /v1/routes{ifMatch} and wait for Gate's reload (or ApplyConfig on the earlier kit)
      carried[g] = hosts in desired[g] (or live hosts on error)
  live(h) = every ingress gateway of h's target is managed and carries h
  dns_phase(): ensure CNAME only for hostnames with live(h); delete orphans
```

- **Order:** inner gateways are applied before the ingress gateways that forward to them, and DNS comes last. A newly created hostname therefore never resolves, or gets forwarded, to a gateway that doesn't know it yet.
- **Removals** are applied in the same pass. A stale DNS record or outer route briefly reaches an inner gateway without the route, which closes the connection; harmless.
- **Liveness is decided at the ingress.** An ingress route for a hostname exists only once some next hop carries it, recursively down to the last hop, so an ingress carrying it implies a working path. A new hostname can go live through a subset of hops while one inner gateway is down, and the missing hop is added on the next pass once it is back (verified in the lab).
- **DNS never deletes a record just because its hostname is temporarily not live.** Only creation, adoption, conversion and retargeting wait for liveness; deletion happens only when the hostname itself is gone.
- **An ingress gateway still in `observe` mode** makes the hostname *pending sync*, which blocks DNS.
- **Per-gateway errors** (`ifMatch` retry, restart-required, transport backoff, capped at 5 minutes) are recorded on the gateway and don't stop the other gateways.

**Triggers:**
- the extension's own CRUD and graph edits;
- `Server` after-create, after-update and after-delete;
- `ServerAllocation` update and delete;
- a `ServerActivity` create for `server:allocation.*`, which catches the raw-SQL primary-allocation switch and allocation creation;
- `ServerEvent::TransferCompleted` and `InstallCompleted`, and `Node` update;
- a periodic loop as backstop.

**DNS phase, per zone:**
1. List the panel's records with `GET dns_records?comment.startswith=calagopus-gate:`.
2. For each live hostname, the desired record is `CNAME <hostname> → <target.name>` with `proxied: false`, `ttl: 1` and `comment: calagopus-gate:<uuid>`.
3. **Create:** first check the name for an unmanaged record. If there is one it is a *conflict* and is never overwritten; otherwise create the record.
4. **Update:** when the target changes, `PATCH` the record.
5. **Delete:** remove orphaned tagged records.
6. Use the batch endpoint for large diffs.

**The panel never creates or edits records without its comment tag, so it never touches the operator's edge A/AAAA records (D8).**

## 9. Gateway host setup (per gateway, operator-owned)

```yaml
# ingress gateway
config:
  bind: 0.0.0.0:25565
  lite: { enabled: true, routes: [ { host: unrouted.invalid, backend: 127.0.0.1:1 } ] }
api: { enabled: true, bind: 127.0.0.1:8080 }
```

```yaml
# inner gateway, inbound mode `proxy`: accepts ONLY chained PROXY-protocol traffic
config:
  bind: 0.0.0.0:25565
  proxyProtocol: true
  proxyProtocolTrustedProxies: [198.51.100.1/32, 198.51.100.2/32]  # ingress egress IPs
  lite: { enabled: true, routes: [ { host: unrouted.invalid, backend: 127.0.0.1:1 } ] }
api: { enabled: true, bind: 127.0.0.1:8080 }
```

Each gateway also needs:
- gate-agent (D20) with a bearer token on every channel (D15, [FINDINGS §19](FINDINGS.md)): `:8444` for the tailnet, and `:8446` with mutual TLS for a LAN (D17). The token is stored per gateway.
- A firewall on its Minecraft port. A `proxy`-mode gateway should accept connections **only** from its upstreams' egress IPs; players can't use it directly anyway (D12).
- Gate running with auto-reload on: gate-agent only edits the file.

**Cloudflare token:** a custom token with `Zone → DNS → Edit` and `Zone → Zone → Read`, limited to the zones the panel manages. Records are always `proxied: false`, because Cloudflare's proxy doesn't carry raw Minecraft TCP without Spectrum.

## 10. Security

1. **Gateway APIs:** Gate's API is loopback only. The panel reaches gate-agent with a per-gateway bearer token, over the tailnet or a LAN with mutual TLS ([FINDINGS §19](FINDINGS.md), [§25](FINDINGS.md)), and gate-agent can change nothing but `lite.routes`. Tokens are stored encrypted.
2. **Switching a gateway to managed** requires an explicit admin confirmation of the exact diff (by hash), so the panel can't wipe an unmanaged gateway by mistake.
3. **Backends:** come only from server allocations or registered gateways' `upstream_address`, never from free text. Static routes are admin-only and are shown verbatim in the diff.
4. **Chain trust:** links are only allowed into `proxy` gateways (D14), and only when the target gateway's trusted proxies cover every upstream's egress IPs. `proxy` gateways are firewalled to those IPs, so no other host in a trusted (private) range can inject headers.
5. **DNS blast radius:** zone-scoped token, only comment-tagged records are modified, conflicts and edge records are never overwritten, and users can't trigger DNS changes (D5).
6. **Loops:** the link graph is required to be a DAG with a maximum depth, validated before every apply.

## 11. Failure modes

| Failure | Behaviour |
|---|---|
| Panel down | Every gateway serves its persisted routes, and DNS stays as it is. |
| Inner gateway down | Ingress routes with several next hops fail over (`sequential`). With a single hop, players get the ingress fallback "offline" MOTD. |
| Ingress gateway down | DNS round-robin across the target's A records still includes it. Health-based DNS is the operator's concern (D8). |
| Gateway API unreachable | It keeps its last routes; the next pass applies again once it answers. |
| Gateway API unreachable on every channel | That gateway keeps its last routes. New hostnames that need it stay *pending sync* with no DNS record. Other hostnames are unaffected. |
| Gateway restarted | Routes reload from its config file. A version mismatch makes the panel re-apply. |
| Operator edits a managed gateway's config by hand | Route edits are overwritten. Restart-required edits surface as errors, and `detected` is refreshed so changed trust settings get re-validated. |
| Cloudflare unavailable | Gate routing continues. Records show `dns_state = error` and retry. |

## 12. Deferred

- **PROXY protocol to Minecraft backends** (real IPs at the server): a per-server opt-in, `RemoteApiServer::mutate` to set `proxies.proxy-protocol: true` in `paper-global.yml`, and `server_firewalls` rules allowing only the gateways that reach that node.
- **Weighted or geo steering** across ingress gateways. Today that is the operator's DNS responsibility.
- **Health-aware next-hop pruning.** Gate already fails over across the list, but the panel could drop dead hops based on `GetStatus`.

## 13. Implementation plan

1. **Spike:**
   - Two Gate Lite instances chained (outer `direct` → inner `proxy` → Paper): confirm the hostname passes through, the client IP arrives at the inner, an untrusted header is rejected, and failover works with a two-backend sequential route.
   - Check how a `proxyProtocol: true` instance treats headerless connections from untrusted and trusted peers. The design assumes all-or-nothing (D12) either way.
   - The ApplyConfig flow against both.
   - Cloudflare: list by comment, tag adoption via `PATCH`, an A/AAAA→CNAME conversion in a single batch (that it is atomic and deletes run before creates), rate-limit behaviour.
2. **Extension skeleton:** migrations, settings, permissions, `feature_limits.hostnames`.
3. **Clients:** Gate (`GetStatus`, `GetConfig`, `ApplyConfig`) and Cloudflare (zones, records, batch, token verify), with fixtures.
4. **Pure domain logic** with thorough unit tests:
   - graph validation (cycles, depth, trust coverage, target reachability);
   - path computation and per-gateway rendering (direct, chained, multi-hop failover, suspended, static and imported catch-all ordering, the placeholder, shadowing);
   - the import classifier;
   - the DNS diff (create, conflict, adopt, orphan).
5. **Reconciler:** topological apply, observe mode, readiness gating, the DNS phase, triggers.
6. **Lifecycle:** the create hook (label/pending), the deadline cron, setup scratch/import endpoints.
7. **Frontend:** wizard, gateways and graph, pending queue, hostname tab, path inspector, and the user panel.
8. **End-to-end test:** a compose stack with the panel, one Wings node, two ingress gateways and one inner gateway, a Paper server, and a Cloudflare test zone.
   - Import an existing config, then switch the gateways to managed.
   - Create a server and wait out a short grace period for the generated hostname.
   - Join through each ingress gateway.
   - Kill the inner gateway and see the fallback MOTD; rename the hostname; delete the server.

## 14. Open questions

- **Failover latency on real hosts.** The lab's Docker bridge disturbs the first connections after a container stops, so first-failover time could not be measured. Steady state was about 3.5 s.
