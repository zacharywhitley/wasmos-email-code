#!/usr/bin/env bash
# scripts/native-build.sh — invoke `cargo build` (or any other
# cargo verb) for the NATIVE aarch64-apple-darwin / x86_64-linux
# target on a workstation that also has the wsvm WASI toolchain
# installed.
#
# ## The problem this script solves
#
# `.cargo/config.toml:70-105` documents the wsvm-clang path
# leak: some build.rs scripts (llama-cpp-sys-2, ort-sys,
# executorch-sys observed) resolve `clang` via PATH or
# WASI_SDK_PATH, then emit `cargo:rustc-link-search=<wasi-path>`
# directives that get baked into the fingerprint cache. On a
# host build the resulting linker command fails with
# `library 'clang_rt.osx' not found`.
#
# The `.cargo/config.toml` documents a two-step manual fix:
#
#   1. `source scripts/setup-env.sh` to unset WASI_SDK_* +
#      populate the native LiteRT / ExecuTorch / TVM env matrix.
#   2. Wipe cached build-script fingerprints for the crates
#      known to emit the wsvm paths.
#
# This wrapper automates both. Callers use it as a drop-in
# replacement for `cargo`:
#
#   ./scripts/native-build.sh build --workspace
#   ./scripts/native-build.sh test -p cognition-llm
#   ./scripts/native-build.sh check -p cognition-pipeline
#
# ## What it does
#
# 1. `source scripts/setup-env.sh` — wsvm-pollution guard +
#    LITERT_LIB_DIR / EXECUTORCH_RS_EXECUTORCH_LIB_DIR / TVM_*
#    probes.
# 2. Force-unsets every WASI_SDK_* env var setup-env.sh may
#    have missed (belt + braces).
# 3. Wipes cached build-script fingerprints for
#    ort-sys / llama-cpp-sys-2 / executorch-sys / tvm-* so a
#    stale colon-joined -L path can't re-emit.
# 4. Overrides PATH to prepend $HOME/.cargo/bin + system
#    binary dirs, dropping any wsvm shim.
# 5. Delegates every remaining arg to `cargo`.
#
# ## Undo / debug
#
# Set `NATIVE_BUILD_DRY=1` to print what would happen without
# invoking cargo.
#
# Set `NATIVE_BUILD_NO_WIPE=1` to skip the fingerprint wipe
# (faster incremental builds when you know the cache is clean).

set -euo pipefail

# Locate cognition repo root even when the script is invoked from
# a subdir.
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

# Preflight: report the wsvm leak state so a caller who forgets
# to use the wrapper (or runs it from a stale shell) sees the
# fix state up front.  Silent by default; set
# NATIVE_BUILD_QUIET=1 to suppress even the summary line.
if [ "${NATIVE_BUILD_QUIET:-0}" != "1" ]; then
    if [ -n "${WASI_SDK_PATH:-}" ]; then
        echo "==> native-build.sh: WASI_SDK_PATH set ($WASI_SDK_PATH); will be unset for this cargo invocation" >&2
    fi
    if echo "${PATH:-}" | tr ':' '\n' | grep -q 'tegmentum/wsvm/'; then
        echo "==> native-build.sh: wsvm shim on PATH; will be stripped for this cargo invocation" >&2
    fi
fi

if [ "${NATIVE_BUILD_DRY:-0}" = "1" ]; then
    echo "==> native-build.sh (DRY RUN)"
fi

# Source setup-env.sh in the current shell — it's designed to be
# sourced. We use `.` to enforce POSIX-compatible sourcing.
if [ -f scripts/setup-env.sh ]; then
    # shellcheck source=/dev/null
    . scripts/setup-env.sh >/dev/null || true
fi

# Belt + braces: strip every wsvm-adjacent env var. setup-env.sh
# handles WASI_SDK_PATH but the other three are less-well-known.
unset WASI_SDK_PATH || true
unset WASI_SDK_DIR || true
unset WASI_SDK_PREFIX || true

