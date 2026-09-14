# wasi-rs top-level recipes.
#
# `just` is optional; every recipe here is a thin wrapper around cargo
# or mvn that you can also invoke directly. Install just from
# https://github.com/casey/just.

set shell := ["bash", "-cu"]

WASM_TARGET := "wasm32-unknown-unknown"
WASM_CRATES := "wasi-p2-common wasi-p2-cli wasi-p2-clocks wasi-p2-random wasi-p2-io wasi-p2-filesystem"
# Crates whose cdylib output is turned into a real Component Model
# component via `wasm-tools component new` — see `just build-components`.
CM_CRATES := "wasi-p2-cli-cm wasi-p2-clocks-cm wasi-p2-random-cm wasi-p2-io-cm wasi-p2-filesystem-cm"
# App-side components (consumers of the *-cm capability providers). Same
# `wasm-tools component new` pass, but their `-cm` suffix stripping is
# a no-op — the crate names are already the artifact names.
APP_COMPONENT_CRATES := "clock-reader"
DIST_DIR := "dist"

# Default: fast host-side smoke.
default: check

# `cargo check` on host for every workspace member.
check:
    cargo check --workspace --all-targets

# `cargo test` on host for every workspace member.
test:
    cargo test --workspace --all-features

# Cross-compile every wasi-p2-* crate + the example to
# wasm32-unknown-unknown. Produces:
#   * bare core modules under target/{{WASM_TARGET}}/release/*.wasm
#     (what the Endive shim smoke test loads).
#   * real Component Model components under {{DIST_DIR}}/*.component.wasm
#     (what a downstream `wasmcm-runtime` / wasmtime / `wasm-tools compose`
#     pipeline links against).
build-wasm: build-cores build-components build-app-components

# Just the bare core modules — Endive shape-proof surface.
build-cores:
    cargo build --workspace --target {{WASM_TARGET}} --release
    @echo "wasm core artifacts:"
    @find target/{{WASM_TARGET}}/release -maxdepth 1 -name '*.wasm' -print

# Componentize every *-cm crate: `cargo build` its cdylib, run
# `wasm-tools component new` on the result, land the output in
# {{DIST_DIR}}/<basename>.component.wasm.
build-components:
    @mkdir -p {{DIST_DIR}}
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    @for c in {{CM_CRATES}}; do \
        core="target/{{WASM_TARGET}}/release/$(echo $c | tr - _).wasm"; \
        out="{{DIST_DIR}}/$(echo $c | sed 's/-cm$$//' | tr - _).component.wasm"; \
        if [ ! -f "$core" ]; then \
            echo "error: missing $core -- run 'just build-cores' first" >&2; exit 1; \
        fi; \
        wasm-tools component new "$core" -o "$out"; \
        echo "  $out"; \
    done
    @echo "component artifacts:"
    @ls -la {{DIST_DIR}}

# Componentize every app-side crate (currently only clock-reader — the
# full-sandwich e2e test fixture). Same wasm-tools pass as the
# capability-provider crates in `build-components`; segregated as a
# separate recipe so the -cm loop stays readable.
build-app-components:
    @mkdir -p {{DIST_DIR}}
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    @for c in {{APP_COMPONENT_CRATES}}; do \
        core="target/{{WASM_TARGET}}/release/$(echo $c | tr - _).wasm"; \
        out="{{DIST_DIR}}/$(echo $c | tr - _).component.wasm"; \
        if [ ! -f "$core" ]; then \
            echo "error: missing $core -- run 'just build-cores' first" >&2; exit 1; \
        fi; \
        wasm-tools component new "$core" -o "$out"; \
        echo "  $out"; \
    done
    @echo "app-component artifacts:"
    @ls -la {{DIST_DIR}} | grep -E '\.component\.wasm$' | grep -Ev 'wasi_p2_' || true

# Clippy pedantic across the workspace, warnings-as-errors.
lint:
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy --workspace --target {{WASM_TARGET}} -- -D warnings

