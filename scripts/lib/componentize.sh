# Shared helper for the wit-bindgen + wasm-tools component build path.
#
# Callers migrated off cargo-component (see the
# `[[cargo-component-migration-recipe]]` memory) use this to compile
# a crate's core wasm and then componentize with a caller-controlled
# adapter version. The output is written IN PLACE at the standard
# cargo output path so downstream scripts that reference
# `target/wasm32-wasip1/release/<crate_snake>.wasm` don't need to
# know whether the crate is on the new or old build path.
#
# Usage:
#   . "$(dirname "$0")/lib/componentize.sh"
#   componentize_crate <crate-name>
#     [--adapter <path>]        # override the wasi-preview1 adapter
#                               # (default: cache path for provider 46.0.1
#                               #  → wasi @0.2.12 emission)
#     [--target <target-dir>]   # override cargo target dir (default:
#                               #  ${CARGO_TARGET_DIR:-target}/wasm32-wasip1/release)
#     [--build-args ARGS ...]   # extra args passed to `cargo build`
#                               # (must appear last)

set -eo pipefail

componentize_crate() {
    local crate="" adapter="" target_dir=""
    local -a build_args=()
    if [ $# -lt 1 ]; then
        echo "componentize_crate: crate name required" >&2
        return 2
    fi
    crate="$1"; shift
    while [ $# -gt 0 ]; do
        case "$1" in
            --adapter)     adapter="$2"; shift 2 ;;
            --target)      target_dir="$2"; shift 2 ;;
            --build-args)  shift; build_args=("$@"); break ;;
            *) echo "componentize_crate: unknown arg: $1" >&2; return 2 ;;
        esac
    done

    if [ -z "$adapter" ]; then
        adapter="${WASI_ADAPTER:-$HOME/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/wasi-preview1-component-adapter-provider-46.0.1/artefacts/wasi_snapshot_preview1.reactor.wasm}"
    fi
    if [ ! -f "$adapter" ]; then
        echo "componentize_crate: WASI preview1 adapter missing at: $adapter" >&2
        echo "       add wasi-preview1-component-adapter-provider to the workspace and cargo fetch first" >&2
        return 1
    fi

    if [ -z "$target_dir" ]; then
        target_dir="${CARGO_TARGET_DIR:-target}/wasm32-wasip1/release"
    fi

    # cargo output path uses snake_case regardless of the crate name.
    local snake
    snake="$(echo "$crate" | tr - _)"
    local core="$target_dir/${snake}.wasm"

    echo "==> cargo build --target wasm32-wasip1 (${crate})"
    cargo build --release --target wasm32-wasip1 -p "$crate" "${build_args[@]}"

    if [ ! -f "$core" ]; then
        echo "componentize_crate: expected core wasm missing: $core" >&2
        return 1
    fi

    echo "==> wasm-tools component new (${crate}, --adapt=$(basename "$(dirname "$(dirname "$adapter")")"))"
    wasm-tools component new "$core" \
        --adapt "wasi_snapshot_preview1=$adapter" \
        -o "${core}.tmp"
    mv -f "${core}.tmp" "$core"
}
