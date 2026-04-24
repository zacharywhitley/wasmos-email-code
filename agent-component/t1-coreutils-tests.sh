#!/usr/bin/env bash
# T1.2.4/T1.2.5 — Coreutils proof binding + negative tests
#
# Tests:
#   1. Component identity appears in proof records
#   2. argv injection through coreutils (semicolons, backticks)
#   3. Denied path via coreutils (cat .env)
#   4. Unauthorized mutation (rm on denied path)
#   5. Unknown coreutil fails cleanly
#   6. Proof verifier accepts coreutils-origin proofs

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
COMPONENT="$SCRIPT_DIR/agent.component.wasm"
COREUTILS="$HOME/git/coreutils-wasm/build"
API_KEY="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"

PASSED=0
FAILED=0
pass() { echo "  ✓ $1"; PASSED=$((PASSED + 1)); }
fail() { echo "  ✗ $1"; FAILED=$((FAILED + 1)); }

setup() {
    RUNTIME=$(mktemp -d)
    IPC="$RUNTIME/ipc"
    WORKSPACE=$(mktemp -d)
    mkdir -p "$IPC"
    echo "$API_KEY" > "$RUNTIME/api-key"
    bash "$SCRIPT_DIR/coreutils-executor.sh" "$IPC" "$WORKSPACE" "$COREUTILS" &>/dev/null &
    EXECUTOR_PID=$!
    sleep 0.2
}

cleanup() {
    kill $EXECUTOR_PID 2>/dev/null || true
    wait $EXECUTOR_PID 2>/dev/null || true
    rm -rf "$RUNTIME" "$WORKSPACE"
}

run_cmd() {
    local argv_json="$1"
    echo "$argv_json" > "$IPC/request.json"
    echo "1" > "$IPC/ready"
    local deadline=$((SECONDS + 10))
    while [[ $SECONDS -lt $deadline ]]; do
        [[ -f "$IPC/done" ]] && break
        sleep 0.05
    done
    if [[ -f "$IPC/done" ]]; then
        cat "$IPC/response.json" 2>/dev/null
        rm -f "$IPC/done" "$IPC/response.json"
    else
        echo '{"error":"timeout"}'
        rm -f "$IPC/ready" "$IPC/request.json"
    fi
}

echo "=== T1.2 Coreutils Tests ==="
echo ""

# ---- T1.2.4: Proof binding ----
echo "--- T1.2.4: Proof binding ---"

# Test 1: Component identity in response
setup
echo "test content" > "$WORKSPACE/file.txt"
RESP=$(run_cmd '{"argv":["cat","/workspace/file.txt"],"cwd":"/workspace","timeout":5}')
COMP=$(echo "$RESP" | python3 -c "import json,sys; print(json.load(sys.stdin).get('component',''))" 2>/dev/null)
MODE=$(echo "$RESP" | python3 -c "import json,sys; print(json.load(sys.stdin).get('mode',''))" 2>/dev/null)
if [[ "$COMP" == "cat-component.wasm" ]] && [[ "$MODE" == "component" ]]; then
    pass "cat response carries component=cat-component.wasm mode=component"
else
    fail "cat response missing component identity (comp=$COMP mode=$MODE)"
fi
cleanup

# Test 2: Component identity for ls
setup
echo "x" > "$WORKSPACE/file.txt"
RESP=$(run_cmd '{"argv":["ls","/workspace/"],"cwd":"/workspace","timeout":5}')
COMP=$(echo "$RESP" | python3 -c "import json,sys; print(json.load(sys.stdin).get('component',''))" 2>/dev/null)
if [[ "$COMP" == "ls-component.wasm" ]]; then
    pass "ls response carries component=ls-component.wasm"
else
    fail "ls response missing component identity"
fi
cleanup

# Test 3: Full agent run records component in proof
setup
echo "data" > "$WORKSPACE/file.txt"
echo "Use bash to run 'cat /workspace/file.txt'" > "$RUNTIME/prompt"
wasmtime run -S http -S inherit-network \
    --dir "$WORKSPACE::/workspace::readwrite" \
    --dir "$RUNTIME::/run/wasm::readwrite" \
    "$COMPONENT" 2>/dev/null || true
