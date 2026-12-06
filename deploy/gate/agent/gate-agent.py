#!/usr/bin/env python3
"""gate-agent: lets the Calagopus panel change one gateway's Lite routes.

It runs next to Gate and edits `config.lite.routes` in Gate's config file in
place, leaving every other line (comments, order, formatting) as it was.
Gate's auto config reload picks the change up. Gate's own API is only read
(on loopback) to report its version and the routes it actually loaded; the
agent never calls ApplyConfig, so Gate never rewrites the file.

Every request needs `Authorization: Bearer $GATE_API_TOKEN`, and comes in on
one of two channels:

  tailnet  plain HTTP on TAILNET_LISTEN (default 0.0.0.0:8444), only from
           TAILNET_IPS (default: Tailscale's ranges). WireGuard encrypts.
  LAN      mutual TLS on LAN_LISTEN (off unless set, e.g. 0.0.0.0:8446), only
           from LAN_PANEL_IPS. The client must present a certificate listed
           in $LAN_DIR/panel-clients.pem; the agent serves
           $LAN_DIR/gateway.crt. Files written by lan-tls.sh are picked up on
           the next connection, no restart needed.

API (JSON):
  GET /v1/status   the agent, and Gate's GetStatus
  GET /v1/config   {payload: the file, version: its sha256, effective: what
                   Gate runs (Gate's GetConfig payload) or null}
  PUT /v1/routes   {routes: [...], ifMatch: <version>} replaces
                   config.lite.routes; 409 when the file changed meanwhile

`gate-agent copy-routes SRC DEST` puts SRC's config.lite.routes into DEST,
in place, and exits: for replacing a config file Gate rewrote in expanded
form with a short one (see README.md, "Move a gateway from Caddy").

Needs Python 3.10+ and PyYAML. Settings come from the environment:
  GATE_API_TOKEN   required
  GATE_CONFIG      /etc/gate/config.yml
  GATE_API         http://127.0.0.1:8080 (Gate's API, read only); empty to not ask Gate
  TAILNET_LISTEN   0.0.0.0:8444; empty turns the tailnet channel off
  TAILNET_IPS      100.64.0.0/10 fd7a:115c:a1e0::/48
  LAN_LISTEN       empty (off)
  LAN_PANEL_IPS    the panel's LAN address(es), CIDRs separated by spaces
  LAN_DIR          /etc/gate-agent/lan
"""

import copy
import hashlib
import hmac
import ipaddress
import json
import os
import signal
import socket
import ssl
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import yaml

AGENT = "gate-agent"
VERSION = "1"
MAX_BODY = 8 * 1024 * 1024
SERVICE = "minekube.gate.v1.GateService"


def log(msg):
    print(f"{time.strftime('%Y-%m-%dT%H:%M:%S')} {msg}", file=sys.stderr, flush=True)


# --- editing config.lite.routes in place ------------------------------------


class Unsupported(Exception):
    """The file's layout is not one the agent edits safely."""


def _child(node, key, parent):
    path = f"{parent}.{key}" if parent else key
    if not isinstance(node, yaml.MappingNode) or node.flow_style:
        raise Unsupported(f"{parent or 'the file'} is not a block mapping")
    found = [(k, v) for k, v in node.value if isinstance(k, yaml.ScalarNode) and k.value == key]
    if not found:
        raise Unsupported(f"{path} is missing")
    if len(found) > 1:
        raise Unsupported(f"{path} appears more than once")
    return found[0]


def routes_node(root):
    """The key and value nodes of config.lite.routes."""
    if root is None:
        raise Unsupported("the config file is empty")
    _, cfg = _child(root, "config", None)
    _, lite = _child(cfg, "lite", "config")
    return _child(lite, "routes", "config.lite")


