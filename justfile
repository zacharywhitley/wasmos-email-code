# wasmos top-level recipes.
#
# `just` is optional; every recipe here is a thin wrapper around cargo
# or wasm-tools that you can also invoke directly. Install just from
# https://github.com/casey/just.
#
# Complements the existing `Makefile` (which drives local CI under
# `act`). Recipes here focus on artefact builds — specifically the
# adapter-wasm-cm componentization that ADR-0003 §Streaming requires
# to bypass cargo-component's wit-bindgen 0.41 pin.

set shell := ["bash", "-cu"]

WASM_TARGET := "wasm32-unknown-unknown"
# Every wasm-emitting recipe below builds against the workspace
# `[profile.wasm-release]` (opt-level=z, fat LTO, codegen-units=1,
# panic=abort, strip=symbols) rather than `[profile.release]` — same
# treatment `scripts/build-wasmos-init.sh` applies. Output lands under
# `target/<triple>/wasm-release/` accordingly.
TARGET_DIR := "target/" + WASM_TARGET + "/wasm-release"
DIST_DIR := "dist"

# Default: host-side workspace check. Same as `make ci-check` minus act.
default: check

# `cargo check` on host for every workspace member (matches CI `check`
# job). Guest crates that need wit-bindgen codegen — including
# adapter-wasm-cm via the `[cfg(target_family = "wasm")]` gate on its
# `component` module — still compile as empty host-side stubs.
check:
    cargo check --workspace --all-targets

# `cargo test` on host for every workspace member (matches CI `test` job).
test:
    cargo test --workspace

# Boot wasmos-daemon in the foreground for local testing.
# For live requests: curl --unix-socket $XDG_RUNTIME_DIR/tegmentum.sock http://localhost/
daemon-serve *ARGS:
    cargo run -p wasmos-daemon --release -- serve {{ARGS}}

# FortuneCookie has its own isolated nested workspace at
# `fortunecookie/runtime/`. Two of its test crates depend on
# pre-built wasm components — `fc-admission-component-tests` needs
# `fc_admission_component.wasm` and `fc-opa-bridge-tests` needs
# `fc_opa_bridge.wasm`. Without those artefacts the first fails
# with a clear "wasm not found" panic and the second silently loads
# no wasm and returns generic `policy denied` for every case. This
# recipe builds both wasms via `cargo component build --release`
# (cargo-component is the right build path for these — they use
# `include!("bindings.rs")` codegen), then runs the workspace tests.
test-fortunecookie:
    cd fortunecookie/runtime/crates/fc-opa-bridge && cargo component build --release
    cd fortunecookie/runtime/crates/fc-admission-component && cargo component build --release
    cd fortunecookie/runtime && cargo test --workspace

# FC-0029 Phase 0 MVP — the 5 new authz crates as a group. Faster
# than `test-fortunecookie` (skips the wasm-component build) so
# authz-side iterations don't wait on cargo-component. See
# `fortunecookie/spec/FC-0029-implementation-plan.md` §5.
build-authz:
    cd fortunecookie/runtime && cargo build \
        -p fc-authz-request -p fc-authz-store -p fc-authz-manager \
        -p fc-resolver -p fc-resolver-test

test-authz:
    cd fortunecookie/runtime && cargo test \
        -p fc-authz-request -p fc-authz-store -p fc-authz-manager \
        -p fc-resolver -p fc-resolver-test

# FC-0030 MVP — the 6 new human-resolution-transport crates. Same
# fast-path shape as `test-authz`: skips the wasm-component build.
# See `fortunecookie/spec/FC-0030-human-resolution-transport.md` §7.1.
build-human:
    cd fortunecookie/runtime && cargo build \
        -p fc-human-contact -p fc-contact-registry -p fc-delivery-strategy \
        -p fc-contact-adapter-cli -p fc-contact-adapter-wasmos \
        -p fc-contact-adapter-webpush -p fc-contact-adapter-email \
        -p fc-contact-adapter-slack \
        -p fc-human-response -p fc-resolver-human

test-human:
    cd fortunecookie/runtime && cargo test \
        -p fc-human-contact -p fc-contact-registry -p fc-delivery-strategy \
        -p fc-contact-adapter-cli -p fc-contact-adapter-wasmos \
        -p fc-contact-adapter-webpush -p fc-contact-adapter-email \
        -p fc-contact-adapter-slack \
        -p fc-human-response -p fc-resolver-human

# Vendored wasm-tools 1.254.0 component-model .wast files, driven
# through our wasmtime dep. Green means our stack parses+validates
# every CM syntactic form these tests cover; red means either a real
# bug or a feature-gap. Isolated workspace — excluded from the top-
# level `cargo test --workspace` in `test:` above. See
# `tests/wasm-cm-parse-suite/README.md` for the pass/fail
# interpretation guide.
test-wasm-cm-parse:
    cd tests/wasm-cm-parse-suite && cargo test wast_cm_parse_suite -- --nocapture

# End-to-end Nanos boot integration: builds ELF, boots under QEMU with
# swtpm attached, asserts on the JSON boot summary and kernel serial
# rprintf lines. Skips-with-warning if any prereq missing (qemu, swtpm,
# ops, python3, kernel image). Would have caught the ABI mismatch, syscall
# gate, ACPI discovery, page-align, locality, manufacturer, and Startup
# bugs this session tracked down; see tests/nanos-boot-integration/README.md.
test-nanos-boot:
    cd tests/nanos-boot-integration && cargo test -- --nocapture --ignored --test-threads=1

