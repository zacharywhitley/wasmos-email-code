#!/usr/bin/env bash
# Shrink vendored Component Model artefacts under `dist/` with
# `wasm-opt -Oz` even though Binaryen (through at least version 131)
# cannot parse the component wrapper directly. See
# `scripts/splice-optimized-wasm-modules.py` for why the round-trip is
# necessary.
#
# Pipeline for each `dist/*.component.wasm`:
#
#   1. `wasm-tools component unbundle` — extract each top-level core
#      module (larger than THRESHOLD bytes) to a temp directory.
#   2. `wasm-opt -Oz --strip-debug --strip-producers` on each extracted
#      module. All wasm features the pinned toolchains emit are enabled
#      up-front to match the target_features section wasm-tools writes;
#      wasm-opt refuses instructions that use disabled features.
#   3. `wasm-tools print` the ORIGINAL component to WAT (so nested
#      sub-components and inter-module wiring are preserved verbatim)
#      and each optimized module to WAT.
#   4. `splice-optimized-wasm-modules.py` swaps each `(core module
#      (;N;))` body in the component WAT for the optimized module body.
#   5. `wasm-tools parse` the spliced WAT back to a binary component
#      and `wasm-tools validate` it. If the shrink is at least MIN_SHRINK_PCT
#      the artefact is overwritten in-place; otherwise the original is kept.
#
# For `dist/adapter-wasm-cm.component.wasm` this additionally
# regenerates `dist/adapter-wasm-cm.slots.json` — funcIdx values are
# stable across re-encoding (they follow the WIT declaration order the
# component embeds, not the byte offsets), so the sidecar SHOULD match
# byte-for-byte, but we re-emit it to guarantee it.
#
# `dist/*` is `.gitignore`d — this recipe operates only on locally
# vendored bytes.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="${WASMOS_DIST_DIR:-${REPO_ROOT}/dist}"
SCRIPT_DIR="${REPO_ROOT}/scripts"

# Modules smaller than this stay embedded — wasm-opt shrink is marginal
# on small stubs and the wit-component:fixup module in particular
# handles indirect-call dispatch we shouldn't rewrite lightly.
THRESHOLD_BYTES="${WASMOS_OPT_THRESHOLD:-1000}"

# Skip in-place rewrite if the shrink is under this many percent.
MIN_SHRINK_PCT="${WASMOS_OPT_MIN_SHRINK_PCT:-5}"

need() {
    command -v "$1" >/dev/null 2>&1 || {
        echo "error: '$1' not on PATH" >&2
        exit 1
    }
}

need wasm-tools
need wasm-opt
need python3

WORK="$(mktemp -d -t wasmos-opt-vendored.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

optimize_component() {
    local input="$1"
    local rel="${input#"${DIST_DIR}/"}"
    local stem="${rel%.component.wasm}"

    if [[ ! -f "$input" ]]; then
        echo "skip: $rel (missing)" >&2
        return 0
    fi

    local orig_size
    orig_size=$(stat -f%z "$input" 2>/dev/null || stat -c%s "$input")

    local wdir="${WORK}/${stem}"
    mkdir -p "${wdir}/modules"

    # 1. unbundle
    wasm-tools component unbundle \
        --module-dir "${wdir}/modules" \
        --threshold "${THRESHOLD_BYTES}" \
        -o "${wdir}/unbundled.wasm" \
        "$input"

    shopt -s nullglob
    local extracted=("${wdir}/modules"/*.wasm)
    shopt -u nullglob
    if (( ${#extracted[@]} == 0 )); then
        echo "skip: $rel (no modules above ${THRESHOLD_BYTES}B threshold)" >&2
        return 0
    fi

    # 2. optimize each extracted module in place (writing .opt.wasm siblings)
    local wasm_opt_flags=(
        --enable-bulk-memory
        --enable-multivalue
        --enable-reference-types
        --enable-simd
        --enable-nontrapping-float-to-int
        --enable-sign-ext
        -Oz
        --strip-debug
        --strip-producers
    )
    local replace_args=()
    local m
    for m in "${extracted[@]}"; do
        local base="$(basename "$m" .wasm)"        # unbundled-moduleN
        local n="${base#unbundled-module}"          # N
        local opt="${wdir}/modules/${base}.opt.wasm"
        wasm-opt "${wasm_opt_flags[@]}" -o "$opt" "$m"
        wasm-tools print "$opt" -o "${wdir}/modules/${base}.opt.wat"
        replace_args+=(--replace "${n}=${wdir}/modules/${base}.opt.wat")
    done

    # 3. print original component + splice bodies + re-encode
    wasm-tools print "$input" -o "${wdir}/component.wat"
    python3 "${SCRIPT_DIR}/splice-optimized-wasm-modules.py" \
        --component "${wdir}/component.wat" \
        --out       "${wdir}/spliced.wat" \
        "${replace_args[@]}"
    wasm-tools parse "${wdir}/spliced.wat" -o "${wdir}/spliced.wasm"
    wasm-tools validate "${wdir}/spliced.wasm"

    local new_size
    new_size=$(stat -f%z "${wdir}/spliced.wasm" 2>/dev/null || stat -c%s "${wdir}/spliced.wasm")

    local pct
    pct=$(( (orig_size - new_size) * 100 / orig_size ))

    printf "%-40s  %10d -> %10d  (-%d%%)\n" "$rel" "$orig_size" "$new_size" "$pct"

    if (( pct < MIN_SHRINK_PCT )); then
        echo "  keeping original — shrink under ${MIN_SHRINK_PCT}% threshold" >&2
        return 0
    fi

    cp "${wdir}/spliced.wasm" "$input"

    # Refresh the adapter's slots sidecar. funcIdx values reflect WIT
    # declaration order and are stable across re-encoding, so the
    # regeneration should be a no-op; we run it anyway so any drift is
    # loud instead of silent.
    if [[ "$rel" == "adapter-wasm-cm.component.wasm" ]]; then
        wasm-tools component wit --json "$input" \
            | python3 "${SCRIPT_DIR}/adapter-wasm-cm-slots.py" \
            > "${DIST_DIR}/adapter-wasm-cm.slots.json"
    fi
}

main() {
    if [[ ! -d "$DIST_DIR" ]]; then
        echo "error: ${DIST_DIR} not found; nothing to optimize" >&2
        exit 1
    fi

    shopt -s nullglob
    local targets=("$DIST_DIR"/*.component.wasm)
    shopt -u nullglob
    if (( ${#targets[@]} == 0 )); then
        echo "no *.component.wasm artefacts under ${DIST_DIR}" >&2
        exit 0
    fi

    printf "%-40s  %10s    %10s   %s\n" "artefact" "before" "after" "delta"
    for t in "${targets[@]}"; do
        optimize_component "$t"
    done
}

main "$@"
