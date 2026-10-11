# Shared plan-v1 composition helpers — task #1164 Category B migration.
#
# Provides a small surface that a compose script sources and calls to
# replace `wac plug A --plug B [--plug C ...] -o D` chains with a
# cognitionc plan → submit-plan pipeline routed through wasmos-compose
# (wac-graph as a library).
#
# Callers:
#   . "$(dirname "$0")/lib/plan-compose.sh"
#   plan_compose_pair \
#     --package cognition:my-recipe@0.1.0 \
#     --smoke path/to/smoke.wasm \
#     --plug satisfier=path/to/satisfier.wasm \
#     --plug model-store=/path/to/cognition_model_component.wasm \
#     --output path/to/composed.wasm
#
# Each --plug arg is `<local-name>=<path>`. The wac source is
# generated as `new local:smoke { ...<plug1>, ...<plug2>, ..., ... }`
# followed by `export smoke...`. `--smoke` is the consumer whose
# world becomes the composed export.
#
# For richer wiring (multi-tier: `new local:sat { ...runtime, ... }`,
# then that plugged into smoke) — hand-write the pipeline.wac in
# scripts/plan-composition/<row>/ + use the raw cognitionc CLI. This
# helper handles only the flat "smoke + N sibling plugs" shape which
# covers every 2-3 wac-plug native compose recipe.

set -o pipefail

COGNITIONC_BIN="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"

# Robust resolve of this file's dir so the sibling source works
# regardless of caller cwd AND caller shell (2026-09-26 PM fix).
# The prior `${BASH_SOURCE[0]}` pattern is bash-only — under zsh
# it expands to empty, `dirname ""` → `.`, and `cd . && pwd`
# lands on the caller's cwd.  With cwd = workspace root, that
# then looks for `component-opt.sh` there instead of in
# `scripts/lib/`, and either fails or silently loads a wrong
# sibling.
#
# Zsh's equivalent of `BASH_SOURCE[0]` is `${(%):-%x}` — the
# path to the file being sourced.  Detect the shell and pick the
# right variable.
if [ -n "${BASH_VERSION:-}" ]; then
    _plan_compose_src="${BASH_SOURCE[0]}"
elif [ -n "${ZSH_VERSION:-}" ]; then
    # shellcheck disable=SC2296
    _plan_compose_src="${(%):-%x}"
else
    _plan_compose_src="$0"
fi
_plan_compose_dir="$(
    cd -- "$(dirname -- "$_plan_compose_src")" 2>/dev/null && pwd
)" || {
    printf 'plan-compose.sh: cannot resolve script dir from source=%s\n' \
        "$_plan_compose_src" >&2
    return 1
}
if [ ! -f "${_plan_compose_dir}/component-opt.sh" ]; then
    printf 'plan-compose.sh: sibling component-opt.sh missing at %s (resolved from source=%s)\n' \
        "${_plan_compose_dir}/component-opt.sh" "$_plan_compose_src" >&2
    return 1
fi
# shellcheck source=./component-opt.sh
. "${_plan_compose_dir}/component-opt.sh"

plan_compose_ensure_cognitionc() {
    if [ -x "$COGNITIONC_BIN" ]; then return 0; fi
    echo "==> building cognitionc" >&2
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc) >&2 || {
        echo "error: cognitionc build failed" >&2
        return 1
    }
}

