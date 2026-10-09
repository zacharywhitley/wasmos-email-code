#!/usr/bin/env bash
# FC-FV-08 — step-identical local equivalent of the GHA
# `component-verification / PR tier (manifest + replay)` job.
# Mirrors every `run:` block of the YAML in order, with a
# timestamp per step. Non-zero exit if any step fails.
#
# This exists because the dev workstation's Docker setup
# (colima + virtiofs) rejects act's socket-mount, which is a known
# environmental limitation and not a workflow defect. The real
# GHA run of the same YAML runs on upstream.

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../../.." && pwd)"
cd "$REPO"

step() {
  local n="$1"; shift
  printf "\n[%s] === Step %02d: %s ===\n" "$(date -u +%H:%M:%SZ)" "$n" "$*" >&2
}

step 1 "cargo build -p cm-verification --locked"
cargo build -p cm-verification --locked

step 2 "cargo test -p cm-verification --locked"
cargo test -p cm-verification --locked --quiet

BIN="target/debug/cm-verification"
cargo build -p cm-verification --locked --bin cm-verification --quiet

step 3 "cm verify list --strict (component-model)"
$BIN cm list --strict

step 4 "cm verify check cm.resource-lifecycle"
$BIN cm check cm.resource-lifecycle

step 5 "cm verify list --strict (fortunecookie)"
$BIN --verification-root verification/fortunecookie cm list --strict

step 6 "cm verify check fc.authz-request"
$BIN --verification-root verification/fortunecookie cm check fc.authz-request

step 7 "cm verify list --strict (example)"
$BIN --verification-root verification/example cm list --strict

step 8 "cm verify check example.counter"
$BIN --verification-root verification/example cm check example.counter

step 9 "cm verify list --strict (wasmmachine)"
$BIN --verification-root verification/wasmmachine cm list --strict

step 10 "cm verify check wasmmachine.reconciliation"
$BIN --verification-root verification/wasmmachine cm check wasmmachine.reconciliation

step 11 "cargo test fortunecookie-formal-conformance"
cargo test -p fortunecookie-formal-conformance --locked --quiet

step 12 "cargo test fc-conformance-formal"
pushd fortunecookie/runtime >/dev/null
cargo test -p fc-conformance-formal --locked --quiet
popd >/dev/null

step 13 "fc-fv-impact resolver"
cargo build -p cm-verification --locked --bin fc-fv-impact --quiet

step 14 "Selective TLC — fc-authz-store"
./verification/fortunecookie/tools/selective-tlc.sh --changed fc-authz-store > /tmp/pr-tier-sel-authz-store.log 2>&1 || { tail -20 /tmp/pr-tier-sel-authz-store.log; exit 1; }
grep -E "^TLC|^  OK|^  FAIL|^SKIP|^nothing" /tmp/pr-tier-sel-authz-store.log

step 15 "Selective TLC — fc-authz-cap"
./verification/fortunecookie/tools/selective-tlc.sh --changed fc-authz-cap > /tmp/pr-tier-sel-authz-cap.log 2>&1 || { tail -20 /tmp/pr-tier-sel-authz-cap.log; exit 1; }
grep -E "^TLC|^  OK|^  FAIL|^SKIP|^nothing" /tmp/pr-tier-sel-authz-cap.log

step 16 "Selective TLC — fc-admission-component"
./verification/fortunecookie/tools/selective-tlc.sh --changed fc-admission-component > /tmp/pr-tier-sel-admission.log 2>&1 || { tail -20 /tmp/pr-tier-sel-admission.log; exit 1; }
grep -E "^TLC|^  OK|^  FAIL|^SKIP|^nothing" /tmp/pr-tier-sel-admission.log

printf "\n[%s] === PR tier equivalent completed OK ===\n" "$(date -u +%H:%M:%SZ)" >&2
