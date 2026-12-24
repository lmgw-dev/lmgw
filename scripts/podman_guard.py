"""The --podman-guard of ui-drive.py and ui-matrix.py: which containers of one instance a run touched.

An instance's containers are the ones the gateway labels `lmgw.instance=<prefix>` (models, bench
runs, agents: every container it starts to keep), whatever their names. Two views, both reported by
`Guard.verdict()`:
  - the running containers with that label, before and after the run;
  - every container with that label that was CREATED while the run lasted (`podman events`), so a
    throwaway that is created, run and removed inside the run (a `podman run --rm`) is seen although
    the running lists match.
The gateway's unlabelled throwaways that read an image (EXPECTED_KINDS) are matched by their name,
`<prefix><kind>…`, and printed as a note; they never fail a run. A container of another instance
(another prefix's label, a name that merely contains this prefix) is not this run's and is not
reported. The guard only reports: it never removes anything.
`podman events` is read from a child started before the run and ended after it; where it cannot be
started the second view is off and `events` says so.
"""
import json
import shutil
import subprocess
import sys
import time

INSTANCE_LABEL = "lmgw.instance"

# Throwaways the gateway starts to read an image, unlabelled, named `<prefix><kind><hash>`, gone at
# once (`podman run --rm`, no weights loaded, nothing kept):
#   -libs-        lists the image's libggml* libraries to tell which GPU backend it was built for
#                 (backends/images/gpu.rs; no network, no GPU). Opening Settings or Engines starts it.
#   -help-        `llama-server --help` for the flag vocabulary (registry/podman_ops.rs: help_text),
#                 which a model editor's checks run the first time an image is looked at; it gets
#                 the row's run args with every GPU hidden.
#   -sdcpp-help-  the same for sd-server (registry/sdcpp.rs).
EXPECTED_KINDS = {
    "-libs-": "the image check that reads which GPU backend an image was built for",
    "-help-": "the image's llama-server --help read",
    "-sdcpp-help-": "the image's sd-server --help read",
}


def expected_kind(prefix: str, name: str):
    """The EXPECTED_KINDS key `name` is a throwaway of, for this prefix; None for any other name."""
    for kind in EXPECTED_KINDS:
        if name.startswith(prefix + kind):
            return kind
    return None


def running_names(prefix: str):
    if not prefix or not shutil.which("podman"):
        return None
    out = subprocess.run(["podman", "ps", "--filter", f"label={INSTANCE_LABEL}={prefix}",
                          "--format", "{{.Names}}"],
                         capture_output=True, text=True, check=False).stdout
    return sorted(out.split())


def created_of(prefix: str, lines: str):
    """From `podman events --format json` lines: (the names of the instance's labelled creates, its
    throwaways as (name, kind) pairs)."""
    own, throwaways = set(), set()
    for line in lines.splitlines():
        try:
            ev = json.loads(line)
        except ValueError:
            continue
        name = ev.get("Name") or ""
        labels = ev.get("Attributes") or {}
        if labels.get(INSTANCE_LABEL) == prefix:
            own.add(name)
        elif (kind := expected_kind(prefix, name)) is not None:
            throwaways.add((name, kind))
    return sorted(own), sorted(throwaways)


class Guard:
    def __init__(self, prefix: str):
        self.prefix = prefix
        self.before = running_names(prefix)
        self.events = None
        self._proc = None
        if self.before is None:
            return
        try:
            self._proc = subprocess.Popen(
                ["podman", "events", "--filter", "event=create", "--filter", "type=container",
                 "--format", "json"],
                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        except OSError:
            self._proc = None
        else:
            time.sleep(2)  # events only reports what happens after it is attached

    def verdict(self):
        """Returns (changed, text): `changed` is true when the guard must fail the run."""
        after = running_names(self.prefix)
        created = None
        if self._proc is not None:
            time.sleep(0.5)
            self._proc.terminate()
            try:
                out, _ = self._proc.communicate(timeout=10)
            except subprocess.TimeoutExpired:
                self._proc.kill()
                out, _ = self._proc.communicate()
            created, throwaways = created_of(self.prefix, out)
            for name, kind in throwaways:
                print(f"note: the gateway created and removed {name} during the run: "
                      f"{EXPECTED_KINDS[kind]} (a throwaway, no model loaded)", file=sys.stderr)
        text = []
        if self.before != after:
            text.append(f"running containers changed: before {self.before}, after {after}")
        if created:
            text.append(f"containers created during the run: {created}")
        return bool(text), "; ".join(text)
