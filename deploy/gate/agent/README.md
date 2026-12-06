# gate-agent

gate-agent is a small daemon that sits next to a [Gate](https://gate.minekube.com)
proxy in Lite mode. It lets the Calagopus panel's Gate Routing extension
change that Gate's routes. When the panel asks, it replaces the
`config.lite.routes` list in Gate's config file and leaves every other line
as you wrote it, including comments and key order. Gate's auto config reload
picks the change up, usually within a second. Players stay connected.

```
ghcr.io/felix920506/gate-agent:latest
```

The image is Alpine with Python and PyYAML, for `linux/amd64` and
`linux/arm64`. It is built from this directory by the
[gate-agent image](../../.github/workflows/gate-agent.yml) workflow.

- [What it does](#what-it-does)
- [Image tags](#image-tags)
- [Set it up next to Gate](#set-it-up-next-to-gate)
- [Settings](#settings)
- [Check it](#check-it)
- [Update it](#update-it)
- [Move a gateway from Caddy to gate-agent](#move-a-gateway-from-caddy-to-gate-agent)
- [Build it yourself](#build-it-yourself)

## What it does

```
 players ──► :25565  Gate (Lite mode) ◄── reloads config.yml when it changes
                      │                          ▲
                      └─ API 127.0.0.1:8080      │ replaces config.lite.routes only
                               ▲ (read only)     │
 panel ──► channel ──► gate-agent ───────────────┘
                      checks the source address and the bearer token
```

- **Edits one list.** It finds `config.lite.routes` in the file and replaces
  that text. It then parses the result to check that nothing else changed.
  The write is atomic and keeps the file's owner and mode. It refuses, and
  writes nothing, if:
  - the file has no `config.lite.routes` list;
  - the list uses YAML anchors;
  - the file holds several YAML documents;
  - the file has changed since the panel read it (the panel then reads it
    again).
- **Never writes through Gate's API.** When Gate's API is on (loopback only),
  the agent reads it to report Gate's version and to confirm that Gate loaded
  the new routes. Gate can therefore mount its config read-only, and never
  rewrites the file in expanded form.
- **Two channels.** The token is required on both.

  | Channel | Listens on | Who may connect |
  |---|---|---|
  | Tailnet | plain HTTP on `:8444` | tailnet source addresses only; WireGuard encrypts the traffic |
  | LAN | mutual TLS on `:8446` | the panel's LAN addresses only, presenting a client certificate the gateway trusts |

  A connection from any other address is closed before anything is read.
- **Shares the host with other proxies.** It opens only the ports you give it.

The panel tells gate-agent and the older Caddy + Gate API setup apart by
itself, so a panel can manage gateways of both kinds at once.

## Image tags

Each tag has `linux/amd64` and `linux/arm64` images.

| Tag | What it is |
|---|---|
| `latest` | The newest release |
| `v0.3`, `v0.3.2`, … | One release, named as its Git tag. Use one of these to keep a gateway on a known version. |
| `latest-dev` | The newest commit on `main`. For testing only. |
| `dev-<commit>` | One commit on `main`, by its short hash |

The panel needs the extension at **v0.3 or newer** to use gate-agent. Older
builds only talk to Gate's API.

## Set it up next to Gate

**Gate's side.** Gate must already run, or be about to run, with:

- **Lite mode:** `config.lite.enabled: true`, with a `config.lite.routes`
  list. The list may be empty (`routes: []`).
- **Auto config reload**, which is on by default. Gate logs
  `auto config reload enabled` at start.
- **Gate's API on loopback.** This is recommended, not required:

  ```yaml
  api:
    enabled: true
    bind: 127.0.0.1:8080
  ```

  Never expose port 8080: Gate's API has no authentication. Turning the API on
  in a running Gate needs one Gate restart, which drops its players. Until
  then, run the agent with `GATE_API=` (empty). It edits the file the same
  way, but the panel can't see Gate's version or confirm that Gate loaded the
  change.

A **new gateway host** uses the whole kit in [`deploy/gate`](..). Its
`compose.yml` already runs this image next to Gate; follow
[the gateway guide](../README.md). The steps below are for a **Gate that is
already running**. Gate is not restarted.

1. **Token.** In the directory of Gate's compose file (or any directory),
   create `.env` with `chmod 600`:

   ```sh
   # openssl rand -hex 32; enter the same value in the panel's API token field
   GATE_API_TOKEN=<64 hex characters>
   ```

   For the LAN channel, add the two `LAN_` lines from [Settings](#settings).
   Create the certificates with [`lan-tls.sh`](../lan-tls.sh); see
   [the gateway guide](../README.md#lan-mutual-tls).
2. **Run the agent.** It needs host networking, and the directory that holds
   Gate's config file mounted read-write.
   - **Gate runs from a compose file:** add the service to that file, next to
     Gate's:

     ```yaml
     services:
       gate:                       # your existing service, unchanged
         # ...

       agent:
         image: ghcr.io/felix920506/gate-agent:latest
         network_mode: host        # sees the tailnet / LAN interface, and Gate's API on 127.0.0.1
         env_file: .env
         volumes:
           - ./gate:/etc/gate      # the same directory Gate reads its config from
           - ./lan:/etc/gate-agent/lan:ro   # LAN channel only
         restart: unless-stopped
     ```

     ```sh
     docker compose up -d agent    # starts the agent only; Gate is not recreated
     ```

   - **Plain `docker run`:**

     ```sh
     docker run -d --name gate-agent --restart unless-stopped --network host \
       --env-file .env \
       -v /path/to/gate/config/dir:/etc/gate \
       -v "$PWD/lan:/etc/gate-agent/lan:ro" \
       ghcr.io/felix920506/gate-agent:latest
     ```

   If Gate's config file isn't called `config.yml`, set
   `GATE_CONFIG=/etc/gate/<name>`.
3. **Firewall.** Allow `8444/tcp` on the tailnet interface or `8446/tcp` from
   the panel's LAN address, and nothing else. See
   [`nftables.conf`](../nftables.conf). Merge its lines into your rules
   rather than loading the file as it is, because its input chain drops
   everything it doesn't list.
4. **Register the gateway in the panel.** Go to **Gateways → Add**, with the
   API URL `http://<tailnet ip>:8444` or `https://<LAN address>:8446` and the
   token. The Gateways tab then shows "gate-agent (edits config.yml)" under
   the URL.
5. **Later, at Gate's next restart:** mount Gate's config directory read-only
   (`./gate:/etc/gate:ro`). Only the agent needs to write it.

## Settings

All settings are environment variables, usually from `.env`.

| Variable | Default | Meaning |
|---|---|---|
| `GATE_API_TOKEN` | required | Bearer token the panel sends, at least 16 characters. Generate one with `openssl rand -hex 32`. |
| `GATE_CONFIG` | `/etc/gate/config.yml` | Gate's config file, inside the container |
| `GATE_API` | `http://127.0.0.1:8080` | Gate's API, read only. Set it empty when Gate's API is off. |
| `TAILNET_LISTEN` | `0.0.0.0:8444` | Tailnet channel (plain HTTP). Set it empty to turn the channel off. |
| `TAILNET_IPS` | `100.64.0.0/10 fd7a:115c:a1e0::/48` | Sources allowed on the tailnet channel: Tailscale's and Headscale's ranges |
| `LAN_LISTEN` | off | LAN channel (mutual TLS), for example `0.0.0.0:8446` |
| `LAN_PANEL_IPS` | none | The panel's LAN addresses, as CIDRs separated by spaces. Required with `LAN_LISTEN`. |
| `LAN_DIR` | `/etc/gate-agent/lan` | `gateway.crt`, `gateway.key` and `panel-clients.pem`, as written by `lan-tls.sh` |

| Mount | Why |
|---|---|
| Gate's config directory → `/etc/gate` (read-write) | The agent writes a temporary file next to the config, then renames it over the config. It mounts the directory rather than the file because a renamed-over file wouldn't be seen through a single-file bind mount. |
| `lan/` → `/etc/gate-agent/lan` (read-only) | LAN channel only. Changes are picked up on the next connection, without a restart. |

The container runs as root so that it can keep the config file's owner when
it replaces the file. It writes nothing outside the config directory.

## Check it

```sh
docker logs gate-agent             # or: docker compose logs agent
```

At start it logs the file it edits and the channels it listens on. It also
logs a warning if the LAN certificates are missing; LAN connections are
refused until they appear. To check access from the panel host:

```sh
curl -s -o /dev/null -w '%{http_code}\n' http://<tailnet ip>:8444/v1/status   # 401: no token
curl -s http://<tailnet ip>:8444/v1/status -H "Authorization: Bearer $T"      # {"agent": "gate-agent", ...}
```

From anywhere else, the connection should time out (blocked by the firewall)
or be closed. It must never answer 200.

## Update it

```sh
docker compose pull agent && docker compose up -d agent
# or, with docker run: docker pull, then remove and re-create the container
```

Updating the agent never touches Gate or its players. To stay on one
version, use a release tag such as `:v0.3` instead of `:latest`.

## Move a gateway from Caddy to gate-agent

Builds before v0.3 put Caddy in front of Gate's API, and the panel changed
routes through Gate's `ApplyConfig`. gate-agent takes Caddy's place and keeps:

- the same ports, `:8444` and `:8446`;
- the same token;
- the same LAN certificates in `lan/`.

The panel's API URL stays the same and Gate keeps running. The panel's next
pass finds the agent by itself.

**Before you start:**

- The panel runs the extension at **v0.3 or newer** (see
  [INSTALL C](../../INSTALL.md#c-upgrade-an-earlier-build)). Older panels
  can't talk to gate-agent.
- The gateway is reached over the tailnet or a LAN, not a Cloudflare Tunnel
  or public HTTPS. Those channels were removed in v0.3.

The steps below assume the old kit's layout in `/opt/gate`:

- `compose.yml` with services `gate` and `caddy`;
- `Caddyfile`;
- `enabled/`;
- `lan/`;
- `.env`;
- `gate/`.

Do one gateway at a time.

1. **Pull the image**, so that the swap itself is quick:

   ```sh
   cd /opt/gate
   docker pull ghcr.io/felix920506/gate-agent:latest
   ```

2. **Check that Gate accepts its config file as it is.** The panel's
   **Write applied routes to the config files** setting is on by default. With
   it on, Gate rewrote `gate/config.yml` with every default spelled out,
   including some that need a restart, such as the MOTD. A Gate still running
   from your original file refuses to reload that rewritten file. It would
   refuse every edit gate-agent makes to it too, so fix this first.

   ```sh
   # Gate's log since it last started
   since=$(docker inspect -f '{{.State.StartedAt}}' "$(docker compose ps -q gate)")
   docker compose logs --since "$since" gate | grep -E 'config persisted to disk|config reload(ed| rejected)' | tail -1
   ```

   - **No output, or `config reloaded`:** Gate accepts the file. Go on to
     step 3.
   - **`config persisted to disk` or `config reload rejected`:** Gate has
     rewritten the file since it started, and refuses it. Note that Gate
     logs a refusal only once. Replace the file with a short one that holds
     the same routes. Start from your original `config.yml` (the old kit
     said to keep a copy). If you don't have it, use the kit's
     [`ingress.yml`](../ingress.yml) or [`inner.yml`](../inner.yml) with your
     settings. `copy-routes` carries the current routes over the way the
     panel's edits do.

     ```sh
     cp gate/config.yml gate/config.expanded.yml         # keep the rewritten file
     cp /path/to/your/original/config.yml gate/config.short.yml
     docker run --rm -v "$PWD/gate:/etc/gate" ghcr.io/felix920506/gate-agent:latest \
       copy-routes /etc/gate/config.yml /etc/gate/config.short.yml
     mv gate/config.short.yml gate/config.yml           # Gate reloads it
     sleep 2; docker compose logs --tail 2 gate
     ```

     - **`config reloaded`:** Gate now runs from the short file. Its routes
       are the same as before, so players notice nothing.
     - **`config reload rejected`:** the short file's other settings differ
       from the ones Gate was started with. Players aren't affected; the
       routes are the same.
       Either put back the settings that differ, or carry on and restart Gate
       in your next maintenance window, as in step 9. Until Gate restarts,
       the panel reports each route change as "Gate did not load them".

3. **Keep the old compose file**, so you can go back:

   ```sh
   cp compose.yml compose.caddy.yml
   ```

4. **Edit `compose.yml`.**
   - Delete the `caddy:` service and the top-level `volumes:` block
     (`caddy-data`, `caddy-config`).
   - Add the agent.
   - Leave the `gate:` service as it is for now.

   ```yaml
   services:
     gate:
       # unchanged
       # ...

     agent:
       image: ghcr.io/felix920506/gate-agent:latest
       network_mode: host
       env_file: .env
       volumes:
         - ./gate:/etc/gate
         - ./lan:/etc/gate-agent/lan:ro
       restart: unless-stopped
   ```

5. **Port the settings in `.env`.**
   - `GATE_API_TOKEN` stays as it is.
   - If `enabled/lan-https.caddy` exists, the gateway used the LAN channel:
     add `LAN_LISTEN=0.0.0.0:8446`. `LAN_PANEL_IPS` is already set.
   - If you only used the LAN and want `:8444` closed, also add
     `TAILNET_LISTEN=`. Caddy served `:8444` too, so leaving it on changes
     nothing.

   Firewall rules don't change. The ports are the same.

6. **Swap Caddy for the agent.** `--remove-orphans` stops Caddy, which is no
   longer in the file, so the agent can bind its ports. Gate isn't recreated
   because its service didn't change.

   ```sh
   docker compose up -d --remove-orphans agent
   docker compose logs agent        # listens on :8444 (and :8446), edits /etc/gate/config.yml
   ```

   The panel can't reach the gateway for the few seconds in between. Gate
   keeps routing players meanwhile.

7. **Probe.** In the panel, run **Gateways → Probe** on this gateway. It
   should report no error, with "gate-agent (edits config.yml)" under the URL.
   - The next change the panel makes goes through the agent.
   - In Overview, the warning "Gate is not running the routes in its config
     file" means Gate is refusing its file (see step 2).
   - A "config file" error means the agent couldn't find a plain
     `config.lite.routes` list, for example because of YAML anchors. It wrote
     nothing. Fix the file; the next pass retries.

8. **Clean up**, once the gateway works. Caddy's files and volumes are no
   longer used:

   ```sh
   rm -f Caddyfile lan-https.caddy compose.caddy.yml gate/config.expanded.yml && rm -rf enabled
   docker volume rm "$(basename "$PWD")_caddy-data" "$(basename "$PWD")_caddy-config"
   ```

   The old `lan-tls.sh` keeps working; it skips the Caddy reload when Caddy
   isn't running. The [current one](../lan-tls.sh) has updated help text.

9. **At Gate's next restart,** in a maintenance window, because this drops
   players: mount Gate's config read-only. Under `gate:`, change
   `./gate:/etc/gate` to `./gate:/etc/gate:ro`, then:

   ```sh
   docker compose up -d gate
   ```

   Gate then runs from the file the agent edits, so every later edit reloads.

**Going back** (before step 8): this brings Caddy back and removes the agent.
The panel switches back to Gate's API by itself.

```sh
docker compose -f compose.caddy.yml up -d --remove-orphans
```

## Build it yourself

```sh
docker build -t gate-agent deploy/gate/agent
```

In a compose file, replace `image: ghcr.io/felix920506/gate-agent:latest`
with `build: ./agent` and copy this directory there.

The image also carries one helper command:

```sh
docker run --rm -v "$PWD/gate:/etc/gate" ghcr.io/felix920506/gate-agent:latest \
  copy-routes /etc/gate/SRC.yml /etc/gate/DEST.yml
```

It puts SRC's `config.lite.routes` list into DEST in place, with the same
checks as the panel's edits. See [step 2](#move-a-gateway-from-caddy-to-gate-agent)
of the migration.

Without Docker, the agent is a single file, `gate-agent.py`. It needs
Python 3.10+ and PyYAML. Run it with the settings above in its environment,
for example from a systemd unit. It must be able to write Gate's config
directory.

To run the tests:

```sh
python3 -m unittest discover -s deploy/gate/agent
```
