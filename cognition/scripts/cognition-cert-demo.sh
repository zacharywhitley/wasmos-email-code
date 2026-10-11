#!/usr/bin/env bash
# End-to-end demo of the cognition-cert signing + verify flow against
# a manifest produced by scripts/populate-cognition-cache.py.
#
# Walks the whole round-trip:
#   1. keygen — fresh ed25519 signing + verifying key
#   2. populate — cognition cache from ~/git/cognition-models
#   3. cbor2json — decode the CBOR manifest to a JSON form the CLI accepts
#   4. author — CertificationRecord JSON pointing at one artifact
#   5. sign — append signed cert to the JSON manifest
#   6. verify — the CLI's own verify pass
#   7. json2cbor — re-encode the signed JSON to CBOR + drop it back in the cache
#
# Post-demo state:
#   $DEMO_ROOT/key.{key,pub}                    signing keypair
#   $DEMO_ROOT/manifest.signed.json             signed JSON (round-trip source)
#   $CACHE_ROOT/manifests/<hash>.cbor           signed CBOR (store canonical form)
#
# Prereq: cognition-cert built at
#   ~/git/xet-wasm/target/release/cognition-cert
# (fresh clone: cd ~/git/xet-wasm && cargo build --release -p cognition-cert-cli)

set -euo pipefail
cd "$(dirname "$0")/.."

CERT_BIN="${COGNITION_CERT_BIN:-$HOME/git/xet-wasm/target/release/cognition-cert}"
[ -x "$CERT_BIN" ] || { echo "SKIP: $CERT_BIN missing; build via cd ~/git/xet-wasm && cargo build --release -p cognition-cert-cli" >&2; exit 0; }

DEMO_ROOT="${DEMO_ROOT:-/tmp/cognition-cert-demo}"
CACHE_ROOT="${CACHE_ROOT:-/tmp/cognition-cache-fresh}"
rm -rf "$DEMO_ROOT"
mkdir -p "$DEMO_ROOT"

echo "==> 1. keygen"
"$CERT_BIN" keygen --out "$DEMO_ROOT/key" >&2

echo "==> 2. populate cache"
python3 scripts/populate-cognition-cache.py --cache-root "$CACHE_ROOT" >&2

MODEL_REF="model://tegmentum/e5-small-v2@2026-08-29"
MANIFEST_HASH="$(python3 -c "import hashlib; print(hashlib.sha256('$MODEL_REF'.encode()).hexdigest())")"
MANIFEST_CBOR="$CACHE_ROOT/manifests/$MANIFEST_HASH.cbor"
[ -f "$MANIFEST_CBOR" ] || { echo "expected manifest at $MANIFEST_CBOR" >&2; exit 1; }

echo "==> 3. cbor2json"
python3 - <<PY
import cbor2, json
with open("$MANIFEST_CBOR", "rb") as f:
    m = cbor2.load(f)
with open("$DEMO_ROOT/manifest.json", "w") as f:
    json.dump(m, f, indent=2)
PY

ARTIFACT_DIGEST="$(python3 -c "
import cbor2
with open('$MANIFEST_CBOR', 'rb') as f:
    m = cbor2.load(f)
print(m['artifacts'][0]['content'])
")"

echo "==> 4. author CertificationRecord"
NOW="$(date +%s)"
cat > "$DEMO_ROOT/record.json" <<JSON
{
  "artifact": "$ARTIFACT_DIGEST",
  "cognition_version": "0.1.0-demo",
  "runtime": "onnx",
  "runtime_version": "1.26.0",
  "targets": ["x86_64-apple-darwin"],
  "test_suite": "cog-onnx-basic@0.1",
  "timestamp": $NOW,
  "status": "certified",
  "tests": {
    "passed": 1,
    "failed": 0,
    "skipped": 0,
    "details": []
  },
  "memory": {
    "peak_bytes": 0,
    "steady_bytes": 0
  },
  "operators": [],
  "output_tolerances": {
    "rtol": 0.0001,
    "atol": 0.0001
  },
  "notes": "cognition-cert-demo signature"
}
JSON

echo "==> 5. sign"
"$CERT_BIN" sign \
    --key "$DEMO_ROOT/key.key" \
    --manifest "$DEMO_ROOT/manifest.json" \
    --artifact 0 \
    --record "$DEMO_ROOT/record.json" >&2
cp "$DEMO_ROOT/manifest.json" "$DEMO_ROOT/manifest.signed.json"

echo "==> 6. verify (should PASS)"
"$CERT_BIN" verify --manifest "$DEMO_ROOT/manifest.signed.json" >&2

echo "==> 7. json2cbor + drop into store"
python3 - <<PY
import cbor2, json
with open("$DEMO_ROOT/manifest.signed.json") as f:
    m = json.load(f)
with open("$MANIFEST_CBOR", "wb") as f:
    cbor2.dump(m, f)
PY

echo
echo "=== DONE ==="
echo "signed manifest: $DEMO_ROOT/manifest.signed.json"
echo "signed CBOR:     $MANIFEST_CBOR"
echo "verifying key:   $DEMO_ROOT/key.pub"
