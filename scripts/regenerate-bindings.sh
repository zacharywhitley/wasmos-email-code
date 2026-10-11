#!/usr/bin/env bash
# Regenerate wit-js-bindgen runtime-guest glue for every
# WIT-components composed artifact under web/public/runtime/.
#
# Output: web/src/runtime/generated/<basename>.runtime-guest.{mjs,d.ts}
#
# Prerequisites:
#   - wit-js-bindgen on PATH (install via:
#       cd ~/git/wasmos/wit-js-bindgen && cargo install --path .)
#   - composed artifacts under web/public/runtime/*.wit-composed.wasm
#     (produced by scripts/compose-*-wit-components.sh)
#
# See docs/wit-js-bindgen-migration-2026-10-02.md.

set -euo pipefail

cd "$(dirname "$0")/.."

if ! command -v wit-js-bindgen >/dev/null 2>&1; then
    echo "error: wit-js-bindgen not on PATH" >&2
    echo "install: cd ~/git/wasmos/wit-js-bindgen && cargo install --path ." >&2
    exit 1
fi

OUT_DIR="web/src/runtime/generated"
mkdir -p "$OUT_DIR"

# Composed artifact → generated-stem map.  Each entry regenerates
# `<stem>.runtime-guest.{mjs,d.ts}` with slot tables + value shapes
# derived from the composed component's own WIT.
declare -a PANELS=(
    "gliner    web/public/runtime/gliner.wit-composed.wasm"
    "detect    web/public/runtime/detect.wit-composed.wasm"
    "segment   web/public/runtime/segment.wit-composed.wasm"
    "ocr       web/public/runtime/ocr.wit-composed.wasm"
    "embed-e5  web/public/runtime/embed-e5.wit-composed.wasm"
    "embed-nomic  web/public/runtime/embed-nomic.wit-composed.wasm"
    "embed-minilm web/public/runtime/embed-minilm.wit-composed.wasm"
    "classify  web/public/runtime/classify-litert.wit-composed.wasm"
    "speech    web/public/runtime/speech.wit-composed.wasm"
    "image-classify-vit web/public/runtime/image-classify-vit.wit-composed.wasm"
    "transcribe-whisper web/public/runtime/transcribe-whisper.wit-composed.wasm"
    "generate-smollm web/public/runtime/generate-smollm.wit-composed.wasm"
    "generate-via-mock web/public/runtime/generate-via-mock.wit-composed.wasm"
    "generate-via-scripted web/public/runtime/generate-via-scripted.wit-composed.wasm"
    "generate-via-t5 web/public/runtime/generate-via-t5.wit-composed.wasm"
    "generate-via-ggml-webgpu web/public/runtime/generate-via-ggml-webgpu.wit-composed.wasm"
    "needle-text web/public/runtime/needle-text.wit-composed.wasm"
    "generate-via-openai-remote web/public/runtime/generate-via-openai-remote.wit-composed.wasm"
    "track-sam2-video web/public/runtime/track-sam2-video.wit-composed.wasm"
    "palm-detect-litert web/public/runtime/palm-detect-litert.wit-composed.wasm"
    "landmarks-model-litert web/public/runtime/landmarks-model-litert.wit-composed.wasm"
    "depth web/public/runtime/depth.wit-composed.wasm"
    "phonemize web/public/runtime/phonemize.wit-composed.wasm"
    "vad web/public/runtime/vad.wit-composed.wasm"
    "flow web/public/runtime/flow.wit-composed.wasm"
    "segment-sam2 web/public/runtime/segment-sam2.wit-composed.wasm"
    "track-bytetrack web/public/runtime/track-bytetrack.wit-composed.wasm"
)

for entry in "${PANELS[@]}"; do
    stem="${entry%% *}"
    rest="${entry#* }"
    path="$(echo "$rest" | /usr/bin/tr -s ' ')"
    path="${path# }"
    if [ ! -f "$path" ]; then
        echo "skip $stem: missing $path" >&2
        continue
    fi
    echo "==> $stem ($path)"
    # bindgen writes <world>.runtime-guest.{mjs,d.ts}; the composed
    # artifact's world is always "root", so we rename to the panel's
    # stem for clarity (one generated-stem per panel).
    tmp="$OUT_DIR/_tmp_$stem"
    mkdir -p "$tmp"
    wit-js-bindgen "$path" --role runtime-guest --out "$tmp"
    mv "$tmp/root.runtime-guest.mjs" "$OUT_DIR/$stem.runtime-guest.mjs"
    mv "$tmp/root.runtime-guest.d.ts" "$OUT_DIR/$stem.runtime-guest.d.ts"
    rmdir "$tmp"
done

# Re-apply the TAG_LIST_U32/F32/S64_VIEW alignment patch.  wit-js-bindgen
# emits `new TypedArray(bytes.buffer, bytes.byteOffset + pos, count)` which
# throws on non-aligned byteOffsets in some browsers.  Swap to a sliced
# ArrayBuffer that's always aligned at offset 0.
python3 - "$OUT_DIR" <<'PY'
import re, sys, pathlib
out_dir = pathlib.Path(sys.argv[1])
PATCHES = [
    (r"const items = new Float32Array\(bytes\.buffer, bytes\.byteOffset \+ pos, count\)\.slice\(\);",
     "const _off = bytes.byteOffset + pos; const items = new Float32Array(bytes.buffer.slice(_off, _off + need));"),
    (r"const items = new BigInt64Array\(bytes\.buffer, bytes\.byteOffset \+ pos, count\)\.slice\(\);",
     "const _off = bytes.byteOffset + pos; const items = new BigInt64Array(bytes.buffer.slice(_off, _off + need));"),
    (r"const items = new Uint32Array\(bytes\.buffer, bytes\.byteOffset \+ pos, count\)\.slice\(\);",
     "const _off = bytes.byteOffset + pos; const items = new Uint32Array(bytes.buffer.slice(_off, _off + need));"),
]
for p in sorted(out_dir.glob("*.runtime-guest.mjs")):
    src = p.read_text()
    for pat, repl in PATCHES:
        src = re.sub(pat, repl, src)
    p.write_text(src)
PY

echo "done. Generated files:"
/bin/ls -la "$OUT_DIR"/*.runtime-guest.mjs 2>/dev/null | /usr/bin/head
