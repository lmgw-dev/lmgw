#!/usr/bin/env bash
# Records Hugging Face's answers for find-a-model's regression set (design
# §4.4, D38, WP4): the 28 queries of tests/it/hf_find/regression.rs and its
# later ones (`LATER`), each on a 24 GiB and an 8 GiB card, through lmgw's
# own finder, each with the walk that reads no header and with one whose
# headers all say "too big" (no header is read from the hub), so the
# recording holds exactly the reads the rules make on either path. It
# writes only crates/lmgw-core/tests/fixtures/hf_find/ (index.json and
# answers.zip). HF_TOKEN, when this shell has it, rides each request as its
# bearer header only, never into the recording; without it the requests
# are anonymous.
# Re-run it when a rule asks the hub something the last recording lacks
# (the regression test names the read), when the finder reads a new field
# of a listing (`HubModel`; loading the recording names the missing field),
# or to refresh the hub's answers; then check the table's cards again.
# With --add it keeps the last recording's answers and reads only what they
# lack (a new query, a new read), so the cards recorded before stay as they
# were; a new field of `HubModel` needs a whole recording instead.
#
# Usage: scripts/hf-find-record.sh [--add]
# A whole recording is about 230 hub requests (one per answer kept: 228 on
# 2026-12-12), and an --add run only the reads the last recording lacks (80
# that day). Anonymous requests share the hub's 500 per 5 minutes with
# everything else this connection sends it; with HF_TOKEN set the account's
# higher limit applies. A rate-limited run saves nothing and says so.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# HF_TOKEN stays (the request header only); the other token variable, an
# endpoint elsewhere and a stale --add don't reach the recording.
unset HUGGING_FACE_HUB_TOKEN HF_ENDPOINT LMGW_HF_FIND_ADD

case "${1:-}" in
  --add) export LMGW_HF_FIND_ADD=1 ;;
  "") ;;
  *) echo "usage: $0 [--add]" >&2; exit 2 ;;
esac

export LMGW_HF_FIND_RECORD
LMGW_HF_FIND_RECORD="$(date -u +%F)"

run=(cargo test --workspace --test it -- --ignored --exact
  hf_find::regression::record_the_queries --nocapture)
# One of the machine's build slots, as every cargo command here takes.
scripts/build-slot.sh "${run[@]}"
ls -l crates/lmgw-core/tests/fixtures/hf_find/
