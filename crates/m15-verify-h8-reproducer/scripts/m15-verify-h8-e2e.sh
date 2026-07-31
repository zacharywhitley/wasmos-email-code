#!/usr/bin/env bash
#
# Milestone 15-verify-h8 — end-to-end reproducer runner.
#
# Isolates H8: does a JSPI-suspending host-import call from inside
# `Runtime::block_on` block tokio's timer wheel from advancing during
# the suspension?
#
# Runs three configurations:
#
#   (α) native control     — cargo run (host stub sleeps 5s in-thread).
#                            Baseline for what "blocking the scheduler"
#                            looks like when the platform is well-known
#                            (single-threaded tokio + std::thread::sleep).
#
#   (β) jco transpile default (asyncify) + Node driver — the
#       fake:host/blocking-io#recv import is wrapped by asyncify's
#       stack-unwind checkpointing. When recv suspends, the JS event
#       loop runs but the wasm stack is frozen, so nothing polls
#       tokio's wheel.
#
#   (γ) jco transpile --async-mode jspi with the fake recv marked as
#       async — recv is wrapped in `WebAssembly.Suspending`. Under
#       Node 22.4+ this is native JSPI (no asyncify overhead). The
#       actual M11 path uses this shape.
#
# What each outcome means (marker fires at ~500ms vs ~recv+ε):
#
#   marker@~500ms in (γ)  → H8 REFUTED. JSPI-suspending host import does
#                           NOT block tokio's timer wheel from firing.
#   marker@~5000ms in (γ) → H8 CONFIRMED. Any JSPI-suspending non-tokio
#                           host import freezes the wheel until the
#                           suspending Promise resolves. M15 must target
#                           a fix that either (a) avoids the suspension
#                           or (b) drives the wheel from outside wasm.
#
# Prerequisites:
#   * rustup with wasm32-wasip2 target
#   * jco on PATH (or npx to bootstrap)
#   * Node >= 22.4 (stable JSPI + WebAssembly.Suspending); 26.x known good
#   * @bytecodealliance/preview2-shim available (installed per-run into $WORK)

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "$REPO_ROOT"

WORK="${WORK:-$(mktemp -d -t m15-h8-XXXXXX)}"
echo "[m15-h8] repo root: $REPO_ROOT"
echo "[m15-h8] work dir:  $WORK"

CRATE="crates/m15-verify-h8-reproducer"
COMPONENT="$CRATE/target/wasm32-wasip2/release/variant-h8.wasm"

# ---- (α) native control ----
echo
echo "[m15-h8] === (α) native control (cargo run) ==="
cargo run --release --manifest-path "$CRATE/Cargo.toml" --bin variant-h8 2>&1

# ---- (1) build wasm component ----
echo
echo "[m15-h8] step 1: cargo build --release --target wasm32-wasip2"
cargo build --release --target wasm32-wasip2 \
    --manifest-path "$CRATE/Cargo.toml" \
    --bin variant-h8 >&2

echo "[m15-h8]   component: $COMPONENT ($(wc -c < "$COMPONENT" | tr -d ' ') bytes)"

# ---- (2) pick jco cmd ----
if command -v jco >/dev/null 2>&1; then
    JCO_CMD=(jco)
else
    JCO_CMD=(npx --yes @bytecodealliance/jco)
fi

# ---- (3) preview2-shim install ----
cat > "$WORK/package.json" <<'PKG'
{
  "name": "m15-verify-h8-driver",
  "version": "0.0.0",
  "type": "module",
  "private": true
}
PKG
npm --prefix "$WORK" install --no-package-lock --no-audit --no-fund \
    @bytecodealliance/preview2-shim 2>&1 | tail -1

# ---- (4) transpile default (asyncify) ----
ASYNCIFY_DIR="$WORK/asyncify"
echo
echo "[m15-h8] step 2: jco transpile (default = asyncify) → $ASYNCIFY_DIR"
"${JCO_CMD[@]}" transpile "$COMPONENT" \
    -o "$ASYNCIFY_DIR" \
    --name variant-h8 \
    --map "fake:host/blocking-io=$REPO_ROOT/$CRATE/host-impl/blocking-io.mjs" 2>&1 | tail -3

# ---- (5) transpile jspi ----
JSPI_DIR="$WORK/jspi"
echo
echo "[m15-h8] step 3: jco transpile --async-mode jspi → $JSPI_DIR"
"${JCO_CMD[@]}" transpile "$COMPONENT" \
    -o "$JSPI_DIR" \
    --name variant-h8 \
    --async-mode jspi \
    --async-imports 'fake:host/blocking-io@0.1.0#recv' \
    --async-exports 'wasi:cli/run@0.2.0#run' \
    --map "fake:host/blocking-io=$REPO_ROOT/$CRATE/host-impl/blocking-io.mjs" 2>&1 | tail -3

# Quick sanity check: JSPI transpile output should contain
# `WebAssembly.Suspending` wrappers.
if grep -q 'WebAssembly.Suspending' "$JSPI_DIR/variant-h8.js" 2>/dev/null; then
    echo "[m15-h8]   sanity: JSPI transpile contains WebAssembly.Suspending ✓"
else
    echo "[m15-h8]   sanity: JSPI transpile MISSING WebAssembly.Suspending ✗"
    grep -l 'WebAssembly.Suspending' "$JSPI_DIR"/*.js "$JSPI_DIR"/**/*.js 2>/dev/null || true
fi

# Copy driver into work dir so its relative imports resolve.
cp "$CRATE/driver/main.mjs" "$WORK/driver.mjs"

# ---- (6) run each config ----
run_config() {
    local label="$1"
    local dir="$2"
    echo
    echo "[m15-h8] === $label ==="
    ( cd "$WORK" && node driver.mjs "$dir" )
}

run_config "(β) asyncify"                    "$ASYNCIFY_DIR"
run_config "(γ) jspi + async-imports recv"   "$JSPI_DIR"

echo
echo "[m15-h8] work dir preserved: $WORK"