# plan_compose_pair --package NAME --smoke PATH --plug K=V ... --output PATH
plan_compose_pair() {
    local pkg="" smoke="" output=""
    local -a plugs=()
    while [ $# -gt 0 ]; do
        case "$1" in
            --package)  pkg="$2"; shift 2 ;;
            --smoke)    smoke="$2"; shift 2 ;;
            --plug)     plugs+=("$2"); shift 2 ;;
            --output)   output="$2"; shift 2 ;;
            *) echo "plan_compose_pair: unknown arg: $1" >&2; return 2 ;;
        esac
    done
    [ -n "$pkg" ]    || { echo "plan_compose_pair: --package required" >&2; return 2; }
    [ -n "$smoke" ]  || { echo "plan_compose_pair: --smoke required" >&2; return 2; }
    [ -n "$output" ] || { echo "plan_compose_pair: --output required" >&2; return 2; }
    [ -f "$smoke" ]  || { echo "plan_compose_pair: --smoke path missing: $smoke" >&2; return 1; }
    [ ${#plugs[@]} -ge 1 ] || { echo "plan_compose_pair: at least one --plug required" >&2; return 2; }

    plan_compose_ensure_cognitionc || return 1

    # Stage components + blob dir under a per-package tmp path
    # (deterministic, so repeated invocations stay incremental).
    local slug
    slug="$(echo "$pkg" | tr ':/' '__' | tr -d '@' | tr '[:upper:]' '[:lower:]')"
    local plan_dir="target/plan-composition/$slug"
    local blob_dir="$plan_dir/blobs"
    rm -rf "$plan_dir"
    mkdir -p "$plan_dir/components" "$blob_dir"

    # Copy smoke + plugs by filename (for the toml [components] map).
    cp -f "$smoke" "$plan_dir/components/smoke.wasm"
    local i=0
    local -a plug_names=() plug_files=()
    local spec name path
    for spec in "${plugs[@]}"; do
        name="${spec%%=*}"
        path="${spec#*=}"
        [ -f "$path" ] || { echo "plan_compose_pair: plug '$name' path missing: $path" >&2; return 1; }
        plug_names+=("$name")
        plug_files+=("$path")
        cp -f "$path" "$plan_dir/components/${name}.wasm"
        i=$((i + 1))
    done

    # Write cognition.toml
    {
        printf '[package]\nformat = "cognition-model-package"\nformat-version = "1"\n'
        printf 'name = "%s"\n' "$slug"
        printf 'namespace = "cognition"\nversion = "0.1.0"\n\n'
        printf '[[capability]]\ninterface = "%s"\nimplementation = "pipeline:composed"\n\n' "$pkg"
        printf '[components]\n'
        printf '"local:smoke" = "components/smoke.wasm"\n'
        for name in "${plug_names[@]}"; do
            printf '"local:%s" = "components/%s.wasm"\n' "$name" "$name"
        done
    } > "$plan_dir/cognition.toml"

    # Write pipeline.wac — smoke gets all plugs spread in
    {
        printf '// Auto-generated by scripts/lib/plan-compose.sh — do not edit.\n'
        printf '// Task #1164 Category B: plan-v1 replacement for wac plug.\n\n'
        printf 'package %s;\n\n' "$pkg"
        for name in "${plug_names[@]}"; do
            printf 'let %s = new local:%s { ... };\n' "$name" "$name"
        done
        printf 'let smoke = new local:smoke {'
        for name in "${plug_names[@]}"; do
            printf ' ...%s,' "$name"
        done
        printf ' ... };\n\n'
        printf 'export smoke...;\n'
    } > "$plan_dir/pipeline.wac"

    # Stage digest-named blobs for wasmos-compose's DirBlobProvider
    local f digest
    for f in "$plan_dir/components"/*.wasm; do
        digest=$(shasum -a 256 "$f" | awk '{print $1}')
        cp -f "$f" "$blob_dir/$digest"
    done

    # Emit plan-v1 CBOR + hand to submit-plan. Composition here is
    # wasmos-compose (invoked as a library by cognitionc submit-plan);
    # wac fallbacks have been removed — see the block-comment below.
    local plan_cbor="$plan_dir/plan.cbor"
    echo "==> cognitionc plan (plan-v1 CBOR) → $plan_cbor" >&2
    "$COGNITIONC_BIN" plan "$plan_dir" --resolve-digests --emit cbor > "$plan_cbor"
    echo "==> cognitionc submit-plan (wasmos-compose) → $output" >&2
    if ! "$COGNITIONC_BIN" submit-plan "$plan_cbor" \
            --blob-dir "$blob_dir" \
            --output "$output" >&2; then
        _plan_compose_wasmos_only_error "$pkg" \
            "cognitionc submit-plan exited non-zero"
        return 1
    fi
    if ! wasm-tools validate "$output" >/dev/null 2>&1; then
        _plan_compose_wasmos_only_error "$pkg" \
            "cognitionc submit-plan output failed wasm-tools validate"
        return 1
    fi
    component_opt_optimize "$output"
}

# Standard hard-fail diagnostic when wasmos-compose can't compose
# a plan. Names the two known upstream bug classes so the operator
# can route the fix to the right place instead of quietly falling
# back to wac (which is what we're migrating AWAY from — see
# feedback_composition_uses_wasmos.md in ~/.claude memory).
_plan_compose_wasmos_only_error() {
    local pkg="$1" why="$2"
    {
        echo
        echo "error: wasmos-compose (via cognitionc submit-plan) failed to compose"
        echo "       plan package: $pkg"
        echo "       reason:       $why"
        echo
        echo "This helper NO LONGER falls back to wac plug / wac compose."
        echo "We use wasmos-compose. Fix the failure upstream:"
        echo
        echo "  * If the failure is a 'topological ordering gap' in wasmos-compose's"
        echo "    native composer, that's the nested-provider-binding class of bug"
        echo "    (task #1172-related plug-to-plug pass). Fix in wasmos-compose's"
        echo "    native.rs pass ordering."
        echo
        echo "  * If the output validates as a component header but wasm-tools flags"
        echo "    a missing inner import (typically for a browser:webgpu/gpu@0.9.0"
        echo "    use-transitive of browser:webgpu/types@0.9.0), that's the"
        echo "    inner-use-transitive-lift class of bug in wac-graph. Fix in"
        echo "    wac-graph's outer-world-lifting for canonical use refs."
        echo
        echo "  * If neither applies, run cognitionc submit-plan directly with the"
        echo "    plan.cbor + blob-dir preserved under target/plan-composition/<slug>/"
        echo "    for a reproducer, then file it against wasmos-compose."
        echo
    } >&2
}

# plan_compose_wasi_stack --io PATH --cli PATH --clocks PATH \
#                         --random PATH --filesystem PATH --output PATH
#
# Cross-wired wasi-shim aggregation via wasmos-compose. Replaces the
# `wac compose scripts/wasi-stack.wac -d wasi-rs:io=... ...` invocation
# in scripts/compose-runtime.sh + scripts/compose-image-classify-litert-plan.sh.
#
# The plan source lives at scripts/plan-composition/wasi-stack/. This
# helper stages the 5 wasi-rs shim wasms into that dir's components/
# tree, produces the digest-named blob dir, then hands the tuple to
# cognitionc plan → submit-plan.
plan_compose_wasi_stack() {
    local io_path="" cli_path="" clocks_path="" random_path="" fs_path="" output=""
    while [ $# -gt 0 ]; do
        case "$1" in
            --io)         io_path="$2"; shift 2 ;;
            --cli)        cli_path="$2"; shift 2 ;;
            --clocks)     clocks_path="$2"; shift 2 ;;
            --random)     random_path="$2"; shift 2 ;;
            --filesystem) fs_path="$2"; shift 2 ;;
            --output)     output="$2"; shift 2 ;;
            *) echo "plan_compose_wasi_stack: unknown arg: $1" >&2; return 2 ;;
        esac
    done
    for pair in \
        "--io=$io_path" \
        "--cli=$cli_path" \
        "--clocks=$clocks_path" \
        "--random=$random_path" \
        "--filesystem=$fs_path" \
        "--output=$output"; do
        local key="${pair%%=*}" val="${pair#*=}"
        [ -n "$val" ] || { echo "plan_compose_wasi_stack: $key required" >&2; return 2; }
    done
    for pair in \
        "io=$io_path" \
        "cli=$cli_path" \
        "clocks=$clocks_path" \
        "random=$random_path" \
        "filesystem=$fs_path"; do
        local key="${pair%%=*}" val="${pair#*=}"
        [ -f "$val" ] || { echo "plan_compose_wasi_stack: --$key path missing: $val" >&2; return 1; }
    done

    plan_compose_ensure_cognitionc || return 1

    # Repo-relative dir; the plan source (cognition.toml + pipeline.wac)
    # is committed under scripts/plan-composition/wasi-stack/. Stage
    # components + blobs alongside so cognitionc plan finds them.
    local plan_src_dir="scripts/plan-composition/wasi-stack"
    local plan_dir="target/plan-composition/cognition_wasi-stack"
    local components_dir="$plan_dir/components"
    local blob_dir="$plan_dir/blobs"
    rm -rf "$plan_dir"
    mkdir -p "$components_dir" "$blob_dir"

    # cognitionc reads cognition.toml from the plan dir it's pointed at,
    # so mirror the committed source into $plan_dir. Same for pipeline.wac.
    cp -f "$plan_src_dir/cognition.toml" "$plan_dir/cognition.toml"
    cp -f "$plan_src_dir/pipeline.wac"   "$plan_dir/pipeline.wac"

    # Stage the 5 shims under the canonical filenames the committed
    # cognition.toml references.
    cp -f "$io_path"     "$components_dir/wasi_p2_io.wasm"
    cp -f "$cli_path"    "$components_dir/wasi_p2_cli.wasm"
    cp -f "$clocks_path" "$components_dir/wasi_p2_clocks.wasm"
    cp -f "$random_path" "$components_dir/wasi_p2_random.wasm"
    cp -f "$fs_path"     "$components_dir/wasi_p2_filesystem.wasm"

    local f digest
    for f in "$components_dir"/*.wasm; do
        digest=$(shasum -a 256 "$f" | awk '{print $1}')
        cp -f "$f" "$blob_dir/$digest"
    done

    local plan_cbor="$plan_dir/plan.cbor"
    echo "==> cognitionc plan (plan-v1 CBOR, wasi-stack) → $plan_cbor" >&2
    "$COGNITIONC_BIN" plan "$plan_dir" --resolve-digests --emit cbor > "$plan_cbor"
    echo "==> cognitionc submit-plan (wasmos-compose, wasi-stack) → $output" >&2
    "$COGNITIONC_BIN" submit-plan "$plan_cbor" \
        --blob-dir "$blob_dir" \
        --output "$output" >&2

    if ! wasm-tools validate "$output" >/dev/null 2>&1; then
        echo "error: wasi-stack composed output failed wasm-tools validate" >&2
        return 1
    fi
    component_opt_optimize "$output"
}