# Format everything (Rust).
fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

# Java module: compile + test. Requires Maven and Java 11+.
mvn-compile:
    cd adapters/endive && mvn -q compile

mvn-test:
    cd adapters/endive && mvn -q test

# End-to-end: wasm build then Java tests (which pick up the freshly
# built wasi-p2-clocks.wasm and run the shape-proof smoke test).
e2e: build-wasm mvn-test

# Copy the adapter-wasm-cm.component.wasm + slot manifest produced by
# the sibling wasmos checkout into this repo's `dist/`. Endive's
# WasmcmAdapterSmokeTest discovers the artifact through the same
# `Path[] { "../../dist/…", "dist/…" }` fallback pattern the
# wasi_p2_clocks fixtures use (see wasmos ADR-0004 §Rollout Step 3).
#
# Source-of-truth path: `../wasmos/dist/adapter-wasm-cm.component.wasm`
# (produced by `just dist-adapter-wasm-cm` in wasmos). Override the
# lookup by setting `WASMOS_ADAPTER_WASM_CM=/absolute/path/to/dir`
# (the directory containing both files); the recipe falls back to a
# sibling `../wasmos` checkout when the env var is unset.
#
# The slot manifest (`adapter-wasm-cm.slots.json`) pins the
# WIT-declared function slot ordering for `wasmos:host/timers` +
# `wasmos:host/http` + `wasmos:host/http-streaming`. The JVM
# `ProviderRouter` reads it (or its Java-constant echo) so slot
# indices stay in one place across repos.
dist-adapter-wasm-cm:
    @mkdir -p {{DIST_DIR}}
    @src="${WASMOS_ADAPTER_WASM_CM:-../wasmos/dist}"; \
    for f in adapter-wasm-cm.component.wasm adapter-wasm-cm.slots.json; do \
        if [ ! -f "$src/$f" ]; then \
            echo "error: missing $src/$f -- run 'just dist-adapter-wasm-cm' in the wasmos checkout, or set WASMOS_ADAPTER_WASM_CM=/abs/path/to/dist" >&2; \
            exit 1; \
        fi; \
        cp "$src/$f" "{{DIST_DIR}}/$f"; \
    done
    @ls -la {{DIST_DIR}}/adapter-wasm-cm.component.wasm {{DIST_DIR}}/adapter-wasm-cm.slots.json

# Regenerate the wit-parser-driven host-primitives bindings.
#
# `tools/host-primitives-codegen` reads `wit/host-primitives.wit` and
# writes:
#   - crates/wasi-p2-common/src/generated_host_primitives.rs
#   - adapters/endive/src/main/java/run/tegmentum/wasip2/endive/generated/HostPrimitivesInterface.java
#
# The tool crate is intentionally OUTSIDE the Cargo workspace (it depends
# on wit-parser, which does not cross-compile to wasm32-unknown-unknown),
# so we invoke it directly with cargo from its own directory. After
# emitting, `cargo fmt` normalises the Rust file and `mvn spotless:apply`
# runs google-java-format over the generated Java so the on-disk file
# always matches what `mvn verify` / CI's `spotless:check` would accept.
codegen:
    cd tools/host-primitives-codegen && cargo run --release --quiet
    cargo fmt -p wasi-p2-common
    mvn -q -f adapters/endive/pom.xml spotless:apply

# CI drift-check: rerun `codegen` and fail loudly if the generated files
# differ from what is committed. Catches "author changed WIT but forgot
# to regenerate" during code review.
ci-check: codegen
    @if ! git diff --exit-code -- crates/wasi-p2-common/src/generated_host_primitives.rs \
            adapters/endive/src/main/java/run/tegmentum/wasip2/endive/generated/HostPrimitivesInterface.java; then \
        echo "error: generated host-primitives bindings are out of sync with wit/host-primitives.wit"; \
        echo "hint: run 'just codegen' and commit the diff." >&2; \
        exit 1; \
    fi

