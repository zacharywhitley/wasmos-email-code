#!/usr/bin/env bash
# check-baseline.sh — regression-check a corpus of wasm
# components against a stored baseline JSON.
#
# Usage:
#   check-baseline.sh <corpus-dir> <baseline.json> [--core-opt] [--strip]
#
# Runs `corpus_bench` against <corpus-dir> and diffs against
# <baseline.json>. Exits 0 if every artifact validates, every
# interface is preserved, and no per-artifact delta regressed by
# more than $REGRESSION_TOLERANCE_BYTES bytes (default: 0 — any
# regression fails). Prints the corpus_bench output and the diff
# section for humans.
#
# Refresh the baseline with:
#   corpus_bench <corpus-dir> --core-opt --json <baseline.json>
# (or omit --core-opt if the baseline is meant to cover -O2 only).
#
# Intended for CI. Points that other tooling relies on:
#
#   * exit 0 when all rows pass all checks
#   * exit 1 on any validation / interface / regression failure
#   * exit 2 on invocation errors (missing files, bad flags)
#
# Environment overrides:
#   CORPUS_BENCH        Path to the built `corpus_bench` binary.
#                       Default: uses cargo run --release.
#   REGRESSION_TOLERANCE_BYTES
#                       Per-artifact regression tolerance in
#                       bytes. Default: 0.

set -euo pipefail

if [ "$#" -lt 2 ]; then
    echo "usage: $0 <corpus-dir> <baseline.json> [--core-opt] [--strip]" >&2
    exit 2
fi

CORPUS_DIR="$1"
BASELINE="$2"
shift 2
EXTRA_FLAGS=("$@")

if [ ! -d "$CORPUS_DIR" ]; then
    echo "error: corpus directory does not exist: $CORPUS_DIR" >&2
    exit 2
fi
if [ ! -f "$BASELINE" ]; then
    echo "error: baseline file does not exist: $BASELINE" >&2
    echo "       run corpus_bench with --json to generate one" >&2
    exit 2
fi

TOLERANCE="${REGRESSION_TOLERANCE_BYTES:-0}"

# Resolve corpus_bench: prefer an env override, then a
# pre-built binary near this script, then fall back to
# `cargo run --release`.
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
CRATE_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

CORPUS_BENCH_BIN="${CORPUS_BENCH:-}"
if [ -z "$CORPUS_BENCH_BIN" ]; then
    # Look for a target/release build next to the crate.
    for candidate in \
        "$CRATE_DIR/../../target/release/examples/corpus_bench" \
        "$CRATE_DIR/target/release/examples/corpus_bench"
    do
        if [ -x "$candidate" ]; then
            CORPUS_BENCH_BIN="$candidate"
            break
        fi
    done
fi

TMP_JSON="$(mktemp -t corpus-bench.XXXXXX.json)"
trap 'rm -f "$TMP_JSON"' EXIT

if [ -n "$CORPUS_BENCH_BIN" ]; then
    "$CORPUS_BENCH_BIN" \
        "$CORPUS_DIR" \
        "${EXTRA_FLAGS[@]}" \
        --baseline "$BASELINE" \
        --json "$TMP_JSON"
else
    (
        cd "$CRATE_DIR"
        cargo run --release --example corpus_bench -- \
            "$CORPUS_DIR" \
            "${EXTRA_FLAGS[@]}" \
            --baseline "$BASELINE" \
            --json "$TMP_JSON"
    )
fi

# Post-run correctness gates. Read the fresh JSON and fail if
# any row shows INVALID, SHAPE CHANGED, or a size regression
# beyond tolerance.
python3 - "$TMP_JSON" "$BASELINE" "$TOLERANCE" <<'PY'
import json, sys

now_path, baseline_path, tolerance_s = sys.argv[1], sys.argv[2], sys.argv[3]
tolerance = int(tolerance_s)

with open(now_path) as f:
    now = json.load(f)
with open(baseline_path) as f:
    baseline = json.load(f)

fail = False

# Build per-mode-then-per-name lookup for baseline.
def by_mode_name(rep):
    out = {}
    for m in rep["modes"]:
        for r in m["rows"]:
            out[(m["mode"], r["name"])] = r
    return out

base_rows = by_mode_name(baseline)

for m in now["modes"]:
    mode = m["mode"]
    for r in m["rows"]:
        name = r["name"]
        if not r["validates"]:
            print(f"FAIL [{mode}] {name}: does not validate", file=sys.stderr)
            fail = True
        if not r.get("interface_preserved", True):
            print(f"FAIL [{mode}] {name}: interface changed", file=sys.stderr)
            fail = True
        prev = base_rows.get((mode, name))
        if prev is None:
            # New row — no regression baseline available.
            continue
        # Regression definition: optimized got LARGER by more
        # than tolerance versus the baseline.
        grew = r["optimized"] - prev["optimized"]
        if grew > tolerance:
            print(
                f"FAIL [{mode}] {name}: regressed +{grew} bytes "
                f"({prev['optimized']} → {r['optimized']}, tolerance {tolerance})",
                file=sys.stderr,
            )
            fail = True

if fail:
    print("check-baseline: at least one row failed", file=sys.stderr)
    sys.exit(1)
print("check-baseline: all rows pass (valid, interface-preserved, no regression)", file=sys.stderr)
PY
