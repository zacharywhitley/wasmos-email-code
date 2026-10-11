#!/usr/bin/env bash
# Run one text-embed leg per (model, inference runtime family)
# combination and print a comparison table.  Sibling of
# `scripts/bench-mobilenetv2-all-runtimes.sh` for the embed workload —
# same `run_leg` / `parse_field` / row-emit shape, different set of
# columns (seq_len + first_token_sum instead of argmax/argmax_value).
#
# ## Legs
#
#   embed-ort-native            → e5-small-v2 through ORT / wasi-nn.
#                                  384-dim WordPiece; pre-tokenized int64.
#   embed-nomic-ort-native      → nomic-embed-text-v1.5 through ORT.
#                                  768-dim WordPiece; same 3-input shape as
#                                  e5, `tegmentum:tokenizer/tokenizer-source`
#                                  retrofit (embed-component crate).
#
# Slots reserved for future embed lanes:
#   embed-litert-native         (e5-small-v2 → .tflite export)
#   embed-litert-native-xnnpack (same, XNNPACK EP)
#   embed-executorch-native     (e5-small-v2 → .pte export)
#
# GLiNER is a NER task (entity-span extraction), not a raw embedding
# workload — `crates/gliner-component/` is fully retrofitted to
# `tegmentum:tokenizer/tokenizer-source@0.1.0` as of 2026-09-19
# (verified against bindings.rs + Cargo.toml), and end-to-end runs
# via `crates/cognition-gliner-runner/tests/`. A dedicated NER bench
# aggregator is out-of-scope for this embed harness — track that as
# a separate sibling script when GLiNER wants aggregator coverage.
#
# ## Usage
#
#   scripts/bench-embed-all-runtimes.sh                # run all legs
#   scripts/bench-embed-all-runtimes.sh --legs=embed-ort-native
#   scripts/bench-embed-all-runtimes.sh --json         # emit JSON
#
# Fixture reused across legs (int64 tokens are runtime-agnostic — same
# tokenizer for whatever runtime holds the exported model):
#   EMBED_FIXTURE_DIR=/tmp/e5-fixture  (default; auto-generated if
#   missing via scripts/tokenize-e5-small.py with the default
#   "query: what is the capital of France" text)

set -euo pipefail

LEGS_FILTER=""
OUTPUT_MODE="table"
for arg in "$@"; do
  case "$arg" in
    --legs=*) LEGS_FILTER="${arg#*=}" ;;
    --json)   OUTPUT_MODE="json" ;;
    --csv)    OUTPUT_MODE="csv" ;;
    -h|--help)
      grep -E '^# Usage:|^#   ' "$0" | sed 's/^# //' | head -20
      exit 0
      ;;
    *) echo "unknown arg: $arg (try --help)" >&2; exit 2 ;;
  esac
done

_leg_selected() {
  local leg="$1"
  [ -z "$LEGS_FILTER" ] && return 0
  case ",$LEGS_FILTER," in
    *,"$leg",*) return 0 ;;
    *)          return 1 ;;
  esac
}

RUNS="${EMBED_BENCH_RUNS:-${INFLECT_BENCH_RUNS:-10}}"
export INFLECT_BENCH_RUNS="$RUNS"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

parse_field() {
  local val
  val="$(printf '%s\n' "$1" | grep -oE "$2=[^ ]+" | head -1 | cut -d= -f2 || true)"
  printf '%s' "${val:--}"
}

run_leg() {
  local name="$1"
  local script="$2"
  local -a leg_args=("${@:3}")
  local log
  log="$(mktemp -t "bench-embed-${name}.log.XXXXXX")"

  if [[ ! -f "$script" ]]; then
    echo "SKIP $name: script missing: $script" >&2
    rm -f "$log"
    return 0
  fi

  echo "=== Running $name via $script ${leg_args[*]} (INFLECT_BENCH_RUNS=$RUNS) ===" >&2
  if bash "$script" "${leg_args[@]}" > "$log" 2>&1; then
    if line="$(grep -m1 '^BENCH:' "$log")"; then
      printf '%s\n' "$line"
      cat "$log" >&2
    elif skip_line="$(grep -m1 '^SKIP ' "$log")"; then
      echo "$skip_line" >&2
    else
      echo "SKIP $name: no BENCH: or SKIP marker in leg output" >&2
      tail -20 "$log" >&2
    fi
  else
    local rc=$?
    if skip_line="$(grep -m1 '^SKIP ' "$log")"; then
      echo "$skip_line" >&2
    else
      echo "SKIP $name: leg exited $rc" >&2
      tail -20 "$log" >&2
    fi
  fi
  rm -f "$log"
  return 0
}

EMBED_ORT_NATIVE_LINE=""
EMBED_NOMIC_ORT_NATIVE_LINE=""
EMBED_LITERT_NATIVE_LINE=""
EMBED_LITERT_XNNPACK_LINE=""
EMBED_EXECUTORCH_NATIVE_LINE=""

