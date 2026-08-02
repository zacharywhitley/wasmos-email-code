#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 39 — Phase 2 NAT impl (TURN relay integration) config
# assertion.
#
# What this script proves:
#
#   1. `buildIceServers(env)` with NO env vars set returns exactly
#      one STUN entry (Google default).
#   2. With `M19_STUN_DISABLED=1` it returns [] (empty).
#   3. With `M19_TURN_URLS` + `M19_TURN_USERNAME` +
#      `M19_TURN_CREDENTIAL` set, it returns two entries — STUN + TURN
#      — with the TURN entry carrying the operator's credentials.
#   4. With `M19_TURN_DISABLED=1` even when TURN vars are set, TURN is
#      skipped and only STUN remains.
#   5. Partial TURN config (URLs but no credentials) skips TURN and
#      logs a warning.
#   6. `ICE_SERVERS_JSON` override wins over M39 auto-assembly.
#   7. `redactIceServers` scrubs both username and credential fields.
#
# The script uses DUMMY TURN credentials throughout:
#   * URL:        turn:example.com:3478
#   * username:   dummy-user
#   * credential: dummy-cred
# No real TURN server is contacted — the shape assertions only need
# the buildIceServers pure function.
#
# Preconditions: `node` on PATH. Nothing else.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m39-nat-phase2-XXXXXX)}"

echo "[m39-e2e] repo root: $REPO_ROOT"
echo "[m39-e2e] log dir:   $LOG_DIR"

MOD="./crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/ice-config.mjs"

# Helper that invokes buildIceServers under a given env-var line and
# asserts against a Node-driven predicate. Emits the resolved config
# (with credentials redacted) on failure.
#
# Args:  <case-name>  <env-line>  <predicate-body>
#
# The env-line is passed verbatim to `env` (so `KEY=val KEY2=val2`).
# The predicate-body is a JS snippet that has `iceServers`, `redacted`,
# and `logs` in scope and must return truthy for the case to pass.
run_case() {
    local name="$1"
    local env_line="$2"
    local pred="$3"
    local case_log="$LOG_DIR/case-${name}.log"

    # Use env -i so the child sees ONLY the vars we specify plus PATH,
    # HOME, and NODE_PATH — no leakage from the current shell.
    # shellcheck disable=SC2086
    if ! env -i PATH="$PATH" HOME="$HOME" NODE_PATH="${NODE_PATH:-}" ${env_line} node --input-type=module -e "
import { buildIceServers, redactIceServers, stringifyRedacted } from '$MOD';
const logs = [];
const iceServers = buildIceServers(process.env, (m) => logs.push(m));
const redacted = redactIceServers(iceServers);
const ok = (() => { ${pred} })();
if (!ok) {
    console.error('CASE FAILED: $name');
    console.error('resolved (redacted):', JSON.stringify(redacted, null, 2));
    console.error('logs:', logs.join(' | '));
    process.exit(1);
}
console.log('resolved (redacted):', stringifyRedacted(iceServers));
console.log('logs:', logs.join(' | '));
" > "$case_log" 2>&1; then
        echo "  FAIL $name"
        cat "$case_log"
        exit 1
    fi
    echo "  ok   $name"
    sed 's/^/       /' "$case_log"
}

# ---- Case 1: no env → STUN only (Google default) ----
echo "[m39-e2e] case 1: no env → STUN only (Google default)"
run_case "no-env" "" '
    return iceServers.length === 1
        && Array.isArray(iceServers[0].urls)
        && iceServers[0].urls[0] === "stun:stun.l.google.com:19302"
        && iceServers[0].username === undefined
        && iceServers[0].credential === undefined;
'

# ---- Case 2: STUN disabled → empty array ----
echo "[m39-e2e] case 2: M19_STUN_DISABLED=1 → empty array"
run_case "stun-disabled" "M19_STUN_DISABLED=1" '
    return iceServers.length === 0;
'

# ---- Case 3: TURN configured → STUN + TURN entries ----
echo "[m39-e2e] case 3: STUN + TURN (dummy credentials)"
run_case "turn-configured" \
    "M19_TURN_URLS=turn:example.com:3478,turns:example.com:5349 M19_TURN_USERNAME=dummy-user M19_TURN_CREDENTIAL=dummy-cred" \
    '
    if (iceServers.length !== 2) return false;
    // STUN entry
    if (iceServers[0].urls[0] !== "stun:stun.l.google.com:19302") return false;
    // TURN entry — REAL values in the RTC-ready array
    const turn = iceServers[1];
    if (turn.urls.length !== 2) return false;
    if (turn.urls[0] !== "turn:example.com:3478") return false;
    if (turn.urls[1] !== "turns:example.com:5349") return false;
    if (turn.username !== "dummy-user") return false;
    if (turn.credential !== "dummy-cred") return false;
    // Redacted variant scrubs both
    const rturn = redacted[1];
    if (rturn.username !== "<TURN-USERNAME>") return false;
    if (rturn.credential !== "<TURN-CREDENTIAL>") return false;
    return true;
'

# ---- Case 4: TURN disabled overrides TURN config ----
echo "[m39-e2e] case 4: TURN disabled kill-switch"
run_case "turn-disabled" \
    "M19_TURN_URLS=turn:example.com:3478 M19_TURN_USERNAME=dummy-user M19_TURN_CREDENTIAL=dummy-cred M19_TURN_DISABLED=1" \
    '
    return iceServers.length === 1
        && iceServers[0].urls[0] === "stun:stun.l.google.com:19302"
        && logs.some((m) => m.includes("TURN disabled via M19_TURN_DISABLED=1"));
'

# ---- Case 5: partial TURN (no credentials) skips TURN ----
echo "[m39-e2e] case 5: TURN URL set but no credentials → skip TURN + warn"
run_case "turn-partial" \
    "M19_TURN_URLS=turn:example.com:3478" \
    '
    return iceServers.length === 1
        && iceServers[0].urls[0].startsWith("stun:")
        && logs.some((m) => m.includes("M19_TURN_USERNAME/M19_TURN_CREDENTIAL missing"));
'

# ---- Case 6: ICE_SERVERS_JSON escape hatch wins over auto-assembly ----
echo "[m39-e2e] case 6: ICE_SERVERS_JSON overrides M39 auto-assembly"
run_case "ice-servers-json" \
    "ICE_SERVERS_JSON=[{\"urls\":\"stun:custom.example.com:19302\"}] M19_TURN_URLS=turn:should-be-ignored.example.com" \
    '
    return iceServers.length === 1
        && iceServers[0].urls === "stun:custom.example.com:19302"
        && logs.some((m) => m.includes("ICE_SERVERS_JSON override"));
'

# ---- Case 7: STUN CSV → normalises + preserves order ----
echo "[m39-e2e] case 7: multi-STUN CSV normalises + preserves order"
run_case "stun-csv" \
    "M19_STUN_SERVERS=stun.l.google.com:19302,stun:stun.cloudflare.com:3478,stun.custom.com:19302" \
    '
    return iceServers.length === 1
        && iceServers[0].urls.length === 3
        && iceServers[0].urls[0] === "stun:stun.l.google.com:19302"
        && iceServers[0].urls[1] === "stun:stun.cloudflare.com:3478"
        && iceServers[0].urls[2] === "stun:stun.custom.com:19302";
'

echo
echo "m39-nat-phase2 iceServers config assertions: 7/7 cases pass"
echo "[m39-e2e] logs preserved: $LOG_DIR"
exit 0
