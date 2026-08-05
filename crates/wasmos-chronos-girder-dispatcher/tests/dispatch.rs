//! Smoke test for [`GirderActorTargetDispatcher`] — ADR-0015 §Rollout
//! S5 follow-up (a).
//!
//! Two sub-tests exercise the two contract branches:
//!
//! 1. `echo_round_trip_via_slot` — spawn a real girder `echo-actor`
//!    component in a live [`Runtime`], install our dispatcher into a
//!    Chronos [`ActorTargetDispatcherSlot`], invoke through the slot,
//!    assert the returned [`ProcedureResult`] carries the echoed
//!    payload byte-for-byte. This is the "real girder-backed dispatch"
//!    end of the contract: the trait, the slot, and the mapping layer
//!    all wired together, not a mock.
//!
//! 2. `no_such_actor_maps_to_stable_operator_code` — same runtime, but
//!    target an actor name that was never spawned. Assert the returned
//!    [`ExecutionError`] carries the stable `chronos.actor /
//!    actor-not-found` grep-target with `retryable: false`. Sibling of
//!    the null-dispatcher test in `wasmos-chronos::dispatcher::tests`,
//!    but exercising the real girder mapping path instead of the null
//!    default.
//!
//! # Fixture build
//!
//! Both sub-tests share one girder `Runtime` (girder pins are opaque
//! to us; the runtime is cheap to construct and single-node) and one
//! `echo-actor` fixture build. `ensure_echo_fixture()` invokes
//! `cargo component build` against the sibling girder checkout's
//! `fixtures/echo-actor/Cargo.toml`. Same pattern girder's own
//! `crates/girder-runtime/tests/integration.rs` uses; incremental
//! rebuilds are near-instant. Requires `cargo-component` to be
//! installed on the test host (`cargo install cargo-component`) —
//! without it the test panics with a message pointing at that
//! prerequisite rather than silently failing.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use girder_core::{
    ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec,
};
use girder_runtime::Runtime;

use wasmos_chronos::dispatcher::{
    new_actor_target_dispatcher_slot, NullActorTargetDispatcher,
};
use wasmos_chronos::types::{ActorTarget, ArgumentEncoding, PlacementPolicy};
use wasmos_sql_types::procedures::{InvocationContext, ProcedureResult};

use wasmos_chronos_girder_dispatcher::{
    girder_actor_dispatcher, CHRONOS_ACTOR_DOMAIN, CODE_ACTOR_NOT_FOUND,
};

// ---------------------------------------------------------------------
// Fixture harness — mirrors girder's `ensure_fixtures()` shape.
// ---------------------------------------------------------------------

/// Absolute path to the sibling girder checkout. Every wasmos crate
/// that reaches into girder resolves it relative to `~/git/`, matching
/// the sibling-clone convention already in use for `~/git/sqlink/`.
fn girder_root() -> PathBuf {
    // CARGO_MANIFEST_DIR = <wasmos>/crates/wasmos-chronos-girder-dispatcher
    // → parent of wasmos = ../../..  → sibling girder is ../../../girder
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../girder")
        .canonicalize();
    match path {
        Ok(p) => p,
        Err(e) => panic!(
            "sibling girder checkout not found at ~/git/girder: {e}. \
             This test requires girder to be checked out next to wasmos. \
             See crates/wasmos-chronos-girder-dispatcher/README.md."
        ),
    }
}

fn echo_actor_wasm_path() -> PathBuf {
    girder_root()
        .join("fixtures/echo-actor/target/wasm32-unknown-unknown/debug/echo_actor.wasm")
}

/// Build the girder `echo-actor` fixture once per test process.
///
/// Panics with an actionable message if `cargo-component` is missing
/// or the build fails. Not `#[ignore]`d — every ADR-0015 smoke run
/// must exercise the real girder path.
fn ensure_echo_fixture() {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| {
        let manifest =
            girder_root().join("fixtures/echo-actor/Cargo.toml");
        assert!(
            manifest.exists(),
            "girder fixture manifest missing: {manifest:?}. \
             Expected the sibling girder checkout at ~/git/girder to \
             include fixtures/echo-actor/Cargo.toml."
        );
        let status = Command::new("cargo")
            .args([
                "component",
                "build",
                "--manifest-path",
                manifest.to_str().expect("utf-8 fixture path"),
                "--target",
                "wasm32-unknown-unknown",
            ])
            .status()
            .unwrap_or_else(|e| {
                panic!(
                    "failed to spawn `cargo component build` for the \
                     girder echo-actor fixture: {e}. Install cargo-\
                     component with `cargo install cargo-component`."
                )
            });
        assert!(
            status.success(),
            "`cargo component build` failed for the girder echo-actor \
             fixture ({status})"
        );
        let out = echo_actor_wasm_path();
        assert!(
            out.exists(),
            "echo-actor wasm not produced at {out:?} after successful \
             build — girder's target/ layout may have changed."
        );
    });
}

// ---------------------------------------------------------------------
// Shared harness — one Runtime + one spawned echo-actor, reused across
// sub-tests to avoid rebuilding the fixture between them.
// ---------------------------------------------------------------------

