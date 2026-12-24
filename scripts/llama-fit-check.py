#!/usr/bin/env python3
"""The llama.cpp fit check (per-model containers §4, "A llama-server row is charged what lands on
the card" and "Headroom, auto or fixed"): what VRAM admission charges a llama-server row against
what the card really holds, on a small card. Run from Linux against a running lmgw; it talks to
lmgw's API and reads the card's used memory over ssh with nvidia-smi.

Usage:
  ssh -N -L 18950:127.0.0.1:18950 <user@windows> &
  python3 -I scripts/llama-fit-check.py --base http://127.0.0.1:18950 --token <owner key> \\
      --ssh <user@windows> --models <models dir on that machine>
  # On this machine (Linux, a dev instance from scripts/dev-instance.sh): no --ssh, and the
  # llama-server processes' own figures are read too.
  python3 -I scripts/llama-fit-check.py --base http://127.0.0.1:8897 --token <owner key> \\
      --models <models dir> --file <gguf under it> --rows fit,ngl

<owner key> is the `token=` of the "dashboard login" line in lmgw's log. The models dir must hold
Qwen3-4B-Instruct-2507-Q4_K_M.gguf; the chat class is pointed at it. Three rows are created when
missing: `fit-4b` (no context, layers on auto: llama.cpp's --fit would shrink it), `ngl-4b`
(ctx 8192, --n-gpu-layers 20) and `pinned-4b` (ctx 8192, every layer: held to it as written).
The headroom is set to fixed 1024 MiB for the passes and put back to auto at the end. Each pass
starts one row alone on the card, prints admission's charge, the flags its container got, the
card's used memory less what it held before the start, and the entry's warnings, then stops it.
Prints one line per measurement; nothing is written outside that lmgw.

--direct runs llama-server itself, without lmgw, on this machine's card (never with --ssh): one
throwaway Podman container per context (`--pull=never`, labelled lmgw-fit-check=<run> and with
every --label given, removed when its figures are read; it touches no container it did not
start), started with `-lv 4` and the flags after `--`, and prints llama.cpp's own buffer lines per
context (the KV and indexer caches, the recurrent state, each context's compute buffer), what the
process holds by nvidia-smi, or, when the server stopped before it listened, its exit status and
the log's last lines. Before each load it refuses, saying what it found, while another
llama-server holds memory, while lmgw's GPU hold is on (read from --lmgw-db, read-only; a
database it cannot read is a refusal too), and while the card has less free than --need MiB.

--dry asks what the flags reserve, loading nothing: per image and context it runs the image's own
`llama fit-params --fit-print on` (a throwaway container as --direct's, `--pull=never`, labelled the
same, removed when its figures are read) and prints, per device, the weights, the caches (KV, the
indexer's, the recurrent state) and the compute buffer that image's build and backend would reserve
for the main context, in MiB, from llama.cpp's own graph reservation, in about a second. fit-params
takes fewer flags than llama-server: one it rejects ("error: invalid argument: <flag>") is dropped
with its value, named once per image, and the figures leave out what it adds (at b13206 `--jinja`,
`--spec-type` and `--spec-draft-*`, so no MTP draft context; `--kv-unified`, so several slots are
always separate streams; `--mmproj`). The figures are buffers, not the process: no CUDA context,
no pool temporaries. It holds a CUDA context while it runs (386 MiB for under a second, measured
2026-12-18 on a 24 GiB test GPU with llama.cpp 442cadf), so it refuses under
the GPU hold and while the card has less free than --need (400 MiB when not given), but not beside a
loaded llama-server. --env KEY=VALUE sets a variable in the container of either mode
(LLAMA_KV_ROWS_DISABLE=1 gives the mask path). lmgw does not ask the tool yet, and this script has
no offline test yet.
The qwen4exp figures in the decision-models design (Appendix C.2, "Sparse attention") are
reproduced so (the second load of 2026-12-12's six):
  python3 -I scripts/llama-fit-check.py --direct localhost/lmgw-llama-server:official-master-442cadf-a17bf9 \\
      --models <models dir> --file unsloth/Qwen4-35B-A3B-GGUF/UD-IQ4_XS/Qwen4-35B-A3B-UD-IQ4_XS-00001-of-00002.gguf \\
      --ctx 524288 --need 14000 -- --n-gpu-layers 999 --n-cpu-moe 41 --parallel 1 --flash-attn on \\
      --cache-type-k q8_0 --cache-type-v q8_0 --jinja --spec-type draft-mtp --spec-draft-n-max 4 \\
      --lazy-mode off
The engine's own figures for the three contexts, without a load:
  python3 -I scripts/llama-fit-check.py --dry localhost/lmgw-llama-server:official-master-442cadf-a17bf9 \\
      --models <models dir> --file unsloth/Qwen4-35B-A3B-GGUF/UD-IQ4_XS/Qwen4-35B-A3B-UD-IQ4_XS-00001-of-00002.gguf \\
      --ctx 524288,655360,1048576 -- --n-gpu-layers 999 --n-cpu-moe 41 --parallel 1 --flash-attn on \\
      --cache-type-k q8_0 --cache-type-v q8_0 --jinja --spec-type draft-mtp --spec-draft-n-max 4 \\
      --lazy-mode off
"""
import argparse
import json
import os
import re
import subprocess
import time
import urllib.error
import urllib.request