if _leg_selected embed-ort-native            && line="$(run_leg embed-ort-native            scripts/bench-native-wasi-nn-embed-ort.sh)";            then EMBED_ORT_NATIVE_LINE="$line";        fi
if _leg_selected embed-nomic-ort-native      && line="$(run_leg embed-nomic-ort-native      scripts/bench-native-wasi-nn-embed-nomic-ort.sh)";      then EMBED_NOMIC_ORT_NATIVE_LINE="$line";  fi
if _leg_selected embed-litert-native         && line="$(run_leg embed-litert-native         scripts/bench-native-wasi-nn-embed-litert.sh)";         then EMBED_LITERT_NATIVE_LINE="$line";     fi
if _leg_selected embed-litert-native-xnnpack && line="$(run_leg embed-litert-native-xnnpack scripts/bench-native-wasi-nn-embed-litert-xnnpack.sh)"; then EMBED_LITERT_XNNPACK_LINE="$line";    fi
if _leg_selected embed-executorch-native     && line="$(run_leg embed-executorch-native     scripts/bench-native-wasi-nn-embed-executorch.sh)";     then EMBED_EXECUTORCH_NATIVE_LINE="$line"; fi

emit_row() {
  local name="$1" line="$2"
  if [[ -z "$line" ]]; then
    printf '%-28s %15s %15s %15s %10s %20s\n' \
      "$name" "-" "-" "-" "-" "SKIP"
    return
  fi
  local infm infmn cold seq fts
  infm="$(parse_field "$line" inference_median_ms)"
  infmn="$(parse_field "$line" inference_min_ms)"
  cold="$(parse_field "$line" cold_inference_ms)"
  seq="$(parse_field "$line" argmax)"
  fts="$(parse_field "$line" argmax_value)"
  printf '%-28s %15s %15s %15s %10s %20s\n' \
    "$name" "$infm" "$infmn" "$cold" "$seq" "$fts"
}

emit_json_row() {
  local name="$1" line="$2" trailing="$3"
  local infm infmn cold seq fts
  if [[ -z "$line" ]]; then
    infm="-"; infmn="-"; cold="-"; seq="-"; fts="-"
  else
    infm="$(parse_field "$line" inference_median_ms)"
    infmn="$(parse_field "$line" inference_min_ms)"
    cold="$(parse_field "$line" cold_inference_ms)"
    seq="$(parse_field "$line" argmax)"
    fts="$(parse_field "$line" argmax_value)"
  fi
  printf '    "%s": {"inference_median_ms": "%s", "inference_min_ms": "%s", "cold_inference_ms": "%s", "seq_len": "%s", "first_token_sum": "%s"}%s\n' \
    "$name" "$infm" "$infmn" "$cold" "$seq" "$fts" "$trailing"
}

emit_csv_row() {
  local name="$1" line="$2"
  local infm infmn cold seq fts
  if [[ -z "$line" ]]; then
    infm="-"; infmn="-"; cold="-"; seq="-"; fts="-"
  else
    infm="$(parse_field "$line" inference_median_ms)"
    infmn="$(parse_field "$line" inference_min_ms)"
    cold="$(parse_field "$line" cold_inference_ms)"
    seq="$(parse_field "$line" argmax)"
    fts="$(parse_field "$line" argmax_value)"
  fi
  printf '%s,%s,%s,%s,%s,%s\n' "$name" "$infm" "$infmn" "$cold" "$seq" "$fts"
}

if [[ "$OUTPUT_MODE" == "json" ]]; then
  echo "{"
  echo '  "runs": '"$RUNS"','
  echo '  "workload": "text-embed",'
  echo '  "results": {'
  emit_json_row embed-ort-native            "$EMBED_ORT_NATIVE_LINE"            ","
  emit_json_row embed-nomic-ort-native      "$EMBED_NOMIC_ORT_NATIVE_LINE"      ","
  emit_json_row embed-litert-native         "$EMBED_LITERT_NATIVE_LINE"         ","
  emit_json_row embed-litert-native-xnnpack "$EMBED_LITERT_XNNPACK_LINE"        ","
  emit_json_row embed-executorch-native     "$EMBED_EXECUTORCH_NATIVE_LINE"     ""
  echo '  }'
  echo '}'
elif [[ "$OUTPUT_MODE" == "csv" ]]; then
  echo 'provider,inference_median_ms,inference_min_ms,cold_inference_ms,seq_len,first_token_sum'
  emit_csv_row embed-ort-native            "$EMBED_ORT_NATIVE_LINE"
  emit_csv_row embed-nomic-ort-native      "$EMBED_NOMIC_ORT_NATIVE_LINE"
  emit_csv_row embed-litert-native         "$EMBED_LITERT_NATIVE_LINE"
  emit_csv_row embed-litert-native-xnnpack "$EMBED_LITERT_XNNPACK_LINE"
  emit_csv_row embed-executorch-native     "$EMBED_EXECUTORCH_NATIVE_LINE"
else
  echo
  echo "=== Text-Embed Comparison (runs=$RUNS) ==="
  printf '%-28s %15s %15s %15s %10s %20s\n' \
    "Provider" "inference_med" "inference_min" "cold_inference" "seq_len" "first_token_sum"
  echo '--------------------------------------------------------------------------------------------------------------'
  emit_row embed-ort-native            "$EMBED_ORT_NATIVE_LINE"
  emit_row embed-nomic-ort-native      "$EMBED_NOMIC_ORT_NATIVE_LINE"
  emit_row embed-litert-native         "$EMBED_LITERT_NATIVE_LINE"
  emit_row embed-litert-native-xnnpack "$EMBED_LITERT_XNNPACK_LINE"
  emit_row embed-executorch-native     "$EMBED_EXECUTORCH_NATIVE_LINE"
  echo
fi
