#!/usr/bin/env bash
# scripts/compose-substrate.sh — composition recipes for the
# substrate-replacement plan's seven new semantic guests.
#
# Produces one composed wasm per capability sub-branch shipped
# under the plan.  Each mirrors scripts/compose.sh's shape:
# componentize the semantic guest + build its input dependency
# graph, then `plan_compose_pair` through wasmos-compose to
# resolve plugs.
#
# Artifacts (all under `target/wasm32-wasip1/release/`):
#
#   segment.composed.wasm            — SegFormer / DeepLabV3+ /
#                                       Mask2Former semantic-seg
#                                       (segment-component +
#                                        inference-provider-ort)
#   segment.sam2.composed.wasm       — SAM-2 prompt-driven segment
#                                       (segment-sam2-component +
#                                        inference-provider-ort)
#   depth.composed.wasm              — Depth-Anything V2 / DPT / MiDaS
#                                       (depth-estimate-component +
#                                        inference-provider-ort)
#   flow.composed.wasm               — RAFT / GMFlow / PWC-Net
#                                       (flow-estimate-component +
#                                        inference-provider-ort)
#   regression.composed.wasm         — scalar regression heads
#                                       (regression-estimate-component +
#                                        inference-provider-ort)
#   track.bytetrack.composed.wasm    — ByteTrack over any detect guest
#                                       (track-bytetrack-component +
#                                        detect-component +
#                                        inference-provider-ort)
#   track.sam2-video.composed.wasm   — SAM-2 mask-driven tracking
#                                       (track-sam2-video-component +
#                                        segment-sam2-component +
#                                        inference-provider-ort)
#
# Mode selection: first argument names one artifact (matches the
# left-hand token of the list above minus `.composed.wasm`), or
# `all` (default) to build every artifact, or `--list` to print
# the artifact names.  Failing individual builds are reported but
# don't stop later ones; the exit status is non-zero when any
# build failed.

set -uo pipefail

cd "$(dirname "$0")/.."

# shellcheck source=./lib/componentize.sh
. "$(dirname "$0")/lib/componentize.sh"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
# shellcheck source=./lib/component-opt.sh
. "$(dirname "$0")/lib/component-opt.sh"

TARGET="target/wasm32-wasip1/release"

# ── Artifact recipe table ─────────────────────────────────────────
#
# Each entry:
#   NAME|GUEST_CRATE|PLUG_NAME=PLUG_CRATE[|EXTRA_PLUG=EXTRA_CRATE]...|OUT_STEM|PACKAGE
#
# NAME       — mode-selector token
# GUEST_CRATE — the semantic guest, becomes the `--smoke` anchor
# PLUG lines — each `plug-name=crate-name` maps a WIT import to the
#              satisfier crate.  Crate names are looked up on-disk
#              at $TARGET/<snake_case>.wasm.
# OUT_STEM   — filename stem under $TARGET/; `.wasm` is appended
# PACKAGE    — the plan-v1 package name

declare -a RECIPES=(
    "segment|segment-component|inference=inference-provider-ort|segment.composed|cognition:segment-full@0.1.0"
    "segment-sam2|segment-sam2-component|inference=inference-provider-ort|segment.sam2.composed|cognition:segment-sam2-full@0.1.0"
    "depth|depth-estimate-component|inference=inference-provider-ort|depth.composed|cognition:depth-full@0.1.0"
    "flow|flow-estimate-component|inference=inference-provider-ort|flow.composed|cognition:flow-full@0.1.0"
    "regression|regression-estimate-component|inference=inference-provider-ort|regression.composed|cognition:regression-full@0.1.0"
    "track-bytetrack|track-bytetrack-component|vision=detect-component|inference=inference-provider-ort|track.bytetrack.composed|cognition:track-bytetrack-full@0.1.0"
    "track-sam2-video|track-sam2-video-component|segment=segment-sam2-component|inference=inference-provider-ort|track.sam2-video.composed|cognition:track-sam2-video-full@0.1.0"
)

show_help() {
    cat <<'EOF'
usage: scripts/compose-substrate.sh [MODE]

Modes:
    all                       build every substrate composed artifact (default)
    --list                    print the list of artifact names + exit
    segment                   build segment.composed.wasm
    segment-sam2              build segment.sam2.composed.wasm
    depth                     build depth.composed.wasm
    flow                      build flow.composed.wasm
    regression                build regression.composed.wasm
    track-bytetrack           build track.bytetrack.composed.wasm
    track-sam2-video          build track.sam2-video.composed.wasm

Every mode requires inference-provider-ort (built by scripts/compose.sh
or included here as a nested plug crate).  Composed track modes chain
the underlying detect / segment guest as well.
EOF
}

