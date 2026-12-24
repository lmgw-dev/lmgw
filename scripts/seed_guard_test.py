#!/usr/bin/env python3
"""Offline test of scripts/seed_guard.py, the guard between the seed and setup scripts and
production: every refusal comes before anything is sent and before any file under production's
data dir is opened, whatever the spelling of the host or the path.

Production's dir is a fake tree under a temp dir: the account's home as the password database has
it (pwd.getpwuid, replaced here), a different $HOME, $XDG_DATA_HOME and LMGW_PROD_DIR. An audit
hook records every name lookup, socket and connect, and every file opened, while the guard runs;
names resolve from a table here (numeric hosts by the system's own parser, with AI_NUMERICHOST,
which sends nothing). The one gateway the accepted cases talk to is a stand-in on an ephemeral
loopback port, never 8001; no request goes to port 8001 or leaves the machine.

Usage: python3 scripts/seed_guard_test.py   (ci/check.sh runs it)
"""

import importlib.util
import json
import os
import pwd
import socket
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("seed_guard", HERE / "seed_guard.py")
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)

EVENTS: list[tuple] = []
RECORDING = threading.Event()


def _audit(event, args):
    if not RECORDING.is_set():
        return
    if event in ("socket.getaddrinfo", "socket.connect", "socket.__new__"):
        EVENTS.append((event, args))
    elif event == "open" and args and isinstance(args[0], (str, bytes, os.PathLike)):
        EVENTS.append((event, (os.fsdecode(args[0]),)))


sys.addaudithook(_audit)

NAMES = {"localhost": ["::1", "127.0.0.1"], "localhost.": ["127.0.0.1"],
         "dev.example": ["127.0.0.1"], "lan.example": ["192.0.2.7"],
         "mixed.example": ["127.0.0.1", "192.0.2.8"]}
_real_getaddrinfo = socket.getaddrinfo


def fake_getaddrinfo(host, port, family=0, type=0, proto=0, flags=0):
    if RECORDING.is_set():
        EVENTS.append(("socket.getaddrinfo", (host, port)))
    if host in NAMES:
        out = []
        for a in NAMES[host]:
            fam = socket.AF_INET6 if ":" in a else socket.AF_INET
            sa = (a, port, 0, 0) if fam == socket.AF_INET6 else (a, port)
            out.append((fam, socket.SOCK_STREAM, 6, "", sa))
        return out
    # Numbers only: the system's parser, which never asks a resolver.
    return _real_getaddrinfo(host, port, family, type, proto, flags | socket.AI_NUMERICHOST)


