#!/usr/bin/env bash
# Differential test for `wasmos compose`.
#
# The demo already builds `dist/composed.wasm` via `wac compose` (WAC
# script; see build.sh). This script also produces:
#
#   dist/composed-via-wac-plug.wasm   — `wac plug` directly, no script
#   dist/composed-via-wasmos.wasm     — via `wasmos compose plan.json`
#
# The strict byte-equality check compares wasmos-compose against the
# `wac plug` output: compose-core invokes `wac plug` as a subprocess
# under the hood (see libs/compose-core/src/emit.rs::compose_with_wac_cli),
# so any drift there is a real regression. This is the assertion that
# fails the script on mismatch.
#
# The `wac compose` output is reported as informational only. It uses
# the wasmos:composed@0.1.0 package name from compose.wac and therefore
# has a slightly different producer-metadata footprint (typically ~90
# bytes) than the auto-wired `wac plug` / compose-core path — both
# artifacts are semantically equivalent valid wasi:http/proxy
# components, just not byte-identical.
#
# Steps:
#   1. Run ./build.sh so the leaves, router, and reference composed
#      artifact are up to date.
#   2. Regenerate plan.json with SHA-256 digests of the freshly built
#      .wasm files (PlanValidator rejects any component whose plan
#      digest doesn't match its bytes, so the checked-in plan.json's
#      zero digests must be replaced before use).
#   3. Run `wac plug` directly to produce the compose-core-equivalent
#      reference.
#   4. Run `wasmos compose plan.json …`.
#   5. cmp `wac plug` output vs wasmos output — must be byte-identical
#      (exits nonzero on mismatch). Report `wac compose` size delta as
#      informational.
#
# Run:  ./wasmos_compose.sh
# Requires: `wac` on PATH (installed by build.sh) and a wasmos binary
# built with `--features compose`.

set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
cd "$HERE"

# --- prerequisites ---------------------------------------------------
if ! command -v python3 >/dev/null 2>&1; then
  echo "error: python3 required for plan.json regeneration" >&2
  exit 127
fi

# Locate the wasmos binary — prefer a release build with the compose
# feature, since that's what the differential test wants to exercise.
# WASMOS_BIN overrides for CI / cross-target builds.
if [[ -n "${WASMOS_BIN:-}" ]]; then
  WASMOS="$WASMOS_BIN"
else
  WASMOS="../../target/release/wasmos"
  if [[ ! -x "$WASMOS" ]]; then
    echo "==> building wasmos --features compose (release)"
    (cd "$HERE/../.." && cargo build --release -p wasmos-cli --features compose)
  fi
fi

if [[ ! -x "$WASMOS" ]]; then
  echo "error: wasmos binary not found at $WASMOS" >&2
  echo "  build with: cargo build --release -p wasmos-cli --features compose" >&2
  exit 127
fi

# --- 1. build reference composition via wac CLI ---------------------
./build.sh

GREETER="target/wasm32-wasip2/release/wac_compose_greeter.wasm"
STATUS="target/wasm32-wasip2/release/wac_compose_status.wasm"
ROUTER="target/wasm32-wasip2/release/wac_compose_router.wasm"

for f in "$GREETER" "$STATUS" "$ROUTER"; do
  [[ -s "$f" ]] || { echo "error: $f missing or empty" >&2; exit 1; }
done

# --- 2. regenerate plan.json with real digests ----------------------
# PlanV1's `digest` is `Vec<u8>` — serde-json encodes it as an array of
# 32 integers, which is ugly to hand-edit but trivial to synthesize.
# Python is universally available on developer machines; jq would need
# a helper for the sha256 itself.
echo "==> regenerating plan.json with current wasm digests"
python3 - "$GREETER" "$ROUTER" "$STATUS" <<'PY' > plan.json
import sys, json, hashlib

def sha256_bytes(path):
    with open(path, "rb") as f:
        return list(hashlib.sha256(f.read()).digest())

greeter_path, router_path, status_path = sys.argv[1:]