# What fit-params' own CUDA context held while it ran: 386 MiB for under a second (measured
# 2026-12-18 on a 24 GiB test GPU with llama.cpp 442cadf), rounded up.
DRY_HOLDS = 400
P = argparse.ArgumentParser(description=__doc__.split("\n")[0])
P.add_argument("--base")
P.add_argument("--token")
P.add_argument("--direct", metavar="IMAGE", help="run llama-server from IMAGE without lmgw")
P.add_argument("--dry", metavar="IMAGE[,IMAGE...]",
               help="ask each IMAGE's `llama fit-params` what the flags reserve, loading nothing")
P.add_argument("--ctx", default="", help="--direct, --dry: the contexts, comma-separated")
P.add_argument("--need", type=int, help="--direct: MiB a load needs free on the card; --dry: "
               f"MiB its CUDA context needs free (default {DRY_HOLDS})")
P.add_argument("--label", action="append", default=[], help="--direct, --dry: KEY=VALUE, repeatable")
P.add_argument("--env", action="append", default=[], help="--direct, --dry: KEY=VALUE set in the "
               "container, repeatable")
P.add_argument("--lmgw-db", default=os.path.expanduser("~/.local/share/lmgw/lmgw.sqlite"),
               help="--direct, --dry: the lmgw database whose GPU hold is read")
P.add_argument("server_args", nargs="*", help="--direct, --dry: llama-server's flags, after --")
P.add_argument("--ssh", help="user@host to read nvidia-smi on; this machine when omitted")
P.add_argument("--models", required=True)
P.add_argument("--file", default="Qwen3-4B-Instruct-2507-Q4_K_M.gguf",
               help="the GGUF under --models the rows run")
P.add_argument("--rows", default="pinned,fit,ngl", help="which passes, in order")
A = P.parse_args()
if A.direct and A.dry:
    P.error("--direct and --dry exclude each other")
if not A.direct and not A.dry and not (A.base and A.token):
    P.error("--base and --token are needed without --direct or --dry")
if (A.direct or A.dry) and A.ssh:
    P.error("--direct and --dry run podman and read nvidia-smi on this machine; --ssh is not for them")
if (A.direct or A.dry) and not A.ctx:
    P.error("--ctx is needed: the contexts, comma-separated")
if A.direct and not A.need:
    P.error("--direct needs --need: the MiB a load needs free on the card")
H = {"authorization": f"Bearer {A.token}"}
MIB = 2**20
FILE = A.file


