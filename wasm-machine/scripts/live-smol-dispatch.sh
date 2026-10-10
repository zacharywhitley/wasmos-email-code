#!/usr/bin/env bash
# M-full — live verification of the wasm32-wasip2 → webmachine-controld
# HTTP dispatch path.
#
# Builds v86-component for wasm32-wasip2, starts a tiny netcat HTTP
# sink on a free port, and runs the compiled wasm through wasmtime
# with --wasi http=y against the sink. Dumps the captured request so
# an operator can confirm the wire-shape matches the serializer
# contract in src/smol_dispatch.rs.
#
# Requires: cargo + wasm32-wasip2 target + wasmtime 20+ + nc.
# No bubblewrap / Linux kernel features needed — this verifies the
# wasm bin's HTTP egress, not the containment layer.

set -eu

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WASM="$REPO_ROOT/wasm-machine/target/wasm32-wasip2/debug/v86.wasm"
CAPTURE="${CAPTURE:-/tmp/live-smol-dispatch-capture.$$}"

echo "=== Building v86-component wasm32-wasip2 ==="
(cd "$REPO_ROOT/wasm-machine" && cargo build -p v86-component --target wasm32-wasip2 >/dev/null)
echo "built: $(ls -l "$WASM" | awk '{print $5}') bytes"

# Pick a free port by letting nc bind to 0 first — macOS nc doesn't
# print the chosen port, so grab one from python instead.
PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')
echo "=== Starting nc sink on 127.0.0.1:$PORT ==="

# Fire a canned 200 OK response after reading the request headers +
# chunked body. Keep the connection open briefly so the client
# finishes reading.
(
  { printf 'HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}'; } \
    | nc -l "$PORT" > "$CAPTURE"
) &
NC_PID=$!
sleep 0.3

SPEC='{"registry_ref":"library/alpine:latest","resources":{"cpus":1,"memory_mb":128},"name":"m-full-live","arch":"arm64","env":{"A":"1"}}'

echo "=== Running wasmtime with -S http on v86.wasm smol-deploy ==="
wasmtime run -S http "$WASM" smol-deploy "http://127.0.0.1:$PORT" "$SPEC" >/dev/null || true

wait "$NC_PID" 2>/dev/null || true

echo "=== Captured request ==="
cat "$CAPTURE"
echo ""
echo "=== Done. Expected shape: ==="
echo "  POST /v1/machines/smol HTTP/1.1"
echo "  content-type: application/json"
echo "  transfer-encoding: chunked"
echo "  body = \$SPEC (JSON, sorted keys)"
