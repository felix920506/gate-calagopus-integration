# Gate × Calagopus: hostname routing across Gate Lite gateways, with Cloudflare DNS

**Status:** scoped design, prototype built (see §15 and [`PROTOTYPE.md`](../PROTOTYPE.md)) · **Date:** 2026-12-02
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
| D15 | **Control channels:** the panel reaches each gateway's API over a **tailnet** (Tailscale or Headscale), or a LAN (D17). Gate's API always sits behind Caddy on the gateway, which checks a bearer token on every channel. See §19. *The HTTPS fallback (a Cloudflare Tunnel behind Access, or a public port) was built and later removed to narrow the scope (§24).* |
| D16 | **Only Minecraft Java servers get hostnames.** Each egg is classified automatically from what the panel stores about it, and admins can override the result per egg and per server. Excluded servers are not queued, never get a generated hostname, and cannot be assigned one. Hostnames they already have are flagged; they keep routing while the exclusion comes from detection alone, and stop routing (records kept) once an admin excludes the server or its egg (§23). See §20. |
| D17 | **LAN control channel:** when the panel and a gateway share a private network, the primary channel may be HTTPS on the LAN with **self-signed certificates and no CA**. The panel pins the gateway's certificate(s), and the gateway's Caddy accepts only the panel's client certificate(s) (mutual TLS). Each trust list holds several certificates, so either side rotates without an outage. See §21. |
| D18 | *Superseded (§24): fallbacks could be switched off panel-wide per kind and per gateway; the fallbacks themselves are gone.* On the gateway, the optional LAN entry point is a file in `enabled/`. |
| D19 | **No catch-all by default.** A `host: "*"` route with a MOTD answers any address, telling every scanner there is a Minecraft server. Without one, Gate closes the connection for an unknown host without answering. The panel keeps only a catch-all the operator imported; a gateway with nothing to route gets the placeholder `unrouted.invalid` (Gate refuses an empty list). See §5.3. |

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
| An inbound `config.proxyProtocol: true` honours a header only from `proxyProtocolTrustedProxies` (default: private and loopback ranges). | **Design rule (D12): a gateway is either all-PROXY or all-direct.** Measured on v0.83.4 (§15): a `proxyProtocol: true` instance *also* accepts headerless connections from anyone, so D12 is a policy the panel enforces, and `proxy` gateways **must** be firewalled to their upstreams. Inbound mode and trust are *restart-required* bootstrap config: the operator sets them, and the panel **reads and validates** them through `GetConfig`. | `proxy/proxy_protocol.go:55-75`, `proxy.go:783` |
| **Only `config.lite.routes` can change live.** | The panel patches only routes, per gateway. | `pkg/gate/gate.go:167-281` |
| `GetConfig` → `{payload (YAML), version}`. `ApplyConfig{mergePatch, ifMatch (required), persist}`. | Per-gateway drift detection and optimistic concurrency, and the panel can import the current routes. | `gate_service.proto`, `api_handlers.go:93-146` |
| `GetStatus` → `{version, mode, lite{connections, routes}}`. | Registering a gateway can check `mode == LITE`. | `gate_service.proto` |
| A full `config` payload is decoded without defaults, and RFC 7396 replaces arrays. | Always use `mergePatch`. The panel owns the **whole** route list of a *managed* gateway. | `api_handlers.go:148` |
| An empty `routes` list is invalid. A host no route matches gets its connection closed with no answer (status and login alike; F40). | No catch-all by default (D19). A gateway with nothing to route gets one placeholder route, `unrouted.invalid` → `127.0.0.1:1` with no fallback. | `lite/config/config.go:110` |
| **The Lite ping cache is keyed by `(backend address, protocol)`, not by virtual host.** | On a gateway-to-gateway hop, every hostname forwarded to the same next hops would share one cached MOTD. Hop routes use `cachePingTTL: -1s` (disabled); only the last hop caches (§15). | `lite/forward.go:502-506, 602` |
| Lite dials each backend with the global `connectionTimeout` (default 5 s) and falls through `sequential` backends on dial errors only. A backend that answers (even by closing the connection for an unknown host) is final. | A hop list may only contain next hops that already carry the hostname (§8). Ingress gateways should lower `connectionTimeout`. | `session_client_handshake.go:130`, `lite/forward.go:322` |
| `persist: true` rewrites the gateway's `config.yml` with the **full effective config** (all defaults expanded, comments lost). | Operators should treat the file as machine-written and keep their bootstrap source elsewhere. | `api_handlers.go` persistConfig |
| **The API has no auth or TLS.** | Every gateway runs the API on loopback behind Caddy with TLS and a bearer token (§9). | `internal/api/server.go:34-40` |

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

