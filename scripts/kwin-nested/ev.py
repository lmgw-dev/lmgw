#!/usr/bin/env python3
"""Evaluate JavaScript in the nested debug shell's webview through WebKit's remote inspector.

Usage: KWIN_NEST_INSPECTOR=127.0.0.1:<port> KWIN_NEST_GATEWAY=http://127.0.0.1:<gateway port> \\
           scripts/kwin-nested/ev.py 'document.title' 'innerWidth' ...
  Each argument is evaluated in turn (with a user gesture) and its JSON result printed, or ERR <why>.
  KWIN_NEST_INSPECTOR is the WEBKIT_INSPECTOR_HTTP_SERVER address lmgw-nested.sh was started with,
  KWIN_NEST_GATEWAY the dev copy's own address (the page's URL starts with it).
Uses shell_check_lib.Inspector, with scripts/ws_mini.py where websocket-client is not installed.
"""
import json
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from shell_check_lib import Inspector  # noqa: E402


def main():
    try:
        addr, gateway = os.environ["KWIN_NEST_INSPECTOR"], os.environ["KWIN_NEST_GATEWAY"]
    except KeyError as e:
        sys.exit(f"set {e.args[0]} (see the header)")
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    insp = Inspector(addr, gateway)
    for expr in sys.argv[1:]:
        try:
            # Inspector.eval wants an expression that yields a JSON string.
            print(json.dumps(insp.eval(f"JSON.stringify(({expr}))", gesture=True)))
        except Exception as e:  # noqa: BLE001 - print and go on with the next expression
            print("ERR", e)


if __name__ == "__main__":
    main()