# Regenerate the shared signing-vector fixture both
# `wasmos-manifest-codec` (Rust) and `@tegmentum/wasmos-shim` (TS)
# verify against. Signatures are deterministic (fixed Ed25519 seed),
# so re-running MUST produce byte-identical output.
# See `tests/conformance/README.md`.
regen-conformance-vectors:
    cargo run -p wasmos-manifest-codec --bin gen-conformance-vectors

# Streaming Layer-2 adapter build — bare `cargo build` +
# `wasm-tools component new`, sidestepping cargo-component 0.21.1's
# internal wit-bindgen 0.41 pin. Modelled on wasi-rs's
# `build-wasip3-cm <crate>` recipe (see wasi-rs/justfile). Produces:
#
#   target/wasm32-unknown-unknown/wasm-release/adapter_wasm_cm.wasm
#     — the raw cdylib core module (post `wasm-opt -Oz`).
#   target/wasm32-unknown-unknown/wasm-release/adapter_wasm_cm.component.wasm
#     — the componentized artefact tests + `wac plug` consume.
#
# Streaming Layer-2 uses wit-bindgen 0.60's `wit_stream::new` /
# `wit_future::new` / `spawn_local` shapes per
# ../wasi-rs/docs/wit-bindgen-stream-returns.md.
#
# The wasm-opt pass runs on the raw core module BEFORE
# `wasm-tools component new` wraps it — binaryen doesn't parse
# components (WebAssembly/binaryen#6728), so the componentized artefact
# would otherwise skip the shave. See scripts/wasm-opt-shrink.sh.
build-adapter-wasm-cm:
    cargo build -p adapter-wasm-cm --target {{WASM_TARGET}} --profile wasm-release
    @command -v wasm-tools >/dev/null 2>&1 || { \
        echo "error: wasm-tools not on PATH; install from https://github.com/bytecodealliance/wasm-tools" >&2; \
        exit 1; \
    }
    bash scripts/wasm-opt-shrink.sh {{TARGET_DIR}}/adapter_wasm_cm.wasm
    wasm-tools component new \
        {{TARGET_DIR}}/adapter_wasm_cm.wasm \
        -o {{TARGET_DIR}}/adapter_wasm_cm.component.wasm
    @echo "adapter-wasm-cm componentized:"
    @ls -la {{TARGET_DIR}}/adapter_wasm_cm.component.wasm

# Validate the componentized adapter — mirrors CI's wasm-validate job
# for the one artefact CI doesn't currently build. Prints the WIT the
# adapter advertises so drift in exported interfaces is visible in the
# recipe log.
validate-adapter-wasm-cm: build-adapter-wasm-cm
    wasm-tools validate {{TARGET_DIR}}/adapter_wasm_cm.component.wasm
    wasm-tools component wit {{TARGET_DIR}}/adapter_wasm_cm.component.wasm | head -40

# Publish the componentized adapter to `dist/` alongside a slot-order
# manifest — the pair downstream Component-Model hosts (e.g. Endive's
# JVM ProviderRouter) load to route `hostCall(providerHandle, funcIdx,
# argFrame)` invocations back to typed handlers. See
# `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md`
# §Rollout Step 3 for the discovery contract downstream repos agree
# to; the same pair is copied into `wasi-rs/dist/` from a sibling
# checkout by that repo's `dist-adapter-wasm-cm` recipe, or via the
# `WASMOS_ADAPTER_WASM_CM` env override.
dist-adapter-wasm-cm: build-adapter-wasm-cm
    @mkdir -p {{DIST_DIR}}
    cp {{TARGET_DIR}}/adapter_wasm_cm.component.wasm {{DIST_DIR}}/adapter-wasm-cm.component.wasm
    wasm-tools component wit --json {{TARGET_DIR}}/adapter_wasm_cm.component.wasm \
        | python3 scripts/adapter-wasm-cm-slots.py \
        > {{DIST_DIR}}/adapter-wasm-cm.slots.json
    @echo "dist:"
    @ls -la {{DIST_DIR}}/adapter-wasm-cm.component.wasm {{DIST_DIR}}/adapter-wasm-cm.slots.json

# Build + componentize the sibling adapters that share the ADR-0004
# Layer-2 pattern. Unlike `build-adapter-wasm-cm` — which bypasses
# cargo-component because Streaming Layer-2 needs wit-bindgen 0.60
# (cargo-component 0.21.1 pins 0.41 internally) — these three crates
# use plain `include!("bindings.rs")` codegen: their src/lib.rs
# expects the `src/bindings.rs` file cargo-component writes as part
# of its build. So they build via `cargo component build` (same
# pattern as `build-continuity-counter`), NOT bare `cargo build`
# with `wasm-tools component new`.
#
# The `wasm-release` profile shave still applies (opt-level=z + fat
# LTO + panic=abort + strip). `wasm-opt -Oz` is NOT run here —
# binaryen doesn't parse components (WebAssembly/binaryen#6728) and
# cargo-component's output is already wrapped, so `wasm-opt-shrink.sh`
# (core-modules-only) isn't applicable. Same tradeoff as
# `build-continuity-counter`; to squeeze a component further, copy
# it under `dist/` and run `just optimize-vendored-wasm`.
#
# Each recipe copies the cargo-component output to `.component.wasm`
# so the sandwich integration tests under
# `crates/adapter-{wamr,endive}/tests/` — which look for
# `adapter_<name>.component.wasm` — find the artefact without a
# separate `wasm-tools component new` step.

