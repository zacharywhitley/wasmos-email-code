# Post-compose component-optimizer helper.
#
# Sourced by scripts that produce a composed .wasm — runs
# `wasmos-component-opt` over the artifact in place, keeping the
# original on any failure (validation failure, unsupported IR
# constructs, missing binary). SAFE-passes only; the tool fails
# cleanly on component-model constructs its IR doesn't yet model
# (spec §2.4) so this pass is opportunistic and never fatal.
#
# Usage:
#   . "$(dirname "$0")/lib/component-opt.sh"
#   component_opt_optimize path/to/composed.wasm
#
# Env vars:
#   WASMOS_COMPONENT_OPT     — path to the wasmos-component-opt binary
#                              (default: ~/git/wasmos/target/release/wasmos-component-opt).
#   PLAN_COMPOSE_NO_OPT=1    — skip the pass entirely.
#   PLAN_COMPOSE_OPT_LEVEL   — override the -O level (default 2).
#   PLAN_COMPOSE_NO_CORE_OPT — set to 1 to skip --core-opt even when
#                              wasm-opt is on PATH. Default: pass
#                              --core-opt when Binaryen's wasm-opt is
#                              available, since that's where the big
#                              size wins are (Binaryen O2 on each
#                              embedded core module).

COMPONENT_OPT_BIN="${WASMOS_COMPONENT_OPT:-$HOME/git/wasmos/target/release/wasmos-component-opt}"

component_opt_optimize() {
    local artifact="$1"
    [ "${PLAN_COMPOSE_NO_OPT:-0}" = "1" ] && return 0
    [ -f "$artifact" ] || return 0
    if [ ! -x "$COMPONENT_OPT_BIN" ]; then
        return 0
    fi
    local level="${PLAN_COMPOSE_OPT_LEVEL:-2}"
    local before after tmp err core_opt_args=()
    before="$(stat -f %z "$artifact" 2>/dev/null || echo 0)"
    tmp="${artifact}.co-opt"
    if [ "${PLAN_COMPOSE_NO_CORE_OPT:-0}" != "1" ] && command -v wasm-opt >/dev/null 2>&1; then
        core_opt_args+=(--core-opt)
    fi
    if err="$("$COMPONENT_OPT_BIN" optimize -O "$level" \
                --strip-names --strip-producers --strip-debug \
                "${core_opt_args[@]}" \
                -o "$tmp" "$artifact" 2>&1)"; then
        if wasm-tools validate "$tmp" >/dev/null 2>&1; then
            after="$(stat -f %z "$tmp" 2>/dev/null || echo 0)"
            mv -f "$tmp" "$artifact"
            local delta=$((after - before))
            echo "==> [component-opt] ${before} → ${after} bytes (${delta})" >&2
        else
            rm -f "$tmp"
            echo "==> [component-opt] output failed validate — kept original" >&2
        fi
    else
        rm -f "$tmp"
        local first_line="${err%%$'\n'*}"
        echo "==> [component-opt] skipped: ${first_line}" >&2
    fi
    return 0
}
