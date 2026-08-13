//! ADR-0026 Wall 8 Layer 3 regression (2026-08-13).
//!
//! Companion to `tesseract_recursion_repro.rs` — same shape of bug
//! (cross-scope alias-chase producing a cyclic-looking type graph),
//! same mint-synthetic remedy, different walker.  The tesseract fix
//! (commit `7000309`) closed the marshal-side `flatten_vt` walker;
//! this fix closes the synthesis-time `type_needs_memory` walker on
//! the `resolve_canon_opts` → `func_signature_needs_memory` path.
//!
//! # Failing shape
//!
//! `~/git/girder/fixtures/echo-actor/target/wasm32-unknown-unknown/release/echo_actor.wasm`,
//! a `cargo component build`-produced Component targeting girder's
//! `wit/actor.wit` interface-export shape.  Wire shape (see
//! `wasm-tools print`):
//!
//! ```text
//! (component $echo-actor
//!   (type (;0;) (instance
//!     ; ...record incarnation-id, actor-ref, message, actor-error...
//!   ))
//!   (import "girder:actor/types@0.1.0" (instance (;0;) (type 0)))
//!   ; ...outer's `girder:actor/turn@0.1.0` interface export, whose
//!   ; nested sub-component takes a canon-lift for `handle(msg: message)`
//!   ; where `message` is aliased through the outer types instance...
//!   (component (;0;) (import "import-type-message" ...))
//!   (instance (;1;) (instantiate 0
//!     (with "import-func-handle" (func 1))
//!     (with "import-type-message" (type 13))  ; alias-projected
//!     ...))
//!   (export "girder:actor/turn@0.1.0" (instance 1)))
//! ```
//!
//! No actual recursion in the source WIT — the `message` record is a
//! plain aggregate.  But the compiled component's inner `handle` canon
//! lift signature references `message` through an
//! `Alias::InstanceExport` projection into the enclosing world's
//! `girder:actor/types@0.1.0` import instance.  Before the fix:
//!
//! - The nested-component instantiate flow at
//!   `instantiate_with_ref_imports` called `resolve_canon_opts` on the
//!   inner `handle` canon lift,
//! - which called `func_signature_needs_memory` on `handle`'s param
//!   type,
//! - which called `type_needs_memory` on the `message` record body,
//! - which called `resolve_type_def_through_aliases` to chase the
//!   `Alias::InstanceExport { sort: Type, .. }` slot,
//! - which called `project_instance_body_type_export` — the un-inlined
//!   variant — that returned the raw source-instance-local body,
//! - and the walker chased its inner `ValType::Ref(source_local_N)`
//!   against the outer `types_by_idx` where slot `N` was an unrelated
//!   type on the current walk stack, tripping
//!   `Unsupported("recursive value type at TypeIdx(N) — ...")` as a
//!   same-scope `(Aliased, N)` collision.
//! - The captured error travelled into `local_err` on the outer's
//!   `handle` re-export binding, and surfaced at `call_export` time
//!   through the Wall 11 dispatch path (`lib.rs:~16154`) as an
//!   `Unsupported("... resolve_canon_opts diagnostic: recursive value
//!   type ...")` diagnostic.
//!
//! # Fix
//!
//! `resolve_type_def_through_aliases`'s `Alias::InstanceExport` arm
//! now routes through `project_instance_body_type_export_inlined`,
//! which rewrites every source-local Ref into either an outer-scope
//! Ref, a Prim leaf, or a fresh synthetic Ref minted into
//! `Component::synthetic_type_store` (ADR-0026 F.6).  Synthetic
//! ordinals carry the high-bit marker so they never collide with
//! wire-parsed indices — the walker sees fresh, non-colliding Refs
//! and terminates.  A synthetic-dispatch check at the top of
//! `resolve_type_def_through_aliases` lets the walker chase the
//! minted Ref back to its stored body.
//!
//! # Test posture
//!
//! Two-stage assertion:
//!
//! 1. Load the girder-produced `echo_actor.wasm` and drive
//!    `instantiate_with_imports` with a `HostCallback` stub for the
//!    `girder:actor/types@0.1.0` instance import.  Pre-fix the
//!    instantiate itself doesn't fail — the recursion diagnostic is
//!    swallowed into `local_err` on the nested component's canon-lift
//!    arg wiring, not propagated out.
//! 2. Call `call_export('girder:actor/turn@0.1.0#handle', ...)` on
//!    the resulting instance.  Pre-fix this surfaces the swallowed
//!    diagnostic through the Wall 11 dispatch as
//!    `Unsupported("...recursive value type...")`.  Post-fix the walk
//!    succeeded, `local_err` is `None`, and the call either succeeds
//!    or fails on a downstream milestone gap unrelated to Wall 8.
//!
//! The girder fixture is committed under
//! `crates/wasmcm-runtime/tests/fixtures/girder_echo_actor.wasm` so
//! the test is self-contained; the regenerate source is
//! `~/git/girder/fixtures/echo-actor/`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_runtime::{
    HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime, RuntimeError,
};

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/girder_echo_actor.wasm")
}

