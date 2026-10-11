#!/usr/bin/env bash
# scripts/setup-env.sh — probe + export the env matrix cognition's
# build.rs files listen for.  Meant to be `source`-d, not executed:
#
#     source scripts/setup-env.sh
#
# Prints one `SET  <var>=<value>` line per var it took action on and
# one `SKIP <var>  <reason>` per var it left alone (already set OR
# no probe hit).  Never fails; missing paths just skip.
#
# Env vars covered (grouped by engine):
#
#   LiteRT (native + wasm-static + WebGPU downstream plugin):
#     LITERT_ROOT                       LiteRT source checkout
#     LITERT_LIB_DIR                    dylib for native (libtensorflowlite_c.dylib)
#     LITERT_INCLUDE_DIR                headers when different from LITERT_ROOT
#     LITERT_WASI_BUILD_DIR             wasi-sdk build (libtensorflowlite_c.a wasm archive)
#     LITERT_WEBGPU_DELEGATE_LIB_DIR    downstream C++ delegate archive
#
#   ExecuTorch (native lane):
#     EXECUTORCH_RS_EXECUTORCH_LIB_DIR
#     EXECUTORCH_RS_C10_HEADERS_DIR
#
#   TVM (VITS + WebGPU variants):
#     TVM_FFI_INCLUDE_DIR
#     TVM_MODEL_KERNELS_LIB
#
#   Wasi-SDK (used by every wasm-static compose):
#     WASI_SDK_DIR
#     WASI_SDK_PREFIX
#
#   Runtime linker binaries (composed-wasm browser:webgpu bench legs):
#     BROWSER_WEBGPU_HOST               browser-webgpu-host wasmtime binary
#
#   Shared runtime:
#     DYLD_LIBRARY_PATH                 prepended with LITERT_LIB_DIR (macOS dyld)
#     LD_LIBRARY_PATH                   prepended with LITERT_LIB_DIR (linux ld.so)
#
# Callers that already have any of these set win — the script never
# overwrites a caller-supplied value.  Callers may override the
# probe locations by pre-setting a `<VAR>_PROBE` variable to a
# colon-separated list of candidates (checked left-to-right).

# Do NOT set -e — sourced scripts that error kill the caller's shell.

if [ -n "${BASH_SOURCE:-}" ] && [ "${BASH_SOURCE[0]}" = "$0" ]; then
    echo "setup-env.sh: this script must be sourced, not executed:" >&2
    echo "  source scripts/setup-env.sh" >&2
    exit 2
fi

_setup_env_set() {
    # $1 = var name; $2 = value; $3 = reason (for the SET line)
    local var="$1" val="$2" why="$3"
    eval "export $var=\"\$val\""
    printf 'SET  %-38s = %s   (%s)\n' "$var" "$val" "$why"
}

_setup_env_probe() {
    # $1 = var name; $2 = default-probe-list (colon separated);
    # $3 = kind (file | dir); $4 = purpose (for SKIP + SET reason)
    local var="$1" defaults="$2" kind="$3" why="$4"

    # Indirect expansion via `eval` — portable across bash 3.2 (macOS
    # default), bash 4/5, and zsh.  `${!var}` is bash-only.
    local existing probe_var probe_val list
    eval "existing=\${$var:-}"

    if [ -n "$existing" ]; then
        printf 'SKIP %-38s already set (%s)\n' "$var" "$existing"
        return 0
    fi

    probe_var="${var}_PROBE"
    eval "probe_val=\${$probe_var:-}"
    list="${probe_val:-$defaults}"

    # Colon-split.  zsh's default is NO_SH_WORD_SPLIT so `for cand in
    # $list` yields one token; ${=list} forces splitting there.  Bash
    # word-splits unquoted expansions when IFS is set.  A pipe to
    # `while read` runs the loop in a subshell — no good, because the
    # `return 0` inside wouldn't exit this function.  `set --` is
    # portable but scoped to the function.
    local cand oldIFS="$IFS"
    IFS=':'
    if [ -n "${ZSH_VERSION:-}" ]; then
        set -- ${=list}
    else
        set -- $list
    fi
    IFS="$oldIFS"
    for cand in "$@"; do
        [ -z "$cand" ] && continue
        case "$kind" in
            dir)
                if [ -d "$cand" ]; then _setup_env_set "$var" "$cand" "$why"; return 0; fi
                ;;
            file)
                if [ -f "$cand" ]; then _setup_env_set "$var" "$cand" "$why"; return 0; fi
                ;;
            fileordir)
                if [ -e "$cand" ]; then _setup_env_set "$var" "$cand" "$why"; return 0; fi
                ;;
            executable)
                if [ -x "$cand" ]; then _setup_env_set "$var" "$cand" "$why"; return 0; fi
                ;;
        esac
    done
    printf 'SKIP %-38s no probe hit (%s)\n' "$var" "$why"
    return 1
}

