#!/usr/bin/env bash
# Tier-1 v86 composectl plan: compose python.wasm (with the
# _v86_posix CPython extension wired in, from ~/git/python-wasm) against
# the v86 component that exports v86:posix/process@0.1.0 (default:
# v86-posix-stub from this repo; swap V86_COMPONENT_WASM to v86-posix-host
# once you want the real spawn impl). Composed artifact is the
# content-addressed `native-v86` env in the python-wasm
# tegmentum:py-offload/registry catalog.
#
# This lives in the v86 repo because it pins **this repo's** component
# digests and the helper layout this repo ships. python-wasm consumes
# the produced plan (or composes its own using its own scripts); the
# v86 side owns what gets plugged in for `v86:posix/process` and
# anything else this repo exports.
#
# Inputs (in order; their import_name must match what python.wasm declares):
#   - $PYTHON_WASM_REPO/deps/cpython/cross-build/wasm32-wasip2/python.wasm   (root)
#   - $HOME/git/compression-multiplexer/.../compression_multiplexer.wasm
#   - $HOME/git/crypto-hash-multiplexer/.../crypto_hash_multiplexer.wasm
#   - $HOME/git/hashing-multiplexer/.../hashing_multiplexer.wasm
#   - $V86_COMPONENT_WASM    (default: this repo's v86-posix-stub)
#
# Outputs:
#   - plans/python-v86.json
#   - .compose/blobs/.../*  (CAS blobs as a side effect of `blob put`)
#
# Status (2026-05-27). v86-posix-stub is the default plug because the
# real v86-component impl is on a separate track (see crates/v86-posix-host
# + docs/posix-spawn-impl.md). The plan validates structurally with
# either component; only spawn-success behaviour differs.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

# python-wasm is a sibling checkout. Override PYTHON_WASM_REPO if it
# lives somewhere other than ~/git/python-wasm.
PYTHON_WASM_REPO="${PYTHON_WASM_REPO:-$HOME/git/python-wasm}"
PYW="$PYTHON_WASM_REPO/deps/cpython/cross-build/wasm32-wasip2/python.wasm"
PLAN="$PROJECT_DIR/plans/python-v86.json"

MUX_COMPRESSION="${COMPRESSION_MULTIPLEXER_WASM:-$HOME/git/compression-multiplexer/target/wasm32-wasip2/release/compression_multiplexer.wasm}"
MUX_CRYPTO_HASH="${CRYPTO_HASH_MULTIPLEXER_WASM:-$HOME/git/crypto-hash-multiplexer/target/wasm32-wasip2/release/crypto_hash_multiplexer.wasm}"
MUX_HASHING="${HASHING_MULTIPLEXER_WASM:-$HOME/git/hashing-multiplexer/target/wasm32-wasip2/release/hashing_multiplexer.wasm}"
# Default to the v86-posix-stub component shipped from this same repo.
# Swap to v86-posix-host (the real-spawn impl) when you want the real
# path; both export v86:posix/process@0.1.0 with identical contract.
V86_COMPONENT="${V86_COMPONENT_WASM:-$PROJECT_DIR/target/wasm32-wasip2/release/v86_posix_stub.wasm}"
COMPOSECTL="${COMPOSECTL:-$HOME/git/webassembly-component-orchestration/target/release/composectl}"

[ -f "$PYW" ] || { echo "$(basename "$0"): $PYW not found — run 'make build' in $PYTHON_WASM_REPO first." >&2; exit 1; }
for f in "$MUX_COMPRESSION" "$MUX_CRYPTO_HASH" "$MUX_HASHING"; do
    [ -f "$f" ] || { echo "$(basename "$0"): capability not found: $f" >&2; exit 1; }
done
if [ ! -f "$V86_COMPONENT" ]; then
    cat >&2 <<EOF
$(basename "$0"): v86 component not found at $V86_COMPONENT.

