# WasmCM task runner. Requires https://github.com/casey/just.
# Tool versions are pinned in docs/toolchain.md.

default:
    @just --list

# Build every crate in the workspace, no tests.
check:
    cargo check --workspace --all-targets

# Run the full test suite (ignored tests excluded — those need M1 code).
test:
    cargo test --workspace

# Same, including ignored differential tests (Milestone 1+ only).
test-all:
    cargo test --workspace -- --include-ignored

# Clippy at pedantic warning level, warnings as errors.
lint:
    cargo clippy --workspace --all-targets -- -D warnings

# Auto-format.
fmt:
    cargo fmt --all

# Verify formatting without applying changes (CI mode).
fmt-check:
    cargo fmt --all -- --check

# Regenerate every fixture from its .wat source using pinned wasm-tools.
# Fails fast if wasm-tools is missing or the pinned version doesn't match.
# See docs/toolchain.md.
regenerate-fixtures:
    #!/usr/bin/env bash
    set -euo pipefail
    if ! command -v wasm-tools >/dev/null 2>&1; then
        echo "error: wasm-tools not on PATH. See docs/toolchain.md." >&2
        exit 1
    fi
    for src in tests/fixtures/*/source.wat; do
        dir=$(dirname "$src")
        out="$dir/component.wasm"
        echo "  $src -> $out"
        wasm-tools parse "$src" -o "$out"
    done

# Run the differential harness (WasmCM vs wasmparser oracle for M1).
differential:
    cargo test -p wasmcm-differential -- --include-ignored --nocapture

# ADR-0029 Phase 6.8.c/d — three-way parity sweep (wasmtime-native
# oracle vs wasmcm-portable vs wasmos-backed). The wasmos-backed
# path requires the sibling wasmos checkout at ../wasmos (path dep
# in tests/differential/Cargo.toml). Same script CI runs.
three-way-sweep:
    cargo test -p wasmcm-differential --test three_way_sweep -- --nocapture

# Fetch external Component Model corpora (wasm-tools + wasmtime) and
# stage them under tests/corpus/ for the differential harness to consume.
# Corpus files are large + derived — see docs/toolchain.md; this recipe
# is idempotent (re-run safe) and gitignored output-only.
fetch-corpus:
    #!/usr/bin/env bash
    set -euo pipefail

    for bin in wasm-tools git python3; do
        if ! command -v "$bin" >/dev/null 2>&1; then
            echo "error: $bin not on PATH. See docs/toolchain.md." >&2
            exit 1
        fi
    done

    ROOT="$(git rev-parse --show-toplevel)"
    UPSTREAM="$ROOT/target/corpus/upstream"
    CORPUS="$ROOT/tests/corpus"
    mkdir -p "$UPSTREAM" "$CORPUS"

    clone_shallow() {
        local url="$1"
        local dest="$2"
        if [ -d "$dest/.git" ]; then
            echo "skip clone: $dest already present"
        else
            echo "clone: $url -> $dest"
            git clone --depth 1 "$url" "$dest"
        fi
    }

    clone_shallow https://github.com/bytecodealliance/wasm-tools "$UPSTREAM/wasm-tools"
    clone_shallow https://github.com/bytecodealliance/wasmtime  "$UPSTREAM/wasmtime"

    # Initialize wasmtime's git submodules (spec_testsuite lives here).
    # Wasmtime's contributing docs specify `git submodule update --init`;
    # we pass `--depth 1` so the submodule fetch stays shallow to match
    # the parent clone. Idempotent: re-running is a no-op once initialized.
    (
        cd "$UPSTREAM/wasmtime"
        git submodule update --init --depth 1 --recommend-shallow \
            tests/spec_testsuite || \
            git submodule update --init tests/spec_testsuite
    )

    # ---- wasm-tools: extract each .wast into per-basename dirs ----
    WT_SRC="$UPSTREAM/wasm-tools/tests/cli/component-model"
    WT_OUT="$CORPUS/wasm-tools"
    if [ ! -d "$WT_SRC" ]; then
        echo "error: expected $WT_SRC after clone" >&2
        exit 1
    fi
    rm -rf "$WT_OUT"
    mkdir -p "$WT_OUT"

    wt_accept=0
    wt_reject=0
    skipped_list="$(mktemp)"
    trap 'rm -f "$skipped_list"' EXIT

    while IFS= read -r wast; do
        rel="${wast#"$WT_SRC/"}"
        base="${rel%.wast}"
        base="${base//\//_}"
        outdir="$WT_OUT/$base"
        stagedir="$outdir/.stage"
        mkdir -p "$stagedir"
        manifest="$outdir/manifest.json"
        errlog="$outdir/.err"
        if ! wasm-tools json-from-wast "$wast" \
                --wasm-dir "$stagedir" --output "$manifest" 2>"$errlog"; then
            reason="$(tr '\n' ' ' <"$errlog" | cut -c1-160)"
            printf '  %s: %s\n' "$rel" "$reason" >>"$skipped_list"
            rm -rf "$outdir"
            continue
        fi
        rm -f "$errlog"
        mkdir -p "$outdir/expect-reject"
        counts=$(python3 - "$manifest" "$stagedir" "$outdir" "$outdir/expect-reject" <<'PY'
    import json, os, shutil, sys
    manifest, stage, accept_dir, reject_dir = sys.argv[1:]
    with open(manifest) as f:
        data = json.load(f)
    REJECT = {"assert_invalid", "assert_malformed", "assert_unlinkable"}
    n_accept = n_reject = 0
    placed = set()
    for cmd in data.get("commands", []):
        fn = cmd.get("filename")
        if not fn or not fn.endswith(".wasm"):
            continue
        src = os.path.join(stage, fn)
        if not os.path.isfile(src) or fn in placed:
            continue
        placed.add(fn)
        base = os.path.basename(fn)
        if cmd.get("type") in REJECT:
            shutil.copyfile(src, os.path.join(reject_dir, base))
            n_reject += 1
        elif cmd.get("type") == "module":
            shutil.copyfile(src, os.path.join(accept_dir, base))
            n_accept += 1
    print(f"{n_accept} {n_reject}")
    PY
        )
        set -- $counts
        local_accept="$1"
        local_reject="$2"
        wt_accept=$((wt_accept + local_accept))
        wt_reject=$((wt_reject + local_reject))
        rm -rf "$stagedir"
        [ "$local_reject" -eq 0 ] && rmdir "$outdir/expect-reject" 2>/dev/null || true
        if [ "$local_accept" -eq 0 ] && [ "$local_reject" -eq 0 ]; then
            rm -rf "$outdir"
        fi
    done < <(find "$WT_SRC" -type f -name '*.wast' | sort)

    # NOTE: wasmtime previously shipped a `crates/wit-component/tests/components/`
    # fixture tree that we mirrored under `tests/corpus/wasmtime/`. That
    # subtree was deleted from wasmtime when wit-component was folded into
    # wit-bindgen; the differential harness now consumes wasmtime's
    # `tests/misc_testsuite/component-model` and `tests/spec_testsuite`
    # trees directly out of `target/corpus/upstream/wasmtime/tests/`, so
    # no separate mirror step is needed. See docs/toolchain.md.

    echo
    echo "--- corpus summary ---"
    echo "wasm-tools accept:        $wt_accept .wasm"
    echo "wasm-tools expect-reject: $wt_reject .wasm"
    if [ -s "$skipped_list" ]; then
        echo
        echo "skipped wasm-tools .wast files (json-from-wast declined):"
        cat "$skipped_list"
    fi

# wasm-opt canonical flags used by every M11 guest build.
#
# `-Oz`                     — smallest binary, tolerate slower.
# `--enable-bulk-memory`    — cargo emits `memory.copy` from `[profile.release]
#                             opt-level = "z"` + LTO; wasm-opt defaults off for
#                             portability. Enabled here to match what rustc
#                             already produced.
# `--strip-debug`           — drops the DWARF custom sections rustc keeps for
#                             `panic!` locations even under `strip = "symbols"`.
# `--strip-producers`       — removes the `producers` custom section (embedder
#                             version fingerprint; not load-bearing).
# `--strip-target-features` — the `target_features` custom section is advisory
#                             metadata about what the module needs; ~1 KB.
#
# See `Cargo.toml` `[profile.release]` for the paired rustc-side knobs.
# Output is byte-identical across runs — the guest-build determinism
# receipt in `crates/wasmcm-runtime-guest/tests/componentize.rs` holds.
WASM_OPT_FLAGS := "-Oz --enable-bulk-memory --strip-debug --strip-producers --strip-target-features"

# Build the runtime-guest cdylib + componentize it, applying wasm-opt for the
# M11 size cut before `wasm-tools component new` wraps it into a component.
# Produces:
#   * target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm         (raw core, opt)
#   * target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.component.wasm
#   * dist/wasmcm_runtime_guest.component.wasm                                (canonical)
#
# The raw core blob is rewritten in place by wasm-opt so downstream tests
# (`hosts/rust/tests/smoke.rs`, `hosts/rust-cm/tests/component_runtime.rs`,
# `crates/wasmcm-runtime-guest/tests/componentize.rs`) all see the same
# optimized bytes and the SHA receipt matches. Deterministic across
# clean rebuilds.
#
# Path (b) landing (2026-08-18) retired the `env.wasmcm_host_call_v2`
# raw extern in favor of the WIT-typed `wasmos:host/embedder-callbacks
# .host-call-v2` binding. `wasm-tools component new` resolves every
# import from WIT now — no `--adapt env=...` flag, no env-adapter
# recipe. See ADR-017 §"Update 2026-08-18 — path (b) landed".
build-runtime-guest:
    #!/usr/bin/env bash
    set -euo pipefail
    for bin in wasm-tools wasm-opt; do
        if ! command -v "$bin" >/dev/null 2>&1; then
            echo "error: $bin not on PATH. See docs/toolchain.md." >&2
            exit 1
        fi
    done
    cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release
    RAW="target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm"
    wasm-opt {{WASM_OPT_FLAGS}} "$RAW" -o "$RAW.opt"
    mv "$RAW.opt" "$RAW"
    mkdir -p dist
    wasm-tools component new "$RAW" -o dist/wasmcm_runtime_guest.component.wasm
    cp dist/wasmcm_runtime_guest.component.wasm \
        target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.component.wasm
    echo "built: dist/wasmcm_runtime_guest.component.wasm"
    shasum -a 256 "$RAW" dist/wasmcm_runtime_guest.component.wasm

# Build the wasmcm-tools guest component (portable replacement for
# per-platform `wasmcm inspect --wit --format=json` / `wit-to-json`).
# Produces dist/wasmcm_tools.component.wasm; deterministic across
# clean rebuilds. Applies wasm-opt to the raw core before componentization
# (see build-runtime-guest for the flag rationale).
build-tools-component:
    #!/usr/bin/env bash
    set -euo pipefail
    for bin in wasm-tools wasm-opt; do
        if ! command -v "$bin" >/dev/null 2>&1; then
            echo "error: $bin not on PATH. See docs/toolchain.md." >&2
            exit 1
        fi
    done
    cargo build -p wasmcm-tools-guest --target wasm32-unknown-unknown --release
    RAW="target/wasm32-unknown-unknown/release/wasmcm_tools_guest.wasm"
    wasm-opt {{WASM_OPT_FLAGS}} "$RAW" -o "$RAW.opt"
    mv "$RAW.opt" "$RAW"
    mkdir -p dist
    wasm-tools component new "$RAW" -o dist/wasmcm_tools.component.wasm
    echo "built: dist/wasmcm_tools.component.wasm"
    shasum -a 256 "$RAW" dist/wasmcm_tools.component.wasm

# Build the bench_provider fixture (ADR-017 rec #5 followup) — a
# minimal component that imports `bench:provider/counter.tick` and
# exports `run(iters) -> u64`. Consumed by
# `hosts/rust-cm/benches/host_callback_shim.rs::bench_shim_isolated`
# to measure per-crossing shim cost independent of call_export
# setup overhead. Skipped by the bench if this artifact is missing
# (see the bench's SKIP semantics).
#
# Not chained into `build-guests` — the bench is opt-in.
build-bench-provider:
    #!/usr/bin/env bash
    set -euo pipefail
    for bin in wasm-tools wasm-opt; do
        if ! command -v "$bin" >/dev/null 2>&1; then
            echo "error: $bin not on PATH. See docs/toolchain.md." >&2
            exit 1
        fi
    done
    cargo build -p bench-provider-guest --target wasm32-unknown-unknown --release
    RAW="target/wasm32-unknown-unknown/release/bench_provider_guest.wasm"
    wasm-opt {{WASM_OPT_FLAGS}} "$RAW" -o "$RAW.opt"
    mv "$RAW.opt" "$RAW"
    mkdir -p dist
    wasm-tools component new "$RAW" -o dist/bench_provider.component.wasm
    echo "built: dist/bench_provider.component.wasm"
    shasum -a 256 "$RAW" dist/bench_provider.component.wasm

# Build every guest artifact (runtime-guest + tools) in one shot. This is
# the canonical build for every embedder — the resulting `dist/` layout is
# what the sibling repos (webassembly4j, wasi-rs) and the in-tree sandwich
# tests consume.
build-guests: build-runtime-guest build-tools-component

# End-to-end quality gate.
ci: fmt-check check lint test
