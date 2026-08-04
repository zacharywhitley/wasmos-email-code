#!/usr/bin/env bash
# swtpm-launch.sh — start a socket-mode swtpm for a WasmOS-on-Nanos dev node.
#
# Companion design: docs/design/nanos-tpm-crb-transport.md §7.1.
#
# Usage:
#   swtpm-launch.sh [NODE_ID]
#
# Environment:
#   WASMOS_TPM_ROOT  Base directory for per-node swtpm state.
#                    Defaults to ".state/tpm" (relative to $PWD).
#   WASMOS_TPM_LOG   swtpm log level. Defaults to 20 (verbose).
#
# Behaviour:
#   - Creates ${WASMOS_TPM_ROOT}/${NODE_ID}/ if missing (mode 0700).
#   - Removes any stale swtpm.sock in that directory (idempotent).
#   - Runs swtpm in the foreground; kill with Ctrl-C or a signal.
#
# Prerequisites: swtpm (Debian: apt-get install swtpm; macOS via
# Homebrew: brew install swtpm).

set -euo pipefail

NODE_ID="${1:-node-1}"
STATE_ROOT="${WASMOS_TPM_ROOT:-.state/tpm}"
STATE_DIR="${STATE_ROOT}/${NODE_ID}"
SOCKET="${STATE_DIR}/swtpm.sock"
LOG_LEVEL="${WASMOS_TPM_LOG:-20}"

if ! command -v swtpm >/dev/null 2>&1; then
    cat >&2 <<EOF
swtpm-launch.sh: ERROR — 'swtpm' binary not found on PATH.

Install it before running:
  Debian/Ubuntu:  sudo apt-get install swtpm swtpm-tools
  Fedora:         sudo dnf install swtpm swtpm-tools
  macOS (brew):   brew install swtpm
  From source:    https://github.com/stefanberger/swtpm

Then re-run: $0 ${NODE_ID}
EOF
    exit 127
fi

if ! [[ "${NODE_ID}" =~ ^[A-Za-z0-9_.-]+$ ]]; then
    echo "swtpm-launch.sh: ERROR — NODE_ID '${NODE_ID}' must match [A-Za-z0-9_.-]+" >&2
    exit 2
fi

mkdir -p "${STATE_DIR}"
chmod 0700 "${STATE_DIR}"

# Idempotency: an earlier swtpm may have crashed and left a stale
# unix socket bound. If a swtpm is currently listening we refuse to
# clobber it; otherwise remove the file and continue.
if [[ -S "${SOCKET}" ]]; then
    if command -v fuser >/dev/null 2>&1 && fuser "${SOCKET}" >/dev/null 2>&1; then
        echo "swtpm-launch.sh: ERROR — a process is already listening on ${SOCKET}" >&2
        echo "  Kill it first, or use a different NODE_ID." >&2
        exit 3
    fi
    rm -f "${SOCKET}"
fi

echo "swtpm-launch.sh: launching swtpm for node '${NODE_ID}'"
echo "  state dir: ${STATE_DIR}"
echo "  socket:    ${SOCKET}"
echo "  log level: ${LOG_LEVEL}"

exec swtpm socket \
    --tpm2 \
    --tpmstate "dir=${STATE_DIR}" \
    --ctrl "type=unixio,path=${SOCKET}" \
    --log "level=${LOG_LEVEL}"
