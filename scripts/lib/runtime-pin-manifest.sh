# Emit a per-adopt-provider pin manifest recording ALL four peer-repo
# SHAs (cognition, wit-js-bindgen, wasm-cm, onnxruntime-wasm) that
# went into a composed adopt artifact.
#
# Rationale: cognition's `re-pin` commits historically only stamp
# wit-js-bindgen SHAs, but the artifacts they produce depend on
# wasm-cm + ORT-wasm too. `docs/option-e-multi-repo-baseline.md`
# §4 documents this drift and asks for provider-side pin manifests
# so a future rollback can recover the exact multi-repo state.
#
# Sourced by scripts/compose-runtime.sh + scripts/compose-wasi-nn-ort-
# smoke.sh. Callers set:
#
#   PIN_MANIFEST_PATH     — where to write the manifest (e.g.
#                           web/public/runtime/wasi-nn-ort-webgpu.pin.json)
#   PIN_MANIFEST_ARTIFACT — the composed .wasm this manifest describes;
#                           its size + sha256 is stamped in the manifest
#
# Env override roots (default under $HOME/git/):
#   WIT_JS_BINDGEN_ROOT   — default $HOME/git/wit-js-bindgen
#   WASM_CM_ROOT          — default $HOME/git/wasm-cm
#   ORT_WASM_ROOT         — default $HOME/git/onnxruntime-wasm (for
#                           ORT providers only; TVM providers may
#                           leave it unset and get "n/a" recorded)
_pin_sha() {
    local dir="$1"
    if [ ! -d "$dir/.git" ] && [ ! -f "$dir/.git" ]; then
        printf 'not-a-git-checkout'
        return
    fi
    (cd "$dir" && git rev-parse HEAD 2>/dev/null) || printf 'unknown'
}

_pin_dirty() {
    local dir="$1"
    if [ ! -d "$dir/.git" ] && [ ! -f "$dir/.git" ]; then
        printf 'false'
        return
    fi
    if (cd "$dir" && git diff --quiet && git diff --cached --quiet) 2>/dev/null; then
        printf 'false'
    else
        printf 'true'
    fi
}

_pin_file_sha() {
    local f="$1"
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$f" | awk '{print $1}'
    elif command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$f" | awk '{print $1}'
    else
        printf 'no-sha-tool'
    fi
}

_pin_file_size() {
    local f="$1"
    if [ ! -f "$f" ]; then
        printf '0'
        return
    fi
    if [[ "$(uname)" == "Darwin" ]]; then
        stat -f "%z" "$f"
    else
        stat -c "%s" "$f"
    fi
}

write_pin_manifest() {
    local out="${PIN_MANIFEST_PATH:-}"
    local artifact="${PIN_MANIFEST_ARTIFACT:-}"
    if [ -z "$out" ]; then
        echo "write_pin_manifest: PIN_MANIFEST_PATH unset — skipping" >&2
        return 0
    fi

    local cog_root; cog_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
    local wit_js_bindgen_root="${WIT_JS_BINDGEN_ROOT:-$HOME/git/wit-js-bindgen}"
    local wasm_cm_root="${WASM_CM_ROOT:-$HOME/git/wasm-cm}"
    local ort_wasm_root="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"

    local cog_sha; cog_sha="$(_pin_sha "$cog_root")"
    local cog_dirty; cog_dirty="$(_pin_dirty "$cog_root")"
    local wjb_sha; wjb_sha="$(_pin_sha "$wit_js_bindgen_root")"
    local wjb_dirty; wjb_dirty="$(_pin_dirty "$wit_js_bindgen_root")"
    local wcm_sha; wcm_sha="$(_pin_sha "$wasm_cm_root")"
    local wcm_dirty; wcm_dirty="$(_pin_dirty "$wasm_cm_root")"
    local ort_sha; ort_sha="$(_pin_sha "$ort_wasm_root")"
    local ort_dirty; ort_dirty="$(_pin_dirty "$ort_wasm_root")"

    local art_sha="n/a"
    local art_size="0"
    if [ -n "$artifact" ] && [ -f "$artifact" ]; then
        art_sha="$(_pin_file_sha "$artifact")"
        art_size="$(_pin_file_size "$artifact")"
    fi

    local ts; ts="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"

    mkdir -p "$(dirname "$out")"
    cat > "$out" <<PINEOF
{
  "artifact": {
    "basename": "$(basename "$out" .pin.json)",
    "sha256": "$art_sha",
    "size_bytes": $art_size
  },
  "generated_at": "$ts",
  "cognition": {
    "sha": "$cog_sha",
    "dirty": $cog_dirty
  },
  "wit_js_bindgen": {
    "root": "$wit_js_bindgen_root",
    "sha": "$wjb_sha",
    "dirty": $wjb_dirty
  },
  "wasm_cm": {
    "root": "$wasm_cm_root",
    "sha": "$wcm_sha",
    "dirty": $wcm_dirty
  },
  "onnxruntime_wasm": {
    "root": "$ort_wasm_root",
    "sha": "$ort_sha",
    "dirty": $ort_dirty
  }
}
PINEOF
    echo "    stamped $out" >&2
}
