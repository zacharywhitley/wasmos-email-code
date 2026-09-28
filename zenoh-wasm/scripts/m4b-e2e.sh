#!/usr/bin/env bash
#
# Milestone 4b — end-to-end reproducer.
#
# Boots a native zenohd (built from `upstream/zenoh` at 1.9.0 + patches
# 0001-0014), waits for it to be listening, runs the wasip2 demo under
# wasmtime with the WASI-sockets capability grants, and tears zenohd down
# on exit. Writes zenohd and demo logs into a per-run temp directory
# and prints their paths at the end.
#
# Assumes the caller has already:
#   - normalized upstream/zenoh to 1.9.0 (`git submodule update --init`)
#   - applied every patch under patches/0001..0014
#   - has cargo, rustup with wasm32-wasip2 target, and wasmtime on PATH
#
# See docs/milestone-4b-end-to-end-run.md for the full recipe, the
# expected outcome under the current patch chain, and the diagnostics
# to look for.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_ENDPOINT:=tcp/127.0.0.1:7447}"
: "${ZENOH_M4B_ADDR:=127.0.0.1:7447}"
# zenoh_transport=debug is enough to surface the Init/Open FSM events the
# post-run summary greps for. Bump to `zenoh_transport=trace` to see the
# full message payloads (whatami, zid, cookie, ext_* extensions).
: "${RUST_LOG:=info,zenoh_transport=debug,zenoh_transport::unicast::establishment=trace}"
: "${LOG_DIR:=$(mktemp -d -t m4b-e2e-XXXXXX)}"

export ZENOH_M4B_ADDR RUST_LOG

echo "[m4b-e2e] repo root:     $REPO_ROOT"
echo "[m4b-e2e] zenohd listen: $ZENOH_ENDPOINT"
echo "[m4b-e2e] wasm target:   $ZENOH_M4B_ADDR"
echo "[m4b-e2e] log dir:       $LOG_DIR"

ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
DEMO_WASM="crates/zenoh-wasm-m4b-demo/target/wasm32-wasip2/release/zenoh-wasm-m4b-demo.wasm"

if [[ ! -x "$ZENOHD_BIN" ]]; then
  echo "[m4b-e2e] building zenohd (release)..."
  cargo build --release --package zenohd \
    --manifest-path upstream/zenoh/Cargo.toml
fi

if [[ ! -f "$DEMO_WASM" ]]; then
  echo "[m4b-e2e] building m4b demo (wasm32-wasip2, release, link-memory)..."
  cargo build --manifest-path crates/zenoh-wasm-m4b-demo/Cargo.toml \
    --target wasm32-wasip2 --release --no-default-features --features link-memory
fi

ZENOHD_LOG="$LOG_DIR/zenohd.log"
DEMO_LOG="$LOG_DIR/demo.log"

echo "[m4b-e2e] starting zenohd..."
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
  --no-multicast-scouting -l "$ZENOH_ENDPOINT" \
  > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m4b-e2e] zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
  local rc=$?
  if kill -0 "$ZENOHD_PID" 2>/dev/null; then
    echo "[m4b-e2e] stopping zenohd (pid=$ZENOHD_PID)..."
    kill "$ZENOHD_PID" 2>/dev/null || true
    wait "$ZENOHD_PID" 2>/dev/null || true
  fi
  echo "[m4b-e2e] logs preserved in $LOG_DIR"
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
  echo "[m4b-e2e] zenohd did not report readiness within 10s"
  echo "[m4b-e2e] last zenohd log lines:"
  tail -20 "$ZENOHD_LOG" || true
  exit 2
fi

echo "[m4b-e2e] running wasmtime demo..."
set +e
wasmtime run -S inherit-network -S tcp "$DEMO_WASM" > "$DEMO_LOG" 2>&1
DEMO_RC=$?
set -e
echo "[m4b-e2e] demo exit=$DEMO_RC log=$DEMO_LOG"
echo "--- demo tail ---"
tail -30 "$DEMO_LOG" || true
echo "--- zenohd handshake events ---"
grep -E "TCP connection|InitSyn|InitAck|OpenSyn|OpenAck|New transport opened|early eof" "$ZENOHD_LOG" || true

exit "$DEMO_RC"