def call(path, body=None, timeout=900):
    data = None if body is None else json.dumps(body).encode()
    h = {**H, **({"content-type": "application/json"} if body is not None else {})}
    try:
        r = urllib.request.urlopen(urllib.request.Request(A.base + path, data, h), timeout=timeout)
        return r.status, json.load(r)
    except urllib.error.HTTPError as e:
        b = e.read()
        try:
            return e.code, json.loads(b)
        except ValueError:
            return e.code, b


def op(name, args):
    return call(f"/api/op/{name}", args)[1]


def smi(query):
    cmd = ["nvidia-smi", query, "--format=csv,noheader,nounits"]
    if A.ssh:
        cmd = ["ssh", "-o", "BatchMode=yes", A.ssh, " ".join(cmd)]
    return subprocess.run(cmd, check=True, capture_output=True, text=True).stdout


def used_mib():
    return int(smi("--query-gpu=memory.used").strip().splitlines()[0])


def server_mib():
    """What llama-server processes hold, per process (Linux only: WDDM lists none)."""
    if A.ssh:
        return None
    out = smi("--query-compute-apps=process_name,used_memory")
    return sum(int(l.rsplit(",", 1)[1]) for l in out.splitlines() if "llama-server" in l)


def settle_used(seconds=6):
    """The card's used memory once a start has settled: the highest of a few readings."""
    most = 0
    for _ in range(seconds):
        most = max(most, used_mib())
        time.sleep(1)
    return most


def settings(**vram):
    s = call("/api/settings-full")[1]["vram"]
    s.update(vram)
    op("settings_set_full", {"vram": s})


def ensure_rows():
    s = call("/api/settings-full")[1]
    router = s["router"]
    if router.get("models_dir") != A.models:
        router["models_dir"] = A.models
        op("settings_set_full", {"router": router})
    ids = {m["id"] for m in call("/v1/models")[1]["data"]}
    base = {"flash_attn": "on", "jinja": True}
    for mid, extra in (
        ("fit-4b", {}),
        ("ngl-4b", {"ctx_size": 8192, "n_gpu_layers": 20}),
        ("pinned-4b", {"ctx_size": 8192, "n_gpu_layers": 999}),
    ):
        if mid.split("-")[0] not in A.rows.split(","):
            continue
        if mid not in ids:
            r = op("local_model_set", {"action": "create", "model_id": mid, "gguf_path": FILE, **base, **extra})
            print("create", mid, r.get("message"))


def entry(model):
    st = call("/api/status")[1]
    for e in st.get("runtime", {}).get("containers", []) or st.get("containers", []) or []:
        if e.get("model_id") == model or e.get("model") == model:
            return e
    return {}


def resident(model):
    v = call("/api/vram")[1]
    return next((r for r in v["resident"] if r["model"] == model), {}), v


def run(model):
    op("container", {"model": model, "action": "stop"})
    time.sleep(3)
    before = settle_used(3)
    t = time.time()
    r = op("container", {"model": model, "action": "start"})
    dt = time.time() - t
    print(f"{model}: start {'ok' if r.get('ok') else 'refused'} in {dt:.1f} s: {r.get('message')}")
    for w in r.get("warnings") or []:
        print(f"  warning: {w}")
    if not r.get("ok"):
        return
    after = settle_used()
    res, v = resident(model)
    charged = res.get('estimated_bytes', 0) / MIB
    print(f"  admission charges {charged:.0f} MiB; the card holds "
          f"{after - before} MiB more than before the start ({before} -> {after} MiB, nvidia-smi); "
          f"lmgw's share {(v.get('lmgw_share_bytes') or 0) / MIB:.0f} MiB; llama-server holds "
          f"{server_mib()} MiB")
    note = res.get("note") or ""
    if note:
        print(f"  note: {note}")
    body = {"model": model, "messages": [{"role": "user", "content": "Say hello in five words."}],
            "max_tokens": 16}
    st, c = call("/v1/chat/completions", body)
    print(f"  chat: HTTP {st}" + (f", {c['usage']['completion_tokens']} tokens" if st == 200 else f": {c}"))
    print(f"  after the first request: the card holds {settle_used(3) - before} MiB more than "
          f"before the start; llama-server holds {server_mib()} MiB (charged {charged:.0f} MiB)")
    op("container", {"model": model, "action": "stop"})
    time.sleep(3)