def _last_end(node):
    """Where the text of `node` ends, without the comments and blank lines
    that follow it (a block collection's own end mark includes them)."""
    while isinstance(node, (yaml.SequenceNode, yaml.MappingNode)) and node.value and not node.flow_style:
        last = node.value[-1]
        node = last[1] if isinstance(node, yaml.MappingNode) else last
    return node.end_mark.index


class _Dumper(yaml.SafeDumper):
    # indent nested lists under their key, as Gate's own examples do
    def increase_indent(self, flow=False, indentless=False):
        return super().increase_indent(flow, False)


def _str(dumper, s):
    # a multi-line text (a fallback MOTD) as a literal block, as Gate writes it
    style = "|" if "\n" in s and not s.endswith((" ", "\n")) else None
    return dumper.represent_scalar("tag:yaml.org,2002:str", s, style=style)


_Dumper.add_representer(str, _str)


def render_routes(routes, indent, nl):
    """The routes as a block sequence; lines after the first are indented."""
    text = yaml.dump(routes, Dumper=_Dumper, default_flow_style=False, sort_keys=False,
                     allow_unicode=True, width=1 << 16)
    lines = text.rstrip("\n").split("\n")
    return lines[0] + "".join(nl + (" " * indent + l if l else "") for l in lines[1:])


def splice_routes(text, routes):
    """`text` with config.lite.routes replaced by `routes`, every other byte
    kept. Raises Unsupported when that can't be done (and verified)."""
    try:
        root = yaml.compose(text, Loader=yaml.SafeLoader)
    except yaml.YAMLError as e:
        raise Unsupported(f"the config file is not valid YAML: {e}") from None
    key, node = routes_node(root)
    nl = "\r\n" if "\r\n" in text else "\n"

    if isinstance(node, yaml.SequenceNode) and not node.flow_style and node.value:
        # block list: replace from its first "-" to the end of its last line;
        # comments above the first item stay
        start, indent = node.start_mark.index, node.start_mark.column
        if text[start] != "-":
            raise Unsupported("config.lite.routes does not start with '-'")
        new = render_routes(routes, indent, nl)
    elif isinstance(node, yaml.SequenceNode) or (isinstance(node, yaml.ScalarNode) and node.tag.endswith(":null")):
        # `routes: []`, `routes: [{...}]` or `routes:` (empty): the value
        # becomes a block list on the following lines
        start = text.index(":", key.end_mark.index)
        indent = key.start_mark.column + 2
        new = ":" + nl + " " * indent + render_routes(routes, indent, nl)
    else:
        raise Unsupported("config.lite.routes is not a list")

    end = max(_last_end(node), start + 1)
    while end > start and text[end - 1] in " \t\r\n":
        end -= 1
    line_end = text.find("\n", end)
    end = len(text) if line_end < 0 else line_end
    if end > start and text[end - 1] == "\r":
        end -= 1
    out = text[:start] + new + text[end:]

    # the only change must be the routes
    want = copy.deepcopy(yaml.safe_load(text))
    want["config"]["lite"]["routes"] = routes
    try:
        got = yaml.safe_load(out)
    except yaml.YAMLError as e:
        raise Unsupported(f"the edited file would not parse ({e}); nothing was written") from None
    if got != want:
        raise Unsupported("editing config.lite.routes in place would change more than the routes "
                          "(anchors or an unusual layout?); nothing was written")
    return out


# --- the config file ---------------------------------------------------------


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def read_file(path):
    with open(path, "rb") as f:
        return f.read()


def write_atomic(path, data):
    """Replaces the file in one step, so Gate never reads half of it."""
    path = os.path.realpath(path)
    st = os.stat(path)
    d = os.path.dirname(path)
    fd, tmp = tempfile.mkstemp(prefix=".config.", suffix=".tmp", dir=d)
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data)
            f.flush()
            os.fchmod(f.fileno(), st.st_mode & 0o7777)
            try:
                os.fchown(f.fileno(), st.st_uid, st.st_gid)
            except PermissionError:
                pass
            os.fsync(f.fileno())
        os.replace(tmp, path)
    except BaseException:
        try:
            os.unlink(tmp)
        except FileNotFoundError:
            pass
        raise
    try:
        dfd = os.open(d, os.O_RDONLY)
        try:
            os.fsync(dfd)
        finally:
            os.close(dfd)
    except OSError:
        pass


