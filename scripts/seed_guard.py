#!/usr/bin/env python3
"""The guard of the scripts that write into a dev instance by its API and its database
(scripts/chat-voice-seed.py, scripts/agent-decide-seed.py import it; scripts/chat-actions-setup.sh
and scripts/knowledge-setup.sh run it as `python3 scripts/seed_guard.py BASE TOKEN DB`, which prints
the base to use): the rows made through the API and the rows written into DB must land in the same
instance, and never in production.

dev_target(base, token, db) returns the base to use, http://<address>:<port> with the loopback
address the check reached, or raises SystemExit with one sentence. In this order, and nothing is
sent and no file is opened before the step that says so:
1. base is http://<host>:<port> with no user, path, query or fragment, and its port is not 8001
   (production's default port), whatever the host is or however it is spelled;
2. DB's dir, symlinks resolved, is neither production's data dir nor inside it, under any of its
   names: LMGW_PROD_DIR, $XDG_DATA_HOME/lmgw, ~/.local/share/lmgw for the account's home as the
   password database has it AND for $HOME (a HOME pointed elsewhere moves only the second);
3. when DB's dir holds a dev-copy.env (scripts/dev-copy.sh copy and fresh write it; the first file
   opened), base's host:port is the address it records, spelled the same way, as
   scripts/drive/lib-dev-only.sh asks of the setup scripts;
4. the host resolves (a name lookup, the first thing that may leave the process) to loopback
   addresses only, IPv4-mapped IPv6 included: 0.0.0.0, ::, and any address of another interface
   or machine are refused;
5. one read with the token, straight to the first of those addresses that takes the connection
   (no proxy from the environment): the gateway there must name DB's dir as its data_dir
   (GET /api/settings-full), so an instance of scripts/dev-instance.sh on any port passes and a
   gateway that is not DB's is refused.
After it, the process's urllib requests (urllib.request.urlopen) use no proxy from the environment
and follow no redirect, so the seed's own requests go to the address checked and nowhere else.

Its tests: python3 scripts/seed_guard_test.py (ci/check.sh runs it).
"""
import http.client
import ipaddress
import json
import os
import pwd
import socket
import sys
import urllib.parse
import urllib.request
from pathlib import Path

PROD_PORT = 8001


def _refuse(base: str, why: str) -> None:
    raise SystemExit(f"refusing to seed {base}: {why}")


def production_dirs() -> set[Path]:
    """Production's data dir under every name it has, each resolved."""
    homes = [pwd.getpwuid(os.getuid()).pw_dir]
    if os.environ.get("HOME"):
        homes.append(os.environ["HOME"])
    dirs = [Path(h) / ".local/share/lmgw" for h in homes]
    if os.environ.get("XDG_DATA_HOME"):
        dirs.append(Path(os.environ["XDG_DATA_HOME"]) / "lmgw")
    if os.environ.get("LMGW_PROD_DIR"):
        dirs.append(Path(os.environ["LMGW_PROD_DIR"]))
    return {d.resolve() for d in dirs}


def _loopback(addr: str) -> bool:
    ip = ipaddress.ip_address(addr)
    if isinstance(ip, ipaddress.IPv6Address) and ip.ipv4_mapped is not None:
        ip = ip.ipv4_mapped
    return ip.is_loopback


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None  # urllib then raises the 3xx as an HTTPError


def _straight_opener() -> urllib.request.OpenerDirector:
    return urllib.request.build_opener(urllib.request.ProxyHandler({}), _NoRedirect())


def _parse(base: str) -> urllib.parse.SplitResult:
    try:
        url = urllib.parse.urlsplit(base)
        port = url.port
    except ValueError as e:
        _refuse(base, f"it is no http://<host>:<port> ({e})")
    if (url.scheme != "http" or url.path not in ("", "/") or url.query or url.fragment
            or "@" in url.netloc or not url.hostname or port is None):
        _refuse(base, "a dev instance answers on http://<host>:<port>")
    if port == PROD_PORT:
        _refuse(base, f"port {PROD_PORT} is production's, on any host")
    return url


def _addresses(base: str, url: urllib.parse.SplitResult) -> list[str]:
    try:
        infos = socket.getaddrinfo(url.hostname, url.port, type=socket.SOCK_STREAM)
    except OSError as e:
        _refuse(base, f"{url.hostname} does not resolve ({e})")
    addrs = list(dict.fromkeys(info[4][0] for info in infos))
    off = [a for a in addrs if not _loopback(a)]
    if off or not addrs:
        _refuse(base, f"{url.hostname} is {', '.join(off) or 'no address'}, and a dev instance "
                      "answers on loopback")
    return addrs


def _read_data_dir(base: str, addrs: list[str], port: int, token: str) -> tuple[str, str]:
    """Connects to the first address that takes it and reads the gateway's data_dir."""
    errors = []
    for addr in addrs:
        conn = http.client.HTTPConnection(addr, port, timeout=10)
        try:
            conn.connect()
        except OSError as e:
            errors.append(f"{addr}: {e}")
            conn.close()
            continue
        try:
            conn.request("GET", "/api/settings-full", headers={"Authorization": f"Bearer {token}"})
            r = conn.getresponse()
            body = r.read()
            if r.status != 200:
                _refuse(base, f"its data dir could not be read (HTTP {r.status})")
            return addr, json.loads(body).get("data_dir")
        except (OSError, ValueError, http.client.HTTPException) as e:
            _refuse(base, f"its data dir could not be read ({e})")
        finally:
            conn.close()
    _refuse(base, f"nothing answers there ({'; '.join(errors)})")


def dev_target(base: str, token: str, db: str) -> str:
    url = _parse(base)
    data = Path(db).resolve().parent
    for prod in production_dirs():
        if data == prod or prod in data.parents:
            _refuse(base, f"{db} is in the installed app's data dir {prod}")
    env = data / "dev-copy.env"
    if env.is_file():
        made_for = next((ln.split("=", 1)[1].strip() for ln in env.read_text().splitlines()
                         if ln.startswith("LMGW_DEV_COPY_ADDR=")), "")
        if made_for != url.netloc:
            _refuse(base, f"{env} records the address {made_for or '(none)'}")
    addrs = _addresses(base, url)
    addr, told = _read_data_dir(base, addrs, url.port, token)
    if not told or Path(told).resolve() != data:
        _refuse(base, f"its data dir is {told}, not {data}, the dir of {db}")
    urllib.request.install_opener(_straight_opener())
    host = f"[{addr}]" if ":" in addr else addr
    return f"http://{host}:{url.port}"


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit("usage: python3 scripts/seed_guard.py BASE TOKEN DB")
    print(dev_target(*sys.argv[1:]))
