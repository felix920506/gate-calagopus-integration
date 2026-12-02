# Prototype: Gate × Calagopus hostname routing

This prototype covers the core-first phase of [`docs/STUDY.md`](docs/STUDY.md). It is a Rust workspace holding the routing logic and API clients, plus a Docker lab that runs the logic against real Gate instances and a real Calagopus database. Phase 2 wraps `gate-routing-core` (and the clients) into a Calagopus extension.

Only Docker is needed: Rust builds run inside `rust:1-slim-bookworm` (see `scripts/cargo.sh`).

## Layout

| Path | What |
|---|---|
| `crates/core` (`gate-routing-core`) | Pure logic with no I/O, shared with the future extension. It covers:<br>• the model and Lite route type<br>• graph validation (DAG, D12/D14, trust coverage)<br>• path computation and route rendering<br>• Gate config parsing<br>• the Cloudflare DNS planner (create, update, delete, adopt, convert, conflict)<br>• the import classifier |
| `crates/gate-client` | ConnectRPC/JSON client for `GetStatus`, `GetConfig` and `ApplyConfig`. |
| `crates/cloudflare` | Cloudflare v4 DNS records client: list by comment/name, CRUD, batch. |
| `crates/gatectl` | Controller CLI standing in for the extension's background task and admin API. |
| `crates/cf-mock` | In-memory fake of the Cloudflare endpoints used. It enforces CNAME exclusivity and all-or-nothing batches. |
| `crates/mctools` | Two lab tools:<br>• `mc-echo`, a fake Minecraft backend that reports the hostname and client IP it sees and honours PROXY v1/v2<br>• `mcping`, a status/login client that can prepend a PROXY v2 header |
| `lab/` | Compose lab, Gate bootstrap configs, panel seed, `gatectl.yaml`, plus the `lab.sh`, `e2e.sh` and `import-demo.sh` scripts. |

## gatectl

```
gatectl probe     # status, inbound mode (direct/proxy) and trusted proxies of every gateway
gatectl plan      # validate graph + hostnames, show per-gateway route diffs and the DNS plan
gatectl apply     # apply inner gateways first (ready-hop gating), then DNS; --watch N to loop
gatectl render GW # desired lite.routes of one gateway
gatectl import    # classify live routes into hostnames / static / blocked; --write FILE
gatectl pending   # servers without a hostname and the <uuid_short>.<zone> they would get
```

`gatectl.yaml` replaces the extension's tables: gateways, links, edge targets, zones and hostnames. Servers, nodes, locations and allocations are read from the Calagopus Postgres database, and nothing is written to it.

## Lab

```
lab/lab.sh build      # compile binaries into lab/.run/bin
lab/lab.sh up         # start panel (lab/panel) + lab, seed panel DB and operator edge DNS records
lab/e2e.sh            # full scenario with assertions (32 checks)
lab/import-demo.sh scan|commit   # import a hand-written legacy setup, then manage it
lab/lab.sh gatectl plan          # ad-hoc commands
lab/lab.sh ping 10.10.0.11:25565 --host survival.play.example.com --login
```

Topology:
- `player` connects to the ingress gateways `gw-in-1` (whose API sits behind Caddy with a bearer token) and `gw-in-2`. Both are direct-mode and forward over PROXY to the proxy-mode inner gateways `gw-fra-a` and `gw-fra-b`, which reach node `fra-1`.
- `gw-in-3` is a direct ingress that reaches node `ams-1` without any hop.
- Edge targets are `edge-eu` (gw-in-1, gw-in-2) and `edge-ams` (gw-in-3), as operator-managed A records in the mock zone.

The e2e scenario checks:
- **Routing:** the real player IP survives two hops; MOTDs don't mix; unknown hosts hit the catch-all; Forge handshakes still match.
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

The prototype findings (F1-F10) are listed in `docs/STUDY.md` §15.

## Not in the prototype (Phase 2, extension)

- Hostname lifecycle: the label at creation, the pending queue with its deadline, short-id generation, and `hostname_limit`.
- Admin and user UI and permissions.
- Event-driven kicks (model hooks): `gatectl` re-reads everything each run.
- Encrypted token storage: tokens come from environment variables.
- Real Cloudflare, and real TLS in front of the Gate APIs (the lab's Caddy uses plain HTTP).