fn echo_spec(name: &str) -> SpawnSpec {
    SpawnSpec {
        module: ModuleRef::Path(
            echo_actor_wasm_path()
                .to_string_lossy()
                .into_owned(),
        ),
        name: ActorName::new(name),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: vec![],
        budgets: Budgets::default(),
        capability_grants: vec![],
        capability_mode: None,
    }
}

fn actor_target(actor: &str, payload: &[u8]) -> ActorTarget {
    ActorTarget {
        actor: actor.into(),
        message_type: "echo".into(),
        payload: payload.to_vec(),
        argument_encoding: ArgumentEncoding::Json,
    }
}

// ---------------------------------------------------------------------
// Sub-test 1: real end-to-end dispatch through the slot.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn echo_round_trip_via_slot() {
    ensure_echo_fixture();

    // One Runtime, one echo-actor spawn — same shape girder's own M0
    // round-trip test uses (see girder/crates/girder-runtime/tests/
    // integration.rs::m0_round_trip_and_missing_actor).
    let runtime = Arc::new(Runtime::new().expect("girder Runtime::new"));
    runtime
        .spawn(echo_spec("chronos-echo"))
        .expect("spawn echo-actor");

    // Install our dispatcher into a Chronos slot — the third shape
    // from docs/design/chronos-actor-targets.md "Installation" §3
    // ("Direct swap against the slot"). Least ceremony for a smoke:
    // no full Dispatcher / store / clock / occurrence harness.
    let slot = new_actor_target_dispatcher_slot(Arc::new(NullActorTargetDispatcher));
    {
        let mut inner = slot.lock().unwrap();
        *inner = girder_actor_dispatcher(runtime.clone());
    }

    let target = actor_target("chronos-echo", b"hello girder");
    let ctx = InvocationContext::default();
    let policy = PlacementPolicy::default();

    // Dispatch through the installed slot — mirrors what the real
    // `Dispatcher::invoke_target` does for `InvocationTarget::Actor`:
    // clone the trait object out of the slot, call `dispatch`.
    //
    // `block_in_place` because our impl uses `Handle::block_on`
    // internally (girder is async); the outer harness is a
    // multi-thread tokio worker.
    let dispatcher_arc = { slot.lock().unwrap().clone() };
    let result =
        tokio::task::block_in_place(|| dispatcher_arc.dispatch(&target, &ctx, &policy));

    let procedure_result = result.expect("dispatch should succeed");
    match procedure_result {
        ProcedureResult::Rows(rows) => {
            assert_eq!(rows.len(), 1, "expected single-cell reply row");
            match &rows[0] {
                wasmos_sql_types::Value::Bytes(reply) => {
                    assert_eq!(
                        reply, b"hello girder",
                        "echo-actor must round-trip the payload byte-for-byte"
                    );
                }
                other => panic!(
                    "expected reply as Value::Bytes; got {other:?}"
                ),
            }
        }
        other => panic!(
            "expected ProcedureResult::Rows carrying the reply bytes; got \
             {other:?}"
        ),
    }
}

// ---------------------------------------------------------------------
// Sub-test 2: NoSuchActor mapping — the operator grep contract.
// ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn no_such_actor_maps_to_stable_operator_code() {
    ensure_echo_fixture();

    // Fresh Runtime with NO actor spawned; any call must resolve to
    // girder's `CallError::NoSuchActor` and our bridge must map that
    // to `chronos.actor / actor-not-found`, retryable = false.
    let runtime = Arc::new(Runtime::new().expect("girder Runtime::new"));
    let dispatcher = girder_actor_dispatcher(runtime);

    // Sanity-check the trait plumbs through a shared slot too — same
    // shape a Chronos `Dispatcher` uses. Using a `Mutex` because the
    // slot API expects that concrete shape.
    let slot = Arc::new(Mutex::new(dispatcher));
    let dispatcher_arc = { slot.lock().unwrap().clone() };

    let target = actor_target("nobody-home", b"anyone?");
    let ctx = InvocationContext::default();
    let policy = PlacementPolicy::default();

    let err = tokio::task::block_in_place(|| dispatcher_arc.dispatch(&target, &ctx, &policy))
        .expect_err("dispatch to a non-existent actor must fail");

    assert_eq!(
        err.domain, CHRONOS_ACTOR_DOMAIN,
        "domain must be the stable operator grep-target"
    );
    assert_eq!(
        err.code, CODE_ACTOR_NOT_FOUND,
        "code must be the stable NoSuchActor mapping",
    );
    assert!(
        !err.retryable,
        "actor-not-found is not transient — retrying won't help; \
         the actor either was never spawned or its name is wrong"
    );
    assert!(
        err.retry_after.is_none(),
        "non-retryable errors must not carry a retry-after hint"
    );

    // `details[]` must carry the operator-triage pair the null default
    // also uses, so tooling grepping either dispatcher's output sees
    // the same shape.
    let has_actor = err
        .details
        .iter()
        .any(|kv| kv.key == "actor" && kv.value == "nobody-home");
    let has_msg_type = err
        .details
        .iter()
        .any(|kv| kv.key == "message-type" && kv.value == "echo");
    assert!(has_actor, "details[] must carry 'actor' entry");
    assert!(has_msg_type, "details[] must carry 'message-type' entry");
}