# --- Gate's API, read only ---------------------------------------------------


def gate_call(base, rpc):
    req = urllib.request.Request(f"{base}/{SERVICE}/{rpc}", data=b"{}", method="POST",
                                 headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=4) as r:
        return json.loads(r.read())


def gate_read(base, rpc):
    """(result, error): Gate's answer, or why there is none."""
    if not base:
        return None, None
    try:
        return gate_call(base, rpc), None
    except urllib.error.HTTPError as e:
        return None, f"Gate's API ({base}) answered HTTP {e.code} to {rpc}"
    except (OSError, ValueError) as e:
        return None, f"Gate's API ({base}) is not answering ({e}); is Gate running?"


# --- HTTP --------------------------------------------------------------------


class Settings:
    def __init__(self, env):
        self.token = env.get("GATE_API_TOKEN", "").strip()
        self.config = env.get("GATE_CONFIG", "/etc/gate/config.yml")
        self.gate_api = env.get("GATE_API", "http://127.0.0.1:8080").strip().rstrip("/")
        self.tailnet_listen = env.get("TAILNET_LISTEN", "0.0.0.0:8444").strip()
        self.tailnet_ips = nets(env.get("TAILNET_IPS", "100.64.0.0/10 fd7a:115c:a1e0::/48"))
        self.lan_listen = env.get("LAN_LISTEN", "").strip()
        self.lan_ips = nets(env.get("LAN_PANEL_IPS", ""))
        self.lan_dir = env.get("LAN_DIR", "/etc/gate-agent/lan")


def nets(s):
    out = []
    for part in s.replace(",", " ").split():
        try:
            out.append(ipaddress.ip_network(part, strict=False))
        except ValueError:
            sys.exit(f"not an IP address or CIDR: {part}")
    return out


def listen_addr(s):
    host, sep, port = s.rpartition(":")
    if not sep or not port.isdigit():
        sys.exit(f"listen address must be host:port, got {s!r}")
    return host.strip("[]") or "0.0.0.0", int(port)


class LanTls:
    """The LAN channel's TLS context, rebuilt when lan-tls.sh changes a file."""

    def __init__(self, d):
        self.files = [os.path.join(d, n) for n in ("gateway.crt", "gateway.key", "panel-clients.pem")]
        self.stamp = None
        self.ctx = None

    def context(self):
        stamp = []
        for f in self.files:
            try:
                st = os.stat(f)
                stamp.append((st.st_mtime_ns, st.st_size, st.st_ino))
            except FileNotFoundError:
                stamp.append(None)
        if stamp != self.stamp:
            crt, key, clients = self.files
            ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            ctx.minimum_version = ssl.TLSVersion.TLSv1_2
            ctx.load_cert_chain(crt, key)
            ctx.verify_mode = ssl.CERT_REQUIRED
            # the trusted panel certificates are self-signed leaves, not CAs:
            # a certificate that is itself in the list is enough
            ctx.verify_flags |= ssl.VERIFY_X509_PARTIAL_CHAIN
            try:
                ctx.load_verify_locations(cafile=clients)
            except (ssl.SSLError, FileNotFoundError):
                log(f"lan: no trusted panel certificate in {clients}; every client is refused")
            self.ctx, self.stamp = ctx, stamp
        return self.ctx