# CI compose-guard: build every -cm shim, compile the canonical
# wasi-sdk sample fixture, and `wac compose` them together. Catches
# WIT-shape drift between our shim exports and what wasi-sdk emits —
# see tests/wasi-sdk-compose/README.md.
#
# Requires WASI_SDK_PATH pointing to a wasi-sdk installation whose
# `bin/clang` supports `--target=wasm32-wasip2` (wasi-sdk 33+).
ci-check-wasi-sdk-compose: build-cores build-components
    @if [ -z "${WASI_SDK_PATH:-}" ]; then \
        echo "error: WASI_SDK_PATH not set" >&2; \
        echo "hint: install wasi-sdk 33+ and export WASI_SDK_PATH=/path/to/wasi-sdk" >&2; \
        exit 1; \
    fi
    @command -v wac >/dev/null 2>&1 || { \
        echo "error: wac not on PATH; install from https://github.com/bytecodealliance/wac" >&2; \
        exit 1; \
    }
    @mkdir -p {{DIST_DIR}}/wasi-sdk-compose-check
    @out="{{DIST_DIR}}/wasi-sdk-compose-check"; \
    "$WASI_SDK_PATH/bin/clang" --target=wasm32-wasip2 -O0 \
        tests/wasi-sdk-compose/sample.c -o "$out/sample.component.wasm"
    @wac compose tests/wasi-sdk-compose/compose.wac \
        --dep tegmentum:wasi-p2-io={{DIST_DIR}}/wasi_p2_io_cm.component.wasm \
        --dep tegmentum:wasi-p2-cli={{DIST_DIR}}/wasi_p2_cli_cm.component.wasm \
        --dep tegmentum:wasi-p2-clocks={{DIST_DIR}}/wasi_p2_clocks_cm.component.wasm \
        --dep tegmentum:wasi-p2-random={{DIST_DIR}}/wasi_p2_random_cm.component.wasm \
        --dep tegmentum:wasi-p2-filesystem={{DIST_DIR}}/wasi_p2_filesystem_cm.component.wasm \
        --dep sample:app={{DIST_DIR}}/wasi-sdk-compose-check/sample.component.wasm \
        -o {{DIST_DIR}}/wasi-sdk-compose-check/composed.component.wasm
    @echo "ci-check-wasi-sdk-compose: OK ({{DIST_DIR}}/wasi-sdk-compose-check/composed.component.wasm)"

# Propagate top-level wit/host-primitives.wit into every -cm crate's
# local wit/deps/wasip2-host/ copy.  wit-bindgen::generate! resolves
# imports from the crate's own wit/deps/, not from workspace root, so
# each -cm crate maintains its own copy — and drift is easy to accrue
# when a new primitive lands but not every crate needs it immediately.
# Run after any edit to wit/host-primitives.wit that other -cm crates
# might want to see.  Idempotent — cp always overwrites.
#
# The wasi-p2-*-cm crates use wit-bindgen 0.36, which cannot lower
# WIT `future<T>` return types (`not yet implemented: lift future`
# proc-macro panic) and whose `wac plug` composition surface must
# stay wire-compatible with the currently-shipped wasi_p2_io /
# wasi_p2_cli / wasi_p2_clocks / wasi_p2_random component artifacts
# (5-arm `host-error`, no `net-wait`). Two sed passes strip the
# incompatible surface bits from the p2 destinations only; the p3
# destinations (wit-bindgen 0.60, futures-capable) get the file
# byte-for-byte. The top-level wit/host-primitives.wit remains the
# authoritative superset.
sync-wit-deps:
    @for crate in \
        wasi-p3-cli-cm \
        wasi-p3-clocks-cm \
        wasi-p3-filesystem-cm \
        wasi-p3-random-cm \
        wasi-p3-sockets-cm; do \
        cp wit/host-primitives.wit crates/$crate/wit/deps/wasip2-host/host-primitives.wit; \
        echo "synced $crate (verbatim)"; \
    done
    @for crate in \
        wasi-p2-cli-cm \
        wasi-p2-clocks-cm \
        wasi-p2-filesystem-cm \
        wasi-p2-io-cm \
        wasi-p2-random-cm; do \
        dst="crates/$crate/wit/deps/wasip2-host/host-primitives.wit"; \
        cp wit/host-primitives.wit "$dst"; \
        sed -i.bak \
            -e 's|^\( *would-block,\)|// \1  // stripped for p2 wire-compat|' \
            -e 's|^\( *net-wait: func.*\)|// \1  // stripped: wit-bindgen 0.36 cannot lower future<T>|' \
            "$dst"; \
        rm -f "$dst.bak"; \
        echo "synced $crate (p2-stripped)"; \
    done