find_recipe() {
    local want="$1"
    for r in "${RECIPES[@]}"; do
        local name
        name="${r%%|*}"
        if [ "$name" = "$want" ]; then
            printf '%s\n' "$r"
            return 0
        fi
    done
    return 1
}

# Parse recipe format → parallel arrays.  Returns:
#   RC_GUEST     — semantic guest crate name
#   RC_PLUGS[]   — array of `local-name=crate-name` mappings
#   RC_OUT_STEM  — output stem
#   RC_PACKAGE   — plan-v1 package name
parse_recipe() {
    local recipe="$1"
    # POSIX split on '|' via IFS.
    local -a parts
    local old_ifs="$IFS"
    IFS='|'
    # shellcheck disable=SC2206
    parts=($recipe)
    IFS="$old_ifs"
    RC_NAME="${parts[0]}"
    RC_GUEST="${parts[1]}"
    RC_PACKAGE="${parts[${#parts[@]}-1]}"
    RC_OUT_STEM="${parts[${#parts[@]}-2]}"
    RC_PLUGS=()
    local i
    for ((i=2; i<${#parts[@]}-2; i++)); do
        RC_PLUGS+=("${parts[$i]}")
    done
}

# Build the substrate for one recipe.  Returns 0 on success.
build_recipe() {
    local recipe="$1"
    parse_recipe "$recipe"
    echo ""
    echo "══════════════════════════════════════════════════════════════"
    echo "  Building $RC_OUT_STEM.wasm (package $RC_PACKAGE)"
    echo "══════════════════════════════════════════════════════════════"

    # Componentize the semantic guest + every plug crate.
    echo "── componentize $RC_GUEST ──"
    if ! componentize_crate "$RC_GUEST"; then
        echo "error: componentize $RC_GUEST failed" >&2
        return 1
    fi
    local -a plug_args=()
    local plug plug_name plug_crate plug_snake plug_path
    for plug in "${RC_PLUGS[@]}"; do
        plug_name="${plug%%=*}"
        plug_crate="${plug#*=}"
        echo "── componentize $plug_crate (plug: $plug_name) ──"
        if ! componentize_crate "$plug_crate"; then
            echo "error: componentize $plug_crate failed" >&2
            return 1
        fi
        plug_snake="$(echo "$plug_crate" | tr - _)"
        plug_path="$TARGET/${plug_snake}.wasm"
        if [ ! -f "$plug_path" ]; then
            echo "error: plug $plug_name expected at $plug_path" >&2
            return 1
        fi
        plug_args+=(--plug "${plug_name}=${plug_path}")
    done

    local guest_snake
    guest_snake="$(echo "$RC_GUEST" | tr - _)"
    local smoke_path="$TARGET/${guest_snake}.wasm"
    local output="$TARGET/${RC_OUT_STEM}.wasm"
    if [ ! -f "$smoke_path" ]; then
        echo "error: semantic guest wasm expected at $smoke_path" >&2
        return 1
    fi

    if ! plan_compose_pair \
            --package "$RC_PACKAGE" \
            --smoke "$smoke_path" \
            "${plug_args[@]}" \
            --output "$output"; then
        echo "error: plan_compose_pair failed for $RC_OUT_STEM" >&2
        return 1
    fi
    echo "    wrote $output ($(du -h "$output" 2>/dev/null | cut -f1 || echo '?'))"
    component_opt_optimize "$output" || true
    return 0
}

MODE="${1:-all}"

case "$MODE" in
    -h|--help|help)
        show_help
        exit 0
        ;;
    --list)
        for r in "${RECIPES[@]}"; do
            printf '%s\n' "${r%%|*}"
        done
        exit 0
        ;;
    all)
        rc=0
        for r in "${RECIPES[@]}"; do
            if ! build_recipe "$r"; then
                rc=1
            fi
        done
        exit "$rc"
        ;;
    *)
        recipe="$(find_recipe "$MODE")" || {
            echo "error: unknown mode: $MODE" >&2
            echo "" >&2
            show_help >&2
            exit 2
        }
        build_recipe "$recipe"
        ;;
esac
