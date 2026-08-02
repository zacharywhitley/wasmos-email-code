#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 41 — NAT ICE-trickle latency measurement wrapper.
#
# Runs the M19 mesh e2e twice — trickle-on (default) and trickle-off
# (`M19_ICE_TRICKLE_DISABLED=1`, the pre-M40 A/B baseline) — captures
# the `[orchestrator] latency: p50=... p90=... p99=...` line from each
# run's log, and prints a side-by-side comparison table.
#
# The instrumentation is per-pair timings surfaced by the M41 driver
# extension (see docs/milestone-41-nat-latency-instrument.md for the
# field-by-field breakdown). This wrapper doesn't inspect the raw
# timings — it just diffs the aggregate p50/p90/p99 lines the M41
# orchestrator emits.
#
# Exit codes:
#   0 — both runs completed and produced comparable latency lines.
#   1 — one or both runs failed, OR the latency lines were absent.
#   2 — a required tool is missing.
#   3 — Chromium is not available in this environment; the wrapper
#       fast-fails without running the mesh. CI can distinguish this
#       "skip" case from a genuine failure by the exit code.
#
# Environment (all optional):
#   * CHROME_BINARY   — path to Chrome/Chromium. Default:
#                       /Applications/Google Chrome.app/Contents/MacOS/Google Chrome
#                       (matches the M19 e2e script's default). Set to
#                       a Linux Chromium path in CI.
#   * MESH_SIZE       — number of peers (default 3). Small values keep
#                       the run fast; a larger mesh gives a smoother
#                       p90/p99 curve.
#   * M19_TIMEOUT_MS  — orchestrator overall timeout per run
#                       (default 240000).
#   * LOG_DIR         — where to write per-run logs
#                       (default: mktemp -d).

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m41-nat-latency-XXXXXX)}"
: "${CHROME_BINARY:=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
: "${MESH_SIZE:=3}"
: "${M19_TIMEOUT_MS:=240000}"

export CHROME_BINARY MESH_SIZE M19_TIMEOUT_MS

echo "[m41-latency] repo root:    $REPO_ROOT"
echo "[m41-latency] chrome:       $CHROME_BINARY"
echo "[m41-latency] mesh size:    $MESH_SIZE"
echo "[m41-latency] log dir:      $LOG_DIR"

# Preflight — required tools other than Chromium first. Missing tools
# get exit 2 (hard-fail); missing Chromium gets exit 3 (skip).
for tool in node bash grep sed awk; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "MISSING: $tool" >&2
        exit 2
    fi
done

# Chromium check — the reason the M40 landing couldn't measure this
# in the agent environment. Explicit skip so CI (or another agent
# with Chromium available later) can distinguish "we didn't run" from
# "we ran and it broke".
if [[ ! -x "$CHROME_BINARY" ]]; then
    echo "[m41-latency] Chromium not available at: $CHROME_BINARY" >&2
    echo "[m41-latency] Set CHROME_BINARY to a valid Chrome/Chromium path and rerun." >&2
    echo "[m41-latency] SKIP (exit 3) — CI should treat this as a skipped test, not a failure." >&2
    exit 3
fi
echo "[m41-latency] ok: chrome ($("$CHROME_BINARY" --version 2>&1))"

# The wrapper delegates the actual mesh run to scripts/m19-webrtc-mesh-e2e.sh
# (already the operator's canonical entry point) so we inherit its
# preflight, its wasm-build, its jco transpile, and its cleanup. All
# we vary between the two runs is the M19_ICE_TRICKLE_DISABLED flag.
E2E="$REPO_ROOT/scripts/m19-webrtc-mesh-e2e.sh"
if [[ ! -x "$E2E" ]]; then
    echo "[m41-latency] missing $E2E" >&2
    exit 2
fi

run_and_extract_latency() {
    # Informational output goes to stderr (>&2) so a `$(...)` caller
    # captures ONLY the extracted latency line on stdout. Non-zero
    # return signals a failed run; caller checks $? separately.
    local label="$1"
    local disabled="$2"
    local out="$LOG_DIR/$label.log"
    echo "[m41-latency] ---- run: $label (M19_ICE_TRICKLE_DISABLED=$disabled) ----" >&2
    local rc
    if [[ "$disabled" == "1" ]]; then
        M19_ICE_TRICKLE_DISABLED=1 LOG_DIR="$LOG_DIR/$label-inner" bash "$E2E" >"$out" 2>&1
        rc=$?
    else
        unset M19_ICE_TRICKLE_DISABLED
        LOG_DIR="$LOG_DIR/$label-inner" bash "$E2E" >"$out" 2>&1
        rc=$?
    fi
    echo "[m41-latency] $label exit=$rc log=$out" >&2
    if [[ $rc -ne 0 ]]; then
        echo "[m41-latency] $label FAILED — last 40 lines:" >&2
        tail -40 "$out" | sed 's/^/  | /' >&2
        return 1
    fi
    local line
    line="$(grep -E '^\[orchestrator\] latency: p50=' "$out" | tail -1 || true)"
    if [[ -z "$line" ]]; then
        echo "[m41-latency] $label: no '[orchestrator] latency' line in log" >&2
        return 1
    fi
    echo "[m41-latency] $label: $line" >&2
    printf '%s' "$line"
}

set +e
TRICKLE_ON_LINE="$(run_and_extract_latency trickle-on 0)"
ON_RC=$?
TRICKLE_OFF_LINE="$(run_and_extract_latency trickle-off 1)"
OFF_RC=$?
set -e

if [[ $ON_RC -ne 0 || $OFF_RC -ne 0 ]]; then
    echo "FAIL: at least one run did not produce a latency line" >&2
    exit 1
fi

# extract_ms <line> <name>  -> integer ms
extract_ms() {
    local line="$1" name="$2"
    echo "$line" | sed -nE "s/.*${name}=([0-9]+)ms.*/\1/p"
}

ON_P50=$(extract_ms "$TRICKLE_ON_LINE"  p50)
ON_P90=$(extract_ms "$TRICKLE_ON_LINE"  p90)
ON_P99=$(extract_ms "$TRICKLE_ON_LINE"  p99)
OFF_P50=$(extract_ms "$TRICKLE_OFF_LINE" p50)
OFF_P90=$(extract_ms "$TRICKLE_OFF_LINE" p90)
OFF_P99=$(extract_ms "$TRICKLE_OFF_LINE" p99)

# Delta = off - on (positive means trickle-on is faster, as expected).
d_p50=$((OFF_P50 - ON_P50))
d_p90=$((OFF_P90 - ON_P90))
d_p99=$((OFF_P99 - ON_P99))

echo
echo "[m41-latency] --- comparison table (delta-to-dc-open, all pairs) ---"
printf '%-16s | %8s | %8s | %8s\n' 'run'          'p50'      'p90'      'p99'
printf '%-16s-+-%8s-+-%8s-+-%8s\n' '----------------' '--------' '--------' '--------'
printf '%-16s | %6dms | %6dms | %6dms\n' 'trickle-on'    "$ON_P50"  "$ON_P90"  "$ON_P99"
printf '%-16s | %6dms | %6dms | %6dms\n' 'trickle-off'   "$OFF_P50" "$OFF_P90" "$OFF_P99"
printf '%-16s | %+6dms | %+6dms | %+6dms\n' 'delta (off-on)' "$d_p50" "$d_p90" "$d_p99"
echo
echo "[m41-latency] logs preserved: $LOG_DIR"
echo "[m41-latency] OK"
exit 0
