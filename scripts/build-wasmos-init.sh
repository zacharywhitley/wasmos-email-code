#!/usr/bin/env bash
# Build the wasmos-init core-wasm artifact and publish the pair the
# delivery layer consumes.
#
# ADR-0006 defines wasmos-init as a core-WebAssembly module with a
# single `init(config_ptr, config_len) -> status` entry point. ADR-0017
# (design/wasmos-delivery.md §7.2) treats it as a first-class artifact
# named by digest — every deployer's manifest transitively names one
# `wasmos-init` digest, and the D1-instantiate shim must know that
# digest before it can fetch the bytes.
#
# This script:
#
#   1. Builds wasmos-init with default features for
#      wasm32-unknown-unknown --release. Default features only —
#      opt-in `cm-selector` / `handoff` builds are separate artifacts
#      and out of scope for the delivery layer's baseline binding.
#   2. Copies the resulting core module to `dist/wasmos-init.wasm`.
#   3. Computes its blake3 digest with the same `<algo>:<hex>`
#      formatting the manifest / host:artifact-fetch WIT uses
#      (design §8.1).
#   4. Emits `dist/wasmos-init.config.json` — a sidecar file naming
#      the digest, size, source commit, and build timestamp so
#      downstream tooling can bind a manifest without recomputing.
#
# The pair `{wasmos-init.wasm, wasmos-init.config.json}` mirrors the
# `{adapter-wasm-cm.component.wasm, adapter-wasm-cm.slots.json}` pair
# already published by `just dist-adapter-wasm-cm`.

set -euo pipefail

# Resolve the repo root the way the existing recipes do: this script
# lives in `scripts/`, so the parent is the repo root regardless of
# where the caller invokes it from.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

WASM_TARGET="wasm32-unknown-unknown"
# The wasm-release profile is defined in the workspace Cargo.toml —
# opt-level=z + fat LTO + codegen-units=1 + panic=abort + strip=symbols.
# The `[profile.wasm-release]` output lands in `target/<triple>/wasm-release/`.
CARGO_PROFILE="wasm-release"
TARGET_DIR="${REPO_ROOT}/target/${WASM_TARGET}/${CARGO_PROFILE}"
DIST_DIR="${REPO_ROOT}/dist"

BUILT_WASM="${TARGET_DIR}/wasmos_init.wasm"
OUT_WASM="${DIST_DIR}/wasmos-init.wasm"
OUT_CONFIG="${DIST_DIR}/wasmos-init.config.json"

# --remap-path-prefix shortens the panic-location strings rustc bakes
# into the binary via `Location::caller()`. The default paths are the
# absolute build machine paths — `.../.rustup/toolchains/stable-<host>/lib/
# rustlib/src/rust/library/…` — long enough that they eclipse the actual
# error-message strings in the data section. Remapping the rustup sysroot
# to `/rs` and the repo root to `.` shaves ~280 bytes of data section
# without changing any semantics (the paths only appear in panic
# messages, and are non-reproducible anyway across build machines).
RUSTUP_SYSROOT="$(rustc --print sysroot)"
RUSTUP_LIBRARY="${RUSTUP_SYSROOT}/lib/rustlib/src/rust/library"
REMAP_FLAGS="--remap-path-prefix=${RUSTUP_LIBRARY}=/rs --remap-path-prefix=${REPO_ROOT}=."

echo "[build-wasmos-init] cargo build -p wasmos-init --target ${WASM_TARGET} --profile ${CARGO_PROFILE}"
(cd "${REPO_ROOT}" && RUSTFLAGS="${REMAP_FLAGS}" cargo build -p wasmos-init --target "${WASM_TARGET}" --profile "${CARGO_PROFILE}")

if [[ ! -f "${BUILT_WASM}" ]]; then
    echo "error: expected build output missing: ${BUILT_WASM}" >&2
    echo "note: wasmos-init's [lib] must include \"cdylib\" for a .wasm to land here." >&2
    exit 1
fi

mkdir -p "${DIST_DIR}"

# Optional wasm-opt pass — binaryen's -Oz plus stripping of the
# custom sections cargo doesn't touch (producers, target-features,
# name). Detected at runtime so CI environments without binaryen
# still produce a valid (just larger) artifact. The un-optimized
# size is reported alongside the final size so operators can see
# what wasm-opt shaved off.
BUILT_SIZE="$(wc -c < "${BUILT_WASM}" | tr -d ' ')"
if command -v wasm-opt >/dev/null 2>&1; then
    echo "[build-wasmos-init] wasm-opt -Oz --strip-debug --strip-producers --strip-target-features"
    # rustc emits bulk-memory ops (memory.copy / memory.fill) by
    # default since ~1.82. wasm-opt requires the feature enabled
    # explicitly to validate + optimize; a version that predates
    # the feature would refuse regardless. Enabling here matches
    # what rustc emits — we're not asking binaryen to invent
    # instructions, just to accept ones the input already contains.
    wasm-opt \
        -Oz \
        --enable-bulk-memory \
        --strip-debug \
        --strip-producers \
        --strip-target-features \
        -o "${OUT_WASM}" \
        "${BUILT_WASM}"
    OPTIMIZED_SIZE="$(wc -c < "${OUT_WASM}" | tr -d ' ')"
    SHAVED="$(( BUILT_SIZE - OPTIMIZED_SIZE ))"
    PCT="$(( SHAVED * 100 / BUILT_SIZE ))"
    echo "[build-wasmos-init] wasm-opt: ${BUILT_SIZE} → ${OPTIMIZED_SIZE} bytes (-${SHAVED}, -${PCT}%)"
else
    echo "[build-wasmos-init] wasm-opt not on PATH — publishing cargo output as-is"
    cp "${BUILT_WASM}" "${OUT_WASM}"
fi

# Prefer `b3sum` (installed alongside cargo tooling in this workspace);
# fall back to a Python one-liner using the stdlib-adjacent `blake3`
# package if it isn't on PATH. The digest is the same either way.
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

# Best-effort commit stamp — the build is reproducible from source,
# so knowing which tree produced this artifact is what matters. If
# we're outside a git checkout for some reason, fall back to
# "unknown" rather than aborting.
BUILT_FROM_COMMIT="$(git -C "${REPO_ROOT}" rev-parse HEAD 2>/dev/null || echo "unknown")"

# UTC timestamp in RFC-3339. Non-reproducible by definition — informative
# only. Down-stream consumers rely on `digest` + `built_from_commit` for
# provenance.
BUILT_AT="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"

cat >"${OUT_CONFIG}" <<EOF
{
  "artifact": "wasmos-init.wasm",
  "digest": "${DIGEST}",
  "size_bytes": ${SIZE_BYTES},
  "built_from_commit": "${BUILT_FROM_COMMIT}",
  "built_at": "${BUILT_AT}"
}
EOF

echo "[build-wasmos-init] published:"
echo "    ${OUT_WASM}    (${SIZE_BYTES} bytes)"
echo "    ${OUT_CONFIG}  (digest ${DIGEST})"
