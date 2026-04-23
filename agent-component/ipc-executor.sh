#!/usr/bin/env bash
# IPC executor — host-side bash command executor for the agent component.
#
# Watches /run/wasm/ipc/ready and executes the command in /run/wasm/ipc/cmd.
# Writes stdout, stderr, exit code, and signals completion via /run/wasm/ipc/done.
#
# This runs ON THE HOST alongside wasmtime. The agent component communicates
# through shared filesystem (the projected /run/wasm/ipc directory).
#
# Usage:
#   ipc-executor.sh <ipc-dir> <workspace-dir>

set -euo pipefail

IPC_DIR="${1:?Usage: $0 <ipc-dir> <workspace-dir>}"
WORKSPACE="${2:?Usage: $0 <ipc-dir> <workspace-dir>}"

mkdir -p "$IPC_DIR"

echo "[ipc-executor] watching $IPC_DIR for commands (workspace=$WORKSPACE)"

while true; do
    # Wait for ready signal
    if [[ -f "$IPC_DIR/ready" ]]; then
        CMD=$(cat "$IPC_DIR/cmd" 2>/dev/null || echo "")

        if [[ -z "$CMD" ]]; then
            echo "[ipc-executor] empty command, skipping"
            rm -f "$IPC_DIR/ready"
            continue
        fi

        echo "[ipc-executor] exec: $CMD"

        # Execute command in workspace directory
        cd "$WORKSPACE"
        set +e
        bash -c "$CMD" > "$IPC_DIR/stdout" 2> "$IPC_DIR/stderr"
        EXIT_CODE=$?
        set -e

        echo "$EXIT_CODE" > "$IPC_DIR/exit"
        echo "1" > "$IPC_DIR/done"

        echo "[ipc-executor] done (exit=$EXIT_CODE)"
    fi

    # Poll interval
    sleep 0.1
done
