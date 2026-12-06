"""Tests for gate-agent: python3 -m unittest discover -s deploy/gate/agent

Needs PyYAML. Gate itself is not involved (GATE_API is off); lab/ext-e2e.sh
and lab/lan-check.sh run the agent against real Gate instances.
"""

import http.client
import importlib.util
import json
import os
import tempfile
import threading
import unittest

import yaml

_spec = importlib.util.spec_from_file_location("gate_agent", os.path.join(os.path.dirname(__file__), "gate-agent.py"))
ga = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ga)

ROUTES = [
    {"host": "survival.play.example.com", "backend": ["10.0.0.1:25565", "10.0.0.2:25565"],
     "strategy": "sequential", "proxyProtocol": True},
    {"host": "*.x.example.com", "backend": "10.0.0.3:25565",
     "fallback": {"motd": "§7line one\n§cline two", "version": {"name": "Offline", "protocol": -1}}},
]

TEMPLATE = """\
# my gateway
config:
  bind: 0.0.0.0:25565   # players
  lite:
    enabled: true
    routes:
      # the panel replaces this list
      - host: unrouted.invalid
        backend: 127.0.0.1:1
  # keep this comment
  proxyProtocol: false
api:
  enabled: true
  bind: 127.0.0.1:8080
"""


def routes_of(text):
    return yaml.safe_load(text)["config"]["lite"]["routes"]


class Splice(unittest.TestCase):
    def check(self, text, routes=ROUTES):
        out = ga.splice_routes(text, routes)
        self.assertEqual(routes_of(out), routes)
        # editing again with the same routes changes nothing
        self.assertEqual(ga.splice_routes(out, routes), out)
        return out

    def test_only_the_routes_change(self):
        out = self.check(TEMPLATE)
        before, after = TEMPLATE.split("      - host: unrouted.invalid")[0], out.split("      - host: survival")[0]
        self.assertEqual(before, after)
        self.assertTrue(out.endswith("  # keep this comment\n  proxyProtocol: false\napi:\n  enabled: true\n  bind: 127.0.0.1:8080\n"))
        self.assertIn("          motd: |-\n            §7line one\n            §cline two\n", out)

    def test_the_repository_templates(self):
        root = os.path.join(os.path.dirname(__file__), "..")
        for name in ("ingress.yml", "inner.yml"):
            with open(os.path.join(root, name), encoding="utf-8") as f:
                text = f.read()
            out = self.check(text)
            # every comment line of the template survives
            comments = [l for l in text.splitlines() if l.strip().startswith("#")]
            self.assertTrue(all(c in out.splitlines() for c in comments), name)

    def test_layouts(self):
        self.check("config:\n  lite:\n    enabled: true\n    routes: [] # empty\n  other: 1\n")
        self.check("config:\n  lite:\n    routes:\n    enabled: true\n")
        out = self.check("config:\n  lite:\n    routes:\n    - host: a\n      backend: b:1  # x\n    # about enabled\n    enabled: true\n")
        self.assertIn("    - host: survival", out)
        self.assertIn("    # about enabled\n    enabled: true\n", out)
        self.check("config:\n  lite:\n    routes:\n      - host: a\n        fallback:\n          motd: |-\n            hi\n\n  # after\n  bind: x\n")
        out = self.check("config:\r\n  lite:\r\n    routes:\r\n      - host: a\r\n        backend: b:1\r\n  bind: x\r\n")
        self.assertNotIn("\n ", out.replace("\r\n", ""))

    def test_refusals(self):
        for text in [
            "",
            "x: 1\n",
            "config:\n  lite:\n    enabled: true\n",
            "config: {lite: {routes: []}}\n",
            "config:\n  lite:\n    routes: 5\n",
            "config:\n  lite:\n    routes: []\n    routes: []\n",
            "a: &x\n  - host: a\n    backend: b\nconfig:\n  lite:\n    routes: *x\n",
            "config:\n  lite: [\n",
            "config:\n  lite:\n    routes: []\n---\nconfig: {}\n",
        ]:
            with self.subTest(text=text), self.assertRaises(ga.Unsupported):
                ga.splice_routes(text, ROUTES)