BUFFER = re.compile(r"(KV buffer size|RS buffer size|compute buffer size|h_nextn buffer size|"
                    r"model buffer size|creating MTP draft context|creating indexer)")


def hold_on():
    """lmgw's GPU hold as its database says (read-only); raises when it can't be read."""
    import sqlite3
    if not os.path.exists(A.lmgw_db):
        return False
    db = sqlite3.connect(f"file:{A.lmgw_db}?mode=ro", uri=True)
    try:
        row = db.execute("SELECT value FROM settings WHERE key = 'settings'").fetchone()
    finally:
        db.close()
    return bool(row and json.loads(row[0]).get("hold", {}).get("active"))


def refusal(dry=False):
    """Why a load (a --dry run: its CUDA context) must not start now (module doc), or None."""
    held = None if dry else server_mib()
    if held:
        return f"another llama-server holds {held} MiB on the card"
    try:
        if hold_on():
            return f"lmgw's GPU hold is on ({A.lmgw_db})"
    except Exception as e:  # noqa: BLE001 - any failure to read is a refusal
        return f"lmgw's GPU hold could not be read from {A.lmgw_db}: {e}"
    total, used = (int(v) for v in smi("--query-gpu=memory.total,memory.used").splitlines()[0].split(","))
    need = (A.need or DRY_HOLDS) if dry else A.need
    if total - used < need:
        apps = smi("--query-compute-apps=pid,process_name,used_memory").strip() or "none listed"
        what = "the dry run's CUDA context needs" if dry else "the load needs"
        return (f"the card has {total - used} MiB free of {total}, {what} {need} (--need); "
                f"the programs on it: {apps}")
    return None


def state(name):
    out = subprocess.run(["podman", "inspect", "-f", "{{.State.Running}} {{.State.ExitCode}}", name],
                         capture_output=True, text=True).stdout.split()
    return (out[0] == "true", int(out[1])) if len(out) == 2 else (False, None)


def direct():
    """One container per context (module doc), its buffer lines and nvidia-smi's figure."""
    run_id = f"{os.getpid()}-{int(time.time())}"
    labels = [a for kv in [f"lmgw-fit-check={run_id}", *A.label] for a in ("--label", kv)]
    envs = [a for kv in A.env for a in ("-e", kv)]
    for ctx in [c for c in A.ctx.split(",") if c]:
        why = refusal()
        if why:
            print(f"ctx {ctx}: not starting: {why}")
            return 1
        name = f"lmgw-fit-check-{run_id}-{ctx}"
        try:
            subprocess.run(
                ["podman", "run", "-d", "--pull=never", "--name", name, *labels,
                 "--network", "none", "--device", "nvidia.com/gpu=all", "--security-opt", "label=disable",
                 *envs, "-v", f"{A.models}:/models:ro", A.direct, "-m", f"/models/{FILE}", "--ctx-size", ctx,
                 "-lv", "4", *A.server_args], check=True, capture_output=True)
            log, running, code = "", True, None
            for _ in range(900):
                running, code = state(name)
                r = subprocess.run(["podman", "logs", name], capture_output=True, text=True)
                log = r.stdout + r.stderr
                if not running or re.search(r"listening on http", log):
                    break
                time.sleep(1)
            if not running:
                print(f"ctx {ctx}: llama-server stopped before it listened, exit status {code}")
                for line in log.splitlines()[-15:]:
                    print("  " + line)
                return 1
            time.sleep(3)
            print(f"ctx {ctx}: llama-server holds {server_mib()} MiB (nvidia-smi)")
            for line in log.splitlines():
                if BUFFER.search(line) and "CPU_Mapped" not in line:
                    print("  " + line.split(" I ", 1)[-1].strip())
        finally:
            subprocess.run(["podman", "rm", "-f", "-v", name], capture_output=True)
    return 0


