#!/usr/bin/env bash
# Command Service Executor — governed host-side command execution.
#
# Reads structured JSON requests from /run/wasm/ipc/request.json:
#   { "argv": ["cmd", "arg1"], "cwd": "/workspace", "env": {}, "timeout": 30 }
#
# Executes argv directly (no shell expansion) and writes:
#   /run/wasm/ipc/response.json with stdout, stderr, exit_code, timed_out
#
# Falls back to legacy shell-string mode if request.json is absent
# but /run/wasm/ipc/cmd exists (backward compat during transition).
#
# Usage:
#   ipc-executor.sh <ipc-dir> <workspace-dir>

set -euo pipefail

IPC_DIR="${1:?Usage: $0 <ipc-dir> <workspace-dir>}"
WORKSPACE="${2:?Usage: $0 <ipc-dir> <workspace-dir>}"
ALLOWED_CWD_ROOT="$WORKSPACE"

mkdir -p "$IPC_DIR"

echo "[cmd-service] watching $IPC_DIR (workspace=$WORKSPACE)"

while true; do
    if [[ -f "$IPC_DIR/ready" ]]; then

        if [[ -f "$IPC_DIR/request.json" ]]; then
            # ---- Structured mode (A4) ----
            REQUEST=$(cat "$IPC_DIR/request.json")

            # Parse JSON request using python3 (available on macOS/Linux)
            PARSED=$(python3 -c "
import json, sys, os
r = json.load(open('$IPC_DIR/request.json'))
argv = r.get('argv', [])
cwd = r.get('cwd', '$WORKSPACE')
env = r.get('env', {})
timeout = r.get('timeout', 30)

# Map logical /workspace to actual workspace path
if cwd == '/workspace' or cwd.startswith('/workspace/'):
    cwd = '$WORKSPACE' + cwd[len('/workspace'):]

# Validate cwd is under allowed root
allowed = '$ALLOWED_CWD_ROOT'
if not os.path.realpath(cwd).startswith(os.path.realpath(allowed)):
    print(json.dumps({'error': f'cwd {cwd} not under {allowed}'}))
    sys.exit(0)

if not argv:
    print(json.dumps({'error': 'empty argv'}))
    sys.exit(0)

# Output parsed request for bash consumption
print(json.dumps({
    'argv': argv,
    'cwd': cwd,
    'env': env,
    'timeout': timeout
}))
" 2>&1)

            # Check for parse/validation errors
            ERROR=$(echo "$PARSED" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d.get('error',''))" 2>/dev/null)
            if [[ -n "$ERROR" ]]; then
                python3 -c "
import json
json.dump({
    'stdout': '',
    'stderr': '$ERROR',
    'exit_code': 1,
    'timed_out': False,
    'mode': 'structured'
}, open('$IPC_DIR/response.json', 'w'), indent=2)
"
                echo "1" > "$IPC_DIR/done"
                rm -f "$IPC_DIR/ready" "$IPC_DIR/request.json"
                echo "[cmd-service] error: $ERROR"
                continue
            fi

            # Execute argv directly (no shell expansion)
            python3 -c "
import json, subprocess, os, signal

r = json.load(open('$IPC_DIR/request.json'))
argv = r.get('argv', [])
cwd = r.get('cwd', '$WORKSPACE')
env_override = r.get('env', {})

# Map logical /workspace to actual
if cwd == '/workspace' or cwd.startswith('/workspace/'):
    cwd = '$WORKSPACE' + cwd[len('/workspace'):]
timeout = r.get('timeout', 30)

# Build environment: start clean, add allowed vars
env = dict(os.environ)
env.update(env_override)
env['PATH'] = os.environ.get('PATH', '/usr/bin:/bin')

print(f'[cmd-service] exec: {argv} cwd={cwd} timeout={timeout}s')

try:
    result = subprocess.run(
        argv,
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    response = {
        'stdout': result.stdout,
        'stderr': result.stderr,
        'exit_code': result.returncode,
        'timed_out': False,
        'mode': 'structured',
    }
except subprocess.TimeoutExpired as e:
    response = {
        'stdout': e.stdout or '',
        'stderr': e.stderr or '',
        'exit_code': 124,
        'timed_out': True,
        'mode': 'structured',
    }
except FileNotFoundError:
    response = {
        'stdout': '',
        'stderr': f'command not found: {argv[0]}',
        'exit_code': 127,
        'timed_out': False,
        'mode': 'structured',
    }
except Exception as e:
    response = {
        'stdout': '',
        'stderr': str(e),
        'exit_code': 1,
        'timed_out': False,
        'mode': 'structured',
    }

json.dump(response, open('$IPC_DIR/response.json', 'w'), indent=2)
print(f'[cmd-service] done (exit={response[\"exit_code\"]})')
" 2>&1

            echo "1" > "$IPC_DIR/done"
            rm -f "$IPC_DIR/ready" "$IPC_DIR/request.json"

        elif [[ -f "$IPC_DIR/cmd" ]]; then
            # ---- Legacy shell-string mode (backward compat) ----
            CMD=$(cat "$IPC_DIR/cmd")
            echo "[cmd-service] legacy exec: $CMD"

            cd "$WORKSPACE"
            set +e
            bash -c "$CMD" > "$IPC_DIR/stdout" 2> "$IPC_DIR/stderr"
            EXIT_CODE=$?
            set -e

            echo "$EXIT_CODE" > "$IPC_DIR/exit"
            echo "1" > "$IPC_DIR/done"
            rm -f "$IPC_DIR/ready" "$IPC_DIR/cmd"
            echo "[cmd-service] legacy done (exit=$EXIT_CODE)"
        else
            rm -f "$IPC_DIR/ready"
        fi
    fi

    sleep 0.1
done
