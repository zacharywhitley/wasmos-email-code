#!/usr/bin/env bash
# Python console executor.
#
# Fulfills guest `/bin/python` shim requests by running the python.wasm (wasip2)
# CPython *component* under wasmtime. Python runs in WebAssembly directly; the
# v86 guest is only the console. This mirrors coreutils-executor.sh, but for the
# Python component, and uses a NUL-separated argv file so the busybox-sh shim
# needs no JSON escaping.
#
# IPC protocol (shared dir, e.g. virtiofs):
#   shim writes:   req.argv (NUL-separated python args), req.cwd, then req.ready
#   executor writes: resp.out, resp.err, resp.code, then resp.done
#
# Usage: python-executor.sh <ipc-dir> <python-wasm> <stdlib-tar-gz> [workspace-dir]

set -uo pipefail

IPC="${1:?Usage: $0 <ipc-dir> <python-wasm> <stdlib-tar-gz> [workspace-dir]}"
PYWASM="${2:?python-wasm}"
STDLIB_TGZ="${3:?stdlib-tar-gz}"
WORKSPACE="${4:-}"

mkdir -p "$IPC"

# Extract the stdlib once; mount it and point PYTHONPATH at it (the wasip2
# python is not self-contained). Layout from python-wasm/scripts/bundle-stdlib.sh.
STDLIB_DIR="$(mktemp -d)"
trap 'rm -rf "$STDLIB_DIR"' EXIT
tar xzf "$STDLIB_TGZ" -C "$STDLIB_DIR"
PYPATH="/pylib/Lib:/pylib/cross-build/wasm32-wasip2/build/lib.wasi-wasm32-3.14"

echo "[python-executor] watching $IPC (component=$(basename "$PYWASM"))"

while true; do
    if [ -f "$IPC/req.ready" ]; then
        # Read NUL-separated python args (no escaping needed).
        ARGS=()
        while IFS= read -r -d '' a; do ARGS+=("$a"); done < "$IPC/req.argv"

        cmd=(wasmtime run -S inherit-network --dir "$STDLIB_DIR::/pylib" --env "PYTHONPATH=$PYPATH")
        [ -n "$WORKSPACE" ] && cmd+=(--dir "$WORKSPACE::/workspace::readwrite")
        cmd+=("$PYWASM")
        [ ${#ARGS[@]} -gt 0 ] && cmd+=("${ARGS[@]}")

        echo "[python-executor] python ${ARGS[*]:-（repl）}" >&2
        "${cmd[@]}" >"$IPC/resp.out.tmp" 2>"$IPC/resp.err.tmp"
        code=$?

        mv -f "$IPC/resp.out.tmp" "$IPC/resp.out"
        mv -f "$IPC/resp.err.tmp" "$IPC/resp.err"
        printf '%s' "$code" > "$IPC/resp.code"
        rm -f "$IPC/req.ready" "$IPC/req.argv" "$IPC/req.cwd"
        : > "$IPC/resp.done"   # last: signals the shim the response is complete
    fi
    sleep 0.1
done
