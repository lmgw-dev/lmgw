#!/usr/bin/env bash
# Local verification for lmgw: lint + test. Run before committing.
#
# Usage: bash ci/check.sh [-q] [--changed [base | A..B]]
#
#   (no flag)   the full check, the gate before a merge
#   -q          skips clippy, for a fast inner loop (either mode)
#   --changed   the fast tier: only what the diff touches. The diff is against
#               base (default: the merge-base with main) and includes
#               uncommitted and untracked files; `A..B` takes the files those
#               commits touch instead. ci/changed.py prints what it selected
#               and why before anything runs.
#
# The pipeline in .gitlab-ci.yml only builds and publishes the RPM, so this is
# the gate that actually runs the test suite before a push (GitHub's
# .github/workflows/ci.yml runs fmt + tests too, but only once the code is
# there, and without clippy). Keeping it as a script (rather
# than three commands remembered differently each time) means "did you run the
# checks" has one answer.
#
# ci/json_ratchet.py counts inline `json!(` in the non-test code of lmgw-core's
# web/ and ops/ and compares it with ci/json-ratchet.toml: above fails (build
# the answer from an lmgw-api-types type), below fails (lower the baseline).
#
# rustfmt is gated for the WHOLE workspace: `cargo fmt --all` is a no-op on a
# clean tree, so a drift fails here instead of burying a later diff. rustfmt does not touch the contents of lmgw-ui's Leptos
# `view!` blocks — it treats a macro body as an opaque token tree — so the
# markup is still hand-laid-out and stays that way.
#
# clippy is gated with `-D warnings` over the whole workspace and all targets
# (the tree is clean). A new toolchain brings new lints and will fail this gate;
# fix those in their own small commit rather than allowing them. Thresholds live
# in clippy.toml (large-error-threshold, with the reason). `-q` skips it.
#
# The suite runs under cargo-nextest when it is installed (settings, retries
# and the reasons in .config/nextest.toml), with `cargo test --doc` for the
# doctests nextest does not run; without it, under `cargo test --workspace`,
# and this script says so. Install: cargo install cargo-nextest --locked.
#
# --changed still builds and lints with `--workspace`: cargo re-checks only the
# crates the diff dirtied (and their dependents), and a `-p` selection would
# resolve features differently and build a second copy of the dependency tree
# (measured 2026-10-03: 113 s the first time, and every lmgw-core change
# checked twice when the two modes alternate). What it narrows is the tests:
# the touched crates' own tests and the `tests/it` modules ci/it-map.toml maps
# the diff to, plus a smoke set. Trunk runs when lmgw-ui or lmgw-api-types
# changed or dist/ is older than their sources, the worklet check when the
# worklets changed.
#
# Some tests are gated on things a dev box has and CI does not — GGUF files
# under the models dir, a running `lmgw-llama-server` container. Those skip
# themselves cleanly when absent; nothing here requires them.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

