//! End-to-end proof that `wasmos-crdt-host` works as a real
//! wasmtime embedder — **wasip3 wiring**.
//!
//! # Status: scaffolding + `#[ignore]d` runtime
//!
//! The linker path this file exercises — wiring
//! `wasmtime_wasi::p3::add_to_linker` alongside the host CRDT
//! bindings against the same `TestState` the wasip2 sibling uses —
//! compiles today, because wasmtime 47.0.3 ships a `p3` module
//! behind its `p3` feature and the `WasiView` trait is shared
//! across p2 and p3. What does **not** exist today is the guest
//! artefact this test would drive:
//!
//! * `rustup target list | grep wasm32-wasip` returns only
//!   `wasm32-wasip1` and `wasm32-wasip2`. No `wasm32-wasip3` rustc
//!   target exists yet.
//! * `cargo-component` 0.21.1 defaults to `wasm32-wasip1` and only
//!   knows about `wasm32-wasip2` when passed `--target` explicitly.
//!   It has no `--target wasm32-wasip3` shape today because rustc
//!   has nothing to point it at, and it has no wasip3-adapter path
//!   that would let a `wasm32-unknown-unknown` build emit
//!   `wasi:*/0.3` imports.
//! * `wasmtime_wasi::p3` itself is marked *"experimental, unstable
//!   and incomplete"* by upstream; it is on a separate feature
//!   axis (`p3`) that also requires wasmtime's own
//!   `component-model-async` + `component-model-bytes` features.
//!
//! When either a `wasm32-wasip3` rustc target or a wit-bindgen
//! wasip3 adapter is available, the flip is a one-line change: the
//! `#[ignore]` attribute comes off the test below, `load_guest_wasm`
//! (still to be written) points at the wasip3-flavoured .wasm, and
//! `linker.instantiate_async` runs it. Every other piece of the
//! wiring — the store data shape, the `WasiView` impl, the
//! projection into `HostCrdt` — is unchanged from the wasip2 test
//! and is exercised here at compile time so the future flip is
//! purely an artefact-availability change.
//!
//! # What the compilation check locks
//!
//! The `build_linker` free function below actually wires
//! `wasmtime_wasi::p3::add_to_linker` into a real `Linker<TestState>`.
//! Compiling this file (which happens on every
//! `cargo test --workspace --all-features`) proves:
//!
//! * The `wasmtime-wasi/p3` feature composes with the host's
//!   `wasmtime = "47"` dependency without a `default-features = false`
//!   pin conflict.
//! * `WasiView` is the correct projector for p3 just as it is for
//!   p2 — same trait, same view type.
//! * The bindgen-emitted `bindings::CrdtConsumer::add_to_linker` is
//!   agnostic to which WASI ABI sits alongside it on the linker.
//!
//! The runtime side stays `#[ignore]d` until the guest half exists.

#![cfg(feature = "guest-wasip3")]

use std::sync::Arc;

use wasmos_crdt_host::{bindings, HostCrdt, HostCrdtData};
use wasmos_crdt_loro_provider::LoroProvider;
use wasmos_crdt_registry::{CrdtRegistry, RankHint};
use wasmtime::component::{Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

/// Same shape as the wasip2 test's store data. The p3 linker
/// projects `WasiView` exactly like p2 does — the wasmtime_wasi
/// crate re-exports one `WasiView` trait shared across both
/// versions, and each `add_to_linker` reaches through it via the
/// per-interface `WasiCliView` / `WasiClocksView` / … blanket impls.
struct TestState {
    host: HostCrdt,
    wasi_ctx: WasiCtx,
    wasi_table: ResourceTable,
}

impl WasiView for TestState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi_ctx,
            table: &mut self.wasi_table,
        }
    }
}

/// Engine tuned for wasip3's async-native ABI. `wasm_component_model`
/// stays on for parity with the sync path; `wasm_component_model_async`
/// flips on the p3-required stream / future / error-context types
/// that the p3 linker's canonical-ABI lowerings depend on.
fn engine() -> Engine {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    cfg.wasm_component_model_async(true);
    Engine::new(&cfg).expect("engine with component-model-async enabled")
}

/// Registry matches the wasip2 test's shape so the two flows exercise
/// the same provider surface. When the guest artefact lands, the two
/// tests can share fixture code by extracting this into a common
/// helper module.
fn registry_with_loro() -> Arc<CrdtRegistry> {
    let mut reg = CrdtRegistry::new();
    reg.register(Arc::new(LoroProvider::new()), RankHint::Prefer);
    Arc::new(reg)
}

/// Wire the host CRDT interfaces + wasip3 WASI into a linker. Compiles
/// today; runtime path exercised once a wasip3 guest is available.
fn build_linker(engine: &Engine) -> Linker<TestState> {
    let mut linker: Linker<TestState> = Linker::new(engine);
    bindings::CrdtConsumer::add_to_linker::<TestState, HostCrdtData>(&mut linker, |s| &mut s.host)
        .expect("wire wasmos:crdt interfaces");
    wasmtime_wasi::p3::add_to_linker(&mut linker).expect("wire wasi p3");
    linker
}

/// Store construction mirrors the wasip2 test — same three fields,
/// same defaults. Exists here so the compiler exercises the full
/// `Store<TestState>` path with the p3 linker feature turned on.
fn build_store(engine: &Engine) -> Store<TestState> {
    let state = TestState {
        host: HostCrdt::new(registry_with_loro()),
        wasi_ctx: WasiCtxBuilder::new().build(),
        wasi_table: ResourceTable::new(),
    };
    Store::new(engine, state)
}

/// Scaffolded wasip3 round-trip. Ignored until a wasip3 guest .wasm
/// exists — see the module doc for what's blocking. The body
/// references `engine()` / `build_linker` / `build_store` so a future
/// tooling flip finds the wiring already in place; today it panics
/// (behind the ignore) so a misfire on the ignore attribute cannot
/// pass silently.
#[test]
#[ignore = "wasip3 guest tooling not yet available: no wasm32-wasip3 rustc target and cargo-component 0.21.1 has no wasip3 build path. See module doc for the block."]
fn guest_p3_opens_writes_reads_and_returns_summary() {
    let engine = engine();
    let _linker = build_linker(&engine);
    let _store = build_store(&engine);
    // A wasip3 guest .wasm would be loaded and instantiated_async
    // here; the module doc lists the two tooling gaps that keep this
    // scaffolded rather than executed.
    panic!(
        "wasip3 guest artefact not available: this test should be filtered out by the #[ignore] attribute above"
    );
}
