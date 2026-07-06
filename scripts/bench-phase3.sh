#!/usr/bin/env bash
# Phase 3 sign-off item #8 — parity benchmark harness.
#
# Drives `cargo bench -p webmachine-runtime`, extracts the median
# times criterion reports, computes the two ratios the design cares
# about, and exits 0 if both targets are met (or subprocess is
# unavailable and only embedded numbers were collected).  Exits 1
# if the criterion run itself failed; exits 2 if benches ran but the
# subprocess baseline was unavailable AND targets could not be
# evaluated; exits 3 if measurements were collected but at least one
# design target was missed — the caller can then decide whether to
# escalate.
#
# CI-runnable.  No arguments; the wasmtime binary is discovered by
# the bench file itself via BENCH_WASMTIME_PATH or PATH.
#
# Design targets (from the Phase 3 isolation policy sign-off list):
#
#   T1  embedded run_batch pathfinder median  <= 2.0 * subprocess run
#       pathfinder median
#   T2  embedded cold-startup median           <= 0.70 * subprocess
#       cold-startup median
#       (i.e. embedded MUST BE at least 30% faster)
set -uo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
LOG_FILE="${BENCH_LOG_FILE:-$REPO_ROOT/target/bench-phase3.log}"

mkdir -p "$(dirname "$LOG_FILE")"

echo "==> phase3 bench harness"
echo "    logging to $LOG_FILE"
echo "    (this will take a few minutes)"

# Run the criterion suite.  --quiet is a no-op for criterion since
# it uses its own reporter, but suppresses cargo's own compile
# progress.  Both stdout and stderr are captured — criterion's
# `Time` lines land on stdout, our own "SKIPPED" hints go to stderr.
set +e
( cd "$REPO_ROOT" && cargo bench -p webmachine-runtime --bench backend_bench -- --nocapture ) \
    > "$LOG_FILE" 2>&1
BENCH_STATUS=$?
set -e

if [[ $BENCH_STATUS -ne 0 ]]; then
    echo "!! cargo bench failed with exit $BENCH_STATUS — see $LOG_FILE"
    tail -30 "$LOG_FILE"
    exit 1
fi

# Extract medians.  Criterion 0.5 prints lines like:
#
#     run_batch/embedded_pathfinder
#                             time:   [3.1234 ms 3.1500 ms 3.1800 ms]
#
# The MIDDLE value in the [lo mid hi] triple is the median-of-the-
# distribution point-estimate criterion reports.  We normalize
# every match to nanoseconds so the arithmetic is unit-safe.
#
# awk is the right tool here: `grep -A1 <bench>` locates the block,
# `awk` parses the [lo mid hi] triple + its unit.
extract_median_ns() {
    local bench_id="$1"
    local awk_prog='
    BEGIN { found=0 }
    $0 ~ label {
        found = 1
        next
    }
    found && /time:/ {
        # Line shape: "                        time:   [3.1234 ms 3.1500 ms 3.1800 ms]"
        # After split, tokens 3, 4, 5, 6, 7, 8 are the numbers + units.
        # But the [ and ] are glued to the outer numbers.  Strip them
        # with gsub, then take the median (positions 3 and 4 of the
        # cleaned array).
        line = $0
        gsub(/[\[\]]/, "", line)
        n = split(line, tok)
        # Find "time:" in tok, then walk from there.
        for (i = 1; i <= n; i++) if (tok[i] == "time:") break
        # tok[i+1] tok[i+2] = low  low_unit
        # tok[i+3] tok[i+4] = mid  mid_unit
        # tok[i+5] tok[i+6] = high high_unit
        mid = tok[i+3] + 0
        unit = tok[i+4]
        mul = 1
        if      (unit == "ns")   mul = 1
        else if (unit == "us" || unit == "\xc2\xb5s") mul = 1000
        else if (unit == "ms")   mul = 1000000
        else if (unit == "s")    mul = 1000000000
        else                     mul = 0
        printf("%.6f\n", mid * mul)
        exit 0
    }
    '
    awk -v label="^$bench_id\$" "$awk_prog" "$LOG_FILE"
}

EMBED_RUN_NS=$(extract_median_ns "run_batch/embedded_pathfinder" || true)
SUB_RUN_NS=$(extract_median_ns "run_batch/subprocess_wasmtime_pathfinder" || true)
EMBED_START_NS=$(extract_median_ns "startup/embedded_cold" || true)
SUB_START_NS=$(extract_median_ns "startup/subprocess_cold" || true)

# Human-readable ns -> ms
fmt_ms() {
    local ns="$1"
    if [[ -z "$ns" ]]; then
        echo "n/a"
    else
        printf "%.3f ms" "$(echo "$ns / 1000000.0" | bc -l)"
    fi
}

# Compute ratio safely.
ratio() {
    local num="$1"
    local den="$2"
    if [[ -z "$num" || -z "$den" ]] || [[ "$den" == "0" || "$den" == "0.000000" ]]; then
        echo "n/a"
    else
        printf "%.3f" "$(echo "$num / $den" | bc -l)"
    fi
}

echo ""
echo "==> measured medians"
echo "    embedded run_batch pathfinder : $(fmt_ms "$EMBED_RUN_NS")"
echo "    subprocess wasmtime pathfinder: $(fmt_ms "$SUB_RUN_NS")"
echo "    embedded cold-startup          : $(fmt_ms "$EMBED_START_NS")"
echo "    subprocess cold-startup        : $(fmt_ms "$SUB_START_NS")"

RUN_RATIO=$(ratio "$EMBED_RUN_NS" "$SUB_RUN_NS")
START_RATIO=$(ratio "$EMBED_START_NS" "$SUB_START_NS")

echo ""
echo "==> ratios"
echo "    T1  embedded_run / subprocess_run     = $RUN_RATIO   (target: <= 2.000)"
echo "    T2  embedded_start / subprocess_start = $START_RATIO   (target: <= 0.700)"

# Evaluate targets.  Awk for float comparison since bash lacks it.
target_met() {
    local ratio_val="$1"
    local ceiling="$2"
    if [[ "$ratio_val" == "n/a" ]]; then
        echo "unavailable"
        return
    fi
    awk -v r="$ratio_val" -v c="$ceiling" 'BEGIN { exit !(r <= c) }' && echo "MET" || echo "MISSED"
}

T1_STATUS=$(target_met "$RUN_RATIO" "2.0")
T2_STATUS=$(target_met "$START_RATIO" "0.70")

echo ""
echo "==> verdict"
echo "    T1 run_batch parity (<= 2.0x subprocess) : $T1_STATUS"
echo "    T2 startup improvement (>= 30% faster)   : $T2_STATUS"

if [[ "$T1_STATUS" == "unavailable" || "$T2_STATUS" == "unavailable" ]]; then
    echo ""
    echo "!! subprocess baseline was not available for at least one target."
    echo "   set BENCH_WASMTIME_PATH to the wasmtime binary path and re-run"
    echo "   to enable the subprocess comparison."
    exit 2
fi

if [[ "$T1_STATUS" == "MISSED" || "$T2_STATUS" == "MISSED" ]]; then
    echo ""
    echo "!! at least one design target was missed — measurements are honest"
    echo "   but the isolation-policy design targets are not both met."
    exit 3
fi

echo ""
echo "== both targets met =="
exit 0