_setup_env_prepend_dyld() {
    # $1 = directory to add to DYLD_LIBRARY_PATH (macOS) + LD_LIBRARY_PATH (linux).
    local dir="$1"
    [ -z "$dir" ] && return 0
    case ":${DYLD_LIBRARY_PATH:-}:" in
        *":$dir:"*) : ;;  # already there
        *) export DYLD_LIBRARY_PATH="$dir${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
           printf 'SET  %-38s (prepended)\n' "DYLD_LIBRARY_PATH+=$dir" ;;
    esac
    case ":${LD_LIBRARY_PATH:-}:" in
        *":$dir:"*) : ;;
        *) export LD_LIBRARY_PATH="$dir${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
           printf 'SET  %-38s (prepended)\n' "LD_LIBRARY_PATH+=$dir" ;;
    esac
}

echo "==> cognition env probe"

# ── Brew library ABI drift check ────────────────────────────────────
#
# `brew reinstall onnxruntime` / `brew reinstall openvino` is
# occasionally needed on macOS when Homebrew's protobuf formula
# advances a minor version but the -runtime formulas were bottled
# against the previous one.  Symptom: SIGABRT at test start with
# `Library not loaded: /opt/homebrew/opt/protobuf/lib/libprotobuf-lite.<N>.<x>.<y>.dylib`.
#
# Silent probe — we only warn when we can prove the mismatch.
if command -v brew >/dev/null 2>&1 && [ -f /opt/homebrew/lib/libonnxruntime.dylib ]; then
    _needed=$(otool -L /opt/homebrew/lib/libonnxruntime.dylib 2>/dev/null | \
              grep -oE 'libprotobuf-lite\.[0-9]+\.[0-9]+\.[0-9]+\.dylib' | head -1)
    if [ -n "$_needed" ] && [ ! -f "/opt/homebrew/opt/protobuf/lib/$_needed" ]; then
        printf 'WARN: onnxruntime wants %s but brew protobuf has moved on. Run: brew reinstall onnxruntime\n' \
            "$_needed" >&2
    fi
    unset _needed
fi
# OpenVINO's protobuf dep lives in the frontend libs, not the main one.
if command -v brew >/dev/null 2>&1 && [ -f /opt/homebrew/lib/libopenvino_onnx_frontend.dylib ]; then
    _needed=$(otool -L /opt/homebrew/lib/libopenvino_onnx_frontend.dylib 2>/dev/null | \
              grep -oE 'libprotobuf-lite\.[0-9]+\.[0-9]+\.[0-9]+\.dylib' | head -1)
    if [ -n "$_needed" ] && [ ! -f "/opt/homebrew/opt/protobuf/lib/$_needed" ]; then
        printf 'WARN: openvino wants %s but brew protobuf has moved on. Run: brew reinstall openvino\n' \
            "$_needed" >&2
    fi
    unset _needed
fi

