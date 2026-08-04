#!/usr/bin/env bash
# Continuity demo runner.
#
# Drives the wasm-continuity example binaries end-to-end to demonstrate:
#   step 1 — single-process freeze/restore round-trip.
#   step 2 — cross-process: one binary freezes to disk, another restores.
#
# The demo binaries live in the sibling wasm-continuity checkout (see
# docs/continuity-demo.md). Override the path via WASM_CONTINUITY_DIR
# if your checkout is elsewhere.

set -euo pipefail

WASM_CONTINUITY_DIR="${WASM_CONTINUITY_DIR:-$HOME/git/wasm-continuity}"

if [[ ! -d "$WASM_CONTINUITY_DIR" ]]; then
  echo "error: WASM_CONTINUITY_DIR=$WASM_CONTINUITY_DIR does not exist." >&2
  echo "Clone https://github.com/wasmos/wasm-continuity or set WASM_CONTINUITY_DIR." >&2
  exit 1
fi

ENVELOPE_PATH="$(mktemp -t continuity-envelope-XXXXXX.json)"
trap 'rm -f "$ENVELOPE_PATH"' EXIT

echo "--------------------------------------------------------------------"
echo "  Ladder step 1 — single-process freeze/restore"
echo "--------------------------------------------------------------------"
(
  cd "$WASM_CONTINUITY_DIR"
  cargo run --quiet -p wasm-continuity-example-counter \
    --example single_process_roundtrip
)

echo
echo "--------------------------------------------------------------------"
echo "  Ladder step 2a — cross-process freeze (writes $ENVELOPE_PATH)"
echo "--------------------------------------------------------------------"
(
  cd "$WASM_CONTINUITY_DIR"
  cargo run --quiet -p wasm-continuity-example-counter \
    --example cross_process_freeze -- "$ENVELOPE_PATH" 7
)

echo
echo "--------------------------------------------------------------------"
echo "  envelope on disk — $(wc -c < "$ENVELOPE_PATH") bytes of JSON"
echo "--------------------------------------------------------------------"

echo
echo "--------------------------------------------------------------------"
echo "  Ladder step 2b — cross-process restore (reads $ENVELOPE_PATH)"
echo "--------------------------------------------------------------------"
(
  cd "$WASM_CONTINUITY_DIR"
  cargo run --quiet -p wasm-continuity-example-counter \
    --example cross_process_restore -- "$ENVELOPE_PATH"
)

echo
echo "OK: server-suspends/browser-resumes is proven up to the cross-process"
echo "boundary. The wasmtime -> browser step needs a browser adapter for"
echo "wasm-continuity's execution surface. See docs/continuity-demo.md."
