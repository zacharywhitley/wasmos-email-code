#!/usr/bin/env bash
#
# Milestone 4c — end-to-end reproducer.
#
# Boots a native zenohd (built from `upstream/zenoh` at 1.9.0 + patches
# 0001-0017; `transport_ws` is part of `zenoh`'s default features, so no
# extra `--features` flag is needed) listening on `ws/…`, waits for it
# to be listening, then runs the browser demo under the
# wasm-bindgen-test-runner and a real browser (Firefox via geckodriver
# by default; Chromium via chromedriver if `CHROMEDRIVER` is set), tears
# zenohd down on exit.
#
# Assumes the caller has:
#   - normalized upstream/zenoh to 1.9.0 (`git submodule update --init`)
#   - applied every patch under patches/0001..0017
#   - has cargo, rustup with wasm32-unknown-unknown target, and one of
#     `geckodriver` / `chromedriver` on PATH
#   - installed `wasm-bindgen-cli` matching the workspace-resolved
#     wasm-bindgen version (see docs/milestone-4c-browser-websocket-run.md
#     §2 for the auto-installer one-liner)
#
# See docs/milestone-4c-browser-websocket-run.md for the full recipe,
# the expected outcome under the current patch chain, and diagnostics.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_ENDPOINT:=ws/127.0.0.1:7448}"
: "${ZENOH_M4C_URL:=ws://127.0.0.1:7448}"
: "${RUST_LOG:=info,zenoh_transport=debug,zenoh_transport::unicast::establishment=trace}"
: "${LOG_DIR:=$(mktemp -d -t m4c-e2e-XXXXXX)}"
: "${DRIVER:=firefox}"

# Bake the URL into the wasm at build time (browser has no env vars).
export ZENOH_M4C_URL RUST_LOG

# Runner discovery. Prefer whichever driver is on PATH; caller can
# force via GECKODRIVER or CHROMEDRIVER.
if [[ -z "${GECKODRIVER:-}" && -z "${CHROMEDRIVER:-}" ]]; then
  if command -v geckodriver >/dev/null; then
    export GECKODRIVER="$(command -v geckodriver)"
  elif command -v chromedriver >/dev/null; then
    export CHROMEDRIVER="$(command -v chromedriver)"
  else
    echo "[m4c-e2e] neither geckodriver nor chromedriver on PATH — install one or set GECKODRIVER / CHROMEDRIVER" >&2
    exit 2
  fi
fi

echo "[m4c-e2e] repo root:       $REPO_ROOT"
echo "[m4c-e2e] zenohd listen:   $ZENOH_ENDPOINT"
echo "[m4c-e2e] browser target:  $ZENOH_M4C_URL"
echo "[m4c-e2e] driver:          ${GECKODRIVER:-${CHROMEDRIVER:-none}}"
echo "[m4c-e2e] log dir:         $LOG_DIR"

ZENOHD_BIN="upstream/zenoh/target/release/zenohd"

if [[ ! -x "$ZENOHD_BIN" ]]; then
  # `transport_ws` is part of `zenoh`'s default feature set (see
  # `upstream/zenoh/zenoh/Cargo.toml` line 34-45), which zenohd inherits
  # via `default = ["zenoh/default"]`. No explicit --features flag is
  # required.
  echo "[m4c-e2e] building zenohd (release, defaults incl. transport_ws)..."
  cargo build --release -p zenohd \
    --manifest-path upstream/zenoh/Cargo.toml
fi

ZENOHD_LOG="$LOG_DIR/zenohd.log"
DEMO_LOG="$LOG_DIR/demo.log"

echo "[m4c-e2e] starting zenohd..."
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
  --no-multicast-scouting -l "$ZENOH_ENDPOINT" \
  > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m4c-e2e] zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
  local rc=$?
  if kill -0 "$ZENOHD_PID" 2>/dev/null; then
    echo "[m4c-e2e] stopping zenohd (pid=$ZENOHD_PID)..."
    kill "$ZENOHD_PID" 2>/dev/null || true
    wait "$ZENOHD_PID" 2>/dev/null || true
  fi
  echo "[m4c-e2e] logs preserved in $LOG_DIR"
  exit "$rc"
}
trap cleanup EXIT INT TERM

# Wait up to 10s for zenohd to report it is reachable.
for _ in $(seq 1 100); do
  if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then
    break
  fi
  sleep 0.1
done

if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
  echo "[m4c-e2e] zenohd did not report readiness within 10s"
  echo "[m4c-e2e] last zenohd log lines:"
  tail -20 "$ZENOHD_LOG" || true
  exit 2
fi

echo "[m4c-e2e] running browser demo under wasm-bindgen-test-runner..."
# NOTE: cargo config discovery walks upward from CWD, not from the manifest
# directory, so `cargo test --manifest-path crates/…/Cargo.toml` invoked
# from the repo root does NOT pick up `crates/zenoh-wasm-m4c-demo/.cargo/
# config.toml` and misses the `runner = "wasm-bindgen-test-runner"` line
# there. Result: cargo tries to `exec` the `.wasm` unit-test binary directly,
# which returns exit 126 ("cannot execute binary file") before the
# `#[wasm_bindgen_test]` in `tests/browser_e2e.rs` even runs.
# Force the runner via the env var (which cargo honours regardless of config
# discovery). See docs/milestone-4c-browser-run-follow-up.md (patch 0018).
set +e
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
  cargo test --manifest-path crates/zenoh-wasm-m4c-demo/Cargo.toml \
  --target wasm32-unknown-unknown --release --test browser_e2e \
  -- --nocapture \
  > "$DEMO_LOG" 2>&1
DEMO_RC=$?
set -e
echo "[m4c-e2e] demo exit=$DEMO_RC log=$DEMO_LOG"
echo "--- demo tail ---"
tail -60 "$DEMO_LOG" || true
echo "--- zenohd handshake events ---"
grep -E "connection|InitSyn|InitAck|OpenSyn|OpenAck|New transport opened|early eof|WS " "$ZENOHD_LOG" || true

exit "$DEMO_RC"