# ── Native-build safety: unset wsvm-related env vars ───────────────
#
# `ort-sys` (and other -sys crates: llama-cpp-sys-2, executorch-sys)
# call `clang -print-search-dirs` at build time.  When
# `WASI_SDK_PATH`/`WASI_SDK_DIR`/`WASI_SDK_PREFIX` are set (as they
# are for contributors with `wsvm` on PATH), that clang invocation
# resolves to the wasi-sdk clang, which returns wasm-sysroot search
# paths.  The paths get baked into
# `cargo:rustc-link-search=<colon-list>` in the build script's
# fingerprint cache and passed to the macOS native linker as one
# giant `-L` arg, which then fails to find `clang_rt.osx` (and
# everything else).  See `.cargo/config.toml:71-98` for the same
# pattern documented against llama-cpp-sys-2.
#
# Safe to unset here — the wasi-sdk builds cognition does invoke
# `cargo component build` targeting wasm32-wasip1 explicitly + set
# `WASI_SDK_PATH` inside those scripts, so they get the right
# toolchain regardless of shell state.  Native builds win.
_setup_env_unset() {
    local var="$1"
    local val
    eval "val=\${$var:-}"
    if [ -n "$val" ]; then
        unset "$var"
        printf 'UNSET %-38s was set to %s   (wsvm-pollution guard)\n' "$var" "$val"
    fi
}
_setup_env_unset WASI_SDK_PATH
_setup_env_unset WASI_SDK_DIR
_setup_env_unset WASI_SDK_PREFIX

# ── LiteRT ───────────────────────────────────────────────────────────
_setup_env_probe LITERT_ROOT \
    "$HOME/git/LiteRT:$HOME/git/tensorflow" \
    dir "LiteRT source checkout"

_setup_env_probe LITERT_LIB_DIR \
    "$HOME/git/LiteRT/cmake_build_c_api:$HOME/git/LiteRT/build/c_api" \
    dir "native libtensorflowlite_c dylib"

_setup_env_probe LITERT_WASI_BUILD_DIR \
    "$HOME/git/LiteRT/cmake_build_wasi_sdk" \
    dir "wasi-sdk build of libtensorflowlite_c.a"

# The delegate archive lives under the crate's build script OUT_DIR.
# Find the most recent one; empty is fine — the crate rebuilds on
# demand from the bench script.
_delegate_archive_dir="$(find "$PWD/target/release/build" -type d -path '*/litert-webgpu-delegate-*/out' 2>/dev/null | sort | tail -1)"
if [ -n "$_delegate_archive_dir" ] && [ -f "$_delegate_archive_dir/liblitert_webgpu_delegate.a" ]; then
    _setup_env_probe LITERT_WEBGPU_DELEGATE_LIB_DIR \
        "$_delegate_archive_dir" \
        dir "cognition WebGPU delegate archive (rebuild if stale)"
else
    printf 'SKIP %-38s not built yet (bench script builds on demand)\n' \
        "LITERT_WEBGPU_DELEGATE_LIB_DIR"
fi
unset _delegate_archive_dir

# ── ExecuTorch ──────────────────────────────────────────────────────
_setup_env_probe EXECUTORCH_RS_EXECUTORCH_LIB_DIR \
    "$HOME/git/executorch/cmake-out:$HOME/git/executorch-wasm/cmake_build_c_api" \
    dir "ExecuTorch native lib dir (build via scripts/build-executorch-native.sh)"

# ExecuTorch v1.4.1 vendored c10 headers under runtime/core/portable_type/c10/
# rather than shipping a pytorch submodule under third-party/pytorch. Probe
# the new path first, keep the old paths as fallbacks for pre-1.4 checkouts.
_setup_env_probe EXECUTORCH_RS_C10_HEADERS_DIR \
    "$HOME/git/executorch/runtime/core/portable_type/c10:$HOME/git/executorch-wasm/runtime/core/portable_type/c10:$HOME/git/executorch/third-party/pytorch/torch/csrc:$HOME/git/executorch-wasm/third-party/pytorch/torch/csrc" \
    dir "ExecuTorch c10 headers"

