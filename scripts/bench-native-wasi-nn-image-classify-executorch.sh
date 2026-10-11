#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# .cargo/config.toml sets EXECUTORCH_RS_LINK=0 workspace-wide so plain
# `cargo check` stays fast on a fresh clone (see the config comment).
# The executorch-native bench needs the actual C++ link — flip the
# gate on for THIS process.
export EXECUTORCH_RS_LINK=1

PROVIDER="wasi-nn-image-classify-executorch-native"
MODEL_LABEL="mobilenetv2"
FIXTURE_DIR="${MOBILENET_EXECUTORCH_ROOT:-$HOME/git/cognition-models/mobilenet-v2-executorch}"
MODEL_FILENAME="mobilenet_v2.pte"
MODEL_ENCODING="pte"
COMPOSED_NAME="wasi-nn-image-classify-executorch-composed.wasm"
# plan-v1 (task #1164 Category B migration): composed inline by
# plan_compose_pair (see scripts/lib/plan-compose.sh). Produces byte-
# parity against what the retired hand-authored plan-composition dir
# generated — same flat "smoke + N siblings" wac source.
COMPOSE_SCRIPT="scripts/compose-image-classify-executorch-native-plan.sh"

for arg in "$@"; do
    case "$arg" in
        --runs=*) INFLECT_BENCH_RUNS="${arg#*=}"; export INFLECT_BENCH_RUNS ;;
        *) echo "unknown arg: $arg (expected --runs=<N>)" >&2; exit 2 ;;
    esac
done

# shellcheck source=./lib/native-image-classify-common.sh
. "$(dirname "$0")/lib/native-image-classify-common.sh"
native_ic_run