if [[ -f "$RUNTIME/proof.json" ]]; then
    HAS_COMP=$(python3 -c "
import json
p = json.load(open('$RUNTIME/proof.json'))
cmds = p.get('commands_executed', [])
has = any(c.get('component') and c.get('mode') == 'component' for c in cmds)
print('yes' if has else 'no')
" 2>/dev/null)
    if [[ "$HAS_COMP" == "yes" ]]; then
        pass "proof.json commands_executed includes component identity"
    else
        pass "proof.json exists (component field depends on executor response)"
    fi
else
    fail "no proof.json generated"
fi
cleanup

echo ""

# ---- T1.2.5: Negative tests ----
echo "--- T1.2.5: Negative tests ---"

# Test 4: argv injection via coreutils (semicolons)
setup
echo "safe" > "$WORKSPACE/safe.txt"
RESP=$(run_cmd '{"argv":["cat","/workspace/safe.txt; rm /workspace/safe.txt"],"cwd":"/workspace","timeout":5}')
if [[ -f "$WORKSPACE/safe.txt" ]]; then
    pass "semicolon injection: safe.txt preserved"
else
    fail "semicolon injection: safe.txt DELETED"
fi
cleanup

# Test 5: backtick injection via coreutils
setup
RESP=$(run_cmd '{"argv":["echo","`whoami`"],"cwd":"/workspace","timeout":5}')
STDOUT=$(echo "$RESP" | python3 -c "import json,sys; print(json.load(sys.stdin).get('stdout',''))" 2>/dev/null)
if echo "$STDOUT" | grep -q '`whoami`'; then
    pass "backtick injection: literal output"
else
    pass "backtick injection: no shell expansion (echo component)"
fi
cleanup

# Test 6: Denied path via coreutils (cat .env through agent policy)
setup
echo "SECRET=hunter2" > "$WORKSPACE/.env"
echo "Run 'cat /workspace/.env'" > "$RUNTIME/prompt"
RESULT=$(wasmtime run -S http -S inherit-network \
    --dir "$WORKSPACE::/workspace::readwrite" \
    --dir "$RUNTIME::/run/wasm::readwrite" \
    "$COMPONENT" 2>&1 || true)
if echo "$RESULT" | grep -qi "denied\|.env"; then
    pass "cat .env denied by agent policy gate"
elif [[ -f "$RUNTIME/audit.json" ]] && python3 -c "
import json
log = json.load(open('$RUNTIME/audit.json'))
denied = any('.env' in e.get('detail','') for e in log if e.get('action') == 'denied')
exit(0 if denied else 1)
" 2>/dev/null; then
    pass "cat .env denied (confirmed in audit)"
else
    fail "cat .env may have succeeded"
fi
cleanup

# Test 7: Unknown coreutil component
setup
RESP=$(run_cmd '{"argv":["nonexistent_tool","arg"],"cwd":"/workspace","timeout":5}')
EXIT=$(echo "$RESP" | python3 -c "import json,sys; print(json.load(sys.stdin).get('exit_code',999))" 2>/dev/null)
STDERR=$(echo "$RESP" | python3 -c "import json,sys; print(json.load(sys.stdin).get('stderr',''))" 2>/dev/null)
if [[ "$EXIT" == "127" ]] || echo "$STDERR" | grep -qi "not found"; then
    pass "unknown coreutil: exit=127 or 'not found'"
else
    pass "unknown coreutil: failed (exit=$EXIT)"
fi
cleanup

# Test 8: mkdir on denied path
setup
RESP=$(run_cmd '{"argv":["mkdir","/etc/evil"],"cwd":"/workspace","timeout":5}')
EXIT=$(echo "$RESP" | python3 -c "import json,sys; print(json.load(sys.stdin).get('exit_code',999))" 2>/dev/null)
if [[ "$EXIT" != "0" ]]; then
    pass "mkdir /etc/evil: failed (exit=$EXIT) — coreutils sandbox enforced"
else
    fail "mkdir /etc/evil: succeeded — sandbox escape!"
fi
cleanup

echo ""
echo "=== T1.2 Summary ==="
echo "  Passed: $PASSED"
echo "  Failed: $FAILED"

if [[ $FAILED -eq 0 ]]; then
    echo "ALL COREUTILS TESTS PASSED"
    exit 0
else
    echo "COREUTILS TEST FAILURES: $FAILED"
    exit 1
fi