# If setup-env.sh found a native ExecuTorch build, auto-enable
# real linking in `executorch-sys`. Workspace `.cargo/config.toml`
# sets `EXECUTORCH_RS_LINK=0` for the "check-clones-without-cpp"
# path; the wrapper overrides that whenever the peer is present
# so consumers of the wrapper get real linking without a manual
# env export.
if [ -n "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ] && [ -z "${EXECUTORCH_RS_LINK:-}" ]; then
    export EXECUTORCH_RS_LINK=1
fi

# Drop wsvm shim from PATH. `~/.tegmentum/wsvm/33/bin` is the
# well-known install path; strip any component that references
# it. Pattern is anchored on `tegmentum/wsvm/` (no leading slash)
# so the dotted parent `.tegmentum` still matches.
CLEAN_PATH=$(printf '%s' "${PATH}" | tr ':' '\n' | grep -v 'tegmentum/wsvm/' | paste -sd ':' -)
# Ensure the minimal set of dirs are still present.
export PATH="$HOME/.cargo/bin:${CLEAN_PATH:-/usr/bin:/opt/homebrew/bin}"

# Wipe cached build-script fingerprints for the known wsvm-path
# emitters unless the caller opted out. For each build-output dir
# we also wipe the matching `target/*/.fingerprint/<crate>-*`
# entries — otherwise cargo trusts the still-present fingerprint,
# skips build.rs, and the compile fails on the missing bindgen
# output (`include!(concat!(env!("OUT_DIR"), "/…"))`). Observed
# 2026-09-20 on a `cargo test --workspace` full-suite run:
# cognition-openvino-adapter's doctest tripped on a wiped-but-not-
# invalidated ov_bindings.rs (survived a retry once cargo saw the
# fingerprint mismatch).
if [ "${NATIVE_BUILD_NO_WIPE:-0}" != "1" ]; then
    # Base set of known wsvm-path-emitting build scripts.  Extend
    # via NATIVE_BUILD_EXTRA_WIPE=comma,separated,globs — e.g.
    # NATIVE_BUILD_EXTRA_WIPE='cognition-openvino-adapter-*'.
    EXTRA_WIPE="${NATIVE_BUILD_EXTRA_WIPE:-}"
    for crate in ort-sys llama-cpp-sys-2 executorch-sys tvm-sys \
                 cognition-openvino-adapter \
                 $(echo "$EXTRA_WIPE" | tr ',' ' '); do
        # Strip any trailing '-*' the caller might have kept for
        # backward compat with the older list-of-globs shape.
        crate="${crate%-\*}"
        # Match `<crate>-<hex>` (cargo's fingerprint hash), NOT
        # sibling crates that share a prefix (e.g. avoid catching
        # `cognition-openvino-adapter-host-<hex>` when the target
        # is `cognition-openvino-adapter-<hex>`).
        for profile in debug release; do
            for path in \
                "target/${profile}/build/${crate}-"[0-9a-f]* \
                "target/${profile}/.fingerprint/${crate}-"[0-9a-f]*; do
                # `set -e` combined with globs that may not match —
                # check existence explicitly instead of piping into rm.
                if [ -e "$path" ]; then
                    if [ "${NATIVE_BUILD_DRY:-0}" = "1" ]; then
                        echo "would wipe: $path"
                    else
                        rm -rf "$path"
                    fi
                fi
            done
        done
    done
fi

if [ "${NATIVE_BUILD_DRY:-0}" = "1" ]; then
    echo "would run: cargo $*"
    echo ""
    echo "  PATH=$PATH"
    echo "  WASI_SDK_PATH=<unset>"
    echo "  EXECUTORCH_RS_EXECUTORCH_LIB_DIR=${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-<not set>}"
    echo "  LITERT_LIB_DIR=${LITERT_LIB_DIR:-<not set>}"
    echo "  TVM_FFI_INCLUDE_DIR=${TVM_FFI_INCLUDE_DIR:-<not set>}"
    exit 0
fi

exec cargo "$@"