plan = {
    "version": "1",
    "root": "wasmos:router",
    "components": [
        {
            "id": "wasmos:greeter",
            "digest": sha256_bytes(greeter_path),
            "source": greeter_path,
        },
        {
            "id": "wasmos:router",
            "digest": sha256_bytes(router_path),
            "source": router_path,
        },
        {
            "id": "wasmos:status",
            "digest": sha256_bytes(status_path),
            "source": status_path,
        },
    ],
    "bindings": [
        {
            "consumer_id": "wasmos:router",
            "import_name": "wasmos:compose/greeter-handler@0.1.0",
            "provider_id": "wasmos:greeter",
            "export_name": "wasmos:compose/greeter-handler@0.1.0",
        },
        {
            "consumer_id": "wasmos:router",
            "import_name": "wasmos:compose/status-handler@0.1.0",
            "provider_id": "wasmos:status",
            "export_name": "wasmos:compose/status-handler@0.1.0",
        },
    ],
    "secrets": [],
    "policy": {
        "determinism": "relaxed",
        "capabilities": [],
        "limits": {},
    },
}
json.dump(plan, sys.stdout, indent=2)
PY

# --- 3. reference: wac plug directly --------------------------------
mkdir -p dist
OUT_WAC_COMPOSE="dist/composed.wasm"
OUT_WAC_PLUG="dist/composed-via-wac-plug.wasm"
OUT_WASMOS="dist/composed-via-wasmos.wasm"

echo "==> composing reference via wac plug"
wac plug "$ROUTER" \
  --plug "$GREETER" \
  --plug "$STATUS" \
  -o "$OUT_WAC_PLUG"

# --- 4. compose via wasmos ------------------------------------------
# Fresh blob dir per run so we exercise the compose flow end-to-end
# (no emit-cache hits). Compose-core will re-ingest all sources into
# the CAS and re-run wac-graph/wac-plug.
BLOB_DIR="dist/blobs"
rm -rf "$BLOB_DIR"

echo "==> composing via wasmos compose"
"$WASMOS" compose plan.json -o "$OUT_WASMOS" --blob-dir "$BLOB_DIR"

# --- 5. byte-equality assertion + informational compose delta -------
DIGEST_WAC_COMPOSE=$(shasum -a 256 "$OUT_WAC_COMPOSE" | awk '{print $1}')
DIGEST_WAC_PLUG=$(shasum -a 256 "$OUT_WAC_PLUG"       | awk '{print $1}')
DIGEST_WASMOS=$(shasum      -a 256 "$OUT_WASMOS"      | awk '{print $1}')

SIZE_WAC_COMPOSE=$(wc -c <"$OUT_WAC_COMPOSE")
SIZE_WAC_PLUG=$(wc -c <"$OUT_WAC_PLUG")
SIZE_WASMOS=$(wc -c <"$OUT_WASMOS")

echo ""
echo "wac compose : $OUT_WAC_COMPOSE  ($SIZE_WAC_COMPOSE bytes, sha256: $DIGEST_WAC_COMPOSE)"
echo "wac plug    : $OUT_WAC_PLUG  ($SIZE_WAC_PLUG bytes, sha256: $DIGEST_WAC_PLUG)"
echo "wasmos      : $OUT_WASMOS  ($SIZE_WASMOS bytes, sha256: $DIGEST_WASMOS)"
echo ""

# Informational — the two wac-CLI paths use different subcommands and
# produce equivalent but not necessarily byte-identical artifacts.
delta=$((SIZE_WAC_COMPOSE - SIZE_WAC_PLUG))
echo "(informational) wac compose vs wac plug: $delta byte delta (package-name / producer metadata)"

# Strict assertion — wasmos compose invokes wac plug as a subprocess
# under the hood, so it MUST produce byte-identical output to a direct
# wac plug invocation on the same inputs.
if cmp -s "$OUT_WAC_PLUG" "$OUT_WASMOS"; then
  echo ""
  echo "OK: wasmos compose byte-identical to wac plug"
  exit 0
else
  echo ""
  echo "MISMATCH: wasmos compose diverged from wac plug" >&2
  echo "  wac plug sha256: $DIGEST_WAC_PLUG" >&2
  echo "  wasmos   sha256: $DIGEST_WASMOS" >&2
  exit 1
fi