# CI drift-check for the wit-deps sync: verifies every per-crate copy
# matches the top-level wit/host-primitives.wit byte-for-byte.  Add
# to CI alongside `ci-check` (the codegen freshness check) so a
# top-level wit edit that skips the per-crate propagation is caught
# before it lands.
ci-check-wit-deps:
    @just sync-wit-deps > /dev/null
    @if ! git diff --exit-code -- crates/wasi-p2-*-cm/wit/deps/wasip2-host/host-primitives.wit \
            crates/wasi-p3-*-cm/wit/deps/wasip2-host/host-primitives.wit; then \
        echo "error: per-crate wit-deps copies are out of sync with wit/host-primitives.wit"; \
        echo "hint: run 'just sync-wit-deps' and commit the diff." >&2; \
        exit 1; \
    fi

# Regenerate the wit-js-bindgen TS/JS bindings for browser-wit under
# adapters/browser/generated/. The generated files are committed —
# a diff after `just wit-bindgen` shows shape drift explicitly.
#
# Override the binary and browser-wit source dir for local dev:
#   WIT_JS_BINDGEN=./target/release/wit-js-bindgen \
#   BROWSER_WIT_DIR=../browser-wit \
#     just wit-bindgen
wit-bindgen:
    @bin="${WIT_JS_BINDGEN:-wit-js-bindgen}"; \
    wit="${BROWSER_WIT_DIR:-../browser-wit}"; \
    out="adapters/browser/generated"; \
    command -v "$bin" >/dev/null 2>&1 || { \
        echo "error: $bin not on PATH. Build tegmentum/wit-js-bindgen and either" >&2; \
        echo "  install to PATH or set WIT_JS_BINDGEN=<path>." >&2; \
        exit 1; \
    }; \
    [ -d "$wit" ] || { echo "error: browser-wit dir not found at $wit; set BROWSER_WIT_DIR" >&2; exit 1; }; \
    for pkg in crypto time console fetch process stdio filesystem; do \
        world="${pkg}-host"; \
        outdir="$out/$pkg"; \
        mkdir -p "$outdir"; \
        "$bin" "$wit/$pkg.wit" --world "$world" --role consumer,implementer --out "$outdir"; \
    done

# Housekeeping.
clean:
    cargo clean
    rm -rf {{DIST_DIR}}
    cd adapters/endive && mvn -q clean
    cd tools/host-primitives-codegen && cargo clean

# Two-step build for wasip3 -cm crates. cargo-component 0.21.1 embeds
# wit-component 0.227 which predates CM async intrinsics ([context-*]);
# bypass with bare cargo + wasm-tools ≥ 1.254.0. See
# docs/cm-async-intrinsics.md.
build-wasip3-cm crate:
    cargo build -p wasi-p3-{{crate}}-cm --target {{WASM_TARGET}} --release
    wasm-tools component new \
        target/{{WASM_TARGET}}/release/wasi_p3_{{crate}}_cm.wasm \
        -o target/{{WASM_TARGET}}/release/wasi_p3_{{crate}}_cm.component.wasm