class Server(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, addr, name, allowed, agent, tls=None):
        self.address_family = socket.AF_INET6 if ":" in addr[0] else socket.AF_INET
        self.channel, self.allowed, self.agent, self.tls = name, allowed, agent, tls
        super().__init__(addr, Handler)

    def verify_request(self, request, client_address):
        # before TLS or HTTP: anyone else gets a closed connection
        ip = ipaddress.ip_address(client_address[0].split("%")[0])
        if getattr(ip, "ipv4_mapped", None):
            ip = ip.ipv4_mapped
        if any(ip in n for n in self.allowed):
            return True
        log(f"{self.channel}: refused {ip} (not an allowed source address)")
        return False

    def handle_error(self, request, client_address):
        log(f"{self.channel}: {client_address[0]}: {sys.exc_info()[1]!r}")

    def process_request(self, request, client_address):
        request.settimeout(30)
        if self.tls:
            try:
                request = self.tls.context().wrap_socket(request, server_side=True, do_handshake_on_connect=False)
            except (OSError, ssl.SSLError) as e:
                log(f"{self.channel}: no TLS certificate to serve ({e}); run lan-tls.sh init")
                self.shutdown_request(request)
                return
        super().process_request(request, client_address)


class Handler(BaseHTTPRequestHandler):
    server_version = AGENT
    sys_version = ""
    protocol_version = "HTTP/1.1"

    def handle(self):
        try:
            if self.server.tls:
                self.request.do_handshake()
            super().handle()
        except (OSError, ssl.SSLError) as e:
            log(f"{self.server.channel}: {self.client_address[0]}: {e}")

    def log_message(self, fmt, *args):
        pass

    def reply(self, status, obj):
        body = json.dumps(obj).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
        if status >= 400 or self.command != "GET":
            log(f"{self.server.channel}: {self.client_address[0]} {self.command} {self.path} -> {status}")

    def error(self, status, code, message):
        self.reply(status, {"code": code, "message": message})

    def authorized(self):
        want = f"Bearer {self.server.agent.token}".encode()
        got = self.headers.get("Authorization", "").encode()
        if hmac.compare_digest(got, want):
            return True
        self.error(401, "unauthenticated", "missing or wrong bearer token")
        return False

    def do_GET(self):
        if not self.authorized():
            return
        a = self.server.agent
        if self.path == "/v1/status":
            gate, err = gate_read(a.gate_api, "GetStatus")
            self.reply(200, {"agent": AGENT, "version": VERSION, "config": a.config,
                             "gate_api": a.gate_api or None, "gate": gate, "gate_error": err})
        elif self.path == "/v1/config":
            try:
                data = read_file(a.config)
            except OSError as e:
                return self.error(500, "internal", f"cannot read {a.config}: {e}")
            snap, err = gate_read(a.gate_api, "GetConfig")
            self.reply(200, {"payload": data.decode("utf-8", "replace"), "version": sha256(data),
                             "effective": (snap or {}).get("payload"), "gate_error": err})
        else:
            self.error(404, "not_found", "no such endpoint")

    def do_PUT(self):
        if not self.authorized():
            return
        if self.path != "/v1/routes":
            return self.error(404, "not_found", "no such endpoint")
        try:
            n = int(self.headers.get("Content-Length", ""))
        except ValueError:
            return self.error(411, "invalid_argument", "Content-Length required")
        if n > MAX_BODY:
            return self.error(413, "invalid_argument", "request too large")
        try:
            req = json.loads(self.rfile.read(n))
            routes, if_match = req["routes"], req["ifMatch"]
            if not isinstance(routes, list) or not routes or not all(isinstance(r, dict) for r in routes):
                raise ValueError("routes must be a non-empty list of objects")
            if not isinstance(if_match, str):
                raise ValueError("ifMatch must be a string")
        except (ValueError, KeyError, TypeError) as e:
            return self.error(400, "invalid_argument", f"bad request: {e}")
        self.server.agent.put_routes(self, routes, if_match)


