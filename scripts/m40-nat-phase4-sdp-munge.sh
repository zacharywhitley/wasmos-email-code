#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 40 — Phase 4 NAT impl (SDP negotiation extensions) shape
# assertion.
#
# What this script proves:
#
#   1. `mungeSdp` on a synthetic offer with NO Phase 4 lines injects
#      every documented session-level and m=application-level attribute.
#   2. `mungeSdp` on the SAME offer with `disabled: true` returns its
#      input verbatim (kill-switch for A/B compare).
#   3. `mungeSdp` is IDEMPOTENT — running it twice on the same input
#      produces bytewise-equal output (no duplicated attributes).
#   4. Pre-existing Phase 4 lines with different values are NOT
#      overwritten (defensive behaviour when the browser already
#      emitted a matching attribute).
#   5. `redactSdpForLog` strips `a=candidate:` lines and c=/o= addresses.
#   6. `sdpDiff` returns the added-line delta accurately.
#   7. `mungeSessionDescription` on a full `{ type, sdp }` record
#      wraps the string munger and returns a new object.
#
# The script prints the (redacted) diff for human review after each
# case so an operator can eyeball the shape of the change.
#
# Preconditions: `node` on PATH. Nothing else — the munger is pure JS
# over a synthetic SDP fixture, no browser required.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m40-nat-phase4-XXXXXX)}"

echo "[m40-e2e] repo root: $REPO_ROOT"
echo "[m40-e2e] log dir:   $LOG_DIR"

MOD="./crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/sdp-munge.mjs"

# Run a case as an inline Node script. `predicate` returns truthy on
# success; the script prints the resolved SDP diff either way for the
# operator to eyeball.
run_case() {
    local name="$1"
    local script_body="$2"
    local case_log="$LOG_DIR/case-${name}.log"

    if ! node --input-type=module -e "
import {
    mungeSdp,
    mungeSessionDescription,
    redactSdpForLog,
    sdpDiff,
    PHASE4_SESSION_LINES,
    PHASE4_APPLICATION_MEDIA_LINES,
} from '$MOD';

// A synthetic offer with the minimal structure a browser would emit
// for a single DataChannel. Redacted where a real SDP would carry
// public / dynamic values — this fixture is deterministic and safe
// to commit.
const FIXTURE_OFFER = [
    'v=0',
    'o=- <REDACTED-SESS-ID> 2 IN IP4 <REDACTED>',
    's=-',
    't=0 0',
    'a=group:BUNDLE 0',
    'a=msid-semantic: WMS',
    'm=application 9 UDP/DTLS/SCTP webrtc-datachannel',
    'c=IN IP4 <REDACTED>',
    'a=ice-ufrag:<REDACTED>',
    'a=ice-pwd:<REDACTED>',
    'a=fingerprint:sha-256 <REDACTED>',
    'a=setup:actpass',
    'a=mid:0',
    'a=sctp-port:5000',
].join('\\r\\n') + '\\r\\n';

const logs = [];
const logger = (m) => logs.push(m);

$script_body
" > "$case_log" 2>&1; then
        echo "  FAIL $name"
        cat "$case_log"
        exit 1
    fi
    echo "  ok   $name"
    sed 's/^/       /' "$case_log"
}

# ---- Case 1: bare offer → every Phase 4 attribute gets injected ----
echo "[m40-e2e] case 1: bare offer → every Phase 4 attribute injected"
run_case "bare-offer" '
const out = mungeSdp(FIXTURE_OFFER, { kind: "offer" }, logger);
const diff = sdpDiff(FIXTURE_OFFER, out);

const missingSession = PHASE4_SESSION_LINES.filter((l) => !out.includes(l));
const missingMedia = PHASE4_APPLICATION_MEDIA_LINES.filter((l) => !out.includes(l));

console.log("session-lines expected:", PHASE4_SESSION_LINES);
console.log("m=application-lines expected:", PHASE4_APPLICATION_MEDIA_LINES);
console.log("added-lines (diff):", diff.addedLines);
console.log("logs:", logs.length, "line(s)");

