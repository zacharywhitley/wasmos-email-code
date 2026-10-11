#!/usr/bin/env bash
# compose-hf.sh — generic compose wrapper for HF-imported models.
#
# Consumes the shell one-liner emitted by
# `cognition-hf plan <card-dir> --repo ...` (see
# `crates/cognition-huggingface/src/bin/cognition_hf.rs`).
# Takes the D3-shape arg surface (`--guest`, `--output`,
# `--wit-world`, `--plug`) and drives a real
# `plan_compose_pair` composition via the shared
# `scripts/lib/plan-compose.sh` helper.
#
# The `scripts/compose.sh` sibling exists for the workspace's
# well-known compose recipes (Inflect, Embed, Detect, Piper);
# `compose-hf.sh` is the generic path a freshly-imported HF
# model routes through.
#
# ## Usage
#
#   scripts/compose-hf.sh \
#     --guest target/wasm32-wasip1/release/<guest>.wasm \
#     --output dist/<name>.composed.wasm \
#     --wit-world tegmentum:ai/<capability> \
#     [--plug <local-name>=<path> ...] \
#     [--package <cognition:package-name>@0.1.0]
#
# ## Semantics
#
# - `--guest` is the wasm component whose exports the composed
#   artifact carries.
# - `--plug <name>=<path>` (repeatable) supplies satisfier
#   components for the guest's imports.  Zero plugs is legal
#   for a guest that has no unsatisfied host imports — the
#   composed artifact is then a passthrough copy.
# - `--wit-world` is informational; carried into the package
#   name when `--package` is not explicit.
# - `--package` optionally overrides the wac package identifier
#   plan_compose_pair emits.  Default:
#   `cognition:hf-import@0.1.0`.
#
# ## Env
#
# `COGNITION_HF_REPO` + `COGNITION_HF_REVISION` land in the
# environment when the caller was `cognition-hf`.  We log them
# so a bench reader can trace provenance from the compose log.

set -euo pipefail

cd "$(dirname "$0")/.."

# shellcheck source=lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
# shellcheck source=lib/componentize.sh
. "$(dirname "$0")/lib/componentize.sh"

guest=""
output=""
wit_world=""
package=""
plugs=()

while [ $# -gt 0 ]; do
    case "$1" in
        --guest)     guest="$2"; shift 2 ;;
        --output)    output="$2"; shift 2 ;;
        --wit-world) wit_world="$2"; shift 2 ;;
        --package)   package="$2"; shift 2 ;;
        --plug)      plugs+=("$2"); shift 2 ;;
        -h|--help)
            sed -n '2,30p' "$0"
            exit 0
            ;;
        *)
            echo "compose-hf: unknown arg $1" >&2
            exit 2
            ;;
    esac
done

if [ -z "${guest}" ] || [ -z "${output}" ] || [ -z "${wit_world}" ]; then
    echo "compose-hf: --guest, --output, --wit-world all required" >&2
    exit 2
fi

if [ ! -f "${guest}" ]; then
    # Auto-build the guest by crate name — mirror the plug
    # auto-build pattern below.  Every capability's Phase 1
    # dogfood surfaced this class (Classify, Embed, Generate,
    # Whisper) — plain `cargo build -p <crate>` isn't part of
    # the D-arc's implicit contract, so the caller has to run
    # it manually.  Not any more.
    guest_snake="$(basename "${guest}" .wasm)"
    guest_crate="$(echo "${guest_snake}" | tr _ -)"
    case "${guest}" in
        *"/wasm32-wasip2/"*) guest_target="wasm32-wasip2" ;;
        *"/wasm32-wasip1/"*) guest_target="wasm32-wasip1" ;;
        *)
            echo "compose-hf: --guest ${guest} — cannot infer cargo target (expected wasm32-wasip1 or wasm32-wasip2 in path)" >&2
            exit 1
            ;;
    esac
    echo "==> guest wasm missing — building ${guest_crate} (--target ${guest_target} --release)"
    cargo build -p "${guest_crate}" --target "${guest_target}" --release
    if [ ! -f "${guest}" ]; then
        echo "compose-hf: --guest ${guest}: cargo build succeeded but path still missing (crate name inferred from basename may be wrong)" >&2
        exit 1
    fi
fi

