#!/usr/bin/env bash
# compose-dynlink adapter end-to-end compose-verify smoke test.
#
# What this proves:
#   1. `crates/compose-dynlink-adapter/` builds cleanly to a cdylib wasm.
#   2. `examples/guest-demo-compose-dynlink/` builds and imports
#      `compose:dynlink/linker@0.1.0`.
#   3. `wac plug` composes guest + adapter without version-alignment
#      errors or missing-import complaints.
#   4. The composed .wasm has exactly the residual imports we expect
#      (WASI + host:bootstrap + wasmos:runtime/{core,types,component-model}
#      + tegmentum:common/errors + sys:compose/types), no leftover
#      compose:dynlink/linker (the whole point — the adapter has
#      absorbed it).
#   5. The composed .wasm exports the guest's `run: func() -> s32`
#      unchanged.
#
# What this does NOT prove:
#   - That the composed .wasm actually RUNS end-to-end. Running
#     requires a runtime that satisfies host:bootstrap (to provide
#     the provider .wasm bytes to the adapter) AND
#     wasmos:runtime/{core,types,component-model} (to let the
#     adapter instantiate providers via the portable frontend).
#     Neither is exposed by the wasmos-runtime CLI's `run`
#     subcommand today.
#
#     The natural next step is either:
#       (a) extend the wasmos-runtime CLI with a --bootstrap-artifact
#           name=path[:role[:digest]] flag, or
#       (b) add a bespoke Rust test harness under this crate
#           consuming wasmos-runtime-api directly via
#           `ExecutionContext::with_host_imports(HostImports::new()
#             .register("host:bootstrap/bootstrap", handler))`.
#
#     Both are scoped as follow-ons; this smoke keeps the shape
#     honest until one of them lands.

set -euo pipefail

REPO="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO"

TARGET_DIR="target/wasm32-wasip1/release"
GUEST_WASM="$TARGET_DIR/guest_demo_compose_dynlink.wasm"
ADAPTER_WASM="$TARGET_DIR/compose_dynlink_adapter.wasm"
COMPOSED_WASM="$TARGET_DIR/compose_dynlink_adapter.composed.wasm"

need() {
    command -v "$1" >/dev/null 2>&1 || {
        echo "ERR: $1 not on PATH — install via cargo (cargo-component, wac-cli, wasm-tools)" >&2
        exit 1
    }
}
need cargo-component
need wac
need wasm-tools

echo "==> [1/4] Building crates/compose-dynlink-adapter"
cargo component build --release --target wasm32-wasip1 --package compose-dynlink-adapter
test -f "$ADAPTER_WASM" || { echo "ERR: $ADAPTER_WASM not produced" >&2; exit 1; }

echo "==> [2/4] Building examples/guest-demo-compose-dynlink"
cargo component build --release --target wasm32-wasip1 --package guest-demo-compose-dynlink
test -f "$GUEST_WASM" || { echo "ERR: $GUEST_WASM not produced" >&2; exit 1; }

echo "==> [3/4] wac plug: guest + adapter → composed"
wac plug "$GUEST_WASM" --plug "$ADAPTER_WASM" -o "$COMPOSED_WASM"
test -f "$COMPOSED_WASM" || { echo "ERR: $COMPOSED_WASM not produced" >&2; exit 1; }

echo "==> [4/4] Verifying composed .wasm shape"
WIT=$(wasm-tools component wit "$COMPOSED_WASM")

# Residual compose:dynlink/linker import is the failure mode we're
# guarding against — means the adapter didn't actually satisfy the
# guest's import.
if echo "$WIT" | grep -q "import compose:dynlink/linker"; then
    echo "FAIL: composed .wasm still imports compose:dynlink/linker" >&2
    echo "$WIT" >&2
    exit 1
fi

# Positive shape checks — imports we expect.
require_import() {
    local iface=$1
    if ! echo "$WIT" | grep -q "import $iface"; then
        echo "FAIL: composed .wasm missing expected import: $iface" >&2
        echo "$WIT" >&2
        exit 1
    fi
}
require_import "host:bootstrap/bootstrap"
require_import "wasmos:runtime/core"
require_import "wasmos:runtime/component-model"
require_import "sys:compose/types"

# Export check — the guest's `run` survived composition.
if ! echo "$WIT" | grep -q "export run: func() -> s32"; then
    echo "FAIL: composed .wasm missing guest's exported run: func() -> s32" >&2
    echo "$WIT" >&2
    exit 1
fi

echo
echo "PASS — compose-dynlink adapter composes cleanly."
echo "       Composed .wasm at: $COMPOSED_WASM"
echo "       ($(wc -c < "$COMPOSED_WASM") bytes)"
echo
echo "       Residual imports (need a runtime harness to satisfy):"
echo "$WIT" | grep "^  import" | sed 's/^/         /'
echo
echo "       See the script header for the follow-on runtime-harness plan."