if (missingSession.length !== 0) {
    console.error("MISSING session lines:", missingSession);
    process.exit(1);
}
if (missingMedia.length !== 0) {
    console.error("MISSING m=application lines:", missingMedia);
    process.exit(1);
}
if (diff.addedLines.length !== PHASE4_SESSION_LINES.length + PHASE4_APPLICATION_MEDIA_LINES.length) {
    console.error("unexpected diff size:", diff.addedLines.length);
    process.exit(1);
}
'

# ---- Case 2: kill-switch → input returned verbatim ----
echo "[m40-e2e] case 2: kill-switch → input returned verbatim"
run_case "kill-switch" '
const out = mungeSdp(FIXTURE_OFFER, { kind: "offer", disabled: true }, logger);
if (out !== FIXTURE_OFFER) {
    console.error("expected bytewise-equal output; got diff");
    process.exit(1);
}
if (!logs.some((m) => m.includes("disabled"))) {
    console.error("expected a \"disabled\" logger note; got", logs);
    process.exit(1);
}
const missing = [...PHASE4_SESSION_LINES, ...PHASE4_APPLICATION_MEDIA_LINES].filter((l) => out.includes(l));
if (missing.length !== 0) {
    console.error("kill-switch leaked lines:", missing);
    process.exit(1);
}
console.log("kill-switch: output length", out.length, "== input length", FIXTURE_OFFER.length);
'

# ---- Case 3: double-munge idempotency ----
echo "[m40-e2e] case 3: double-munge produces bytewise-equal output"
run_case "idempotency" '
const first = mungeSdp(FIXTURE_OFFER, { kind: "offer" }, logger);
const second = mungeSdp(first, { kind: "offer" }, logger);
if (first !== second) {
    console.error("second-pass output differs from first-pass:");
    const d = sdpDiff(first, second);
    console.error("diff:", d.addedLines);
    process.exit(1);
}
console.log("both passes byte-equal; length =", first.length);
'

# ---- Case 4: pre-existing line with different value is NOT overwritten ----
echo "[m40-e2e] case 4: pre-existing max-message-size preserved (no overwrite)"
run_case "preserve-existing" '
// Note the SINGLE-backslash \r\n — bash preserves single-quoted string
// verbatim; JS then parses `\r\n` as CRLF. Double-backslash would land
// in JS as a literal 4-character sequence and break the split.
const FIXTURE_WITH_EXISTING = FIXTURE_OFFER.replace(
    "a=sctp-port:5000",
    "a=sctp-port:5000\r\na=max-message-size:65536",
);
const out = mungeSdp(FIXTURE_WITH_EXISTING, { kind: "offer" }, logger);
if (!out.includes("a=max-message-size:65536")) {
    console.error("original max-message-size line was dropped/overwritten");
    process.exit(1);
}
if (out.includes("a=max-message-size:262144")) {
    console.error("munger duplicated max-message-size — should have preserved existing");
    process.exit(1);
}
console.log("existing max-message-size:65536 preserved; munger declined to inject 262144");
'

# ---- Case 5: redactSdpForLog scrubs candidate + c=/o= addresses ----
echo "[m40-e2e] case 5: redactSdpForLog scrubs candidate + address lines"
run_case "redact-log" '
const WITH_CANDIDATE = [
    "v=0",
    "o=- 1234567890 2 IN IP4 203.0.113.42",
    "s=-",
    "t=0 0",
    "m=application 9 UDP/DTLS/SCTP webrtc-datachannel",
    "c=IN IP4 203.0.113.42",
    // Single-backslash \r\n — bash single-quote preserves literally,
    // JS then parses \r\n as CRLF. (Double-backslash would land as
    // literal 4-char sequences and break the split.)
    "a=candidate:1 1 udp 2113937151 203.0.113.42 54321 typ srflx",
    "a=candidate:2 1 udp 41886719 198.51.100.7 3478 typ relay",
].join("\r\n") + "\r\n";

