<img src="assets/icon.svg" width="64" height="64" alt="">

# Gate Routing for Calagopus

Give every Minecraft server on a [Calagopus](https://calagopus.com) panel its own hostname (`survival.play.example.com`) instead of an `ip:port`. Players connect through [Minekube Gate](https://gate.minekube.com) gateways in Lite mode, which route each connection by the hostname the player typed.

The panel extension:
- keeps the gateways' routes and the Cloudflare DNS records in step with the panel's servers;
- handles chains of gateways (an ingress forwarding over PROXY protocol to inner gateways near the nodes), so the player's real IP survives every hop;
- lets admins assign hostnames, or generates `<short id>.<zone>` after a grace period;
- shows users their server's addresses, read-only;
- leaves out servers that aren't Minecraft Java (Bedrock, other games, bots). It recognizes them from their egg, and admins can override that per egg or per server.

> **Status:** ready for a trial deployment. The design and its decisions are in [`docs/STUDY.md`](docs/STUDY.md), and what is still untested is in [Known limits](deploy/README.md#known-limits-of-the-trial-build).

## How it works

```
player ──▶ edge-eu.play.example.com (A records you manage)
             │
             ▼
     ingress Gate (Lite, direct) ──PROXY──▶ inner Gate (Lite, proxy mode) ──▶ node:port
             ▲                                    ▲
             └──────── routes applied by the panel extension ─────────────────┘

survival.play.example.com  CNAME  edge-eu.play.example.com   (DNS-only, created by the panel)
```

- **Hostnames:** each hostname belongs to a server and points (CNAME) at an *edge target*, the DNS name of one or more ingress gateways.
- **Routes:** for every gateway, the extension computes the path to the server's node, renders that gateway's `lite.routes` and applies them through Gate's API, inner gateways first.
- **Control channel:** the panel reaches each gateway's API over a Tailscale or Headscale tailnet, so gateways need no open API port. When the panel and the gateways share a private network, a LAN channel can be used instead: self-signed TLS, where each side trusts only the other's certificates. An HTTPS fallback (a Cloudflare Tunnel behind Access, or a public port) is used only when the primary path is down.
- **Observe before managing:** a gateway starts in *observe* mode, where the panel only shows what it would change. Switch it to *managed* when the diff looks right.
- **Safety nets:**
  - DNS records are tagged with the installation id, and records the panel didn't create are never touched.
  - Large removals are held back until an admin confirms them.

## Install on a panel

**Step-by-step guides are in [`INSTALL.md`](INSTALL.md):** starting from scratch, adding the extension to a panel and Gate gateways that already carry players (import, then take over one gateway at a time), and upgrading an earlier build. The summary is below.

You need:
- Calagopus **1.2.11 or newer** with the `:heavy` image, which compiles extensions;
- Gate **v0.83.4 or newer** on your gateway hosts;
- a tailnet (Tailscale, or self-hosted Headscale) joining the panel host and the gateways, or a private network they share;
- a Cloudflare zone;
- Docker on the machine where you build the archive.

1. **Get the extension archive:** download `dev_felix920506_gaterouting-<version>.c7s.zip` from the [latest release](https://github.com/felix920506/gate-calagopus-integration/releases/latest), or build it:

   ```sh
   git clone https://github.com/felix920506/gate-calagopus-integration
   cd gate-calagopus-integration
   scripts/package-extension.py   # -> dist/dev_felix920506_gaterouting.c7s.zip
   ```

   This needs only Python 3.11+, and the panel does the compiling. The archive is source, so the same file works on x64 and Arm64 panels; CI builds it into the panel on both on every push.
2. **Set up the gateway hosts** from [`deploy/gate/`](deploy/gate/), following [its guide](deploy/gate/README.md). There are templates for ingress and inner gateways. Gate's API has no authentication of its own, so a Caddy front checks a bearer token on every channel: the tailnet or a LAN (mutual TLS, set up with [`deploy/gate/lan-tls.sh`](deploy/gate/lan-tls.sh)), and optionally a Cloudflare Tunnel ([`deploy/cloudflare/gate-api-tunnel.sh`](deploy/cloudflare/gate-api-tunnel.sh) sets it up) or a public HTTPS port.
3. **Back up the panel database,** then upload the archive under **Admin → Extensions**. The panel compiles it in the background (a few minutes) and restarts onto the new binary.
4. **Configure** under Admin → Extensions → Gate Routing → Configure:
   1. settings and the Cloudflare token;
   2. gateways;
   3. links, edge targets and zones;
   4. import the existing routes, or start from scratch.
5. **Go live one gateway at a time** by switching it from observe to managed.

The full runbook, with rollback steps, monitoring and the Cloudflare token permissions, is in **[`deploy/README.md`](deploy/README.md)**. Read it before a production trial.

## Use

- **Admins:**
  - Assign hostnames on a server's admin page (**Hostnames** tab), or from the pending queue on the extension's page.
  - Each server may hold 1 hostname by default, and the limit can be raised per server.
- **Users** see their server's addresses and whether they are live on the server's **Hostnames** page.
- **Timing:** changes reach the gateways within seconds, and a background pass re-checks everything every 30 seconds.

## Without the panel: `gatectl`

`gatectl` runs the same reconcile logic from a YAML file. It reads servers from the Calagopus database but never writes to it. It is useful for trying the routing outside the panel:

```sh
scripts/cargo.sh build --release -p gatectl
gatectl -c gatectl.yaml plan               # show route and DNS diffs, write nothing
gatectl -c gatectl.yaml apply --watch 30   # apply, then keep reconciling
```

The other commands are `probe`, `render`, `import` and `pending`. An example config is [`lab/gatectl.yaml`](lab/gatectl.yaml).

## Development

All builds run in Docker, so no local Rust or Node toolchain is needed.

| Task | Command |
|---|---|
| Unit tests | `scripts/cargo.sh test --workspace` |
| Build gatectl and the lab tools | `lab/lab.sh build` |
| Start the lab: a panel, five Gate instances, a Cloudflare mock and fake backends | `lab/lab.sh up` |
| Install the extension in the lab panel (http://127.0.0.1:18000) | `lab/lab.sh ext` |
| Run the extension's end-to-end checks through its HTTP API | `lab/ext-e2e.sh` |
| Open every page in Chromium and take screenshots (run after `ext-e2e`) | `lab/ui-smoke.sh` |
| Run the gatectl end-to-end checks | `lab/e2e.sh` |
| Fast extension compile loop | `scripts/ext-dev-build.sh` |
| Install the archive into a fresh heavy-image container and build the panel with it, as the panel does on upload (what CI runs on x64 and Arm64) | `scripts/ext-build-check.sh` |
| Server transfers through the panel's real completion endpoint (run after `demo.sh`) | `lab/transfer-check.sh` |
| A real Calagopus Wings node: create, install, route, stop, exclude and delete a real Minecraft server (run after `ext-e2e`; downloads the server jar) | `lab/wings-check.sh` |
| The LAN channel on a Docker LAN, using the gateway kit from `deploy/gate` unchanged (run after `ext-e2e`) | `lab/lan-check.sh` |
| Click-through demo: a configured setup with demo accounts, exposed on `DEMO_BIND` for a browser and a Minecraft client | `DEMO_BIND=<ip> lab/demo.sh` (add `DEMO_CF_TOKEN_FILE` and `DEMO_CF_ZONE` for a real Cloudflare zone) |

**Releasing:** create the release in GitHub's web interface with a new tag such as `v1.2.0` (or `v1.2`, which becomes 1.2.0). The tag is the version: nothing in the repository needs bumping. Publishing the release runs CI on the tagged commit, which stamps that version into the package and attaches `dev_felix920506_gaterouting-1.2.0.c7s.zip` (the version in the name) and its `.sha256` to the release once the x64 and Arm64 builds pass (a few minutes). A tag that isn't a version fails at once and attaches nothing. To attach to a release that already exists, run the **Extension** workflow by hand (Actions → Extension → Run workflow) with its tag. Local builds are versioned `0.0.0-dev`, named without a version; `scripts/package-extension.py --version v1.2` stamps one and puts it in the name.

The repository layout, the lab topology and what each test checks are in [`PROTOTYPE.md`](PROTOTYPE.md).

## Documents

- [`docs/STUDY.md`](docs/STUDY.md): the design study, covering requirements, decisions D1–D18, findings and the outside review (§23).
- [`INSTALL.md`](INSTALL.md): the install guides (from scratch, onto an existing setup, upgrade).
- [`deploy/README.md`](deploy/README.md): the trial deployment runbook.
- [`PROTOTYPE.md`](PROTOTYPE.md): the code layout, the lab and the test coverage.
