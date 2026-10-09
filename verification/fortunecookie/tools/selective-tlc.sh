#!/usr/bin/env bash
# FC-FV-08 §16.2 — selective-verification driver.
#
# Reads a changed-crate set from `--changed`, resolves it via
# `fc-fv-impact`, and runs TLC ONLY on the affected specs. Fails
# non-zero if any resolved spec fails TLC. If the resolved set is
# empty, exits 0 with "nothing to verify."
#
# Usage:
#   verification/fortunecookie/tools/selective-tlc.sh \
#     --changed fc-authz-store,fc-authz-cap \
#     --config small
#
# Default --config is small.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../../.." && pwd)"
CONFIG="small"
CHANGED=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --changed) CHANGED="$2"; shift 2 ;;
    --changed=*) CHANGED="${1#*=}"; shift ;;
    --config)  CONFIG="$2";  shift 2 ;;
    --config=*) CONFIG="${1#*=}";   shift ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done

if [[ -z "$CHANGED" ]]; then
  echo "usage: $0 --changed <crate1,crate2,...> [--config small|medium|stress]" >&2
  exit 2
fi

cd "$REPO"
# Build the resolver (idempotent — cargo caches)
cargo build -p cm-verification --bin fc-fv-impact --quiet

IMPACT=$(./target/debug/fc-fv-impact --changed "$CHANGED")

if [[ -z "$IMPACT" ]]; then
  echo "nothing to verify (no FC specs or tests affected)"
  exit 0
fi

JAR="$REPO/verification/component-model/tools/_install/tla2tools.jar"
if [[ ! -f "$JAR" ]]; then
  echo "tla2tools.jar missing — run verification/component-model/tools/install.sh" >&2
  exit 2
fi

overall=0
while IFS= read -r line; do
  case "$line" in
    tla:*)
      spec="${line#tla:}"
      cfg="$REPO/verification/fortunecookie/tla/${spec}.${CONFIG}.cfg"
      tla="$REPO/verification/fortunecookie/tla/${spec}.tla"
      if [[ ! -f "$cfg" ]]; then
        # Some specs only have .small.cfg; some have the plain
        # <Name>.cfg form (dependency topology submodules). Try
        # the plain form.
        cfg="$REPO/verification/fortunecookie/tla/${spec}.cfg"
      fi
      if [[ ! -f "$cfg" || ! -f "$tla" ]]; then
        echo "SKIP $spec (no $CONFIG cfg)"
        continue
      fi
      echo "TLC $spec/$CONFIG"
      if java -XX:+UseParallelGC -cp "$JAR" tlc2.TLC \
           -config "$cfg" "$tla" > /tmp/selective-tlc.$$.log 2>&1; then
        echo "  OK"
      else
        echo "  FAIL — see /tmp/selective-tlc.$$.log"
        tail -5 /tmp/selective-tlc.$$.log >&2
        overall=1
      fi
      ;;
    rust:*)
      # Rust-side selective verification is handled by cargo itself;
      # we just emit the planned target set so CI can see it.
      echo "RUST $line (invoke 'cargo test -p ${line#rust:}' separately)"
      ;;
  esac
done <<< "$IMPACT"

# Clean trace artifacts the per-TLC runs may have dropped.
rm -f "$REPO/verification/fortunecookie/tla"/*_TTrace_*.tla \
      "$REPO/verification/fortunecookie/tla"/*_TTrace_*.bin 2>/dev/null || true
rm -rf "$REPO/verification/fortunecookie/tla/states" 2>/dev/null || true
rm -f /tmp/selective-tlc.$$.log 2>/dev/null || true

exit "$overall"