quick=false
changed=false
base=""
while (($#)); do
  case "$1" in
    -q) quick=true ;;
    --changed)
      changed=true
      if [[ $# -gt 1 && "$2" != -* ]]; then
        base=$2
        shift
      fi
      ;;
    -h | --help)
      sed -n '2,/^set -euo pipefail$/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "check.sh: unknown argument: $1 (see --help)" >&2
      exit 2
      ;;
  esac
  shift
done

# --- Stage times, printed at the end (also when a stage fails). -------------------
stage_names=()
stage_us=()
stage_name=""
stage_t0=0
now_us() { echo "${EPOCHREALTIME//[.,]/}"; }
stage_close() {
  [[ -n "$stage_name" ]] || return 0
  stage_names+=("$stage_name")
  stage_us+=("$(($(now_us) - stage_t0))")
  stage_name=""
}
stage() {
  stage_close
  stage_name=$1
  stage_t0=$(now_us)
  echo "==> $1"
}
secs() { printf '%d.%d s' $(($1 / 1000000)) $((($1 / 100000) % 10)); }
check_t0=$(now_us)
report() {
  local rc=$? failed="$stage_name" i
  stage_close
  echo
  echo "Stage times:"
  for i in "${!stage_names[@]}"; do
    printf '  %10s  %s\n' "$(secs "${stage_us[$i]}")" "${stage_names[$i]}"
  done
  printf '  %10s  total\n' "$(secs $(($(now_us) - check_t0)))"
  if ((rc == 0)); then
    echo "OK"
  else
    echo "FAILED${failed:+ in: $failed}"
  fi
}
trap report EXIT

have_nextest() { cargo nextest --version >/dev/null 2>&1; }

# Does any doc comment hold a code block rustdoc would compile? Not one does
# today, and `cargo test --doc` still costs 10 s on an unchanged tree (25 s
# after a lmgw-core change: it resolves features of its own and compiles the
# crate again), so it runs only when there is something to run. A block
# counts when its fence has no info string or a Rust one; ```text, ```json,
# ```sh and the like are not compiled. A block doc comment (/** or /*!) or a
# doc attribute that includes a file is not read here, so it always counts.
has_doctests() {
  local hits
  hits=$(git ls-files -z --cached --others --exclude-standard -- '*.rs' | xargs -0 awk '
    FNR == 1 { open = 0 }
    /^[[:space:]]*\/\*[*!]/ || /#!?\[doc[[:space:]]*=[[:space:]]*include_str!/ {
      print FILENAME ":" FNR
    }
    /^[[:space:]]*(\/\/\/|\/\/!)/ {
      line = $0
      sub(/^[[:space:]]*(\/\/\/|\/\/!)[[:space:]]?/, "", line)
      if (line !~ /^[[:space:]]*```/) next
      if (open) { open = 0; next }
      open = 1
      info = line
      sub(/^[[:space:]]*`+/, "", info)
      gsub(/[[:space:]]/, "", info)
      if (info == "" || info ~ /(^|,)(rust|no_run|should_panic|compile_fail|edition[0-9]+)(,|$)/) {
        print FILENAME ":" FNR
      }
    }
  ')
  [[ -n "$hits" ]]
}

if $changed; then
  stage "select (--changed ${base:-<merge-base with main>})"
  if ! command -v python3 >/dev/null; then
    echo "ERROR: --changed needs python3 (ci/changed.py reads ci/it-map.toml)." >&2
    exit 1
  fi
  plan=$(python3 ci/changed.py ${base:+"$base"})
  eval "$plan"
fi

# Typed answers (README.md): inline json! in handlers and ops may only fall.
# Tens of milliseconds; the baseline lives in ci/json-ratchet.toml.
stage "inline JSON ratchet (ci/json_ratchet.py)"
python3 ci/json_ratchet.py

stage "Windows-safe tracked paths (ci/windows_names.py)"
python3 ci/windows_names.py

stage "cargo fmt --check (workspace)"
cargo fmt --check --all

# Advisory, like clippy: the giant files grew because every feature appended to
# them, and nobody noticed until they were 9k lines. This makes the size visible
# on every run instead. New logic belongs in a new module next to the big file.
size_limit=2000
stage "Rust files over ${size_limit} lines (advisory)"
git ls-files '*.rs' | xargs wc -l | awk -v lim="$size_limit" '$2 != "total" && $1 > lim' | sort -rn || true

if ! $quick; then
  stage "cargo clippy -D warnings (workspace)"
  cargo clippy --workspace --all-targets -- -D warnings
fi

# The dashboard is a Trunk-built WASM bundle that lmgw-core serves at `/` (from
# disk in debug), and tests/it/web_pages.rs asserts it is really served — so the
# bundle has to exist before the suite runs. Cheap after the first build.
# LMGW_UI_BUNDLE_REQUIRED tells the tests that read the served bundle
# (tests/it/ui_scripts.rs) that it is there: without it they fail rather than
# skip. A plain `cargo test` without a bundle skips them and says so.
export LMGW_UI_BUNDLE_REQUIRED=1
if $changed && [[ "$RUN_TRUNK" == 0 ]]; then
  echo "==> trunk build skipped (see the selection above)"
else
  stage "trunk build (lmgw-ui)"
  if command -v trunk >/dev/null; then
    (cd crates/lmgw-ui && trunk build)
  elif [[ ! -f crates/lmgw-ui/dist/index.html ]]; then
    echo "ERROR: trunk is not installed and crates/lmgw-ui/dist/ is empty." >&2
    echo "       Install it with ci/install-build-deps.sh." >&2
    exit 1
  else
    echo "trunk not installed — reusing the existing crates/lmgw-ui/dist/"
  fi
fi

# lmgw-client is sans-IO and builds for wasm32 (the dashboard) and natively
# (a desktop client): the workspace build and clippy check it natively, and
# trunk compiles it for wasm32 only when trunk runs. This checks the crate's
# library for wasm32 on its own, so a change to it is checked for the
# dashboard's target also when trunk is skipped (client-apps design §4.1).
#
# Its `tls` feature is the device link's pinned TLS (device link design
# §6.3): rustls with no crypto provider, which the apps (Kai desktop, Kai
# mobile) bring. Nothing in the workspace enables it, and the crate's tests
# build that module with providers of their own, so this checks the lean
# configuration the apps build, on the same selection as the wasm32 check.
if $changed && [[ "$RUN_CLIENT_WASM" == 0 ]]; then
  echo "==> lmgw-client wasm32 and tls checks skipped (see the selection above)"
else
  stage "lmgw-client for wasm32 (cargo check)"
  cargo check -p lmgw-client --target wasm32-unknown-unknown
  stage "lmgw-client with its tls feature, no provider (cargo check)"
  cargo check -p lmgw-client --features tls
fi

# The page's audio worklets are JavaScript that no Rust test reaches: the
# resampler's quality and the player's barge-in accounting are checked offline
# in Node (scripts/worklet-check.mjs, chat-voice §11). Skipped, visibly, where
# node is not installed.
if $changed && [[ "$RUN_WORKLET" == 0 ]]; then
  echo "==> worklet check skipped (see the selection above)"
else
  stage "worklet check (node)"
  if command -v node >/dev/null; then
    node scripts/worklet-check.mjs
  else
    echo "node not installed: scripts/worklet-check.mjs skipped"
  fi
fi

# scripts/publish-github.sh decides what reaches the public repo. Its test builds temp repos
# under target/ with a local bare repo standing in for GitHub; nothing leaves the machine.
if $changed && [[ "$RUN_PUBLISH" == 0 ]]; then
  echo "==> publish script check skipped (see the selection above)"
else
  stage "publish script check (temp repos)"
  python3 scripts/publish_github_test.py
fi

# scripts/compat-live.sh is the manual live API compatibility check (api-compat design); its
# wire rules, error classification and run diff are pure Python, tested here on fixed samples
# (no network, no lmgw, no SDKs).
if $changed && [[ "$RUN_COMPAT" == 0 ]]; then
  echo "==> compat rules check skipped (see the selection above)"
else
  stage "compat rules check (scripts/compat_live_test.py)"
  python3 scripts/compat_live_test.py
fi

# scripts/multi-card-measure.py is WP0 of the device-ledger design, run by hand against a live
# lmgw on a machine with several cards; its parsing, plans and free-memory checks, and its
# clean-up against a fake lmgw, are tested here (no network, no lmgw, no GPU).
if $changed && [[ "$RUN_CARDS" == 0 ]]; then
  echo "==> multi-card measurement check skipped (see the selection above)"
else
  stage "multi-card measurement check (scripts/multi_card_measure_test.py)"
  python3 scripts/multi_card_measure_test.py
fi

# scripts/convert-compare.py is WP0b of the document-conversion design, run by hand, where the documents are,
# against a docling-serve and an lmgw; its privacy guard (whitelist, scan, what it prints), its
# report and its resume are tested here against two mock servers on loopback (no network, no
# lmgw, no docling-serve).
if $changed && [[ "$RUN_CONVERT_COMPARE" == 0 ]]; then
  echo "==> comparison script check skipped (see the selection above)"
else
  stage "comparison script check (scripts/convert_compare_test.py)"
  python3 scripts/convert_compare_test.py
fi

# scripts/seed_guard.py stands between the seed and setup scripts and production (port 8001, its data
# dir). Its test is offline: a fake home and data dirs under a temp dir, names from a table, one
# stand-in gateway on an ephemeral loopback port. Where unshare can make one, it runs in a network
# namespace of its own, so even a broken guard has no production port to reach.
if $changed && [[ "$RUN_SEED_GUARD" == 0 ]]; then
  echo "==> seed guard check skipped (see the selection above)"
else
  stage "seed guard check (scripts/seed_guard_test.py)"
  if command -v ip >/dev/null && unshare -rn true 2>/dev/null; then
    unshare -rn sh -c 'ip link set lo up && exec python3 scripts/seed_guard_test.py'
  else
    echo "unshare -rn or ip not available: the seed guard test runs in this network namespace"
    python3 scripts/seed_guard_test.py
  fi
fi

# scripts/window-frame.py draws the README screenshots' window frame the way the shell's does; its
# test compares the shadow, the radius and the scale it copies with the shell's sources and frames a
# made-up shot (no browser, no lmgw).
if $changed && [[ "$RUN_FRAME" == 0 ]]; then
  echo "==> window frame check skipped (see the selection above)"
else
  stage "window frame check (scripts/window_frame_test.py)"
  python3 scripts/window_frame_test.py
fi

# ci/rpm_guard.py stands between the bundle and what root installs (ci/build.sh runs it on
# every RPM). Its test builds sample RPMs with rpmbuild under target/ (no root, no network;
# skipped, visibly, without rpm-build) and checks ci/rpm-allowlist.toml against what
# src-tauri/tauri.conf.json bundles.
if $changed && [[ "$RUN_RPM_GUARD" == 0 ]]; then
  echo "==> RPM guard check skipped (see the selection above)"
else
  stage "RPM guard check (sample RPMs)"
  python3 ci/rpm_guard_test.py
  # Its counterpart for the Arch package (the same allowlist): sample tars, no tools.
  python3 ci/arch_guard_test.py
fi

# The document-conversion tests that run poppler, tesseract, pandoc, LibreOffice or ffmpeg
# skip themselves where the tool is not installed (a skipped test passes). Said here, before
# the suite, so a gate that ran none of them says so in its output instead of looking like one
# that ran them all. lmgw's own reader (crates/lmgw-doc-reader) is built by cargo and is never
# among the missing.
doc_tools_missing=()
for tool in pdftotext pdftoppm pdftohtml tesseract pandoc soffice ffmpeg; do
  command -v "$tool" >/dev/null || doc_tools_missing+=("$tool")
done
if ((${#doc_tools_missing[@]})); then
  echo "==> NOTE: not installed here: ${doc_tools_missing[*]}. The document-conversion tests" \
       "that run them are SKIPPED (PDF layout: poppler-utils; text recognition: tesseract and" \
       "poppler-utils; RTF, LaTeX and Word equations: pandoc; old Word and PowerPoint files:" \
       "LibreOffice (soffice); the sound of videos: ffmpeg); the suite below passes without" \
       "having run them."
else
  echo "==> document tools for the suite: poppler-utils, tesseract, pandoc, LibreOffice and" \
       "ffmpeg are installed, so the PDF, text-recognition, pandoc, LibreOffice and video" \
       "tests run."
fi

if $changed && have_nextest; then
  stage "cargo nextest run --workspace (selected tests)"
  cargo nextest run --workspace -E "$NEXTEST_FILTER"
  # Doctests belong to the full check: they would cost the separate
  # `cargo test --doc` build that has_doctests explains.
  echo "==> doctests: full check only"
elif have_nextest; then
  stage "cargo nextest run --workspace"
  cargo nextest run --workspace
  stage "doctests (cargo test --doc)"
  if has_doctests; then
    cargo test --workspace --doc
  else
    echo "no doctests: no doc comment in the workspace holds a Rust code block, so"
    echo "cargo test --doc has nothing to run (ci/check.sh's has_doctests)"
  fi
else
  stage "cargo test --workspace (cargo-nextest not installed)"
  echo "NOTE: cargo-nextest is not installed, so the suite runs under cargo test: one"
  echo "      process per test binary, several times slower here (lmgw-core's tests/it"
  echo "      took 359 s against 36 s, 2026-10-03), and known flakes are not retried."
  if $changed; then
    echo "      --changed narrows the tests through nextest filters, so this is the WHOLE"
    echo "      suite, not the selection printed above."
  fi
  echo "      Install it with: cargo install cargo-nextest --locked"
  cargo test --workspace
fi

stage_close