build-adapter-wamr:
    cargo component build -p adapter-wamr --target {{WASM_TARGET}} --profile wasm-release
    cp {{TARGET_DIR}}/adapter_wamr.wasm {{TARGET_DIR}}/adapter_wamr.component.wasm
    @echo "adapter-wamr componentized:"
    @ls -la {{TARGET_DIR}}/adapter_wamr.component.wasm

build-adapter-endive:
    cargo component build -p adapter-endive --target {{WASM_TARGET}} --profile wasm-release
    cp {{TARGET_DIR}}/adapter_endive.wasm {{TARGET_DIR}}/adapter_endive.component.wasm
    @echo "adapter-endive componentized:"
    @ls -la {{TARGET_DIR}}/adapter_endive.component.wasm

build-adapter-js:
    cargo component build -p adapter-js --target {{WASM_TARGET}} --profile wasm-release
    cp {{TARGET_DIR}}/adapter_js.wasm {{TARGET_DIR}}/adapter_js.component.wasm
    @echo "adapter-js componentized:"
    @ls -la {{TARGET_DIR}}/adapter_js.component.wasm

# Cross-backend validation — builds all four adapters then runs the
# `adapter_cross_backend_smoke` test suite that verifies each
# artefact parses as a valid component + advertises expected exports.
# Covers the "adapter-wasm-cm cross-backend validation on JS/WAMR"
# item on the wasip3 punchlist without needing the sibling
# wasmos-host-{js,wamr} repos to be checked out.
build-all-adapters: build-adapter-wasm-cm build-adapter-wamr build-adapter-endive build-adapter-js
    cargo test --test adapter_cross_backend_smoke

# Rebuild the composed sync nested-CM fixture that
# `tests/e2e_nested_cm.rs` consumes. Matches the shape of
# `build-composed-nested-cm-async` — same two-step wac plug, same
# rationale — but the outer guest calls `Instance::invoke` rather
# than `invoke_async`. Needs the same portable-path linker wiring
# in the test (see `tests/e2e_nested_cm.rs`).
build-composed-nested-cm: build-adapter-wasm-cm
    cargo component build --release \
        --package guest-demo-nested-cm \
        --package adapter-wasmtime
    wac plug \
        --plug target/wasm32-unknown-unknown/wasm-release/adapter_wasm_cm.component.wasm \
        target/wasm32-wasip1/release/guest_demo_nested_cm.wasm \
        -o /tmp/intermediate_cm_sync.wasm
    wac plug \
        --plug target/wasm32-wasip1/release/adapter_wasmtime.wasm \
        /tmp/intermediate_cm_sync.wasm \
        -o tests/e2e-fixtures/composed_nested_cm.wasm
    @echo "composed nested-cm fixture built:"
    @ls -la tests/e2e-fixtures/composed_nested_cm.wasm

# wasip3-plan §Phase 4 acceptance — rebuild the composed async
# nested-CM fixture that `tests/e2e_nested_cm_async.rs` consumes.
# Guest calls `Instance::invoke_async` (Phase 7 real body wiring in
# `crates/adapter-wasmtime/src/lib.rs::invoke_via`) rather than the
# sync `invoke` sibling. Two-step wac plug (same rationale as
# `e2e_nested_cm.rs`'s recipe): both adapter-wasm-cm and
# adapter-wasmtime export component-model, so a single-step wac
# rejects the overlap — wasm-cm satisfies component-model first,
# then wasmtime plugs the remaining core.
build-composed-nested-cm-async: build-adapter-wasm-cm
    cargo component build --release \
        --package guest-demo-nested-cm-async \
        --package adapter-wasmtime
    wac plug \
        --plug target/wasm32-unknown-unknown/wasm-release/adapter_wasm_cm.component.wasm \
        target/wasm32-wasip1/release/guest_demo_nested_cm_async.wasm \
        -o /tmp/intermediate_cm_async.wasm
    wac plug \
        --plug target/wasm32-wasip1/release/adapter_wasmtime.wasm \
        /tmp/intermediate_cm_async.wasm \
        -o tests/e2e-fixtures/composed_nested_cm_async.wasm
    @echo "composed nested-cm-async fixture built:"
    @ls -la tests/e2e-fixtures/composed_nested_cm_async.wasm

# ADR-0029 Phase 3b — build the positive-path cargo-component
# conformance fixture (`runtime/fixtures/wasmos-runtime-fixture-add`).
# Produces `runtime/fixtures/target/wasm32-wasip1/release/wasmos_runtime_fixture_add.wasm`,
# which `runtime/conformance/src/checks/cargo_component_fixture.rs`
# looks up. Independent of {{WASM_TARGET}} / {{TARGET_DIR}} above
# because the fixture crate has its own `[workspace]` block (per
# `runtime/fixtures/Cargo.toml`), so cargo puts its target under
# the crate's own directory. Skipped from the workspace's native
# `check` because the fixture is a wasm32-wasip1 cdylib.
build-runtime-fixture:
    cargo component build --release --manifest-path runtime/fixtures/Cargo.toml
    @echo "runtime-abstraction Phase 3b fixture built:"
    @ls -la runtime/fixtures/target/wasm32-wasip1/release/wasmos_runtime_fixture_add.wasm

