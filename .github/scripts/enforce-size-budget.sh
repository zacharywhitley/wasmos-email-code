#!/usr/bin/env bash
# Enforce per-artifact byte budgets defined in .github/budgets.json
# against a size report emitted by `just size --json` (i.e. the
# `wasmos-size` CLI in crates/wasmos-size-report/).
#
# Usage:
#   enforce-size-budget.sh <budgets.json> <size-report.json>
#
# Contract (see .github/budgets.json for the mirrored comment):
#   - artifact in budget & report, bytes <= max_bytes  -> pass
#   - artifact in budget & report, bytes >  max_bytes  -> FAIL
#   - artifact in budget but missing from report       -> warn (not fail)
#   - artifact in report but absent from budget        -> ignored
#
# On a breach: prints a human-readable table listing every over-budget
# artifact with actual / budget / delta / percent-over, then exits 1.
# All artifacts (pass, breach, missing) are also listed in a summary
# table so CI logs always show the full picture.
#
# Depends on `jq`. Runs under `set -euo pipefail`; keep it that way.

set -euo pipefail

if [[ $# -ne 2 ]]; then
    echo "usage: $0 <budgets.json> <size-report.json>" >&2
    exit 2
fi

BUDGETS="$1"
REPORT="$2"

for f in "${BUDGETS}" "${REPORT}"; do
    if [[ ! -f "${f}" ]]; then
        echo "enforce-size-budget: file not found: ${f}" >&2
        exit 2
    fi
done

if ! command -v jq >/dev/null 2>&1; then
    echo "enforce-size-budget: jq is required but not on PATH" >&2
    exit 2
fi

# Rows come out as TSV: path<TAB>budget<TAB>actual  where actual is
# `-` when the artifact isn't in the size report. jq drives the join
# so we don't need to write a nested loop in bash.
rows="$(
    jq -r --slurpfile report "${REPORT}" '
        ($report[0].artifacts // []) as $arts
        | (
            $arts
            | map({(.path): .bytes})
            | add // {}
        ) as $sizes
        | .artifacts
        | to_entries
        | map(
            .key as $p
            | .value.max_bytes as $b
            | ($sizes[$p] // null) as $a
            | [$p, ($b|tostring), (if $a == null then "-" else ($a|tostring) end)]
            | @tsv
        )
        | .[]
    ' "${BUDGETS}"
)"

if [[ -z "${rows}" ]]; then
    echo "enforce-size-budget: no artifacts declared in ${BUDGETS}" >&2
    exit 0
fi

breach_count=0
missing_count=0
pass_count=0
breach_rows=()
all_rows=()

while IFS=$'\t' read -r path budget actual; do
    if [[ "${actual}" == "-" ]]; then
        missing_count=$((missing_count + 1))
        all_rows+=("MISS	${path}	${budget}	-	-	-")
        continue
    fi
    delta=$((actual - budget))
    if (( actual > budget )); then
        breach_count=$((breach_count + 1))
        # bash integer arithmetic — percent over budget rounded down.
        pct=$(( (delta * 100) / budget ))
        breach_rows+=("${path}	${budget}	${actual}	+${delta}	+${pct}%")
        all_rows+=("FAIL	${path}	${budget}	${actual}	+${delta}	+${pct}%")
    else
        pass_count=$((pass_count + 1))
        pct_used=$(( (actual * 100) / budget ))
        all_rows+=("OK  	${path}	${budget}	${actual}	${delta}	${pct_used}% used")
    fi
done <<<"${rows}"

# ---- Summary table (always printed) ---------------------------------
printf '\n'
printf '=== size budget summary ===\n'
printf '%-4s  %-56s  %10s  %10s  %10s  %s\n' \
    "STAT" "ARTIFACT" "BUDGET" "ACTUAL" "DELTA" "NOTE"
printf '%-4s  %-56s  %10s  %10s  %10s  %s\n' \
    "----" "--------" "------" "------" "-----" "----"
for row in "${all_rows[@]}"; do
    IFS=$'\t' read -r stat path budget actual delta note <<<"${row}"
    printf '%-4s  %-56s  %10s  %10s  %10s  %s\n' \
        "${stat}" "${path}" "${budget}" "${actual}" "${delta}" "${note}"
done

# ---- Missing-artifact warnings --------------------------------------
if (( missing_count > 0 )); then
    printf '\n'
    printf 'note: %d artifact(s) declared in budgets but absent from the size report.\n' \
        "${missing_count}"
    printf '      this is a WARNING, not a failure (the CI job may not build them).\n'
fi

# ---- Breach report + exit ------------------------------------------
if (( breach_count > 0 )); then
    printf '\n'
    printf 'ERROR: %d artifact(s) exceeded their size budget:\n\n' "${breach_count}"
    printf '  %-56s  %10s  %10s  %10s  %s\n' \
        "ARTIFACT" "BUDGET" "ACTUAL" "DELTA" "OVER"
    printf '  %-56s  %10s  %10s  %10s  %s\n' \
        "--------" "------" "------" "-----" "----"
    for row in "${breach_rows[@]}"; do
        IFS=$'\t' read -r path budget actual delta over <<<"${row}"
        printf '  %-56s  %10s  %10s  %10s  %s\n' \
            "${path}" "${budget}" "${actual}" "${delta}" "${over}"
    done
    printf '\n'
    printf 'To resolve: either (a) shrink the artifact or (b) if the growth is\n'
    printf 'intentional, bump max_bytes in .github/budgets.json in the same PR.\n'
    exit 1
fi

printf '\nOK: %d artifact(s) within budget, %d missing (warned above).\n' \
    "${pass_count}" "${missing_count}"
exit 0
