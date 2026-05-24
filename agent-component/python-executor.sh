#!/usr/bin/env bash
# Python Component Executor — runs the CPython wasip2 component with its stdlib.
#
# Like coreutils-executor.sh, but CPython is not self-contained: it needs its
# standard library on the filesystem. This executor extracts the stdlib payload
# once, then mounts it and sets PYTHONPATH for every invocation, so full
# execution works (-c, scripts, imports) — not just `python --version`.
#
# Reads structured JSON requests from <ipc-dir>/request.json:
#   { "argv": ["python", "-c", "..."], "cwd": "/workspace", "timeout": 30 }
# Writes <ipc-dir>/response.json with stdout, stderr, exit_code, timed_out.
#
# Usage:
#   python-executor.sh <ipc-dir> <workspace-dir> <python-wasm> <stdlib-tar-gz>

set -uo pipefail

IPC_DIR="${1:?Usage: $0 <ipc-dir> <workspace-dir> <python-wasm> <stdlib-tar-gz>}"
WORKSPACE="${2:?Usage: $0 <ipc-dir> <workspace-dir> <python-wasm> <stdlib-tar-gz>}"
PYWASM="${3:?Usage: $0 <ipc-dir> <workspace-dir> <python-wasm> <stdlib-tar-gz>}"
STDLIB_TGZ="${4:?Usage: $0 <ipc-dir> <workspace-dir> <python-wasm> <stdlib-tar-gz>}"

mkdir -p "$IPC_DIR"

# Extract the stdlib payload once. Layout: <dir>/Lib and
# <dir>/cross-build/wasm32-wasip2/build/lib.wasi-wasm32-<ver> (see
# python-wasm/scripts/bundle-stdlib.sh).
STDLIB_DIR="$(mktemp -d)"
trap 'rm -rf "$STDLIB_DIR"' EXIT
tar xzf "$STDLIB_TGZ" -C "$STDLIB_DIR"

# Mounted read paths inside the guest + the import path Python needs.
PYTHONPATH_GUEST="/pylib/Lib:/pylib/cross-build/wasm32-wasip2/build/lib.wasi-wasm32-3.14"

echo "[python-executor] watching $IPC_DIR (workspace=$WORKSPACE, stdlib=$STDLIB_DIR)"

while true; do
    if [[ -f "$IPC_DIR/ready" ]]; then
        if [[ -f "$IPC_DIR/request.json" ]]; then
            STDLIB_DIR="$STDLIB_DIR" PYWASM="$PYWASM" WORKSPACE="$WORKSPACE" \
            PYTHONPATH_GUEST="$PYTHONPATH_GUEST" IPC_DIR="$IPC_DIR" \
            python3 -c "
import json, os, subprocess, sys

ipc = os.environ['IPC_DIR']
r = json.load(open(os.path.join(ipc, 'request.json')))
argv = r.get('argv', [])
timeout = r.get('timeout', 30)

def write(resp):
    json.dump(resp, open(os.path.join(ipc, 'response.json'), 'w'), indent=2)

if not argv:
    write({'stdout': '', 'stderr': 'empty argv', 'exit_code': 1, 'timed_out': False, 'mode': 'component'})
    sys.exit(0)

# argv[0] is the tool name ('python'); the rest are Python's own args.
cmd = [
    'wasmtime', 'run',
    '-S', 'http',
    '-S', 'inherit-network',
    '--dir', os.environ['WORKSPACE'] + '::/workspace::readwrite',
    '--dir', os.environ['STDLIB_DIR'] + '::/pylib',
    '--env', 'PYTHONPATH=' + os.environ['PYTHONPATH_GUEST'],
    os.environ['PYWASM'],
] + argv[1:]

print('[python-executor] python ' + ' '.join(argv[1:]), file=sys.stderr)
try:
    result = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    write({'stdout': result.stdout, 'stderr': result.stderr, 'exit_code': result.returncode, 'timed_out': False, 'mode': 'component', 'component': 'python-component.wasm'})
except subprocess.TimeoutExpired as e:
    write({'stdout': e.stdout or '', 'stderr': e.stderr or '', 'exit_code': 124, 'timed_out': True, 'mode': 'component', 'component': 'python-component.wasm'})
except Exception as e:
    write({'stdout': '', 'stderr': str(e), 'exit_code': 1, 'timed_out': False, 'mode': 'component'})
" 2>&1

            echo "1" > "$IPC_DIR/done"
            rm -f "$IPC_DIR/ready" "$IPC_DIR/request.json"
        else
            rm -f "$IPC_DIR/ready"
        fi
    fi
    sleep 0.1
done