# ADR-0029 Phase 5.3 — build the preview3-Value conformance fixture
# (`runtime/fixtures-p3/wasmos-runtime-fixture-p3`). Bare-cargo build
# path (not cargo-component) because cargo-component 0.21.1's
# internal wit-bindgen 0.41 doesn't accept the preview3 WIT surface;
# this fixture uses wit-bindgen 0.60 directly (same shape as
# `build-adapter-wasm-cm`). Produces `runtime/fixtures-p3/
# wasmos_runtime_fixture_p3.component.wasm`, which
# `runtime/wasmtime/v48/tests/preview3_val_fixture.rs` picks up.
build-fixture-p3:
    cargo build --release --target wasm32-unknown-unknown \
        --manifest-path runtime/fixtures-p3/Cargo.toml
    # `--skip-validation` bypasses wasm-tools' default WasmFeatures set
    # (which excludes cm-error-context / cm-map / cm-fixed-length-lists);
    # subsequent `wasm-tools validate --features all` on the emitted
    # component still confirms it round-trips cleanly under the fuller
    # feature set. Simpler than teaching `component new` a `--features`
    # flag today; revisit once the wasm-tools fork carries the flag.
    wasm-tools component new --skip-validation \
        runtime/fixtures-p3/target/wasm32-unknown-unknown/release/wasmos_runtime_fixture_p3.wasm \
        -o runtime/fixtures-p3/wasmos_runtime_fixture_p3.component.wasm
    @echo "Phase 5.3 preview3-Value fixture built:"
    @ls -la runtime/fixtures-p3/wasmos_runtime_fixture_p3.component.wasm

# ADR-0015 §Rollout S3 — build the wasmos-chronos-guest wasm
# component. Own workspace under `crates/wasmos-chronos-guest/` (top-
# level `Cargo.toml` excludes it) — a wasm32-wasip2 cdylib. Bare-cargo
# path (not cargo-component) because cargo-component 0.21.1's internal
# wit-bindgen 0.42 rejects the `wasi:cli/environment@0.2.0` import
# this crate advertises through wit-bindgen 0.60. Unlike the
# adapter-wasm-cm recipe, no separate `wasm-tools component new` step
# is needed: the wasm32-wasip2 target ships an adapter that wraps the
# core module into a valid component directly.
build-chronos-guest:
    cd crates/wasmos-chronos-guest && cargo build --target wasm32-wasip2 --release
    @wasm-tools validate crates/wasmos-chronos-guest/target/wasm32-wasip2/release/wasmos_chronos_guest.wasm
    @echo "wasmos-chronos-guest componentized:"
    @ls -la crates/wasmos-chronos-guest/target/wasm32-wasip2/release/wasmos_chronos_guest.wasm

# ADR-0029 §Phase-3a/Phase-3b — full conformance run. Builds the
# Phase 3b fixture first (so the cargo-component checks run
# instead of skipping), then walks the conformance suite against
# both the LTS (v48) and edge wasmtime adapters, then runs the
# differential harness that asserts they agree check-by-check.
# End-state: 43 checks pass on each adapter, differential green.
# Meant for local pre-PR verification + CI integration.
conform-runtime-abstraction: build-runtime-fixture
    cargo test -p wasmos-runtime-wasmtime-v48 --test conformance
    cargo test -p wasmos-runtime-wasmtime-edge --test conformance
    cargo test -p wasmos-runtime-differential

# ADR-0029 Phase 6.11 — WAMR-adapter conformance + cross-runtime
# differential. Opt-in variant of `conform-runtime-abstraction`
# because the WAMR C library build (via `wamrx-sys`) requires
# CMake + a C compiler (`clang` on macOS, `gcc` on Linux); not
# every dev machine has those. When the toolchain IS available
# this recipe validates that the WAMR adapter passes its
# capability-intersection of the conformance suite + that WAMR
# agrees with wasmtime v48 on every check both adapters run
# (55 total; ~20 compared strictly, ~35 inapplicable-to-one-
# side, 0 disagreements as of 2026-08-30).
#
# The default `conform-runtime-abstraction` recipe covers the
# WAMR skeleton (feature-off) by virtue of `-p
# wasmos-runtime-differential` including the skeleton path in
# its own tests. This recipe adds the SDK-on path.
conform-runtime-abstraction-wamr-sdk: build-runtime-fixture
    cargo test -p wasmos-runtime-wamr --features wamr-sdk
    cargo test -p wasmos-runtime-differential --test v48_vs_wamr --features wamr

# ADR-0029 Phase 6.2.d.1 — cross-repo end-to-end validation of the
# wasmos abstraction against a real consumer workload. Builds the
# in-tree dlopen example components + runs ducklink's
# compose_dynlink_dlopen integration test (which drives a guest
# through resolve_by_id → invoke via datalink-dynlink-wasmos + the
# wasmos runtime abstraction).
#
# The dlopen example components were extracted from the sibling
# `webassembly-component-orchestration` repo (WCO) at commit
# 8d2edc2b and now live in-tree at examples/dynlink-{dlopen-guest,
# echo-provider}/ alongside compose-core (crates/compose-core/).
#
# Ducklink is still a sibling repo; skips cleanly if that checkout
# isn't present so the recipe stays composable in
# `just verify-all`-style pipelines.
#
# The primary end-to-end proof that the abstraction serves a real
# consumer flow. Rerun after any wasmos-side abstraction change to
# catch regressions like the Phase 6.2.b.3 rep-recovery bug that
# only surfaced when a real guest exercised the round-trip.
conform-runtime-abstraction-e2e:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ ! -d "$HOME/git/ducklink/crates/ducklink-host" ]; then
        echo "[skip] $HOME/git/ducklink/crates/ducklink-host not present"
        echo "       (sibling repo where the migrated integration test lives)"
        exit 0
    fi
    echo "==> Building in-tree dlopen example components"
    (cd examples/dynlink-dlopen-guest && cargo build --release --target wasm32-wasip2)
    (cd examples/dynlink-echo-provider && cargo build --release --target wasm32-wasip2)
    echo "==> Running ducklink compose_dynlink_dlopen end-to-end (ADR-0029 Phase 6.2.d.1)"
    (cd "$HOME/git/ducklink/crates/ducklink-host" && cargo test --test compose_dynlink_dlopen -- --nocapture)
    echo "==> ADR-0029 end-to-end proof: PASSED"