# Auto-build any plug wasm that doesn't exist yet.  Mirrors
# compose-whisper-ort.sh's fall-back builder for
# INFERENCE_PROVIDER_WASM: derive the crate name from the wasm
# basename (snake→kebab), infer the cargo target from the
# `wasm32-wasip1` / `wasm32-wasip2` segment in the path, and
# run `cargo build -p <crate> --target <target> --release`.
# The subsequent componentize loop still runs after — a
# wasip1 build may produce a core module that needs
# `componentize_crate` in place.
#
# Not applied to the guest — the guest's componentize step at
# the top of this script already handles the "guest was built
# via plain cargo build" class.
for i in "${!plugs[@]}"; do
    plug="${plugs[$i]}"
    plug_path="${plug#*=}"
    plug_name="${plug%%=*}"
    if [ ! -f "${plug_path}" ]; then
        snake="$(basename "${plug_path}" .wasm)"
        crate="$(echo "${snake}" | tr _ -)"
        case "${plug_path}" in
            *"/wasm32-wasip2/"*) cargo_target="wasm32-wasip2" ;;
            *"/wasm32-wasip1/"*) cargo_target="wasm32-wasip1" ;;
            *)
                echo "compose-hf: plug '${plug_name}' path ${plug_path} — cannot infer cargo target (expected wasm32-wasip1 or wasm32-wasip2 in path)" >&2
                exit 1
                ;;
        esac
        echo "==> plug ${plug_name} wasm missing — building ${crate} (--target ${cargo_target} --release)"
        cargo build -p "${crate}" --target "${cargo_target}" --release
        if [ ! -f "${plug_path}" ]; then
            echo "compose-hf: plug ${plug_name}: cargo build succeeded but ${plug_path} still missing (crate name inferred from basename may be wrong)" >&2
            exit 1
        fi
    fi
done

# Auto-componentize guest if it's a wasm core module — a plain
# `cargo build --target wasm32-wasip1` emits a core module, and
# wasmos-compose rejects those with an invalid-input error.  The
# workspace convention (see [[cargo-component-migration-recipe]])
# is `wasm-tools component new … --adapt <preview1-adapter>`;
# `componentize_crate` writes back to the same path so downstream
# steps read the componentized artifact from the same location.
#
# Core-module wasm header: 00 61 73 6d 01 00 00 00
# Component     wasm header: 00 61 73 6d 0d 00 01 00
guest_version_byte="$(head -c 5 "${guest}" | tail -c 1 | od -An -tu1 | tr -d ' ')"
if [ "${guest_version_byte}" = "1" ]; then
    # Core module — derive the crate name (snake→kebab) and
    # componentize in place.
    snake="$(basename "${guest}" .wasm)"
    crate="$(echo "${snake}" | tr _ -)"
    echo "==> guest is a core module — componentizing crate ${crate}"
    componentize_crate "${crate}"
fi

# Do the same shape check + rewrite for satisfier plugs so a
# plain `cargo build -p inference-provider-ort --target
# wasm32-wasip1 --release` output also composes cleanly.  Only
# wasip1-target plug paths go through this — wasip2 output is
# already a component.
for i in "${!plugs[@]}"; do
    plug="${plugs[$i]}"
    path="${plug#*=}"
    if [ -f "${path}" ]; then
        pv="$(head -c 5 "${path}" | tail -c 1 | od -An -tu1 | tr -d ' ')"
        if [ "${pv}" = "1" ]; then
            snake="$(basename "${path}" .wasm)"
            crate="$(echo "${snake}" | tr _ -)"
            echo "==> plug ${plug%%=*} is a core module — componentizing crate ${crate}"
            componentize_crate "${crate}"
        fi
    fi
done

mkdir -p "$(dirname "${output}")"

# Log provenance.  Passes through env from `cognition-hf`.
echo "==> compose-hf"
echo "    guest         ${guest}"
echo "    output        ${output}"
echo "    wit-world     ${wit_world}"
echo "    plugs         ${#plugs[@]}"
if [ -n "${COGNITION_HF_REPO:-}" ]; then
    echo "    hf-repo       ${COGNITION_HF_REPO}@${COGNITION_HF_REVISION:-main}"
fi

if [ "${#plugs[@]}" -eq 0 ]; then
    # No plugs — the guest either has no unsatisfied imports
    # or the caller is producing an intermediate artifact
    # they'll plug separately.  Copy through and inspect.
    echo "==> no plugs supplied — passthrough copy"
    cp "${guest}" "${output}"
    echo "==> inspect exported WIT"
    wasm-tools component wit "${output}" 2>&1 | head -20
    echo "==> compose-hf: passthrough → ${output}"
    exit 0
fi

# Default package name — the wit-world's identifier
# (`tegmentum:ai/transcribe` → `cognition:hf-transcribe@0.1.0`)
# gives the composed artifact's wac package a stable + readable
# handle.  Callers who care about the exact identifier pass
# --package explicitly.
if [ -z "${package}" ]; then
    world_slug="$(echo "${wit_world}" | sed 's#[^A-Za-z0-9]#-#g' | tr '[:upper:]' '[:lower:]' | sed 's/-\{2,\}/-/g; s/^-//; s/-$//')"
    package="cognition:hf-${world_slug}@0.1.0"
fi

# Expand plugs into `--plug K=V` pairs (space-separated), which is
# what `plan_compose_pair` accepts.  The earlier
# `${plugs[@]/#/--plug=}` produced `--plug=K=V` (single arg with an
# `=`) which the helper's argparse rejects.
plug_args=()
for p in "${plugs[@]}"; do
    plug_args+=("--plug" "$p")
done

plan_compose_pair \
    --package "${package}" \
    --smoke "${guest}" \
    "${plug_args[@]}" \
    --output "${output}"

echo "==> compose-hf: composed → ${output}"

# Report the composed artifact's surface so the caller sees
# what's left unresolved (any imports still there mean a
# plug was missing).
echo "==> inspect exported WIT"
wasm-tools component wit "${output}" 2>&1 | head -30
