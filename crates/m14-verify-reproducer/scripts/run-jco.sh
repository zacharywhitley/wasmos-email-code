#!/usr/bin/env bash
#
# Milestone 14-verify-jco — reproducer runner for the H7 test.
#
# Builds variant1 for wasm32-wasip2, then runs it through THREE
# hosts to compare marker-fire timing:
#
#   (a) wasmtime  — the H6 reference; marker at ~500ms confirms H6 refuted.
#   (b) jco+Node WITHOUT --async-mode jspi — jco's asyncify-based host.
#   (c) jco+Node WITH --async-mode jspi + --async-wasi-imports —
#       forces JSPI on wasi:io/poll#poll and pollable.block, i.e. the
#       exact WASI imports tokio uses to park.
#
# H7 as stated ("jco+Node with JSPI computes wrong park deadlines")
# is CONFIRMED if (c) shows marker at ~3000ms (never), and REFUTED
# if (c) shows marker at ~500ms (same as (a)). Per M14-verify-jco run
# 2026-07-31: all three configs give marker at ~530ms — H7 refuted.
#
# Prerequisites:
#   * rustup with wasm32-wasip2 target
#   * wasmtime on PATH (any recent version)
#   * jco (via `jco` on PATH or npm-installable via `npx @bytecodealliance/jco`)
#   * Node >= 22.4 (stable JSPI + global WebSocket) — Node 26 known good
#   * @bytecodealliance/preview2-shim installed into an ambient package.json
#
# Repro from repo root:
#   ./crates/m14-verify-reproducer/scripts/run-jco.sh

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "$REPO_ROOT"

WORK="${WORK:-$(mktemp -d -t m14v-jco-XXXXXX)}"
echo "[m14v-jco] repo root: $REPO_ROOT"
echo "[m14v-jco] work dir:  $WORK"

VARIANT_WASM="crates/m14-verify-reproducer/target/wasm32-wasip2/release/variant1.wasm"

# ---- (1) build ----
echo "[m14v-jco] step 1/5: build variant1 (wasm32-wasip2 release)"
cargo build --release --target wasm32-wasip2 \
    --manifest-path crates/m14-verify-reproducer/Cargo.toml \
    --bin variant1 >&2

# ---- (2) wasmtime baseline ----
echo
echo "[m14v-jco] step 2/5: wasmtime baseline"
wasmtime "$VARIANT_WASM"

# ---- (3) pick jco cmd ----
if command -v jco >/dev/null 2>&1; then
    JCO_CMD=(jco)
else
    JCO_CMD=(npx --yes @bytecodealliance/jco)
fi

# ---- (4a) transpile without JSPI ----
NOJSPI_DIR="$WORK/nojspi"
echo
echo "[m14v-jco] step 3/5: jco transpile (default — no JSPI)"
"${JCO_CMD[@]}" transpile "$VARIANT_WASM" \
    -o "$NOJSPI_DIR" \
    --name variant1 2>&1 | tail -3

# ---- (4b) transpile with JSPI on wasi:io/poll ----
JSPI_DIR="$WORK/jspi-poll"
echo
echo "[m14v-jco] step 4/5: jco transpile (--async-mode jspi --async-wasi-imports)"
"${JCO_CMD[@]}" transpile "$VARIANT_WASM" \
    -o "$JSPI_DIR" \
    --name variant1 \
    --async-mode jspi \
    --async-wasi-imports \
    --async-exports 'wasi:cli/run@0.2.0#run' 2>&1 | tail -3

# ---- (5) driver + package.json + preview2-shim ----
cat > "$WORK/package.json" <<'PKG'
{
  "name": "m14-verify-jco-driver",
  "version": "0.0.0",
  "type": "module",
  "private": true
}
PKG
npm --prefix "$WORK" install --no-package-lock --no-audit --no-fund \
    @bytecodealliance/preview2-shim 2>&1 | tail -1

cat > "$WORK/driver.mjs" <<'DRV'
// The driver picks up the transpile output via a relative import.
// Pass the transpile dir as argv[2].
import { run } from `${process.argv[2]}/variant1.js`;
if (typeof WebAssembly.Suspending !== 'function') {
    console.error('WARN: WebAssembly.Suspending not present');
} else {
    console.error('WebAssembly.Suspending present');
}
try {
    await run.run();
    console.log('[driver] run returned normally');
} catch (err) {
    console.error(`[driver] run threw: ${err}`);
    process.exit(1);
}
DRV

# The ESM import statement above uses a template literal — Node's
# ESM importer won't accept a template in `import`. Rewrite the
# driver per-run to import a fixed path.
run_node() {
    local transpile_dir="$1"
    local label="$2"
    cat > "$WORK/driver-run.mjs" <<DRV
import { run } from '${transpile_dir}/variant1.js';
if (typeof WebAssembly.Suspending !== 'function') {
    console.error('WARN: WebAssembly.Suspending not present');
} else {
    console.error('WebAssembly.Suspending present');
}
try {
    await run.run();
    console.log('[driver] run returned normally');
} catch (err) {
    console.error(\`[driver] run threw: \${err}\`);
    process.exit(1);
}
DRV
    echo
    echo "[m14v-jco] --- run: $label ---"
    node "$WORK/driver-run.mjs"
}

echo
echo "[m14v-jco] step 5/5: run under Node"
run_node "$NOJSPI_DIR" "Node + default transpile (no JSPI)"
run_node "$JSPI_DIR"   "Node + --async-mode jspi + JSPI on wasi:io/poll"

echo
echo "[m14v-jco] work dir preserved: $WORK"