class Gateway(BaseHTTPRequestHandler):
    """A stand-in dev gateway: names `data_dir` and records what it was asked."""
    data_dir = ""
    seen: list = []

    def do_GET(self):
        Gateway.seen.append((self.path, self.headers.get("Authorization")))
        if self.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "http://127.0.0.1:8001/api/settings-full")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        body = json.dumps({"data_dir": Gateway.data_dir}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


class SeedGuardTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory(prefix="seed-guard-test-")
        t = Path(cls.tmp.name)
        cls.t = t
        cls.pw_home = t / "pwhome"
        cls.home = t / "home"
        cls.prods = {
            "pw": cls.pw_home / ".local/share/lmgw",
            "home": cls.home / ".local/share/lmgw",
            "xdg": t / "xdg/lmgw",
            "env": t / "prod",
        }
        for p in cls.prods.values():
            (p / "sub").mkdir(parents=True)
            (p / "lmgw.sqlite").write_bytes(b"")
            (p / "sub/lmgw.sqlite").write_bytes(b"")
            # Were it opened, it would let base through; the refusal must come first.
            (p / "dev-copy.env").write_text("LMGW_DEV_COPY_ADDR=127.0.0.1:8001\n")
        (t / "link").symlink_to(cls.prods["pw"])
        cls.dev = t / "dev"
        cls.dev.mkdir()
        (cls.dev / "lmgw.sqlite").write_bytes(b"")
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), Gateway)
        cls.port = cls.server.server_address[1]
        assert cls.port != 8001
        threading.Thread(target=cls.server.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()
        cls.tmp.cleanup()

    def setUp(self):
        Gateway.data_dir = str(self.dev)
        Gateway.seen = []
        pw = pwd.getpwuid(os.getuid())
        fake_pw = pwd.struct_passwd((pw.pw_name, "x", pw.pw_uid, pw.pw_gid, "", str(self.pw_home),
                                     "/bin/sh"))
        env = {k: v for k, v in os.environ.items()
               if k not in ("XDG_DATA_HOME", "LMGW_PROD_DIR", "http_proxy", "HTTP_PROXY")}
        env.update(HOME=str(self.home), XDG_DATA_HOME=str(self.t / "xdg"),
                   LMGW_PROD_DIR=str(self.prods["env"]))
        for p in (mock.patch.object(guard.pwd, "getpwuid", return_value=fake_pw),
                  mock.patch.dict(os.environ, env, clear=True),
                  mock.patch.object(guard.socket, "getaddrinfo", side_effect=fake_getaddrinfo),
                  mock.patch.object(urllib.request, "_opener", None)):
            p.start()
            self.addCleanup(p.stop)

    def run_guard(self, base, db=None):
        EVENTS.clear()
        RECORDING.set()
        try:
            return guard.dev_target(base, "tok", str(db or self.dev / "lmgw.sqlite"))
        finally:
            RECORDING.clear()

    def refused(self, base, db=None, why=""):
        with self.assertRaises(SystemExit) as cm:
            self.run_guard(base, db)
        msg = str(cm.exception.code)
        self.assertIn(why, msg, msg)
        return msg

    def no_net(self):
        net = [e for e in EVENTS if e[0].startswith("socket.")]
        self.assertEqual(net, [], f"a refusal that came after a network step: {net}")

    def opened_under(self, root):
        return [e for e in EVENTS if e[0] == "open" and Path(e[1][0]).resolve().is_relative_to(root)]

    def no_8001(self):
        self.assertEqual([e for e in EVENTS if e[0] == "socket.connect" and 8001 in tuple(e[1][1])], [])

    # --- 1. port 8001 on any host, any spelling: refused before anything ---------------------------
    def test_port_8001_on_any_host(self):
        hosts = ["127.0.0.1", "localhost", "localhost.", "LOCALHOST", "0.0.0.0", "[::]", "[::1]",
                 "[::ffff:127.0.0.1]", "[0:0:0:0:0:0:0:1]", "2130706433", "0x7f000001", "127.1",
                 "0177.0.0.1", "127.255.255.254", "dev.example", "lan.example", "192.0.2.1"]
        for host in hosts:
            for port in ("8001", "08001", "0008001"):
                with self.subTest(host=host, port=port):
                    self.refused(f"http://{host}:{port}", why="port 8001 is production's")
                    self.assertEqual(EVENTS, [], f"something ran before the refusal: {EVENTS}")

    def test_port_8001_behind_user_or_trailing_bits(self):
        for base in (f"http://127.0.0.1:{self.port}@127.0.0.1:8001", "http://127.0.0.1:8001/",
                     "http://127.0.0.1:8001 ", " http://127.0.0.1:8001", "HTTP://127.0.0.1:8001"):
            with self.subTest(base=base):
                self.refused(base)
                self.assertEqual(EVENTS, [])

    def test_shapes(self):
        for base in ("https://127.0.0.1:8992", "http://127.0.0.1", "http://127.0.0.1:",
                     "http://127.0.0.1:8992/api", "http://127.0.0.1:8992?x=1",
                     "http://127.0.0.1:8992#x", "http://u:p@127.0.0.1:8992", "http://:8992",
                     "http://127.0.0.1:99999", "http://127.0.0.1:-1", "127.0.0.1:8992", ""):
            with self.subTest(base=base):
                self.refused(base)
                self.assertEqual(EVENTS, [])

    # --- 2. production's dir under every name, inside it, through a symlink ------------------------
    def test_production_dir_under_every_name(self):
        base = f"http://127.0.0.1:{self.port}"
        cases = {name: p / "lmgw.sqlite" for name, p in self.prods.items()}
        cases.update({f"{name}/sub": p / "sub/lmgw.sqlite" for name, p in self.prods.items()})
        cases["symlink"] = self.t / "link/lmgw.sqlite"
        cases["dotdot"] = self.dev / "../pwhome/.local/share/lmgw/./lmgw.sqlite"
        for name, db in cases.items():
            with self.subTest(case=name):
                self.refused(base, db, why="installed app's data dir")
                self.no_net()
                for p in self.prods.values():
                    self.assertEqual(self.opened_under(p), [])

    def test_pw_home_counts_with_home_elsewhere(self):
        # $HOME, XDG_DATA_HOME and LMGW_PROD_DIR all point away from the password database's home.
        os.environ.update(HOME=str(self.t / "elsewhere"), XDG_DATA_HOME=str(self.t / "elsewhere"),
                          LMGW_PROD_DIR=str(self.t / "elsewhere/p"))
        self.refused(f"http://0.0.0.0:{self.port}", self.prods["pw"] / "lmgw.sqlite",
                     why="installed app's data dir")
        self.no_net()
        self.assertEqual(self.opened_under(self.prods["pw"]), [])

    # --- 3. dev-copy.env: the address it records, spelled the same way ----------------------------
    def test_dev_copy_env_address(self):
        d = self.t / "copy"
        d.mkdir(exist_ok=True)
        (d / "dev-copy.env").write_text(f"LMGW_DEV_COPY_ADDR=127.0.0.1:{self.port}\n")
        Gateway.data_dir = str(d)
        for base in (f"http://localhost:{self.port}", f"http://127.1:{self.port}",
                     f"http://127.0.0.1:{self.port + 1}"):
            with self.subTest(base=base):
                self.refused(base, d / "lmgw.sqlite", why="records the address")
                self.no_net()
        self.assertEqual(self.run_guard(f"http://127.0.0.1:{self.port}", d / "lmgw.sqlite"),
                         f"http://127.0.0.1:{self.port}")

    # --- 4. off loopback, unspecified, or partly off: refused after the lookup, before a socket ----
    def test_not_loopback(self):
        for host in ("0.0.0.0", "[::]", "[::ffff:0.0.0.0]", "192.0.2.1", "[2001:db8::1]",
                     "lan.example", "mixed.example", "[::ffff:192.0.2.1]"):
            with self.subTest(host=host):
                self.refused(f"http://{host}:{self.port}", why="loopback")
                self.assertEqual([e for e in EVENTS if e[0] != "socket.getaddrinfo"
                                  and e[0].startswith("socket.")], [])

    def test_unresolvable(self):
        self.refused(f"http://nowhere.invalid:{self.port}", why="does not resolve")
        self.assertEqual([e for e in EVENTS if e[0] in ("socket.connect", "socket.__new__")], [])

    # --- 5. the one read: only to the checked address, its data_dir must be DB's -----------------
    def test_accepted_spellings_reach_the_stand_in_only(self):
        for host in ("127.0.0.1", "localhost", "localhost.", "dev.example", "127.1", "2130706433",
                     "[::ffff:127.0.0.1]"):
            with self.subTest(host=host):
                Gateway.seen = []
                got = self.run_guard(f"http://{host}:{self.port}")
                self.assertEqual(got, f"http://127.0.0.1:{self.port}"
                                 if host != "[::ffff:127.0.0.1]" else f"http://[::ffff:127.0.0.1]:{self.port}")
                self.assertEqual(Gateway.seen, [("/api/settings-full", "Bearer tok")])
                self.no_8001()

    def test_other_gateway_refused(self):
        Gateway.data_dir = str(self.t / "someone-else")
        self.refused(f"http://127.0.0.1:{self.port}", why="its data dir is")

    def test_nothing_listening(self):
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        free = s.getsockname()[1]
        s.close()
        self.refused(f"http://127.0.0.1:{free}", why="nothing answers there")
        self.no_8001()

    def test_after_the_guard_no_proxy_and_no_redirect(self):
        # A proxy from the environment would get the request; a redirect would carry the token on.
        os.environ["http_proxy"] = "http://127.0.0.1:8001"
        base = self.run_guard(f"http://127.0.0.1:{self.port}")
        EVENTS.clear()
        RECORDING.set()
        try:
            with urllib.request.urlopen(base + "/api/settings-full", timeout=5) as r:
                self.assertEqual(json.loads(r.read())["data_dir"], str(self.dev))
            with self.assertRaises(urllib.error.HTTPError) as cm:
                urllib.request.urlopen(base + "/redirect", timeout=5)
            self.assertEqual(cm.exception.code, 302)
            cm.exception.close()
        finally:
            RECORDING.clear()
        self.no_8001()
        self.assertEqual([p for p, _ in Gateway.seen[-2:]], ["/api/settings-full", "/redirect"])


if __name__ == "__main__":
    unittest.main(verbosity=1)