FIGURE = re.compile(r"^(\S.*?) (\d+) (\d+) (\d+)\s*$")
FLAG = re.compile(r"-+[A-Za-z]")


def dropped(flags, out):
    """`flags` less the one fit-params rejected (and its value) and what was dropped, or None."""
    m = re.search(r"error: invalid argument: (\S+)", out)
    if not m or m.group(1) not in flags:
        return None
    i = flags.index(m.group(1))
    n = 2 if i + 1 < len(flags) and not FLAG.match(flags[i + 1]) else 1
    return flags[:i] + flags[i + n:], " ".join(flags[i:i + n])


def error_lines(out, err):
    """The log's errors: llama.cpp's ` E ` lines, `error` lines and `what():`; else the last 15."""
    lines = (err + "\n" + out).splitlines()
    hits = [l for l in lines if " E " in l or l.lower().startswith("error") or "what():" in l]
    return hits or lines[-15:]


def dry():
    """One fit-params run per image and context (module doc): its figures per device."""
    run_id = f"{os.getpid()}-{int(time.time())}"
    labels = [a for kv in [f"lmgw-fit-check={run_id}", *A.label] for a in ("--label", kv)]
    envs = [a for kv in A.env for a in ("-e", kv)]
    failed, n = False, 0
    for image in [i for i in A.dry.split(",") if i]:
        flags, gone, said = list(A.server_args), [], False
        for ctx in [c for c in A.ctx.split(",") if c]:
            why = refusal(dry=True)
            if why:
                print(f"{image} ctx {ctx}: not starting: {why}")
                return 1
            while True:
                n += 1
                name = f"lmgw-fit-check-{run_id}-dry-{n}"
                try:
                    r = subprocess.run(
                        ["podman", "run", "--rm", "--pull=never", "--name", name, *labels, *envs,
                         "--network", "none", "--device", "nvidia.com/gpu=all",
                         "--security-opt", "label=disable", "-v", f"{A.models}:/models:ro",
                         "--entrypoint", "/app/llama", image, "fit-params", "-m", f"/models/{FILE}",
                         "--ctx-size", ctx, *flags, "--fit-print", "on"],
                        capture_output=True, text=True)
                finally:
                    subprocess.run(["podman", "rm", "-f", "-v", name], capture_output=True)
                d = dropped(flags, r.stderr + "\n" + r.stdout) if r.returncode else None
                if not d:
                    break
                flags = d[0]
                gone.append(d[1])
            rows = [m.groups() for m in map(FIGURE.match, r.stdout.splitlines()) if m]
            if r.returncode or not rows:
                failed = True
                print(f"{image} ctx {ctx}: fit-params gave no figures, exit status {r.returncode}")
                for line in error_lines(r.stdout, r.stderr):
                    print("  " + line)
            for dev, m, c, k in rows if not r.returncode else []:
                print(f"{image} ctx {ctx}: {dev}: model {m}, context {c}, compute {k} MiB, "
                      f"{int(m) + int(c) + int(k)} together")
            if gone and not said:
                said = True
                print(f"{image}: fit-params does not take {', '.join(gone)}: the figures leave "
                      "out what they add")
    return 1 if failed else 0


if A.direct:
    raise SystemExit(direct())
if A.dry:
    raise SystemExit(dry())
print("lmgw", call("/api/version")[1].get("version"))
ensure_rows()
settings(headroom_mode="fixed", headroom_mb=1024, enabled=True)
print(f"card at rest: {used_mib()} MiB used")
for m in A.rows.split(","):
    run(f"{m}-4b")
settings(headroom_mode="auto")
h = call("/api/settings-full")[1]["headroom_now"]
learned = h.get("learned_bytes")
so_far = "-" if learned is None else f"{learned / MIB:.0f} MiB"
print(f"headroom now: {h['sentence']} (learned so far: {so_far}, "
      f"{h['hours_seen']} of {h['hours_needed']} hours)")
