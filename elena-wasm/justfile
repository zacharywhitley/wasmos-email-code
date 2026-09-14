# elena-wasm top-level recipes.
#
# `just` is optional; each recipe is a thin wrapper you can also invoke
# directly. Install just from https://github.com/casey/just.

set shell := ["bash", "-cu"]

WIT_JS_BINDGEN := env_var_or_default("WIT_JS_BINDGEN", "../git/wit-js-bindgen/target/release/wit-js-bindgen")

# Path to the sibling ducklink checkout. The `gen-ducklink` recipe
# reads its WIT tree at {{DUCKLINK_DIR}}/wit/core/wit; the vela-
# dashboard demo's build script reads its `ducklink_core.wasm`
# component from {{DUCKLINK_DIR}}/web/public. Overridable so
# out-of-tree checkouts work.
DUCKLINK_DIR := env_var_or_default("DUCKLINK_DIR", env_var("HOME") + "/git/ducklink")

# Default: host-side workspace check.
default: check

# `cargo check` on host for every workspace member.
check:
    cargo check --workspace --all-targets

# `cargo test` on host for every workspace member.
test:
    cargo test --workspace

# `cargo fmt` across the workspace.
fmt:
    cargo fmt --all

# `cargo clippy` across the workspace with warnings as errors.
lint:
    cargo clippy --workspace --all-targets -- -D warnings

