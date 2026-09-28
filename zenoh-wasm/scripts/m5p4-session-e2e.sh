#!/usr/bin/env bash
#
# Milestone 5 Phase 4 — session-component end-to-end reproducer.
#
# Builds:
#   - zenohd (release) from upstream/zenoh, if missing.
#   - The wasi-tcp link component and the session component, if either
#     .wasm is missing.
# Composes:
#   - session-component + wasi-tcp-component via `wac plug` into
#     target/m5p4/session-composed.wasm.
# Runs:
#   - A native zenohd on 127.0.0.1:7447 (background, cleaned on exit).
#   - The m5p4 host driver, which loads the composed component and
#     asks it to open a session, publish, subscribe, receive its own
#     echo, close cleanly. Prints "session roundtrip OK" on success.
#
# Assumes the caller has:
#   - Normalized upstream/zenoh to 1.9.0 (git submodule update).
#   - Applied every patch under patches/0001..0019.
#   - Has cargo, rustup with wasm32-wasip2 target, cargo-component,
#     wasmtime (as a Rust dep), and wac on PATH.
#
# Same overall shape as scripts/m4b-e2e.sh.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_ENDPOINT:=tcp/127.0.0.1:7447}"
: "${ZENOH_M5P4_ADDR:=127.0.0.1:7447}"
: "${RUST_LOG:=info,zenoh_transport=debug}"
: "${LOG_DIR:=$(mktemp -d -t m5p4-e2e-XXXXXX)}"

export ZENOH_M5P4_ADDR RUST_LOG

echo "[m5p4-e2e] repo root:        $REPO_ROOT"
echo "[m5p4-e2e] zenohd listen:    $ZENOH_ENDPOINT"
echo "[m5p4-e2e] wasm target:      $ZENOH_M5P4_ADDR"
echo "[m5p4-e2e] log dir:          $LOG_DIR"

ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
WASI_TCP_WASM="crates/zenoh-wasm-link-wasi-tcp-component/target/wasm32-wasip2/release/zenoh_wasm_link_wasi_tcp_component.wasm"
SESSION_WASM="crates/zenoh-wasm-session-component/target/wasm32-wasip2/release/zenoh_wasm_session_component.wasm"
COMPOSED_DIR="target/m5p4"
COMPOSED_WASM="${COMPOSED_DIR}/session-composed.wasm"

# ---------------------------------------------------------------------
# Build phase.
# ---------------------------------------------------------------------
if [[ ! -x "$ZENOHD_BIN" ]]; then
  echo "[m5p4-e2e] building zenohd (release)..."
  cargo build --release --package zenohd \
    --manifest-path upstream/zenoh/Cargo.toml
fi

if [[ ! -f "$WASI_TCP_WASM" ]]; then
  echo "[m5p4-e2e] building wasi-tcp link component..."
  cargo component build --release --target wasm32-wasip2 \
    --manifest-path crates/zenoh-wasm-link-wasi-tcp-component/Cargo.toml
fi

if [[ ! -f "$SESSION_WASM" ]]; then
  echo "[m5p4-e2e] building session component..."
  cargo component build --release --target wasm32-wasip2 \
    --manifest-path crates/zenoh-wasm-session-component/Cargo.toml
fi

mkdir -p "$COMPOSED_DIR"
echo "[m5p4-e2e] composing session + wasi-tcp -> $COMPOSED_WASM"
wac plug "$SESSION_WASM" \
  --plug "$WASI_TCP_WASM" \
  -o "$COMPOSED_WASM"

# Confirm the composed component only imports WASI (no dangling
# zenoh:runtime/link* imports left).
echo "[m5p4-e2e] composed imports (top-level):"
wasm-tools component wit "$COMPOSED_WASM" 2>&1 | sed -n '/^world root/,/^}/p' | sed -n 's/^  \(import [^;]*\);/  \1/p'

export ZENOH_M5P4_COMPOSED="$(pwd)/$COMPOSED_WASM"

# ---------------------------------------------------------------------
# Boot zenohd.
# ---------------------------------------------------------------------
ZENOHD_LOG="$LOG_DIR/zenohd.log"
HOST_LOG="$LOG_DIR/host.log"

echo "[m5p4-e2e] starting zenohd..."
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
  --no-multicast-scouting -l "$ZENOH_ENDPOINT" \
  > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m5p4-e2e] zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
  local rc=$?
  if kill -0 "$ZENOHD_PID" 2>/dev/null; then
    echo "[m5p4-e2e] stopping zenohd (pid=$ZENOHD_PID)..."
    kill "$ZENOHD_PID" 2>/dev/null || true
    wait "$ZENOHD_PID" 2>/dev/null || true
  fi
  echo "[m5p4-e2e] logs preserved in $LOG_DIR"
  exit "$rc"
}
trap cleanup EXIT INT TERM

# Wait up to 10s for zenohd readiness.
for _ in $(seq 1 100); do
  if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then
    break
  fi
  sleep 0.1
done

if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
  echo "[m5p4-e2e] zenohd did not report readiness within 10s"
  tail -20 "$ZENOHD_LOG" || true
  exit 2
fi

# ---------------------------------------------------------------------
# Run the m5p4 host driver.
# ---------------------------------------------------------------------
echo "[m5p4-e2e] running host driver..."
set +e
cargo run --release --manifest-path crates/zenoh-wasm-m5p4-session-host/Cargo.toml \
  > "$HOST_LOG" 2>&1
HOST_RC=$?
set -e
echo "[m5p4-e2e] host exit=$HOST_RC log=$HOST_LOG"
echo "--- host tail ---"
tail -40 "$HOST_LOG" || true
echo "--- zenohd handshake events ---"
grep -E "TCP connection|InitSyn|InitAck|OpenSyn|OpenAck|New transport opened|early eof" "$ZENOHD_LOG" || true

if [[ $HOST_RC -eq 0 ]]; then
  # Milestone 7 assertion: both round-trips must have completed. The
  # host prints two OK lines (`session roundtrip OK` for pub/sub, then
  # `get/queryable roundtrip OK` for milestone 7's get/queryable
  # extension). Fail the script if either line is missing even when
  # the host exited 0.
  if ! grep -q "^session roundtrip OK$" "$HOST_LOG"; then
    echo "[m5p4-e2e] host did NOT print 'session roundtrip OK'"
    HOST_RC=3
  fi
  if ! grep -q "^get/queryable roundtrip OK$" "$HOST_LOG"; then
    echo "[m5p4-e2e] host did NOT print 'get/queryable roundtrip OK' (milestone 7)"
    HOST_RC=4
  fi
fi

exit "$HOST_RC"