# Combined: workspace check + local conformance + cross-repo e2e.
# The load-bearing 'is the abstraction still working' recipe.
conform-runtime-abstraction-all: conform-runtime-abstraction conform-runtime-abstraction-e2e
    cargo check --workspace
    @echo "==> All runtime-abstraction verification passed"

# ADR-0029 Phase 6.5.d — runnable girder-shape example. Executable
# demonstration of the composite pattern (shared memory + host fn
# import + direct call), one binary per adapter, byte-for-byte
# identical source. If either fails, the abstraction has a leak the
# conformance suite missed (e.g. a public re-export the internal
# check reaches directly but examples can't).
girder-shape-example:
    @echo "==> girder-shape example on LTS (wasmtime v48)"
    cargo run -p wasmos-runtime-wasmtime-v48 --example girder_shape
    @echo "==> girder-shape example on edge"
    cargo run -p wasmos-runtime-wasmtime-edge --example girder_shape
    @echo "==> girder-shape example: both adapters PASSED"

# ADR-0029 post-6.7.e — runnable consumer quickstart. Mirrors the
# state-of-the-abstraction docs' Consumer quickstart snippet.
# Adapter-free (api crate has zero wasmtime dep) — exercises
# #[host_iface] + WitEnum + WitRecord end-to-end against a stub
# ctx. If the docs snippet drifts from what compiles, this
# recipe regresses.
quickstart-example:
    cargo run -p wasmos-runtime-api --example quickstart

# Build rustdoc for the 7 ADR-0029 runtime crates + fail on any
# broken intra-doc link (workspace lint `broken_intra_doc_links
# = "deny"`, opted-out on api-macros for the wasmos_runtime_api::…
# doc-only references that have no build-time dep). Catches
# doc-link rot on every push. Cheap (~5-15s once the workspace
# is warm).
#
# Runs on the runtime crates only rather than `--workspace`
# because the wider workspace has legacy crates with existing
# rustdoc warnings that would need separate cleanup.
doc:
    cargo doc --no-deps \
        -p wasmos-runtime-api \
        -p wasmos-runtime-api-macros \
        -p wasmos-runtime-conformance \
        -p wasmos-runtime-wasmtime-v48 \
        -p wasmos-runtime-wasmtime-edge \
        -p wasmos-runtime-select \
        -p wasmos-runtime-differential

# `just doc` + open in the local browser. Convenience for
# consumers exploring the API surface locally.
doc-open: doc
    cargo doc --no-deps -p wasmos-runtime-api --open

# Cross-adapter perf harness — runs the conformance suite through
# both adapters (LTS wasmtime v48 + edge) N times, prints
# mean/min/max + LTS-vs-edge delta. Not CI-gated (release builds of
# wasmtime take minutes; runtime is ~10-20s per run × N × 2
# adapters). Manual trigger before merging a change that touches
# marshalling, WitBridge blankets, or the instance / import
# machinery on either adapter. Runs `--release` so numbers are
# representative (a debug build inflates by 5-20x).
#
# Override run count via env: `WASMOS_PERF_RUNS=20 just perf-report`.
# Default 5 is enough for a stable mean; higher N reduces the
# LTS-vs-edge noise floor for tighter comparisons.
#
# Motivating context: Phase 6.9 tvm-wasm recon flagged a potential
# CoreImports vtable-vs-monomorphised perf question on
# `raw_linker.rs`'s 104 func_wrap closures — this recipe is what
# would answer it.
perf-report:
    cargo run --release -p wasmos-runtime-perf --bin perf-report