const red = redactSdpForLog(WITH_CANDIDATE);
if (red.includes("203.0.113.42") || red.includes("198.51.100.7")) {
    console.error("redactor did NOT scrub all public addresses:");
    console.error(red);
    process.exit(1);
}
if (!red.includes("a=candidate:<REDACTED>")) {
    console.error("redactor did not replace a=candidate: line");
    process.exit(1);
}
console.log("redacted output (safe to log):");
console.log(red);
'

# ---- Case 6: sdpDiff returns accurate added-lines ----
echo "[m40-e2e] case 6: sdpDiff returns accurate added-line delta"
run_case "sdp-diff" '
const out = mungeSdp(FIXTURE_OFFER, { kind: "offer" }, logger);
const d = sdpDiff(FIXTURE_OFFER, out);
const expected = [...PHASE4_SESSION_LINES, ...PHASE4_APPLICATION_MEDIA_LINES];
const missing = expected.filter((l) => !d.addedLines.includes(l));
if (missing.length !== 0) {
    console.error("sdpDiff missed expected added lines:", missing);
    process.exit(1);
}
if (d.postLines - d.preLines !== expected.length) {
    console.error("line-count delta wrong:", d.postLines - d.preLines, "vs expected", expected.length);
    process.exit(1);
}
console.log("added-line delta =", d.addedLines.length, "; line count", d.preLines, "→", d.postLines);
'

# ---- Case 7: mungeSessionDescription wraps mungeSdp on a {type,sdp} object ----
echo "[m40-e2e] case 7: mungeSessionDescription returns a fresh {type,sdp} record"
run_case "wrap-desc" '
const desc = { type: "offer", sdp: FIXTURE_OFFER };
const munged = mungeSessionDescription(desc, { kind: "offer" }, logger);
if (munged === desc) { console.error("expected a fresh object"); process.exit(1); }
if (munged.type !== "offer") { console.error("type not preserved"); process.exit(1); }
if (munged.sdp === desc.sdp) { console.error("sdp string not mutated"); process.exit(1); }
if (desc.sdp.includes("a=ice-options:trickle")) {
    console.error("source object was mutated");
    process.exit(1);
}
console.log("wrap OK; kind=", munged.type, "delta=", munged.sdp.length - desc.sdp.length, "bytes");
'

# ---- Case 8: bare-offer, kill-switch env-parity ----
# Additional shape assertion — a shell wrapper simulating the
# orchestrator env-var contract. When `M19_SDP_EXTENSIONS_DISABLED=1`
# is set, `SDP_EXTENSIONS_DISABLED === true` in the driver, and the
# munger returns its input verbatim.
echo "[m40-e2e] case 8: env-driven kill-switch parity (simulates orchestrator flow)"
if ! env -i PATH="$PATH" M19_SDP_EXTENSIONS_DISABLED=1 node --input-type=module -e "
import { mungeSdp } from '$MOD';
const disabled = process.env.M19_SDP_EXTENSIONS_DISABLED === '1';
const FIXTURE = 'v=0\\r\\no=- 0 2 IN IP4 0.0.0.0\\r\\ns=-\\r\\nt=0 0\\r\\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\\r\\na=mid:0\\r\\n';
const out = mungeSdp(FIXTURE, { disabled });
if (out !== FIXTURE) { console.error('kill-switch parity fail'); process.exit(1); }
console.log('env-driven kill-switch parity OK; input length =', FIXTURE.length);
" > "$LOG_DIR/case-env-kill-switch.log" 2>&1; then
    echo "  FAIL env-kill-switch"
    cat "$LOG_DIR/case-env-kill-switch.log"
    exit 1
fi
echo "  ok   env-kill-switch"
sed 's/^/       /' "$LOG_DIR/case-env-kill-switch.log"

echo
echo "m40-nat-phase4 sdp-munge assertions: 8/8 cases pass"
echo "[m40-e2e] logs preserved: $LOG_DIR"
exit 0
