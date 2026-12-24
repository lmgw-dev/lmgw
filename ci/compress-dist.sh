#!/usr/bin/env bash
# Usage: ci/compress-dist.sh <dist dir>   write <file>.br (brotli -q 11) beside each bundle text file above 1 KiB
#
# The release dashboard bundle's brotli copies: one `<file>.br` beside each .wasm, .js, .css, .svg,
# .json and .html file above 1 KiB, which the gateway sends in the file's place to a browser that
# takes br (crates/lmgw-core/src/web/ui/encoding.rs): Chrome does over http://127.0.0.1, the app
# window's WebKitGTK does not (the wasm-release numbers in Cargo.toml say how that was found).
# Compressed once at build time, never at run time; fonts, images and audio are compressed already.
# Without the copies the gateway serves the plain files. Run it after `trunk build --release --cargo-profile wasm-release` and before the
# cargo build that embeds the dist (ci/build.sh, packaging/arch/PKGBUILD): a release lmgw-core
# that was built before the copies existed does not embed them (scripts/dev-copy.sh says why).
# Idempotent: every copy is written again (-f), and a .br file is never compressed itself. Trunk
# replaces dist/ on every build, so a copy never outlives its file across builds.
# Prints the file count and the raw and compressed totals.
# Measured 2026-11-26 (brotli 1.2.1, one process, a 16-core desktop CPU busy with other builds, the
# wasm-release bundle of that day): 26 files, 25.2 MiB raw, 6 199 351 bytes (5.9 MiB) as .br, of
# which the wasm is 4.5 MiB and mermaid 1.1 MiB; 49 s, nearly all on the wasm. The release binary
# embeds the copies beside the files, so it grows by their bytes, 5.9 MiB (counted from the copies,
# not from a second build). The RPM, the server image and the Windows installer: not measured yet.
set -euo pipefail
dir="${1:?usage: ci/compress-dist.sh <dist dir>}"
[[ -d "$dir" ]] || { echo "ERROR: ci/compress-dist.sh: no directory ${dir}" >&2; exit 1; }
command -v brotli > /dev/null || { echo "ERROR: ci/compress-dist.sh needs brotli (dnf install brotli, pacman -S brotli)" >&2; exit 1; }

raw=0 br=0 n=0
while IFS= read -r -d '' f; do
  brotli -q 11 -k -f -- "$f"
  raw=$((raw + $(stat -c %s "$f")))
  br=$((br + $(stat -c %s "$f.br")))
  n=$((n + 1))
done < <(find "$dir" -type f \( -name '*.wasm' -o -name '*.js' -o -name '*.css' -o -name '*.svg' \
  -o -name '*.json' -o -name '*.html' \) -size +1k -print0)
[[ "$n" -gt 0 ]] || { echo "ERROR: no bundle file in ${dir} to compress" >&2; exit 1; }
echo "brotli: ${n} files in ${dir}: $(LC_ALL=C numfmt --to=iec-i --round=nearest --suffix=B --format=%.1f "$raw") raw," \
  "$(LC_ALL=C numfmt --to=iec-i --round=nearest --suffix=B --format=%.1f "$br") as .br"