/// Regression: `resolve_canon_opts` on a component whose export
/// signature references types projected through an
/// `Alias::InstanceExport { sort: Type }` chain (girder:actor/types
/// `message` record shape) must NOT surface
/// `Unsupported("recursive value type at TypeIdx(N) ...")`, either
/// at instantiate time (direct propagation) OR at call_export time
/// (swallowed-then-relayed via Wall 11's `local_err`).
///
/// Before ADR-0026 Wall 8 Layer 3: the alias-chase resolver
/// (`resolve_type_def_through_aliases`) returned a TypeDef whose
/// inner Refs looped through the source-instance-local index space,
/// numerically colliding with unrelated outer slots on the walker's
/// stack; the `type_needs_memory` cycle guard tripped as a same-
/// scope `(Aliased, N)` re-entry inside a single descent chain.
///
/// After the fix: the resolver routes `Alias::InstanceExport`
/// through the Ref-rewriting inliner
/// (`project_instance_body_type_export_inlined`), which lifts
/// aggregate source-local Refs into
/// `Component::synthetic_type_store` (ADR-0026 F.6) and rewrites
/// referring Refs to synthetic ordinals.  The walker sees fresh,
/// non-colliding indices and terminates cleanly.
#[test]
fn girder_actor_message_record_resolves_canon_opts() {
    let path = fixture_path();
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("read girder echo fixture at {}: {e}", path.display()));

    let component = wasmcm_parser::parse(&bytes).expect("component parses cleanly");
    let component = Arc::new(component);

    // Sanity: this is the girder-echo shape (an instance import of
    // `girder:actor/types@0.1.0` at minimum).  If this ever fires we
    // regenerated the fixture from a different WIT.
    let has_actor_types_import = component
        .imports
        .iter()
        .any(|i| i.name.name.as_ref().contains("girder:actor/types"));
    assert!(
        has_actor_types_import,
        "girder-echo fixture must import girder:actor/types instance — regenerate if regressed"
    );

    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);

    // Wire a HostCallback stub for the types instance import.  The
    // `types` interface exports only types (no funcs) so a zero-func
    // stub is sufficient to satisfy the import wiring; the trap
    // dispatch would only ever be called if the guest attempted a
    // canon-lower we don't wire, which the actor doesn't.
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    let trap_dispatch: HostCallbackDispatch = Arc::new(|_func_idx, _args| {
        Err(RuntimeError::Unsupported(
            "girder-echo repro stub dispatcher — should not be invoked".into(),
        ))
    });
    imports.insert(
        "girder:actor/types@0.1.0".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 0,
            dispatch: trap_dispatch,
            memory: None,
        },
    );

    // Stage 1: instantiate.  Assert no recursion diagnostic surfaces
    // directly.  Pre-fix the instantiate itself did not fail — the
    // walker's error was captured into `local_err` on the nested
    // canon-lift wiring — so `Ok(inst)` is the expected pre-fix and
    // post-fix path.
    let inst_result = rt.instantiate_with_imports(component, imports);
    let mut inst = match inst_result {
        Ok(inst) => inst,
        Err(RuntimeError::Unsupported(msg)) => {
            assert!(
                !msg.contains("recursive value type"),
                "REGRESSION (instantiate): alias-chase resolver produced a cyclic type graph — {msg}"
            );
            // Any other Unsupported diagnostic is fine — the scope
            // of THIS assertion is the cycle guard.  We can't proceed
            // to Stage 2 without an instance, so we return.
            eprintln!(
                "instantiate refused with non-recursion Unsupported (acceptable): {msg}"
            );
            return;
        }
        Err(other) => {
            eprintln!(
                "instantiate refused with non-Unsupported error (acceptable): {other:?}"
            );
            return;
        }
    };

    // Stage 2: call_export('girder:actor/turn@0.1.0#handle', &[]).
    // Pre-fix this surfaces the swallowed diagnostic through the
    // Wall 11 dispatch path (`lib.rs:~16154`).  Post-fix the walker
    // cleared, `local_err` is `None`, and the call either succeeds
    // (unlikely — the actor expects real args) or fails on a
    // downstream milestone gap unrelated to Wall 8 (missing arg,
    // arity mismatch, memory-mode dispatch not yet reached, etc.).
    //
    // The empty args slice will trigger a downstream error family
    // (arity mismatch or missing-args) that is NOT the recursion
    // diagnostic — that's exactly what we want to assert against.
    // `girder:actor/turn@0.1.0` is exported as an instance (see the
    // `wasm-tools print` shape in the docstring); the runtime's
    // `call_export` splits `<instance-export-name>#<inner>` and
    // routes to the nested instance's own binding table.
    let export_name = "girder:actor/turn@0.1.0#handle";
    let call_result = inst.call_export(rt.engine_mut(), export_name, &[]);
    match call_result {
        Ok(_) => {
            // Unexpected success on empty args — the fix still holds;
            // the test's target is the diagnostic, not the call.
        }
        Err(RuntimeError::Unsupported(msg)) => {
            assert!(
                !msg.contains("recursive value type"),
                "REGRESSION (call_export): swallowed alias-chase diagnostic \
                 surfaced through Wall 11 dispatch — {msg}"
            );
            // Any other Unsupported diagnostic is acceptable — scope
            // of the test is the cycle guard.
            eprintln!(
                "call_export refused with non-recursion Unsupported (acceptable): {msg}"
            );
        }
        Err(other) => {
            eprintln!(
                "call_export refused with non-Unsupported error (acceptable): {other:?}"
            );
        }
    }
}