# Markdown link-check for the runtime-abstraction design docs +
# ADR-0029. Verifies every `[text](path.md)` reference resolves
# to an existing file (anchor part stripped before the test).
# External URLs skipped (network-flaky); reference-style links
# not supported (the runtime-abstraction docs use only inline
# links). Fails-fast on the first broken link.
#
# Prior manual check missed two `../adr/...` links that resolved
# to `docs/design/adr/` (which doesn't exist) instead of
# `docs/adr/` — this recipe catches the class.
doc-md-check:
    scripts/md-link-check.sh \
        docs/design/runtime-abstraction/*.md \
        docs/design/runtime-abstraction/coordination-messages/*.md \
        docs/adr/ADR-0029-*.md

# Pre-publish sanity check for the ADR-0029 §6.3 runtime crates.
# Catches metadata regressions BEFORE the operator runs
# `cargo publish -p <crate>` for real. Two layers:
#
#   1. `cargo package --allow-dirty --no-verify -p wasmos-runtime-api-macros`
#      — the leaf crate has no wasmos path deps, so cargo can build
#      the .crate tarball end-to-end today.
#   2. Metadata scan for the other 5 crates — greps each Cargo.toml
#      for the required publish-ready fields (license, repository,
#      description, keywords, categories, no `publish = false`).
#      A full cargo package on these needs upstream wasmos crates
#      to actually be on crates.io first (path-dep resolution
#      constraint), so the scan is what catches regressions at
#      dev time; the real cargo package runs at publish time
#      per-crate as the operator advances the dep chain.
#
# Runs in seconds; safe to invoke on every PR touching a
# publish-candidate Cargo.toml. Zero network calls in the metadata
# scan; the leaf cargo package hits crates.io index once.
publish-check:
    @echo "==> Layer 1: cargo package on the leaf (api-macros)"
    cargo package --allow-dirty --no-verify -p wasmos-runtime-api-macros
    @echo ""
    @echo "==> Layer 2: publish-metadata scan on the other 5 crates"
    @scripts/publish-metadata-scan.sh \
        runtime/api/Cargo.toml \
        runtime/conformance/Cargo.toml \
        runtime/wasmtime/v48/Cargo.toml \
        runtime/wasmtime/edge/Cargo.toml \
        runtime/selector/Cargo.toml
    @echo ""
    @echo "==> publish-check: all 6 publish-candidate crates PASSED"

# Clean the adapter's build artefacts only (leaves the rest of the
# workspace's target dir alone).
clean-adapter-wasm-cm:
    rm -f {{TARGET_DIR}}/adapter_wasm_cm.wasm
    rm -f {{TARGET_DIR}}/adapter_wasm_cm.component.wasm
    rm -f {{DIST_DIR}}/adapter-wasm-cm.component.wasm
    rm -f {{DIST_DIR}}/adapter-wasm-cm.slots.json

# wasmos-init core-wasm publish — build the ADR-0006 Phase-1
# wasmos-init core module for wasm32, hash it, and drop the pair
# `dist/wasmos-init.wasm` + `dist/wasmos-init.config.json` that the
# delivery layer (ADR-0017 D1-instantiate) consumes. Default features
# only — the opt-in `cm-selector` / `handoff` builds are separate
# artifacts and out of scope for the delivery layer's baseline
# binding. Wraps `scripts/build-wasmos-init.sh`; run that script
# directly for the same result if `just` is not on PATH.
wasmos-init:
    bash scripts/build-wasmos-init.sh

# wasmos-init Wizered variant — build wasmos-init with the opt-in
# `wizer` Cargo feature (adds a nullary `wizer_initialize` export that
# walks Phase 1-4 with a canned no-op config) and pre-execute it with
# Bytecode Alliance's Wizer. The resulting artifact
# `dist/wasmos-init-wizered.wasm` has its linear memory frozen at the
# post-Phase-4 snapshot. Emits a matching `.config.json` sidecar with
# the recomputed blake3 digest so the snapshot-cache extension key
# `wizer:wasmos-init:v1` in wasmos-snapshot-cache can bind to it.
#
# See `docs/design/wasmos-delivery.md` §12.4 for the observed size
# delta on the current tree and the analysis of why the win is
# modest (or negative).
#
# Requires `wizer` on PATH — install with `cargo install wizer`.
wasmos-init-wizered:
    bash scripts/build-wasmos-init-wizered.sh

# Report the on-disk footprint of every shippable WasmOS artifact
# under dist/ and packages/wasmos-shim/dist/, with brotli-compressed
# sizes and per-wasm-section breakdowns. See ADR-0017 D5. Uses the
# `wasmos-size` bin from crates/wasmos-size-report/.
#
# Default brotli quality is 5 (fast). Pass --brotli-quality 11 for
# CDN-accurate numbers on release artifacts.
#
# Pass --json for machine-readable output suitable for CI budget
# checks.
size *ARGS:
    cargo run -q --release -p wasmos-size-report -- --dir dist packages/wasmos-shim/dist {{ARGS}}

# Release-accurate variant of `just size` — brotli quality 11 (what a
# CDN pre-compresses at, per docs/design/wasmos-delivery-hosting.md).
# ~10x slower than the default q5 on multi-MiB artifacts, but the
# numbers here match what a browser actually downloads over
# `Content-Encoding: br`. Use this for release-notes size claims,
# CDN-cost projections, and any external size reporting.
size-release *ARGS:
    cargo run -q --release -p wasmos-size-report -- --dir dist packages/wasmos-shim/dist --brotli-quality 11 {{ARGS}}

# ---------------------------------------------------------------------
# Local CI via nektos/act — mirrors of the `make ci*` targets, kept in
# lockstep so contributors picking either `just` or `make` get the same
# behaviour. See docs/ci-local.md for the full mechanic.
#
# The remote-side minute-burn gate (`if: github.event.repository.private
# != true` on every job in .github/workflows/*.yml) means these `just
# ci*` recipes are the only path that actually executes any CI while
# `tegmentum/wasmos` is private. `.github/act-event.json` fabricates a
# `push` event with `repository.private = false` so the gate evaluates
# to false locally under `act`. When the repo flips public, the same
# workflows run on GitHub-hosted runners with the free public-repo
# allowance, and these recipes remain the local-parity path.
# ---------------------------------------------------------------------

_ACT_EVENT := ".github/act-event.json"
_ACT_ARGS := "--eventpath " + _ACT_EVENT + " --workflows .github/workflows/ci.yml"

# Run every gated ci.yml job under act.
ci:
    act {{_ACT_ARGS}} push

# List what act would run — no jobs actually execute.
ci-list:
    act {{_ACT_ARGS}} push --list

# fmt + clippy only.
ci-fmt:
    act {{_ACT_ARGS}} push -j fmt-clippy

# cargo check (default + no-default-features).
ci-check:
    act {{_ACT_ARGS}} push -j check

# cargo test.
ci-test:
    act {{_ACT_ARGS}} push -j test

# The build-guests matrix (one shard per crate).
ci-build-guests:
    act {{_ACT_ARGS}} push -j build-guests

# scripts/check-prefixes.mjs — direct invocation (no runner needed).
# Use `just ci-prefix-scan-act` if you want the act sandbox.
ci-prefix-scan:
    node scripts/check-prefixes.mjs

ci-prefix-scan-act:
    act {{_ACT_ARGS}} push -j prefix-scan

# e2e-triangle needs credentials for sibling private repos.
ci-triangle:
    act --eventpath {{_ACT_EVENT}} --workflows .github/workflows/e2e-triangle.yml push -j triangle

# Drop act containers + the pinned image to force a clean run.
ci-clean:
    -docker ps -a --filter 'name=act-' -q | xargs -r docker rm -f
    -docker images 'catthehacker/ubuntu' -q | xargs -r docker rmi -f

# Shrink every `dist/*.component.wasm` in place with `wasm-opt -Oz`.
# Binaryen 131 cannot parse the Component Model wrapper directly
# (github.com/WebAssembly/binaryen/issues/6728), so the pipeline
# unbundles each top-level core module, optimizes it, and splices the
# optimized bytes back into the component's WAT before re-encoding.
# See scripts/optimize-vendored-wasm.sh and
# scripts/splice-optimized-wasm-modules.py.
#
# Run this after `just dist-adapter-wasm-cm` or after re-vendoring
# `dist/zerofs-wasm.component.wasm` from its upstream repo. Overwrites
# `dist/*.component.wasm` only when the shrink is at least 5% and the
# result passes `wasm-tools validate`; otherwise leaves the original
# in place. `dist/adapter-wasm-cm.slots.json` is regenerated so any
# funcIdx drift is visible immediately (it should stay stable).
optimize-vendored-wasm:
    bash scripts/optimize-vendored-wasm.sh

# Continuity counter guest — cargo-component build of the WIT counter
# workload in examples/guest-continuity-counter/. Exports
# wasmos:continuity/{safe-point, freeze, restore, counter}; imports
# wasmos:continuity/{types, substrate, kv}. Produces:
#
#   <workspace>/target/wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm
#
# (guest-continuity-counter is a workspace member, so cargo shares the
# workspace-root `target/` — the crate does NOT get its own
# `examples/guest-continuity-counter/target/`.)
#
# Built from inside the crate directory so its .cargo/config.toml —
# which pins wasm32-unknown-unknown to avoid the WASI-preview1 clash
# the sibling guest-demo-* examples all document — takes effect.
#
# `cargo component build` emits a wrapped component, not a core module,
# so `wasm-opt` is NOT run here — binaryen doesn't parse components
# (WebAssembly/binaryen#6728). The `wasm-release` profile alone still
# gets us opt-level=z + fat LTO + panic=abort + strip; the incremental
# `wasm-opt -Oz` shave on top would only be available if we bypassed
# cargo-component and ran `wasm-tools component new` ourselves — same
# path the adapter-wasm-cm recipe above takes.
build-continuity-counter:
    cd examples/guest-continuity-counter && cargo component build --profile wasm-release
    @echo "artefact under \${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm"

# Validate the counter component and print its advertised WIT so drift
# in the exported / imported continuity interfaces is visible in the
# recipe log.
validate-continuity-counter: build-continuity-counter
    @out="${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm"; \
    wasm-tools validate "$out" && wasm-tools component wit "$out" | head -60

# ---------------------------------------------------------------------
# WasmOS node bin — target-agnostic runtime. Nanos is the first
# deployment target (ADR-0019); F-arc container / VM targets slot in
# behind the same bin. See `crates/wasmos-node/README.md` and
# `deploy/nanos/README.md`.
# ---------------------------------------------------------------------

# Build the wasmos-node release ELF. Enables the
# `wasmtime-engine` feature so the Wasmtime-backed RuntimeProvider
# from Phase 11 (`wasmos-runtime-provider`) is available — the
# pinned engine. Also enables `nanos-tpm` so the JSON boot summary
# carries the Phase N3 TPM probe field (see
# `crates/wasmos-node/src/tpm.rs`). Fast rebuild after the
# first pass; the first pass compiles wasmtime and is slow
# (multi-minute) on any host that hasn't built wasmtime yet.
#
# Pass extra features via ARGS, e.g. `just build-node
# --no-default-features` to strip features for a leaner build.
build-node *ARGS:
    cargo build --release -p wasmos-node --features "wasmtime-engine,nanos-tpm" {{ARGS}}
    @echo
    @echo "artefact:"
    @ls -la target/release/wasmos-node

# Cross-build the Nanos node ELF for x86_64 Linux from any host
# (typically an aarch64 macOS dev laptop). Nanos's `pc` platform runs
# x86_64 Linux binaries, so a host-native macOS aarch64 build is not
# consumable by the Nanos loader — the ELF must be an x86_64-linux
# ELF, statically linked against a libc that Nanos's syscall shim
# understands.
#
# Uses cargo-zigbuild + zig 0.16+ to short-circuit the usual C-cross
# toolchain dance. Install:
#     cargo install cargo-zigbuild
#     brew install zig  # or your platform's zig 0.16+ package
#
# Host-selected libc target:
#   - Linux host  → x86_64-unknown-linux-gnu (glibc 2.17 baseline,
#     matches the historical Nanos operator workflow).
#   - macOS host  → x86_64-unknown-linux-musl. Ops's glibc cross-build
#     env is fetched at build time from
#     storage.googleapis.com/nanos-build-envs, which currently returns
#     403 for macOS clients (the bucket appears retired). Musl-static
#     PIE builds via zigbuild + the messense/macos-cross-toolchains
#     musl compiler (install: `brew tap messense/macos-cross-toolchains
#     && brew install FiloSottile/musl-cross/musl-cross`) work
#     end-to-end without the ops env dependency.
#
# The sibling recipe `build-node-x86_64-musl` builds the musl
# target explicitly regardless of host — use it in CI when you want a
# host-independent artefact.
build-node-x86_64-linux *ARGS:
    #!/usr/bin/env bash
    set -euo pipefail
    case "$(uname -s)" in
        Darwin)
            echo "note: macOS host detected — targeting musl (see recipe comment for rationale)." >&2
            rustup target add x86_64-unknown-linux-musl 2>/dev/null || true
            cargo zigbuild --release --target x86_64-unknown-linux-musl \
                -p wasmos-node --features "wasmtime-engine,nanos-tpm" {{ARGS}}
            echo
            echo "artefact:"
            ls -la target/x86_64-unknown-linux-musl/release/wasmos-node
            ;;
        *)
            rustup target add x86_64-unknown-linux-gnu 2>/dev/null || true
            cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.17 \
                -p wasmos-node --features "wasmtime-engine,nanos-tpm" {{ARGS}}
            echo
            echo "artefact:"
            ls -la target/x86_64-unknown-linux-gnu/release/wasmos-node
            ;;
    esac

# Explicit musl cross-build — always targets x86_64-unknown-linux-musl
# regardless of host. Prefer this recipe on macOS (where the glibc
# cross-env download from storage.googleapis.com/nanos-build-envs
# currently returns 403) and in CI when you want a host-independent
# artefact. Static-PIE musl ELFs run under Nanos's pc platform without
# an interpreter dependency.
#
# Install prerequisites:
#     cargo install cargo-zigbuild
#     brew install zig
#     brew tap messense/macos-cross-toolchains
#     brew install FiloSottile/musl-cross/musl-cross
build-node-x86_64-musl *ARGS:
    rustup target add x86_64-unknown-linux-musl 2>/dev/null || true
    cargo zigbuild --release --target x86_64-unknown-linux-musl \
        -p wasmos-node --features "wasmtime-engine,nanos-tpm" {{ARGS}}
    @echo
    @echo "artefact:"
    @ls -la target/x86_64-unknown-linux-musl/release/wasmos-node

# Build the ELF, build the Nanos disk image via `ops`, and launch it
# under QEMU (no TPM at N1 — TPM support lands in Phase N2 kernel
# work + Phase N3 wasmos-security provider row). This recipe is
# Nanos-target-specific (hence the qualifier) even though `build-node`
# is generic; the wasmos-node ELF here is dropped into a Nanos disk
# image and booted under QEMU. Fails with a pointer to
# https://ops.city/getting-started if `ops` isn't installed.
dev-node-nanos: build-node
    @if ! command -v ops >/dev/null 2>&1; then \
        echo "error: \`ops\` is not on PATH." >&2; \
        echo "" >&2; \
        echo "wasmos-node ships as a Nanos ELF; Ops is Nanos's" >&2; \
        echo "disk-image builder. Install with:" >&2; \
        echo "" >&2; \
        echo "    curl https://ops.city/get.sh -sSfL | sh" >&2; \
        echo "" >&2; \
        echo "Getting-started: https://ops.city/getting-started" >&2; \
        exit 2; \
    fi
    bash deploy/nanos/scripts/qemu-launch.sh

# ADR-0019 Phase N3 — `wasmos-platform-nanos` compile check.
# The Nanos-side kernel integration (Phase N2, tegmentum/nanos fork)
# has not landed yet, so the syscall wrappers report
# `TpmSyscallError::NotSupported` on every non-Nanos host. This recipe
# is the wasmos-side smoke test that the crate composes cleanly against
# `wasmos-security` + `wasmos-capability`; the end-to-end validation
# (`just dev-node-nanos --with-tpm` → randoms + signatures via
# `crypto.*` from a swtpm-backed CRB device) blocks on the Phase N2
# kernel work.
check-nanos-platform:
    cargo check -p wasmos-platform-nanos

# compose-dynlink adapter compose-verify smoke — proves the wac plug
# graph closes cleanly, guest + adapter → composed .wasm with
# expected residual imports and preserved run() export. Does NOT
# execute the composed .wasm end-to-end; see
# tests/e2e-compose-dynlink/README.md §Follow-ons for the two runtime-
# harness paths that would close that loop.
verify-compose-dynlink-adapter:
    bash tests/e2e-compose-dynlink/verify-compose.sh
