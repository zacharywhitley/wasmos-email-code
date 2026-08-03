#!/usr/bin/env bash
# Build the wasmos-init core-wasm artifact with the opt-in `wizer`
# Cargo feature enabled, then pre-execute its `wizer_initialize` entry
# with Bytecode Alliance's Wizer so the resulting linear memory is
# frozen into the shipped module's data segments.
#
# See:
#   - docs/design/wasmos-delivery.md §12.4 (Wizer scope + rationale)
#   - crates/wasmos-init/src/lib.rs `wizer_initialize` (the nullary
#     shim Wizer invokes)
#   - crates/wasmos-snapshot-cache/src/lib.rs
#     `WIZER_WASMOS_INIT_EXTENSION_KEY` (the reserved cache slot)
#
# Output pair (mirrors the non-wizered `wasmos-init` recipe):
#   dist/wasmos-init-wizered.wasm
#   dist/wasmos-init-wizered.config.json
#
# The non-wizered artifact remains published at `dist/wasmos-init.wasm`;
# this script never overwrites it. Downstream callers that want the
# Wizered variant reference `wasmos-init-wizered.wasm` explicitly.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

WASM_TARGET="wasm32-unknown-unknown"
CARGO_PROFILE="wasm-release"
TARGET_DIR="${REPO_ROOT}/target/${WASM_TARGET}/${CARGO_PROFILE}"
DIST_DIR="${REPO_ROOT}/dist"

BUILT_WASM="${TARGET_DIR}/wasmos_init.wasm"
PRE_WIZER_WASM="${DIST_DIR}/wasmos-init-wizered.pre.wasm"
OUT_WASM="${DIST_DIR}/wasmos-init-wizered.wasm"
OUT_CONFIG="${DIST_DIR}/wasmos-init-wizered.config.json"

if ! command -v wizer >/dev/null 2>&1; then
    echo "error: wizer is not on PATH; install with 'cargo install wizer'" >&2
    exit 1
fi

echo "[build-wasmos-init-wizered] cargo build -p wasmos-init --features wizer --target ${WASM_TARGET} --profile ${CARGO_PROFILE}"
(cd "${REPO_ROOT}" && cargo build -p wasmos-init --features wizer --target "${WASM_TARGET}" --profile "${CARGO_PROFILE}")

if [[ ! -f "${BUILT_WASM}" ]]; then
    echo "error: expected build output missing: ${BUILT_WASM}" >&2
    exit 1
fi

mkdir -p "${DIST_DIR}"

# Run wasm-opt on the pre-wizer input the same way the non-wizered
# recipe does, so the size comparison is apples-to-apples.
if command -v wasm-opt >/dev/null 2>&1; then
    echo "[build-wasmos-init-wizered] wasm-opt -Oz --strip-debug --strip-producers --strip-target-features (pre-wizer)"
    wasm-opt -Oz --enable-bulk-memory --strip-debug --strip-producers --strip-target-features -o "${PRE_WIZER_WASM}" "${BUILT_WASM}"
    PRE_BUILT_SIZE="$(wc -c < "${BUILT_WASM}" | tr -d ' ')"
    PRE_OPT_SIZE="$(wc -c < "${PRE_WIZER_WASM}" | tr -d ' ')"
    echo "[build-wasmos-init-wizered] wasm-opt: ${PRE_BUILT_SIZE} → ${PRE_OPT_SIZE} bytes"
else
    echo "[build-wasmos-init-wizered] wasm-opt not on PATH — using cargo output as-is"
    cp "${BUILT_WASM}" "${PRE_WIZER_WASM}"
fi

INPUT_SIZE="$(wc -c < "${PRE_WIZER_WASM}" | tr -d ' ')"

echo "[build-wasmos-init-wizered] wizer --init-func=wizer_initialize --allow-wasi=false"
# --allow-wasi=false: wasmos-init default build imports no WASI, so
# refusing WASI keeps a future accidental import loud rather than silent.
if ! wizer \
    --allow-wasi=false \
    --init-func=wizer_initialize \
    -o "${OUT_WASM}" \
    "${PRE_WIZER_WASM}"; then
    echo "error: wizer failed on ${PRE_WIZER_WASM}" >&2
    exit 1
fi

# Post-wizer wasm-opt pass — Wizer often introduces new data segments
# and unused imports that -Oz can compact further.
if command -v wasm-opt >/dev/null 2>&1; then
    POST_WIZER_RAW="${DIST_DIR}/wasmos-init-wizered.postwizer.wasm"
    cp "${OUT_WASM}" "${POST_WIZER_RAW}"
    echo "[build-wasmos-init-wizered] wasm-opt -Oz (post-wizer)"
    wasm-opt -Oz --enable-bulk-memory --strip-debug --strip-producers --strip-target-features -o "${OUT_WASM}" "${POST_WIZER_RAW}"
    rm -f "${POST_WIZER_RAW}"
fi

OUT_SIZE="$(wc -c < "${OUT_WASM}" | tr -d ' ')"
DELTA="$(( OUT_SIZE - INPUT_SIZE ))"
if [[ "${INPUT_SIZE}" -gt 0 ]]; then
    PCT="$(( DELTA * 100 / INPUT_SIZE ))"
else
    PCT="0"
fi

echo "[build-wasmos-init-wizered] pre-wizer:  ${INPUT_SIZE} bytes"
echo "[build-wasmos-init-wizered] post-wizer: ${OUT_SIZE} bytes (delta ${DELTA}, ${PCT}%)"

compute_blake3() {
    local path="$1"
    if command -v b3sum >/dev/null 2>&1; then
        b3sum --no-names "${path}" | awk '{print $1}'
    elif command -v python3 >/dev/null 2>&1 && python3 -c 'import blake3' >/dev/null 2>&1; then
        python3 -c "import sys, blake3; print(blake3.blake3(open(sys.argv[1],'rb').read()).hexdigest())" "${path}"
    else
        echo "error: neither b3sum nor python3+blake3 available for digest" >&2
        exit 1
    fi
}

DIGEST_HEX="$(compute_blake3 "${OUT_WASM}")"
DIGEST="blake3:${DIGEST_HEX}"
SIZE_BYTES="$(wc -c < "${OUT_WASM}" | tr -d ' ')"
BUILT_FROM_COMMIT="$(git -C "${REPO_ROOT}" rev-parse HEAD 2>/dev/null || echo "unknown")"
BUILT_AT="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"

cat >"${OUT_CONFIG}" <<EOF
{
  "artifact": "wasmos-init-wizered.wasm",
  "wizer_init_func": "wizer_initialize",
  "digest": "${DIGEST}",
  "size_bytes": ${SIZE_BYTES},
  "pre_wizer_size_bytes": ${INPUT_SIZE},
  "post_wizer_delta_bytes": ${DELTA},
  "built_from_commit": "${BUILT_FROM_COMMIT}",
  "built_at": "${BUILT_AT}"
}
EOF

# Housekeeping: leave the intermediate pre-wizer input around only if a
# developer asked for it via KEEP_INTERMEDIATE=1, so casual runs don't
# accumulate one-shot files under dist/.
if [[ "${KEEP_INTERMEDIATE:-0}" != "1" ]]; then
    rm -f "${PRE_WIZER_WASM}"
fi

echo "[build-wasmos-init-wizered] published:"
echo "    ${OUT_WASM}    (${SIZE_BYTES} bytes)"
echo "    ${OUT_CONFIG}  (digest ${DIGEST})"
