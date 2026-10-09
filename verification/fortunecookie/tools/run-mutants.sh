#!/usr/bin/env bash
# Run every FortuneCookie mutant TLA+ file through TLC and assert that
# each produces an invariant violation. A mutant that *passes* TLC
# means the invariant set is not strong enough to catch the deliberate
# defect.
#
# Exit code 0 — every mutant correctly rejected.
# Exit code 1 — one or more mutants slipped past TLC.
# Exit code 2 — a mutant failed to parse (not an invariant violation).
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TLA_DIR="$HERE/../tla"
JAR="$HERE/_install/tla2tools.jar"

# The FC verification root is designed to reuse the component-model
# install via a symlink. The symlink is a per-developer convenience
# (gitignored); in a fresh CI checkout only the component-model
# install exists, so fall back to it before erroring out.
if [[ ! -f "$JAR" ]]; then
  CM_JAR="$HERE/../../component-model/tools/_install/tla2tools.jar"
  if [[ -f "$CM_JAR" ]]; then
    JAR="$CM_JAR"
  else
    echo "tla2tools.jar not found at $JAR (also tried $CM_JAR)" >&2
    echo "Run verification/component-model/tools/install.sh if the jar is missing." >&2
    exit 2
  fi
fi

overall=0

# Every mutant file is named <Base>_<Mutation>.tla with a sibling
# <Base>_<Mutation>.cfg. The CM runner globs ResourceLifecycle_*.cfg;
# we globbed the four FC bases.
for base in FortuneCookieAuthzRequest FortuneCookieAuthzRequestConcurrency \
            FortuneCookieAuthorization FortuneCookieDependencies FortuneCookieRetry \
            FortuneCookieRevocation; do
  shopt -s nullglob
  for cfg in "$TLA_DIR"/"$base"_*.cfg; do
    spec="${cfg%.cfg}.tla"
    name="$(basename "${cfg%.cfg}")"
    out=$(java -XX:+UseParallelGC -cp "$JAR" tlc2.TLC \
            -config "$cfg" "$spec" 2>&1)
    rc=$?
    if echo "$out" | grep -q 'Error: Parsing'; then
      echo "FAIL $name — parse error"
      echo "$out" | grep -E 'Error:' | head -5
      overall=2
      continue
    fi
    if echo "$out" | grep -q 'Error: Invariant .* is violated'; then
      violated=$(echo "$out" | grep -oE 'Invariant [A-Za-z_]+ is violated' | head -1)
      echo "OK   $name — $violated"
    else
      echo "FAIL $name — TLC accepted a mutant that should have been rejected"
      echo "$out" | tail -5
      overall=1
    fi
  done
  shopt -u nullglob
done

# Clean up TLC's trace-exploration artefacts and per-run state dirs.
rm -f "$TLA_DIR"/*_TTrace_*.tla 2>/dev/null
rm -f "$TLA_DIR"/*_TTrace_*.bin 2>/dev/null
rm -rf "$TLA_DIR/states" 2>/dev/null
rm -rf "$HERE/../../../states" 2>/dev/null

exit "$overall"
