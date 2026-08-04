#!/usr/bin/env bash
# qemu-launch-with-tpm.sh — launch a WasmOS-on-Nanos image under QEMU
# with a tpm-crb device wired to a running swtpm.
#
# Companion design: docs/design/nanos-tpm-crb-transport.md §7.2.
#
# This is the TPM-enabled counterpart to deploy/nanos/scripts/qemu-launch.sh
# (which runs the same image without a TPM device). Both live in the
# same directory on purpose so operators can flip between them.
#
# Usage:
#   qemu-launch-with-tpm.sh IMAGE [NODE_ID] [-- EXTRA_QEMU_ARGS...]
#
# Environment:
#   WASMOS_TPM_ROOT   Base directory for per-node swtpm state.
#                     Defaults to ".state/tpm".
#   QEMU_BIN          Override the QEMU binary (default:
#                     qemu-system-x86_64).
#   QEMU_MEMORY       Guest memory. Defaults to 512M.
#   QEMU_CPUS         Guest vCPUs. Defaults to 2.
#   QEMU_ACCEL        Accelerator (kvm | hvf | tcg). Auto-detected.
#
# Prerequisites: qemu-system-x86_64 AND a running swtpm socket for the
# same NODE_ID. Start swtpm first:
#     ./swtpm-launch.sh node-1
# then in another shell:
#     ./qemu-launch-with-tpm.sh path/to/wasmos-nanos.img node-1

set -euo pipefail

if [[ $# -lt 1 ]]; then
    cat >&2 <<EOF
qemu-launch-with-tpm.sh: ERROR — missing image argument.

Usage: $0 IMAGE [NODE_ID] [-- EXTRA_QEMU_ARGS...]
EOF
    exit 2
fi

IMAGE="$1"; shift
NODE_ID="${1:-node-1}"; shift || true

# Optional "--" separator introduces raw QEMU passthrough args.
EXTRA=()
if [[ "${1:-}" == "--" ]]; then
    shift
    EXTRA=("$@")
fi

QEMU_BIN="${QEMU_BIN:-qemu-system-x86_64}"
QEMU_MEMORY="${QEMU_MEMORY:-512M}"
QEMU_CPUS="${QEMU_CPUS:-2}"

STATE_ROOT="${WASMOS_TPM_ROOT:-.state/tpm}"
STATE_DIR="${STATE_ROOT}/${NODE_ID}"
SOCKET="${STATE_DIR}/swtpm.sock"

# ---------- Prereq checks --------------------------------------------------

if ! command -v "${QEMU_BIN}" >/dev/null 2>&1; then
    cat >&2 <<EOF
qemu-launch-with-tpm.sh: ERROR — '${QEMU_BIN}' not found on PATH.

Install QEMU:
  Debian/Ubuntu:  sudo apt-get install qemu-system-x86
  Fedora:         sudo dnf install qemu-system-x86
  macOS (brew):   brew install qemu
Then re-run: $0 ${IMAGE} ${NODE_ID}

Or override with QEMU_BIN=/path/to/qemu-system-x86_64
EOF
    exit 127
fi

if ! [[ -f "${IMAGE}" ]]; then
    echo "qemu-launch-with-tpm.sh: ERROR — image '${IMAGE}' does not exist." >&2
    exit 2
fi

if ! [[ -S "${SOCKET}" ]]; then
    cat >&2 <<EOF
qemu-launch-with-tpm.sh: ERROR — swtpm socket not found:
    ${SOCKET}

Start swtpm first in another shell:
    ./swtpm-launch.sh ${NODE_ID}

If you meant to run without TPM, use qemu-launch.sh instead.
EOF
    exit 3
fi

# ---------- Accelerator autodetect ----------------------------------------

if [[ -z "${QEMU_ACCEL:-}" ]]; then
    case "$(uname -s)" in
        Linux)  [[ -w /dev/kvm ]] && QEMU_ACCEL="kvm" || QEMU_ACCEL="tcg" ;;
        Darwin) QEMU_ACCEL="hvf" ;;
        *)      QEMU_ACCEL="tcg" ;;
    esac
fi

# ---------- Launch --------------------------------------------------------

echo "qemu-launch-with-tpm.sh: launching QEMU for node '${NODE_ID}'"
echo "  image:       ${IMAGE}"
echo "  swtpm sock:  ${SOCKET}"
echo "  accel:       ${QEMU_ACCEL}"
echo "  memory:      ${QEMU_MEMORY}"
echo "  cpus:        ${QEMU_CPUS}"

# The three-line TPM triplet is the payload of design doc §7.2:
#   -chardev socket        connect to swtpm's control socket
#   -tpmdev  emulator      route TPM commands through that chardev
#   -device  tpm-crb       expose a CRB-model TPM to the guest
exec "${QEMU_BIN}" \
    -machine "type=q35,accel=${QEMU_ACCEL}" \
    -smp "${QEMU_CPUS}" \
    -m "${QEMU_MEMORY}" \
    -drive "file=${IMAGE},format=raw,if=virtio" \
    -nographic \
    -chardev "socket,id=chrtpm,path=${SOCKET}" \
    -tpmdev "emulator,id=tpm0,chardev=chrtpm" \
    -device tpm-crb,tpmdev=tpm0 \
    "${EXTRA[@]}"