None of this applies to servers that are not Minecraft Java (D16, §20): they are not queued, and generation and assignment refuse them.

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

## 7. Calagopus extension `dev.felix920506.gaterouting` (as built: see §16 for differences)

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
      apply(g, desired[g])                            // GetConfig → compare → ApplyConfig{mergePatch, ifMatch, persist}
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
- Caddy in front of the API with a bearer token on every channel (D15, §19): `:8444` for the tailnet, and `:8446` with mutual TLS for a LAN (D17). The token is stored per gateway.
- A firewall on its Minecraft port. A `proxy`-mode gateway should accept connections **only** from its upstreams' egress IPs; players can't use it directly anyway (D12).
- Gate running with auto-reload on, which `persist` requires.

**Cloudflare token:** a custom token with `Zone → DNS → Edit` and `Zone → Zone → Read`, limited to the zones the panel manages. Records are always `proxied: false`, because Cloudflare's proxy doesn't carry raw Minecraft TCP without Spectrum.

## 10. Security

1. **Gateway APIs:** loopback only, reached through Caddy with a per-gateway bearer token, over the tailnet or an authenticated HTTPS fallback (§19). Tokens and Access secrets are stored encrypted.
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
| Gateway restarted | Routes reload from its persisted file. A version mismatch makes the panel re-apply. |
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

## 15. Prototype findings (2026-12-02)

The prototype (`crates/`, `lab/`, see `PROTOTYPE.md`) ran against Gate v0.83.4, Calagopus panel 1.2.11 and a Cloudflare API mock. The end-to-end lab scenario passes 32/32 checks.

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

The extension (`extension/`, see `PROTOTYPE.md`) is installed through the panel's own `:heavy` image (1.2.11) and passes 58/58 checks in `lab/ext-e2e.sh`. The gatectl scenario still passes 32/32 against the same panel. Differences from §7:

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
- `lab/lan-check.sh` (25 checks): the gateway kit from `deploy/gate` unchanged (compose, Caddyfile, `lan-https.caddy`, `lan-tls.sh`, `nftables.conf`), on a Docker LAN with the panel, following INSTALL.md. Covers trust both ways, the fetched certificate matching the file, probing and applying over mutual TLS, a player routed through it, the kit's firewall stopping other LAN hosts, a missing or self-made client certificate refused at the handshake, Gate's API and the tailnet port unreachable from the LAN, Caddy and panel restarts, and the client key stored encrypted.
- Headscale was not tried: it replaces only the coordination server, and the gateways and the panel host run the same Tailscale client.

## 24. Scope narrowed (2026-12-05)

To keep the trial build small, three parts were removed:
- **The HTTPS fallbacks** (D15's fallback, D18): the Cloudflare Tunnel and public HTTPS entry points, the Access service token, the fallback switches and their columns (dropped by the `…_drop_fallbacks` migration). A gateway is reached over the tailnet or a LAN only; while that path is down it keeps its last routes.
- **`gatectl`**, the prototype command-line controller (§13), with its lab scenario and import demo. The extension covers everything it did.
- **The Tailcat templates** (§18). The findings above stay as the record of what was tested.