Build the stub:
    (cd $PROJECT_DIR && cargo build --release --target wasm32-wasip2 -p v86-posix-stub)

Or for the real spawn impl:
    (cd $PROJECT_DIR && cargo build --release --target wasm32-wasip2 -p v86-posix-host)

Then point V86_COMPONENT_WASM=<path> at whichever artifact you want
plugged in (both export v86:posix/process@0.1.0 with the identical
contract — see crates/v86-posix-host/README.md).
EOF
    exit 1
fi
[ -x "$COMPOSECTL" ] || { echo "$(basename "$0"): composectl not built at $COMPOSECTL (cargo build --release in webassembly-component-orchestration)" >&2; exit 1; }

mkdir -p "$PROJECT_DIR/plans"

digest_array() {
    shasum -a 256 "$1" | awk '{print $1}' | python3 -c '
import sys
h = sys.stdin.read().strip()
print("[" + ",".join(str(int(h[i:i+2], 16)) for i in range(0, len(h), 2)) + "]")
'
}

echo "==> staging blobs into composectl CAS"
"$COMPOSECTL" blob put "$PYW"             >/dev/null
"$COMPOSECTL" blob put "$MUX_COMPRESSION" >/dev/null
"$COMPOSECTL" blob put "$MUX_CRYPTO_HASH" >/dev/null
"$COMPOSECTL" blob put "$MUX_HASHING"     >/dev/null
"$COMPOSECTL" blob put "$V86_COMPONENT"   >/dev/null

PYW_D=$(digest_array "$PYW")
MC_D=$(digest_array "$MUX_COMPRESSION")
MH_D=$(digest_array "$MUX_CRYPTO_HASH")
MX_D=$(digest_array "$MUX_HASHING")
V86_D=$(digest_array "$V86_COMPONENT")

echo "==> emit plan $PLAN"
cat > "$PLAN" <<EOF
{
  "version": "1",
  "root": "python",
  "components": [
    { "id": "python",          "digest": $PYW_D },
    { "id": "compression",     "digest": $MC_D },
    { "id": "crypto-hash",     "digest": $MH_D },
    { "id": "hashing",         "digest": $MX_D },
    { "id": "v86",             "digest": $V86_D }
  ],
  "bindings": [
    {
      "consumer_id": "python",
      "import_name": "tegmentum:compression-multiplexer/compression-dispatcher@0.1.0",
      "provider_id": "compression",
      "export_name": "tegmentum:compression-multiplexer/compression-dispatcher@0.1.0"
    },
    {
      "consumer_id": "python",
      "import_name": "tegmentum:crypto-hash-multiplexer/hash-dispatcher@0.1.0",
      "provider_id": "crypto-hash",
      "export_name": "tegmentum:crypto-hash-multiplexer/hash-dispatcher@0.1.0"
    },
    {
      "consumer_id": "python",
      "import_name": "tegmentum:hashing-multiplexer/hashing-dispatcher@0.1.0",
      "provider_id": "hashing",
      "export_name": "tegmentum:hashing-multiplexer/hashing-dispatcher@0.1.0"
    },
    {
      "consumer_id": "python",
      "import_name": "v86:posix/process@0.1.0",
      "provider_id": "v86",
      "export_name": "v86:posix/process@0.1.0"
    }
  ],
  "secrets": [],
  "policy": {
    "determinism": "relaxed",
    "capabilities": [],
    "limits": {}
  }
}
EOF

echo "==> validate"
"$COMPOSECTL" plan validate "$PLAN"

echo "OK: $PLAN written + validated."
echo
echo "Note: composectl emit currently fails to instantiate dependency"
echo "components (the wac-based scripts/compose-python-component.sh in"
echo "python-wasm is the working dev path). When that's fixed upstream,"
echo "this plan is what composectl will use to produce the python+v86"
echo "composed artifact whose content digest becomes the 'native-v86'"
echo "env id in the py-offload registry."
