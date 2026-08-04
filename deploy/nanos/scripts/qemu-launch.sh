#!/usr/bin/env bash
# ---------------------------------------------------------------------
# qemu-launch.sh — build (if needed) and boot the wasmos-nanos-node
#                  Nanos image under QEMU. ADR-0019 Phase N1.
#
# No TPM. That's Phase N3 — Agent B's swtpm-based launcher lands
# separately alongside the CRB kernel-driver patches under
# ../patches/. See ../README.md for the full picture.
#
# Usage:
#   deploy/nanos/scripts/qemu-launch.sh [ops-args...]
#
# Environment:
#   OPS_CONFIG           Path to the Ops JSON config.
#                        Default: deploy/nanos/ops/wasmos-node.json
#   NODE_ELF             Path to the release-built ELF.
#                        Default: target/release/wasmos-nanos-node
#   NANOS_IMAGE          Name of the built image.
#                        Default: wasmos-nanos-node
#   NO_ACCEL             If set to `1`, don't attempt KVM/HVF
#                        (useful under nested-virt hosts).
# ---------------------------------------------------------------------
set -euo pipefail

# Resolve the repo root regardless of CWD.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../../.." && pwd)"

OPS_CONFIG="${OPS_CONFIG:-${REPO_ROOT}/deploy/nanos/ops/wasmos-node.json}"
NODE_ELF="${NODE_ELF:-${REPO_ROOT}/target/release/wasmos-nanos-node}"
NANOS_IMAGE="${NANOS_IMAGE:-wasmos-nanos-node}"

# ---- 1. sanity checks --------------------------------------------------

if ! command -v ops >/dev/null 2>&1; then
    cat >&2 <<'EOF'
error: `ops` is not on PATH.

wasmos-nanos-node ships as a Nanos ELF; Ops is Nanos's disk-image
builder. Install with:

    curl https://ops.city/get.sh -sSfL | sh

Getting-started guide: https://ops.city/getting-started
Config reference:      https://docs.ops.city/
EOF
    exit 2
fi

if ! command -v qemu-system-x86_64 >/dev/null 2>&1; then
    cat >&2 <<'EOF'
error: `qemu-system-x86_64` is not on PATH.

The Nanos image runs under QEMU (Ops shells out to it). Install
via your package manager, e.g. `brew install qemu` on macOS or
`apt install qemu-system-x86` on Debian/Ubuntu.
EOF
    exit 2
fi

if [ ! -f "${NODE_ELF}" ]; then
    cat >&2 <<EOF
error: node ELF not found at ${NODE_ELF}.

Build it first:

    cargo build --release -p wasmos-nanos-node --features wasmtime-engine

Or run \`just build-nanos-node\` from the repo root.
EOF
    exit 2
fi

if [ ! -f "${OPS_CONFIG}" ]; then
    echo "error: OPS_CONFIG ${OPS_CONFIG} does not exist" >&2
    exit 2
fi

# ---- 2. warn on <fill-in> --------------------------------------------

if grep -q '<fill-in>' "${OPS_CONFIG}"; then
    cat >&2 <<EOF
warning: ${OPS_CONFIG} still contains <fill-in> placeholders.

The ELF will exit 1 with a config-error on the serial console. Edit
WASMOS_MANIFEST_URL and WASMOS_CAS_ORIGIN in that file before running
against a real manifest.
EOF
fi

# ---- 3. acceleration ---------------------------------------------------

ACCEL_FLAGS=()
if [ "${NO_ACCEL:-0}" != "1" ]; then
    if [ "$(uname -s)" = "Linux" ] && [ -w /dev/kvm ]; then
        ACCEL_FLAGS=("--accel" "kvm")
    elif [ "$(uname -s)" = "Darwin" ]; then
        ACCEL_FLAGS=("--accel" "hvf")
    fi
fi

# ---- 4. run ------------------------------------------------------------

echo "==> ops run"
echo "    config:  ${OPS_CONFIG}"
echo "    elf:     ${NODE_ELF}"
echo "    image:   ${NANOS_IMAGE}"
echo "    accel:   ${ACCEL_FLAGS[*]:-none}"
echo

# `ops run` builds the image if it isn't already present, then boots
# it under QEMU. Passing --config points Ops at our config; --instance-name
# labels the running instance so subsequent `ops instance list` calls
# show it. Any extra args passed on the command line flow to `ops run`
# untouched (typical use: `--verbose` for boot debugging).
exec ops run \
    "${NODE_ELF}" \
    --config "${OPS_CONFIG}" \
    --instance-name "${NANOS_IMAGE}" \
    "${ACCEL_FLAGS[@]}" \
    "$@"
