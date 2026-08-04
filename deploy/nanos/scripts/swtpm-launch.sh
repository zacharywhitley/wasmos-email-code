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
#                    An explicit override always wins — set this when
#                    you need a reproducible path (CI artefact
#                    collection, or forcing macOS to use the checkout
#                    root even at the risk of an over-length socket).
#   WASMOS_TPM_LOG   swtpm log level. Defaults to 20 (verbose).
#
# Behaviour:
#   - Creates ${WASMOS_TPM_ROOT}/${NODE_ID}/ if missing (mode 0700).
#   - Removes any stale swtpm.sock in that directory (idempotent).
#   - Runs swtpm in the foreground; kill with Ctrl-C or a signal.
#   - macOS caps AF_UNIX paths at 104 bytes (sys/un.h sun_path[104]);
#     Linux allows 108. When WASMOS_TPM_ROOT is unset and the derived
#     socket path would exceed the shared budget below, this script
#     falls back to /tmp/wasmos-tpm/<node>/swtpm.sock with a warning
#     to stderr. Set WASMOS_TPM_ROOT explicitly to bypass the
#     fallback — you own the length constraint in that case.
#
# Prerequisites: swtpm (Debian: apt-get install swtpm; macOS via
# Homebrew: brew install swtpm).

set -euo pipefail

# AF_UNIX path budget shared across Linux (108) and macOS (104). We
# stick to the smaller number so a checkout that works on macOS also
# works when the same tree is cloned into a Linux CI runner. A 4-byte
# safety margin leaves room for the trailing NUL / adjacent path work.
UNIX_SOCKET_PATH_MAX=100

NODE_ID="${1:-node-1}"

STATE_ROOT_EXPLICIT=0
if [[ -n "${WASMOS_TPM_ROOT:-}" ]]; then
    STATE_ROOT="${WASMOS_TPM_ROOT}"
    STATE_ROOT_EXPLICIT=1
else
    STATE_ROOT=".state/tpm"
fi
STATE_DIR="${STATE_ROOT}/${NODE_ID}"
SOCKET="${STATE_DIR}/swtpm.sock"

# The kernel measures the socket path as swtpm passes it to bind(),
# which resolves relative paths against $PWD. Match that here so we
# length-check the same string the kernel will see.
if [[ "${SOCKET}" != /* ]]; then
    ABS_SOCKET="$(pwd)/${SOCKET}"
else
    ABS_SOCKET="${SOCKET}"
fi

if (( ${#ABS_SOCKET} > UNIX_SOCKET_PATH_MAX )) && (( STATE_ROOT_EXPLICIT == 0 )); then
    FALLBACK_ROOT="/tmp/wasmos-tpm"
    echo "swtpm-launch.sh: WARN — derived socket path is ${#ABS_SOCKET} bytes, over the ${UNIX_SOCKET_PATH_MAX}-byte AF_UNIX budget shared by macOS (104) and Linux (108); falling back to ${FALLBACK_ROOT}/${NODE_ID}/swtpm.sock." >&2
    echo "swtpm-launch.sh:        Set WASMOS_TPM_ROOT to override this fallback." >&2
    STATE_ROOT="${FALLBACK_ROOT}"
    STATE_DIR="${STATE_ROOT}/${NODE_ID}"
    SOCKET="${STATE_DIR}/swtpm.sock"
fi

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
