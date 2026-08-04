//! Tests for `StateBuilder` defaults + build behaviors.
//!
//! These don't spin up wasmtime -- they just verify that the constructed
//! `HostState<O>` carries the fields the builder set (observer wired,
//! store present).

use std::sync::Arc;

use object_store::memory::InMemory;
use object_store::ObjectStore;

use super::state::StateBuilder;
use super::stats::{AtomicStatsObserver, NoopObserver};

fn dummy_store() -> Arc<dyn ObjectStore> {
    Arc::new(InMemory::new())
}

#[test]
fn build_default_uses_noop_observer() {
    let state = StateBuilder::new().build(dummy_store());
    // `state.observer` is `Arc<NoopObserver>` here by type inference from
    // `StateBuilder::build`. We can't compare Arc identity without a marker,
    // but we can assert the type via a hint parameter:
    let _typed: &super::state::HostState<NoopObserver> = &state;
}

#[test]
fn build_with_takes_a_caller_provided_observer() {
    let obs = Arc::new(AtomicStatsObserver::new());
    let state = StateBuilder::new().build_with(dummy_store(), obs.clone());
    // Both Arcs should point at the same allocation.
    assert!(Arc::ptr_eq(&state.observer, &obs));
}

#[test]
fn builder_default_omits_stdin_env_argv() {
    // We can't observe WasiCtx internals directly without wasmtime types,
    // but we can assert that build() succeeds with defaults -- the builder
    // isn't supposed to require stdin/env/argv.
    let _ = StateBuilder::default().build(dummy_store());
}

#[test]
fn builder_accepts_argv_and_toggles() {
    // No observable failure means the builder accepts the calls. The
    // effect on WasiCtx is exercised by the stdfs runner smoke test.
    let _ = StateBuilder::new()
        .inherit_stdin(true)
        .inherit_env(true)
        .args(&["prog", "arg1", "arg2"])
        .build(dummy_store());
}
