#!/usr/bin/env bash
# One-shot build for the WAC compose demo.
#
#   1. Builds the two leaves and the router as wasm32-wasip2
#      components (each a `.wasm` under target/wasm32-wasip2/release/).
#   2. Runs `wac compose` to wire them together per compose.wac,
#      producing dist/composed.wasm — a valid wasi:http/proxy
#      component.
#
# Run:   ./build.sh
# Then:  wasmos http serve dist/composed.wasm --listen 127.0.0.1:8096
#        curl :8096/greeter/anything
#        curl :8096/status
#        curl :8096/nope     # 404
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
cd "$HERE"

# --- prerequisites ---------------------------------------------------
# wac is not part of the wasmos-httpd build. If it's missing, print
# the exact install command instead of a cryptic `command not found`.
if ! command -v wac >/dev/null 2>&1; then
  echo "error: wac not found on PATH" >&2
  echo "install: cargo install wac-cli" >&2
  exit 127
fi

# wasm32-wasip2 target is required for all three cargo builds below.
# rustc silently produces a WASI-preview1 module on wasm32-unknown-unknown
# and links miss without the preview2 target sysroot.
if ! rustup target list --installed 2>/dev/null | grep -qx wasm32-wasip2; then
  echo "info: adding wasm32-wasip2 target via rustup" >&2
  rustup target add wasm32-wasip2
fi

# --- build the three components ---------------------------------------
# Release profile matches the root workspace: opt-level="s" + lto for
# a small composed artifact. Each cargo invocation writes its .wasm to
# target/wasm32-wasip2/release/<name>.wasm.
echo "==> building greeter leaf"
cargo build --release --target wasm32-wasip2 -p wac-compose-greeter

echo "==> building status leaf"
cargo build --release --target wasm32-wasip2 -p wac-compose-status

echo "==> building router"
cargo build --release --target wasm32-wasip2 -p wac-compose-router

GREETER="target/wasm32-wasip2/release/wac_compose_greeter.wasm"
STATUS="target/wasm32-wasip2/release/wac_compose_status.wasm"
ROUTER="target/wasm32-wasip2/release/wac_compose_router.wasm"

for f in "$GREETER" "$STATUS" "$ROUTER"; do
  [[ -s "$f" ]] || { echo "error: expected $f but it's missing or empty" >&2; exit 1; }
done

# --- compose ---------------------------------------------------------
# `--dep <pkg>=<path>` binds a package name used in compose.wac to a
# concrete .wasm on disk. Each of our components is its own package
# (wasmos:greeter, wasmos:status, wasmos:router) — the package names
# come from the `package` directive baked into each .wasm's component
# metadata by wit-bindgen.
mkdir -p dist
OUT="dist/composed.wasm"

echo "==> composing"
wac compose \
  --dep "wasmos:greeter=$GREETER" \
  --dep "wasmos:status=$STATUS" \
  --dep "wasmos:router=$ROUTER" \
  -o "$OUT" \
  compose.wac

echo "composed artifact: $OUT ($(wc -c <"$OUT") bytes)"
echo ""
echo "next:"
echo "  wasmos http serve $HERE/$OUT --listen 127.0.0.1:8096"
echo "  curl -s http://127.0.0.1:8096/greeter/hi"
echo "  curl -s http://127.0.0.1:8096/status"
echo "  curl -si http://127.0.0.1:8096/nope"
