#!/usr/bin/env bash
# Run the WasmMachine agent component.
#
# Sets up:
#   1. Configuration directory with API key and prompt
#   2. Workspace directory (the agent's working directory)
#   3. IPC directory for bash command execution
#   4. IPC executor (background process)
#   5. The agent component in wasmtime
#
# Usage:
#   run-agent.sh <prompt>
#   run-agent.sh "List files in the workspace"
#   ANTHROPIC_API_KEY=sk-... run-agent.sh "Fix the bug in main.rs"
#
# The workspace defaults to the current directory.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
COMPONENT="$SCRIPT_DIR/agent.component.wasm"
PROMPT="${1:-List the files in the current workspace directory.}"
WORKSPACE="${WORKSPACE:-$(pwd)}"
API_KEY="${ANTHROPIC_API_KEY:?Set ANTHROPIC_API_KEY environment variable}"

# Create runtime directories
RUNTIME_DIR=$(mktemp -d)
IPC_DIR="$RUNTIME_DIR/ipc"
mkdir -p "$IPC_DIR"

# Write configuration
echo "$API_KEY" > "$RUNTIME_DIR/api-key"
echo "$PROMPT" > "$RUNTIME_DIR/prompt"

# Generate manifest
cat > "$RUNTIME_DIR/manifest.json" << MANIFEST
{
  "schema_version": "1.0",
  "machine": {
    "id": "agent-$(date +%s)",
    "trust_mode": "trusted-local"
  },
  "workspace": "$WORKSPACE",
  "tools": ["bash", "read_file", "write_file", "list_files"]
}
MANIFEST

trap "kill %1 2>/dev/null; rm -rf $RUNTIME_DIR" EXIT

echo "=== WasmMachine Agent ===" >&2
echo "  workspace: $WORKSPACE" >&2
echo "  runtime:   $RUNTIME_DIR" >&2
echo "  prompt:    ${PROMPT:0:80}..." >&2
echo "" >&2

# Start executor in background
# Use coreutils component executor if components are available,
# otherwise fall back to host command executor.
COREUTILS_DIR="${COREUTILS_DIR:-$HOME/git/coreutils-wasm/build}"
if [[ -f "$COREUTILS_DIR/cat-component.wasm" ]]; then
    echo "  executor:  coreutils-component ($COREUTILS_DIR)" >&2
    bash "$SCRIPT_DIR/coreutils-executor.sh" "$IPC_DIR" "$WORKSPACE" "$COREUTILS_DIR" &
else
    echo "  executor:  host-command (fallback)" >&2
    bash "$SCRIPT_DIR/ipc-executor.sh" "$IPC_DIR" "$WORKSPACE" &
fi

# Build the component if it doesn't exist
if [[ ! -f "$COMPONENT" ]]; then
    echo "Building agent component..." >&2
    cd "$SCRIPT_DIR"
    node componentize.js
fi

# Run the agent component in wasmtime
# --dir mounts:
#   /workspace → the user's working directory
#   /run/wasm  → runtime config (API key, prompt, IPC)
wasmtime run \
    -S http \
    -S inherit-network \
    --dir "$WORKSPACE::/workspace" \
    --dir "$RUNTIME_DIR::/run/wasm" \
    "$COMPONENT"