class Agent:
    def __init__(self, s):
        self.token, self.config, self.gate_api = s.token, s.config, s.gate_api
        self.lock = threading.Lock()

    def put_routes(self, h, routes, if_match):
        with self.lock:
            try:
                data = read_file(self.config)
            except OSError as e:
                return h.error(500, "internal", f"cannot read {self.config}: {e}")
            if not hmac.compare_digest(sha256(data), if_match):
                return h.error(409, "aborted", "version does not match: the config file changed since it was read")
            try:
                text = data.decode("utf-8")
                out = splice_routes(text, routes).encode("utf-8")
            except UnicodeDecodeError:
                return h.error(422, "config_file", "the config file is not UTF-8")
            except Unsupported as e:
                return h.error(422, "config_file", str(e))
            changed = out != data
            if changed:
                try:
                    write_atomic(self.config, out)
                except OSError as e:
                    return h.error(500, "internal", f"cannot write {self.config}: {e}")
                log(f"routes: wrote {len(routes)} route(s) to {self.config}")
            h.reply(200, {"version": sha256(out), "changed": changed, "gate_api": bool(self.gate_api)})


def copy_routes(src, dest):
    """`gate-agent copy-routes SRC DEST`: puts SRC's config.lite.routes into
    DEST, in place, the way the panel's edits do. For moving off a config
    file that Gate rewrote in expanded form: DEST is the short file."""
    try:
        text = read_file(src).decode("utf-8")
        routes_node(yaml.compose(text, Loader=yaml.SafeLoader))
        routes = yaml.safe_load(text)["config"]["lite"]["routes"] or []
        if not isinstance(routes, list):
            raise Unsupported("config.lite.routes is not a list")
        out = splice_routes(read_file(dest).decode("utf-8"), routes)
    except (OSError, UnicodeDecodeError, yaml.YAMLError, Unsupported) as e:
        sys.exit(f"copy-routes: {e}")
    write_atomic(dest, out.encode("utf-8"))
    print(f"{dest}: config.lite.routes now holds the {len(routes)} route(s) from {src}")


def main():
    if len(sys.argv) > 1:
        if sys.argv[1] == "copy-routes" and len(sys.argv) == 4:
            return copy_routes(sys.argv[2], sys.argv[3])
        sys.exit("usage: gate-agent                        run the agent (settings from the environment)\n"
                 "       gate-agent copy-routes SRC DEST   put SRC's config.lite.routes into DEST, in place")
    s = Settings(os.environ)
    if len(s.token) < 16:
        sys.exit("GATE_API_TOKEN must be set (at least 16 characters; openssl rand -hex 32)")
    try:
        routes_node(yaml.compose(read_file(s.config).decode("utf-8"), Loader=yaml.SafeLoader))
    except (OSError, UnicodeDecodeError, yaml.YAMLError, Unsupported) as e:
        log(f"warning: {s.config}: {e}; route changes will be refused until this is fixed")
    agent = Agent(s)
    servers = []
    if s.tailnet_listen:
        servers.append(Server(listen_addr(s.tailnet_listen), "tailnet", s.tailnet_ips, agent))
    if s.lan_listen:
        if not s.lan_ips:
            sys.exit("LAN_LISTEN needs LAN_PANEL_IPS (the panel's LAN address)")
        tls = LanTls(s.lan_dir)
        try:
            tls.context()
        except (OSError, ssl.SSLError) as e:
            # lan-tls.sh init may come later: connections are closed until then
            log(f"lan: cannot load {s.lan_dir}/gateway.crt and gateway.key yet ({e}); run lan-tls.sh init")
        servers.append(Server(listen_addr(s.lan_listen), "lan", s.lan_ips, agent, tls))
    if not servers:
        sys.exit("no channel: set TAILNET_LISTEN and/or LAN_LISTEN")
    for srv in servers:
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        log(f"{srv.channel}: listening on {srv.server_address[0]}:{srv.server_address[1]}")
    log(f"editing {s.config}; Gate's API: {s.gate_api or 'not used'}")
    stop = threading.Event()
    for sig in (signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, lambda *_: stop.set())
    stop.wait()


if __name__ == "__main__":
    main()
