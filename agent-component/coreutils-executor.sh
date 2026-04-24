#!/usr/bin/env bash
# Coreutils Component Executor — runs WASM coreutil components
# instead of host shell commands.
#
# Reads structured JSON requests from /run/wasm/ipc/request.json
# and executes them as WASM component invocations via wasmtime.
#
# No shell. No host command execution. Only WASM components.
#
# Usage:
#   coreutils-executor.sh <ipc-dir> <workspace-dir> <components-dir>

set -uo pipefail

IPC_DIR="${1:?Usage: $0 <ipc-dir> <workspace-dir> <components-dir>}"
WORKSPACE="${2:?Usage: $0 <ipc-dir> <workspace-dir> <components-dir>}"
COMPONENTS_DIR="${3:?Usage: $0 <ipc-dir> <workspace-dir> <components-dir>}"

mkdir -p "$IPC_DIR"

echo "[coreutils-executor] watching $IPC_DIR (workspace=$WORKSPACE, components=$COMPONENTS_DIR)"

while true; do
    if [[ -f "$IPC_DIR/ready" ]]; then
        if [[ -f "$IPC_DIR/request.json" ]]; then
            python3 -c "
import json, subprocess, os, sys

r = json.load(open('$IPC_DIR/request.json'))
argv = r.get('argv', [])
cwd = r.get('cwd', '/workspace')
timeout = r.get('timeout', 30)

if not argv:
    json.dump({'stdout': '', 'stderr': 'empty argv', 'exit_code': 1, 'timed_out': False, 'mode': 'component'}, open('$IPC_DIR/response.json', 'w'), indent=2)
    sys.exit(0)

# The first argv element is the tool name
tool = argv[0]
# Strip path prefix if present
if '/' in tool:
    tool = tool.split('/')[-1]

# Find the component
comp_path = os.path.join('$COMPONENTS_DIR', f'{tool}-component.wasm')
if not os.path.exists(comp_path):
    # Check alternate locations (e.g., curl-wasm)
    alt_paths = [
        os.path.expanduser(f'~/git/{tool}/bin/{tool}.wasm'),
        os.path.expanduser(f'~/git/{tool}-wasm/bin/{tool}-wasm.wasm'),
        os.path.expanduser(f'~/git/{tool}/bin/{tool}-wasm.wasm'),
        os.path.expanduser(f'~/git/{tool}-wasm/build/{tool}.wasm'),
    ]
    for alt in alt_paths:
        if os.path.exists(alt):
            comp_path = alt
            break
    else:
        json.dump({'stdout': '', 'stderr': f'component not found: {tool}', 'exit_code': 127, 'timed_out': False, 'mode': 'component'}, open('$IPC_DIR/response.json', 'w'), indent=2)
        sys.exit(0)

# Map logical /workspace to actual workspace
workspace = '$WORKSPACE'

# Build wasmtime command
# --dir mounts workspace at /workspace inside the component
# -S http enables WASI HTTP for network-capable components (curl)
cmd = [
    'wasmtime', 'run',
    '-S', 'http',
    '-S', 'inherit-network',
    '--dir', f'{workspace}::/workspace::readwrite',
    comp_path,
]
# Add tool arguments (skip argv[0] which is the tool name)
cmd.extend(argv[1:])

print(f'[coreutils-executor] {tool}: {argv[1:]}', file=sys.stderr)

try:
    result = subprocess.run(
        cmd,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    response = {
        'stdout': result.stdout,
        'stderr': result.stderr,
        'exit_code': result.returncode,
        'timed_out': False,
        'mode': 'component',
        'component': os.path.basename(comp_path),
    }
except subprocess.TimeoutExpired as e:
    response = {
        'stdout': e.stdout or '',
        'stderr': e.stderr or '',
        'exit_code': 124,
        'timed_out': True,
        'mode': 'component',
        'component': os.path.basename(comp_path),
    }
except Exception as e:
    response = {
        'stdout': '',
        'stderr': str(e),
        'exit_code': 1,
        'timed_out': False,
        'mode': 'component',
    }

json.dump(response, open('$IPC_DIR/response.json', 'w'), indent=2)
print(f'[coreutils-executor] {tool} done (exit={response[\"exit_code\"]})', file=sys.stderr)
" 2>&1

            echo "1" > "$IPC_DIR/done"
            rm -f "$IPC_DIR/ready" "$IPC_DIR/request.json"
        else
            rm -f "$IPC_DIR/ready"
        fi
    fi
    sleep 0.1
done
