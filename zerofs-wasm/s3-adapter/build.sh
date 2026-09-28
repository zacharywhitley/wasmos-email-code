#!/usr/bin/env bash
# Build all four components and compose them into a single ZeroFS-over-S3
# component. Requires: cargo-component, wac, wasm-tools on PATH.
#
# Paths to the sibling repos; override via env if they live elsewhere.
set -euo pipefail

ZEROFS_ROOT="${ZEROFS_ROOT:-$(cd "$(dirname "$0")/.." && pwd)}"
S3_WASM="${S3_WASM:-$HOME/git/s3-wasm}"
AWS_SIGV4="${AWS_SIGV4:-$HOME/git/aws-sigv4-wasm}"

OUT="$ZEROFS_ROOT/s3-adapter/composed"
mkdir -p "$OUT"

echo ">> Building aws-sigv4-wasm"
( cd "$AWS_SIGV4" && cargo component build --release )
SIGV4="$AWS_SIGV4/target/wasm32-wasip1/release/aws_sigv4_wasm.wasm"

echo ">> Building s3-wasm"
( cd "$S3_WASM" && cargo component build --release )
S3="$S3_WASM/target/wasm32-wasip1/release/s3_wasm.wasm"

echo ">> Building s3-adapter"
( cd "$ZEROFS_ROOT" && cargo component build -p s3-adapter --target wasm32-wasip2 )
ADAPTER="$ZEROFS_ROOT/target/wasm32-wasip1/debug/s3_adapter.wasm"

echo ">> Building guest (ZeroFS) -- slow"
( cd "$ZEROFS_ROOT" && cargo component build -p guest --target wasm32-wasip2 )
GUEST="$ZEROFS_ROOT/target/wasm32-wasip1/debug/guest.wasm"

echo ">> Composing (wac plug chain)"
# 1. aws-sigv4 -> s3-wasm  (satisfies aws:sigv4/signer + types)
wac plug --plug "$SIGV4"            "$S3"      -o "$OUT/s3_signed.wasm"
# 2. (signed) s3-wasm -> adapter   (satisfies component:s3-wasm/s3-base)
wac plug --plug "$OUT/s3_signed.wasm" "$ADAPTER" -o "$OUT/adapter_s3.wasm"
# 3. adapter -> guest              (satisfies zerofs:component/object-store)
wac plug --plug "$OUT/adapter_s3.wasm" "$GUEST"   -o "$OUT/zerofs_s3.wasm"

echo ">> Done: $OUT/zerofs_s3.wasm"
echo ">> Remaining imports (should be host-provided WASI only):"
wasm-tools component wit "$OUT/zerofs_s3.wasm" | sed -n '/^world root/,/^}/p' | grep '  import'