# Regenerate JS bindings for @wasmos/protocol from every world under
# wit/. Emits consumer + implementer .mjs/.d.ts under
# packages/protocol/src/generated/, then renames .d.ts → .d.mts so
# TypeScript's `bundler` resolution pairs the declarations with their
# .mjs siblings.
#
# Worlds regenerated together (not per-world recipes) so wit-parser's
# anonymous-type numbering stays consistent across the whole
# generated set — adding a new interface under wit/deps/ shifts the
# anon-type IDs in every world's output, so generating them in one
# pass keeps the diff local to the world that actually changed.
gen-protocol:
    @test -x {{WIT_JS_BINDGEN}} || { \
        echo "error: wit-js-bindgen not built. Run 'cargo build --release' in ~/git/wit-js-bindgen." >&2; \
        exit 1; \
    }
    rm -rf packages/protocol/src/generated
    {{WIT_JS_BINDGEN}} wit --world browser-ui --role consumer,implementer \
        --typed-client \
        --out packages/protocol/src/generated
    {{WIT_JS_BINDGEN}} wit --world auth --role consumer,implementer \
        --typed-client \
        --out packages/protocol/src/generated
    {{WIT_JS_BINDGEN}} wit --world viz --role consumer,implementer \
        --typed-client \
        --out packages/protocol/src/generated
    {{WIT_JS_BINDGEN}} wit --world dataset --role consumer,implementer \
        --typed-client \
        --out packages/protocol/src/generated
    {{WIT_JS_BINDGEN}} wit --world log --role consumer,implementer \
        --typed-client \
        --out packages/protocol/src/generated
    {{WIT_JS_BINDGEN}} wit --world log-audit --role consumer,implementer \
        --typed-client \
        --out packages/protocol/src/generated
    {{WIT_JS_BINDGEN}} wit --world blob-store --role consumer,implementer \
        --typed-client \
        --out packages/protocol/src/generated
    {{WIT_JS_BINDGEN}} wit --world rich-text-doc --role consumer,implementer \
        --typed-client \
        --out packages/protocol/src/generated
    {{WIT_JS_BINDGEN}} wit --world notifications --role consumer,implementer \
        --typed-client \
        --out packages/protocol/src/generated
    for f in packages/protocol/src/generated/*.d.ts; do \
        mv "$f" "${f%.d.ts}.d.mts"; \
    done

# Regenerate the runtime-guest JS bindings for
# @wasmos/dataset-ducklink from the sibling ducklink checkout's
# built `ducklink_core.wasm` component. Emits the byte-frame-codec-
# speaking runtime-guest module pair (`libduckdb.runtime-guest.mjs`
# + `libduckdb.runtime-guest.d.mts`) that drives the DuckLink core
# through `@tegmentum/wasmos-browser`'s runtime-guest driver
# (`bindRuntimeGuest` + `registerHostProviders`), no jco needed.
#
# Deriving the bindings from the wasm binary (rather than
# `${DUCKLINK_DIR}/wit/core/wit`) keeps the emitted interface names
# in lockstep with whatever ducklink build is shipped in `web/public/`.
# The source WIT tree occasionally races ahead of the built wasm
# (e.g. a WIT `use duckdb:extension/*@5.0.0` while the binary still
# imports `@4.0.0`), which shows up as an `UnsatisfiedImport` at
# `instantiateWithImports` time. Regenerating from the wasm avoids
# that trap — whenever ducklink rebuilds, re-run `just gen-ducklink`
# and both sides move together.
#
# `--role runtime-guest` produces a self-contained module with the
# codec inlined; the emitted surface is `bindRuntimeGuest(driver,
# instanceHandle) -> api` for the world exports (interface-scoped
# under `api["duckdb:component/database"]` and friends), plus
# `registerHostProviders(driver, impls)` for the world imports.
# See W1a docs: docs/runtime-guest-role.md in wit-js-bindgen.
DUCKLINK_CORE_WASM := env_var_or_default("DUCKLINK_CORE_WASM", DUCKLINK_DIR + "/web/public/ducklink_core.wasm")

gen-ducklink:
    @test -x {{WIT_JS_BINDGEN}} || { \
        echo "error: wit-js-bindgen not built. Run 'cargo build --release' in ~/git/wit-js-bindgen." >&2; \
        exit 1; \
    }
    @test -f {{DUCKLINK_CORE_WASM}} || { \
        echo "error: DUCKLINK_CORE_WASM={{DUCKLINK_CORE_WASM}} does not exist." >&2; \
        echo "Clone https://github.com/tegmentum/ducklink and build, or set DUCKLINK_CORE_WASM." >&2; \
        exit 1; \
    }
    rm -rf packages/dataset-ducklink/src/bindings-runtime-guest
    mkdir -p packages/dataset-ducklink/src/bindings-runtime-guest
    {{WIT_JS_BINDGEN}} {{DUCKLINK_CORE_WASM}} \
        --world root --role runtime-guest \
        --out packages/dataset-ducklink/src/bindings-runtime-guest
    # Extracted WIT names the world `root`; rename to `libduckdb` so
    # the consumer's import path (`bindings-runtime-guest/libduckdb.runtime-guest.mjs`)
    # stays stable across wasm rebuilds.
    mv packages/dataset-ducklink/src/bindings-runtime-guest/root.runtime-guest.mjs \
       packages/dataset-ducklink/src/bindings-runtime-guest/libduckdb.runtime-guest.mjs
    cp packages/dataset-ducklink/src/bindings-runtime-guest/root.runtime-guest.d.ts \
       packages/dataset-ducklink/src/bindings-runtime-guest/libduckdb.runtime-guest.d.mts
    mv packages/dataset-ducklink/src/bindings-runtime-guest/root.runtime-guest.d.ts \
       packages/dataset-ducklink/src/bindings-runtime-guest/libduckdb.runtime-guest.d.ts

# Run every JS package's build.
js-build:
    pnpm -r build

# Run every JS package's test.
js-test:
    pnpm -r test

# Full Phase 1 slice: build everything, then run tests.
all: check js-build test js-test

# Build the counter guest wasm component. Mirrors wasmos's
# `build-adapter-wasm-cm` recipe — bare `cargo build` for the
# wasm32-unknown-unknown target, then `wasm-tools component new`
# to wrap the core module. No adapter file needed (counter has no
# WASI imports).
build-counter:
    cargo build -p wasmos-ui-test-components --target wasm32-unknown-unknown --release
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    wasm-tools component new \
        target/wasm32-unknown-unknown/release/wasmos_ui_test_components.wasm \
        -o target/wasm32-unknown-unknown/release/counter.component.wasm

# Build and open a Phase 1 example. Usage: `just example counter`.
# The counter recipe below depends on `build-counter` so the wasm
# component is fresh; other examples wire their own prereqs.
example NAME:
    cd examples/{{NAME}} && pnpm start

# One-command spin-up for the counter demo: builds the wasm component,
# then launches the Vite dev server on http://127.0.0.1:5178.
example-counter: build-counter
    cd examples/counter && pnpm start

# Build the terminal guest wasm component (same recipe shape as
# build-counter — cargo build + wasm-tools component new).
build-terminal:
    cargo build -p wasmos-terminal-component --target wasm32-unknown-unknown --release
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    wasm-tools component new \
        target/wasm32-unknown-unknown/release/wasmos_terminal_component.wasm \
        -o target/wasm32-unknown-unknown/release/terminal.component.wasm

# One-command spin-up for the terminal demo: builds the wasm
# component, then launches the Vite dev server on
# http://127.0.0.1:5179.
example-terminal: build-terminal
    cd examples/terminal && pnpm start

# React version of the counter demo — same wasm component, different
# framework skin. Dev server on http://127.0.0.1:5180.
example-counter-react: build-counter
    cd examples/counter-react && pnpm start

# Vue version of the counter demo — dev server on 5181.
example-counter-vue: build-counter
    cd examples/counter-vue && pnpm start

# Svelte version of the counter demo — dev server on 5182.
example-counter-svelte: build-counter
    cd examples/counter-svelte && pnpm start

# Multi-view shared-instance demo — two views bound to the SAME
# guest instance via D-006 instance-name. Dev server on 5183.
example-counter-multi-view: build-counter
    cd examples/counter-multi-view && pnpm start

# Multi-TAB shared-instance demo — two INDEPENDENT tabs sharing a
# counter via the D-006 instance-name + a Phase-1 SSE relay in the
# dev server that fans commands between tabs' tab-local capsules.
# Dev server on 5190. See examples/counter-multi-tab/README.md for
# why the bridge exists (and where it goes when the capsule moves
# out-of-tab).
example-counter-multi-tab: build-counter
    cd examples/counter-multi-tab && pnpm start

# Angular version of the counter demo — dev server on 5186.
example-counter-angular: build-counter
    cd examples/counter-angular && pnpm start

# HTMX version of the counter demo — dev server on 5187.
example-counter-htmx: build-counter
    cd examples/counter-htmx && pnpm start

# Build the data-table guest wasm component (mirrors build-counter /
# build-terminal). Exposes both `wasmos:ui/reactive-view` and
# `wasmos:data-table/data-table`; drives the strategy doc's
# `<DataTable source="customers"/>` demo.
build-datatable:
    cargo build -p wasmos-datatable-component --target wasm32-unknown-unknown --release
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    wasm-tools component new \
        target/wasm32-unknown-unknown/release/wasmos_datatable_component.wasm \
        -o target/wasm32-unknown-unknown/release/datatable.component.wasm

# One-command spin-up for the data-table demo: builds the wasm
# component, then launches the Vite dev server on
# http://127.0.0.1:5184.
example-data-table: build-datatable
    cd examples/data-table && pnpm start

# Path to the sibling wasm-continuity checkout, used by the
# continuity-browser example + its build recipe. Overridable so
# out-of-tree checkouts work; defaults match run-demo.sh.
WASM_CONTINUITY_DIR := env_var_or_default("WASM_CONTINUITY_DIR", env_var("HOME") + "/git/wasm-continuity")

# Build the wasm-bindgen restore shim in the sibling wasm-continuity
# checkout. Produces the `pkg/` directory the continuity-browser
# example serves at `/pkg/*`. Requires wasm-pack + rustup's
# wasm32-unknown-unknown target.
build-continuity-restore-wasm:
    @test -d {{WASM_CONTINUITY_DIR}} || { \
        echo "error: WASM_CONTINUITY_DIR={{WASM_CONTINUITY_DIR}} does not exist." >&2; \
        echo "Clone https://github.com/wasmos/wasm-continuity or set WASM_CONTINUITY_DIR." >&2; \
        exit 1; \
    }
    @command -v wasm-pack >/dev/null 2>&1 || { \
        echo "error: wasm-pack not on PATH; install from https://rustwasm.github.io/wasm-pack/installer/" >&2; \
        exit 1; \
    }
    cd {{WASM_CONTINUITY_DIR}}/crates/wasm-continuity-example-counter-wasm && \
        wasm-pack build --target web --release

# One-command spin-up for the continuity-browser demo: builds the
# wasm-bindgen restore shim from the sibling wasm-continuity
# checkout, then launches the Vite dev server on
# http://127.0.0.1:5185.
example-continuity-browser: build-continuity-restore-wasm
    cd examples/continuity-browser && pnpm start

# Build the form-recovery Path B componentised guest in the sibling
# wasm-continuity checkout. Same shape as build-continuity-restore-wasm
# — shells out to the sibling repo — but this is Path B (runtime-guest
# lane) rather than Path A (wasm-bindgen shim). Requires `cargo
# component` (installed via `cargo install cargo-component`).
#
# The `cd` into the crate directory is deliberate — that crate ships a
# local `.cargo/config.toml` that pins the target to
# `wasm32-unknown-unknown` and sets `getrandom_backend="custom"`.
# Invoking via `-p` from the wasm-continuity workspace root would miss
# both, so the componentised output lands under `wasm32-wasip1` with
# unresolved wasm-bindgen imports the runtime-guest cannot bind.
build-form-recovery:
    @test -d {{WASM_CONTINUITY_DIR}} || { \
        echo "error: WASM_CONTINUITY_DIR={{WASM_CONTINUITY_DIR}} does not exist." >&2; \
        echo "Clone https://github.com/wasmos/wasm-continuity or set WASM_CONTINUITY_DIR." >&2; \
        exit 1; \
    }
    @command -v cargo-component >/dev/null 2>&1 || { \
        echo "error: cargo-component not on PATH; install via 'cargo install cargo-component'." >&2; \
        exit 1; \
    }
    cd {{WASM_CONTINUITY_DIR}}/crates/wasm-continuity-example-form-recovery && \
        cargo component build --release

# One-command spin-up for the Path B form-recovery demo (runtime-guest
# lane, D-010): builds the form-recovery component in the sibling
# wasm-continuity checkout, then launches the Vite dev server on
# http://127.0.0.1:5194. Path A (wasm-bindgen lane, ladder step 3+4)
# is served by `example-continuity-browser` on 5185.
example-form-recovery-b: build-form-recovery
    cd examples/form-recovery-b && pnpm start

# Build the task-list guest wasm component.
#
# `cd` into the crate directory so cargo picks up the crate-local
# `.cargo/config.toml` — D-010's substrate pulls `getrandom` via
# `wasm-continuity`'s `uuid` dep, and the crate config sets the
# `getrandom_backend="custom"` cfg the stub in `src/lib.rs` binds
# against. Building via `-p` from workspace root would miss the
# config entirely. Mirrors `build-form-workspace`.
build-task-list:
    cd crates/wasmos-task-list-component && cargo build --target wasm32-unknown-unknown --release
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    wasm-tools component new \
        target/wasm32-unknown-unknown/release/wasmos_task_list_component.wasm \
        -o target/wasm32-unknown-unknown/release/task-list.component.wasm

# Build the fault-injection guest wasm component — a deliberately
# broken guest used by wasmos-ui-runtime's wire-fault integration
# tests. Same shape as build-counter — cargo build for
# wasm32-unknown-unknown + wasm-tools component new.
build-fault-injection-test:
    cargo build -p wasmos-fault-injection-test-component --target wasm32-unknown-unknown --release
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    wasm-tools component new \
        target/wasm32-unknown-unknown/release/wasmos_fault_injection_test_component.wasm \
        -o target/wasm32-unknown-unknown/release/fault-injection-test.component.wasm

# Build the cancel-test guest wasm component — a yield-point-heavy
# `slow-tick` projection used by the D-009 partial-cancel browser
# spec. Same recipe shape as build-fault-injection-test.
build-cancel-test:
    cargo build -p wasmos-cancel-test-component --target wasm32-unknown-unknown --release
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    wasm-tools component new \
        target/wasm32-unknown-unknown/release/wasmos_cancel_test_component.wasm \
        -o target/wasm32-unknown-unknown/release/cancel-test.component.wasm

# Build the SSR render-cli binary — the subprocess @wasmos/ssr's
# supervisor spawns.
build-ssr-cli:
    cargo build -p wasmos-ui-ssr --release --bin wasmos-ui-ssr-render-cli

# One-command spin-up for the Phase-2 task-list SSR demo. Depends on
# the task-list wasm component AND the render-cli binary — the vite
# server invokes render-cli per request via @wasmos/ssr's subprocess
# supervisor. Dev server on http://127.0.0.1:5191.
example-task-list-ssr: build-task-list build-ssr-cli
    cd examples/task-list && pnpm start

# Build the form-workspace guest wasm component.
#
# `cd` into the crate directory so cargo picks up the crate-local
# `.cargo/config.toml` — D-010's substrate pulls `getrandom` via
# `wasm-continuity`'s `uuid` dep, and the crate config sets the
# `getrandom_backend="custom"` cfg the stub in `src/lib.rs` binds
# against. Building via `-p` from workspace root would miss the
# config entirely.
build-form-workspace:
    cd crates/wasmos-form-workspace-component && cargo build --target wasm32-unknown-unknown --release
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    wasm-tools component new \
        target/wasm32-unknown-unknown/release/wasmos_form_workspace_component.wasm \
        -o target/wasm32-unknown-unknown/release/form-workspace.component.wasm

# One-command spin-up for the Phase-3 form-workspace showcase. Depends
# on the form-workspace wasm component; dev server on
# http://127.0.0.1:5192.
example-form-workspace: build-form-workspace
    cd examples/form-workspace && pnpm start

# Build the settings-pane guest wasm component — the Phase 3
# next-consumer for the D-008 SSR + hydrate pipeline. Same recipe
# shape as build-form-workspace (crate-local `.cargo/config.toml`
# for the `getrandom` custom backend, so `cd` into the crate first).
build-settings-pane:
    cd crates/wasmos-settings-pane-component && cargo build --target wasm32-unknown-unknown --release
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    wasm-tools component new \
        target/wasm32-unknown-unknown/release/wasmos_settings_pane_component.wasm \
        -o target/wasm32-unknown-unknown/release/settings-pane.component.wasm

# One-command spin-up for the Phase-3 settings-pane SSR + hydrate
# showcase. Depends on the settings-pane wasm component AND the SSR
# render-cli (the vite plugin's middleware calls into it via
# @wasmos/ssr's subprocess supervisor per request). Dev server on
# http://127.0.0.1:5198.
example-settings-pane: build-settings-pane build-ssr-cli
    cd examples/settings-pane && pnpm start

# Playwright browser matrix — depends on every example's build
# artifacts so each spec's dev server has what it needs to serve.
# First run needs `pnpm --dir tests/browser exec playwright install
# chromium` once.
#
# The matrix is sharded per spec-file via TEST_SPECS (see
# tests/browser/playwright.config.ts SPECS map). Booting all ~19
# example dev servers in one Playwright run drives peak node
# memory past 4 GB and macOS memorystatus (jetsam) then SIGKILLs
# the pnpm/playwright parent as free memory drops into the low
# tens of MB (observed as `just test-browser` exiting with signal
# 9 / code 137). Running one spec at a time keeps at most one
# Vite dev server alive alongside Chromium, so peak footprint
# stays well under the machine's free-memory headroom.
#
# The four form-workspace specs share the port-5192 server, so
# they run together in one invocation that reuses the Vite.
test-browser: build-counter build-terminal build-datatable build-continuity-restore-wasm build-task-list build-ssr-cli build-form-workspace build-cancel-test build-form-recovery build-settings-pane
    cd tests/browser && TEST_SPECS=counter pnpm test
    cd tests/browser && TEST_SPECS=counter-resume pnpm test
    cd tests/browser && TEST_SPECS=terminal pnpm test
    cd tests/browser && TEST_SPECS=counter-multi-view pnpm test
    cd tests/browser && TEST_SPECS=counter-multi-tab pnpm test
    cd tests/browser && TEST_SPECS=counter-elena pnpm test
    cd tests/browser && TEST_SPECS=counter-react pnpm test
    cd tests/browser && TEST_SPECS=counter-vue pnpm test
    cd tests/browser && TEST_SPECS=counter-svelte pnpm test
    cd tests/browser && TEST_SPECS=counter-angular pnpm test
    cd tests/browser && TEST_SPECS=counter-htmx pnpm test
    cd tests/browser && TEST_SPECS=data-table,themed-data-table pnpm test
    cd tests/browser && TEST_SPECS=continuity-browser pnpm test
    cd tests/browser && TEST_SPECS=form-recovery-b pnpm test
    cd tests/browser && TEST_SPECS=jspi-in-shared-worker pnpm test
    cd tests/browser && TEST_SPECS=form-workspace,form-workspace-styling,form-workspace-theme-swap,form-workspace-vela-components pnpm test
    cd tests/browser && TEST_SPECS=cancel-test pnpm test
    cd tests/browser && TEST_SPECS=task-list-ssr pnpm test
    cd tests/browser && TEST_SPECS=shoelace-parity pnpm test
    cd tests/browser && TEST_SPECS=material-parity pnpm test
    cd tests/browser && TEST_SPECS=settings-pane pnpm test
    cd tests/browser && TEST_SPECS=auth-local pnpm test
    cd tests/browser && TEST_SPECS=auth-passkeys pnpm test
    cd tests/browser && TEST_SPECS=auth-oidc pnpm test
    cd tests/browser && TEST_SPECS=auth-enterprise-sso pnpm test
    cd tests/browser && TEST_SPECS=reactive-counter pnpm test
    cd tests/browser && TEST_SPECS=vela-chart pnpm test

# Enforce D-007's "adapter packages document their fit tier" clause.
# Any packages/<name>/ whose package.json describes it as an adapter
# must declare a Tier in its README.md. Wired into CI at
# .github/workflows/adapter-tier-check.yml.
check-adapter-tiers:
    bash scripts/check-adapter-tiers.sh

# Run the two Node-hosted smoke boots (dataset-ducklink + host-component)
# through scripts/run-smokes.sh, which aggregates their per-script exit
# codes into a single pass/fail signal. Smokes skip cleanly (exit 77)
# when a required artifact (sibling wasm, dist bundle, packed manifest)
# is not on disk; the wrapper treats skips as neither pass nor fail.
# Wired into CI at .github/workflows/smoke-boot.yml.
smoke:
    bash scripts/run-smokes.sh

# Browser-layer sibling of `just smoke`. Boots the vela-dashboard dev
# server + drives it under Playwright's bundled Chromium via
# examples/vela-dashboard/scripts/browser-boot-probe.mjs. Same exit
# contract (0/77/other) as the Node smokes: skips when Playwright is
# not installed, when :5312 is already bound, or when the dashboard's
# own build step can't stage ducklink_core.wasm. Wired into CI at
# .github/workflows/smoke-boot.yml (`browser-smoke` job; runs on
# nightly + push-to-main + workflow_dispatch, not on every PR).
smoke-browser:
    bash scripts/run-browser-smoke.sh