# Auto-enable real linking when the peer was found.  Workspace
# .cargo/config.toml sets EXECUTORCH_RS_LINK=0 as the safe
# check-clones-without-cpp default; overriding it here when
# the peer build IS present means callers that source setup-env.sh
# get real linking automatically without a second manual export.
if [ -n "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ] && [ -z "${EXECUTORCH_RS_LINK:-}" ]; then
    _setup_env_set EXECUTORCH_RS_LINK 1 \
        "peer detected — enable executorch-sys real linking"
fi

# ── TVM ─────────────────────────────────────────────────────────────
#
# `inflect-tvm-kernel/build.rs` expects a directory containing BOTH
# `tvm/ffi/c_api.h` AND `dlpack/dlpack.h` (the tvm header
# `#include`s dlpack).  Only two layouts are known to have both
# co-located under one prefix:
#
#   * Python `tvm_ffi` pip package's `include/`  (RECOMMENDED —
#     `pip install tvm_ffi` puts headers here)
#   * A tegmentum peer with a `merged-include/` symlink tree —
#     rare; probe last.
#
# The peer's `3rdparty/tvm/include/` has tvm/ffi/c_api.h but
# dlpack/dlpack.h sits at the sibling `3rdparty/dlpack/include/`;
# build.rs only adds ONE `-I<...>` so that split layout won't
# resolve.  Prefer the pip prefix.
_tvm_pip_include=""
if command -v python3 >/dev/null 2>&1; then
    _tvm_pip_include="$(python3 -c 'import tvm_ffi, os; print(os.path.join(tvm_ffi.__path__[0], "include"))' 2>/dev/null || true)"
fi
_setup_env_probe TVM_FFI_INCLUDE_DIR \
    "${_tvm_pip_include}:$HOME/git/tegmentum/tvm-rt-wasm/merged-include" \
    dir "TVM FFI headers (contains tvm/ffi/c_api.h + dlpack/dlpack.h)"
unset _tvm_pip_include

# TVM Metal storage-mode workaround for apache/tvm#20157.
# TVM's Metal runtime default (MTLResourceStorageModePrivate) exposes a
# driver-level correctness failure at graph scale (11+ chained
# producer-consumer dispatches with certain fusion patterns) — silently
# wrong output rather than a crash.  Switching to `shared` closes the
# gate to numeric equivalence with LLVM at fp32 noise; on Apple Silicon
# UMA the two modes point at the same physical memory, so no perf
# tradeoff beyond driver cache-coherency semantics.  Verified fix in
# apache/tvm PR #20391.
if [ -z "${TVM_METAL_STORAGE_MODE:-}" ]; then
    _setup_env_set TVM_METAL_STORAGE_MODE shared \
        "workaround for apache/tvm#20157 — see PR #20391"
fi

# NB: WASI_SDK_PATH / _DIR / _PREFIX are intentionally NOT probed
# here — see the wsvm-pollution guard at the top.  Wasm-static
# compose scripts self-default WASI_SDK_PREFIX to $HOME/wasi-sdk
# when the caller hasn't set it.

# ── Runtime linker binaries ─────────────────────────────────────────
_setup_env_probe BROWSER_WEBGPU_HOST \
    "$HOME/git/browser-wit/browser-webgpu-host/target/release/browser-webgpu-host:$HOME/.cargo/bin/browser-webgpu-host" \
    executable "wasmtime browser-webgpu-host binary"

# ── Adopt-lane transpiler ───────────────────────────────────────────
#
# wasm-cm's `wasmcm-transpile` binary produces the ".adopt.wasm"
# artifacts the runtime/adopt bench legs consume (litert-adopt,
# ort-wasi-nn-*, tvm-wasi-nn-mobilenet, litert-tvm-webgpu-adopt).
# Peer clone at ~/git/wasm-cm/; build with:
#   (cd ~/git/wasm-cm && cargo build --release -p wasmcm-transpile)
_setup_env_probe WASMCM_TRANSPILE \
    "$HOME/git/wasm-cm/target/release/wasmcm-transpile:$HOME/.cargo/bin/wasmcm-transpile" \
    executable "wasmcm-transpile binary (adopt-lane transpiler)"

# ── DYLD / LD paths (shared runtime for native LiteRT dylib) ────────
if [ -n "${LITERT_LIB_DIR:-}" ]; then
    _setup_env_prepend_dyld "$LITERT_LIB_DIR"
fi

echo "==> done"
echo "next: bash scripts/bench-mobilenetv2-all-runtimes.sh   (or a specific bench-*.sh)"
