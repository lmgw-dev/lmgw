#!/usr/bin/env bash
# Usage: scripts/sd-image-present.sh BASE TOKEN [IMAGE_ROW]   is the image class's container image in the store?
#
# Asks the gateway at BASE (with its owner bearer TOKEN) which stable-diffusion.cpp image it would run:
# the row IMAGE_ROW's own image when it has one (its model id or public name, image/<name> or <name>), else the image class settings' (GET /api/models/full,
# /api/settings-full), so no second copy of the default name lives here. Then `podman image exists` on it.
# Prints the image and exits 0 when it is in the store; otherwise one sentence on stderr naming it and
# exit 3; an IMAGE_ROW the gateway has no image row for is one sentence and exit 4, never the class default. It pulls nothing: a script that would make the gateway start that image (and podman pull it,
# about 3 GiB) asks this first and stops unless its caller allowed the pull.
set -euo pipefail
if [ "$#" -lt 2 ]; then sed -n '2p' "$0" >&2; exit 2; fi
base="${1%/}" token="$2" model="${3:-}"
auth=(-H "Authorization: Bearer $token")
img="$( { curl -fsS "${auth[@]}" "$base/api/settings-full"; echo; curl -fsS "${auth[@]}" "$base/api/models/full"; } \
    | python3 -c '
import json, sys
try:
    settings, models = (json.loads(l) for l in sys.stdin.read().splitlines() if l.strip())
except ValueError as e:
    sys.exit(f"the gateway did not answer its settings and models ({e}): is the token right?")
want = sys.argv[1]
if not want:
    print(settings["image"]["image"])
    sys.exit()
name = want.split("/")[-1]
row = next((v for v in models.get("image") or []
            if name in (v["model"]["model_id"], (v.get("public_name") or "").split("/")[-1])), None)
if row is None:
    print(f"the gateway has no image row {want} (by model id or public name)", file=sys.stderr)
    sys.exit(4)
print(row["model"].get("image") or settings["image"]["image"])' "$model")"
[ -n "$img" ] || { echo "the gateway at $base names no image for the image class" >&2; exit 3; }
if podman image exists "$img"; then
    echo "$img"
else
    echo "the image $img is not in the podman store, and this script does not download it unasked" >&2
    exit 3
fi