class CopyRoutes(unittest.TestCase):
    def test_copy_routes(self):
        with tempfile.TemporaryDirectory() as d:
            src, dest = os.path.join(d, "expanded.yml"), os.path.join(d, "short.yml")
            with open(src, "w") as f:
                f.write(yaml.safe_dump({"config": {"onlineMode": True, "lite": {"enabled": True, "routes": ROUTES}}}))
            with open(dest, "w") as f:
                f.write(TEMPLATE)
            ga.copy_routes(src, dest)
            with open(dest) as f:
                out = f.read()
            self.assertEqual(routes_of(out), ROUTES)
            self.assertIn("# keep this comment", out)
            with open(dest, "w") as f:
                f.write("config:\n  lite:\n    enabled: true\n")
            with self.assertRaises(SystemExit):
                ga.copy_routes(src, dest)


class Http(unittest.TestCase):
    TOKEN = "0123456789abcdef0123456789abcdef"

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.path = os.path.join(self.dir.name, "config.yml")
        with open(self.path, "w") as f:
            f.write(TEMPLATE)
        s = ga.Settings({"GATE_API_TOKEN": self.TOKEN, "GATE_CONFIG": self.path, "GATE_API": ""})
        self.server = ga.Server(("127.0.0.1", 0), "test", ga.nets("127.0.0.0/8"), ga.Agent(s))
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.dir.cleanup()

    def req(self, method, path, body=None, token=TOKEN):
        c = http.client.HTTPConnection(*self.server.server_address, timeout=5)
        headers = {"Authorization": f"Bearer {token}"} if token else {}
        c.request(method, path, body=json.dumps(body) if body is not None else None, headers=headers)
        try:
            r = c.getresponse()
            return r.status, json.loads(r.read())
        finally:
            c.close()

    def test_token(self):
        self.assertEqual(self.req("GET", "/v1/status", token=None)[0], 401)
        self.assertEqual(self.req("GET", "/v1/status", token="wrong")[0], 401)
        status, st = self.req("GET", "/v1/status")
        self.assertEqual((status, st["agent"], st["gate"]), (200, "gate-agent", None))

    def test_put_routes(self):
        _, c = self.req("GET", "/v1/config")
        self.assertEqual(c["payload"], TEMPLATE)
        self.assertIsNone(c["effective"])
        status, r = self.req("PUT", "/v1/routes", {"routes": ROUTES, "ifMatch": c["version"]})
        self.assertEqual((status, r["changed"], r["gate_api"]), (200, True, False))
        with open(self.path) as f:
            self.assertEqual(routes_of(f.read()), ROUTES)
        # the old version is stale now
        status, e = self.req("PUT", "/v1/routes", {"routes": ROUTES, "ifMatch": c["version"]})
        self.assertEqual((status, e["code"]), (409, "aborted"))
        status, r2 = self.req("PUT", "/v1/routes", {"routes": ROUTES, "ifMatch": r["version"]})
        self.assertEqual((status, r2["changed"], r2["version"]), (200, False, r["version"]))
        self.assertEqual(self.req("PUT", "/v1/routes", {"routes": [], "ifMatch": r["version"]})[0], 400)

    def test_layout_refused_and_nothing_written(self):
        with open(self.path, "w") as f:
            f.write("config:\n  lite:\n    enabled: true\n")
        _, c = self.req("GET", "/v1/config")
        status, e = self.req("PUT", "/v1/routes", {"routes": ROUTES, "ifMatch": c["version"]})
        self.assertEqual((status, e["code"]), (422, "config_file"))
        with open(self.path) as f:
            self.assertEqual(f.read(), "config:\n  lite:\n    enabled: true\n")

    def test_other_sources_are_closed(self):
        self.server.allowed = ga.nets("100.64.0.0/10")
        with self.assertRaises((ConnectionError, http.client.RemoteDisconnected)):
            self.req("GET", "/v1/status")


if __name__ == "__main__":
    unittest.main()
