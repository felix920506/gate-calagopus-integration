<img src="assets/icon.svg" width="64" height="64" alt="">

# Gate Routing for Calagopus

Give every Minecraft server on a [Calagopus](https://calagopus.com) panel its own hostname (`survival.play.example.com`) instead of an `ip:port`. Players connect through [Minekube Gate](https://gate.minekube.com) gateways in Lite mode, which route each connection by the hostname the player typed.

The panel extension:
- keeps the gateways' routes and the Cloudflare DNS records in step with the panel's servers;
- handles chains of gateways (an ingress forwarding over PROXY protocol to inner gateways near the nodes), so the player's real IP survives every hop;
- lets admins assign hostnames, or generates `<short id>.<zone>` after a grace period;
- shows users their server's addresses, read-only;
- leaves out servers that aren't Minecraft Java (Bedrock, other games, bots). It recognizes them from their egg, and admins can override that per egg or per server.

> **Status:** ready for a trial deployment. The design and its decisions are in [`docs/STUDY.md`](docs/STUDY.md), and the known limits in [`deploy/README.md`](deploy/README.md#known-limits-of-the-trial-build).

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
- **Routes:** for every gateway, the extension computes the path to the server's node, renders that gateway's `lite.routes` and hands them to the gateway's gate-agent, inner gateways first. gate-agent writes them into Gate's config file and waits until Gate has loaded them.
- **Control channel:** the panel reaches each gateway's gate-agent over a Tailscale or Headscale tailnet, so gateways need no port open to the internet. When the panel and the gateways share a private network, a LAN channel can be used instead: self-signed TLS, where each side trusts only the other's certificates.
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
2. **Set up the gateway hosts** from [`deploy/gate/`](deploy/gate/), following [its guide](deploy/gate/README.md). There are templates for ingress and inner gateways. Next to Gate runs **gate-agent**, a small Python daemon that edits only `lite.routes` in Gate's config file, in place, and lets Gate's auto reload pick the change up; the rest of the file stays as you wrote it. It checks a bearer token on either channel: the tailnet or a LAN (mutual TLS, set up with [`deploy/gate/lan-tls.sh`](deploy/gate/lan-tls.sh)). Gateways still on the earlier kit (Caddy in front of Gate's API) keep working: the panel detects which one answers.
3. **Back up the panel database,** then upload the archive under **Admin → Extensions**. The panel compiles it in the background (a few minutes) and restarts onto the new binary.
4. **Configure** under Admin → Extensions → Gate Routing → Configure:
   1. settings and the Cloudflare token;
   2. gateways;
   3. links, edge targets and zones;
   4. import the existing routes, or start from scratch.
5. **Go live one gateway at a time** by switching it from observe to managed.

Safety nets, rollback steps, monitoring and the Cloudflare token permissions are in **[`deploy/README.md`](deploy/README.md)**. Read it before a production trial.

## Use

- **Admins:**
  - Assign hostnames on a server's admin page (**Hostnames** tab), or from the pending queue on the extension's page.
  - Each server may hold 1 hostname by default, and the limit can be raised per server.
- **Users** see their server's addresses and whether they are live on the server's **Hostnames** page.
- **Timing:** changes reach the gateways within seconds, and a background pass re-checks everything every 30 seconds.

## Development

All builds and tests run in Docker. Unit tests: `scripts/cargo.sh test --workspace`. The lab (a real panel, five Gate instances and a Cloudflare mock), the end-to-end checks, the repository layout and how releases are made are in [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md).

## Documents

- [`INSTALL.md`](INSTALL.md): the install guides (from scratch, onto an existing setup, upgrade).
- [`deploy/gate/README.md`](deploy/gate/README.md): setting up a gateway host.
- [`deploy/README.md`](deploy/README.md): operating it: safety nets, rollback, monitoring, known limits.
- [`docs/STUDY.md`](docs/STUDY.md): the design, with decisions D1–D18.
- [`docs/FINDINGS.md`](docs/FINDINGS.md): dated findings, the outside review (§23) and scope changes (§24).
- [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md): the code layout, the lab and the tests.
