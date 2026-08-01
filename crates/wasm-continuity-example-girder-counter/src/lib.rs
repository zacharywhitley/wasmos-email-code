//! Reference continuity-capable Girder actor.
//!
//! # World shape
//!
//! Targets the `wasm-continuity:actor/actor-with-counter` world, which
//! implements **two** contracts:
//!
//! * The Girder `turn-actor` shim — top-level `init(list<u8>)` and
//!   `handle(message)` exports. `girder-runtime::Runtime::spawn`
//!   instantiates every component through `bind::TurnActor::instantiate_async`
//!   (`girder-wasmtime/src/lib.rs:933`), which requires these two exports.
//!   `Runtime::call(name, message_type, payload)` routes to `handle(msg)`
//!   with `msg.message-type = message_type` — dispatch on `message-type` is
//!   the actor's job, done in the wasm-only `Component`'s `handle` impl
//!   below.
//! * The direct-call `wasm-continuity:actor/{lifecycle, counter}`
//!   interfaces — kept alongside so the same guest can also be driven by a
//!   substrate that calls the WIT exports by name.
//!
//! `init(bytes)` seeds initial state: empty bytes → fresh `CounterState`;
//! non-empty → `lifecycle::restore(bytes)` (this is how the continuity
//! envelope rides across `SpawnSpec::init_args` into the destination
//! incarnation).
//!
//! # Reply encoding
//!
//! `handle`'s reply `list<u8>` carries the direct export's return value:
//!
//! | message-type                                       | reply bytes                            |
//! |----------------------------------------------------|----------------------------------------|
//! | `wasm-continuity:actor/lifecycle.freeze`           | serialized state (guest-opaque)        |
//! | `wasm-continuity:actor/lifecycle.thaw`             | `[]`                                   |
//! | `wasm-continuity:actor/lifecycle.restore`          | `[]` on success                        |
//! | `wasm-continuity:actor/lifecycle.at-safe-point`    | `[0]` or `[1]` (bool as one byte)      |
//! | `wasm-continuity:actor/counter.increment`          | `[]`                                   |
//! | `wasm-continuity:actor/counter.get`                | `u64::to_le_bytes` (8 little-endian B) |
//!
//! Little-endian for `counter.get` matches the Component-Model canonical
//! ABI and the pre-existing decoder in
//! `wasm-continuity-girder/tests/e2e_relocation.rs::decode_counter_get`.
//!
//! # Build gate
//!
//! The wit-bindgen surface lives inside a `#[cfg(target_family = "wasm")]
//! mod component { ... }` gate so `cargo build --workspace` on macOS /
//! Linux produces an empty native cdylib rather than trying to link
//! component-model imports that only exist on the wasm32 target. Mirrors
//! `wasmos/examples/guest-continuity-counter/src/lib.rs`.
//!
//! `unsafe` is only permitted inside `mod component` — wit-bindgen's
//! generated `bindings.rs` uses `unsafe extern "C"` shims for every export
//! it wires up. The native surface (`domain`, `tests`) is
//! `#![forbid(unsafe_code)]`.

#![cfg_attr(not(target_family = "wasm"), forbid(unsafe_code))]

pub mod domain;

// Everything below only exists on the wasm target — the crate is a
// cdylib whose sole output is the wasm32 component. On native hosts
// `bindings.rs` doesn't exist because `cargo component build` isn't
// part of `cargo build --workspace`. Gating the whole surface produces
// an empty native cdylib.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it
        // picks up src/bindings.rs even though we're nested inside
        // `mod component`.
        include!("bindings.rs");
    }

    use core::cell::RefCell;

    use crate::domain::CounterState;

    use bindings::exports::wasm_continuity::actor::counter::Guest as CounterGuest;
    use bindings::exports::wasm_continuity::actor::lifecycle::Guest as LifecycleGuest;
    use bindings::{ActorError, Guest as TurnActorGuest, Message};

    thread_local! {
        static STATE: RefCell<CounterState> = RefCell::new(CounterState::new());
    }

    fn with_state<R>(f: impl FnOnce(&mut CounterState) -> R) -> R {
        STATE.with(|s| f(&mut s.borrow_mut()))
    }

    struct Component;

    // ------------------------------------------------------------------
    // Direct interface exports (wasm-continuity:actor/{lifecycle,counter}).
    // ------------------------------------------------------------------

    impl LifecycleGuest for Component {
        fn freeze() -> Vec<u8> {
            with_state(|s| {
                // The wasm-continuity:actor/lifecycle contract types
                // `freeze` as infallible (`list<u8>`), so a serialization
                // failure has nowhere to go. `serde_json::to_vec` on a
                // struct of owned primitives cannot fail; we unwrap to
                // preserve the contract while making the invariant
                // explicit at the call site.
                s.to_bytes()
                    .expect("CounterState serializes to JSON infallibly")
            })
        }

        fn thaw() {
            // Checkpoint-in-place hook. This counter has no cached
            // derivatives to invalidate and no in-flight work to
            // requeue, so the body is a no-op. eprintln so an
            // observer running with wasi:stderr wiring can see the
            // hook firing; on hosts without stderr wiring it is
            // effectively a no-op.
            eprintln!("wasm-continuity-example-girder-counter: lifecycle.thaw invoked");
        }

        fn restore(bytes: Vec<u8>) -> Result<(), String> {
            let restored = CounterState::from_bytes(&bytes)
                .map_err(|e| format!("counter restore: {e}"))?;
            with_state(|s| *s = restored);
            Ok(())
        }

        fn at_safe_point() -> bool {
            // This actor's only mutation is `increment`, which
            // completes synchronously within a single Girder turn.
            // The host will only invoke `freeze` between turns, so
            // the actor is always at a safe point when asked.
            true
        }
    }

    impl CounterGuest for Component {
        fn increment() {
            with_state(|s| s.value += 1);
        }

        fn get() -> u64 {
            with_state(|s| s.value)
        }
    }

    // ------------------------------------------------------------------
    // Girder turn-actor shim (top-level init + handle exports).
    // ------------------------------------------------------------------

    /// Message-type strings the `handle` shim dispatches on. Kept
    /// alongside the constants in `wasm-continuity-girder/src/lib.rs`
    /// (`LIFECYCLE_FREEZE_VERB`, `LIFECYCLE_RESTORE_VERB`,
    /// `LIFECYCLE_AT_SAFE_POINT_VERB`); duplicated as string literals
    /// here because pulling the host crate into a wasm guest is not
    /// feasible (host deps like tokio don't compile to wasm32).
    const MSG_FREEZE: &str = "wasm-continuity:actor/lifecycle.freeze";
    const MSG_THAW: &str = "wasm-continuity:actor/lifecycle.thaw";
    const MSG_RESTORE: &str = "wasm-continuity:actor/lifecycle.restore";
    const MSG_AT_SAFE_POINT: &str = "wasm-continuity:actor/lifecycle.at-safe-point";
    const MSG_INCREMENT: &str = "wasm-continuity:actor/counter.increment";
    const MSG_GET: &str = "wasm-continuity:actor/counter.get";

    impl TurnActorGuest for Component {
        /// Seed the actor's state. Called once per incarnation before
        /// the first `handle`. Empty `args` → fresh counter; non-empty →
        /// restore from the byte payload the substrate placed into
        /// `SpawnSpec::init_args` (the continuity envelope path).
        ///
        /// A restore failure surfaces as `ActorError::Internal` — the
        /// supervisor treats an `init` error as a spawn failure per
        /// Girder §5.5.
        fn init(args: Vec<u8>) -> Result<(), ActorError> {
            if args.is_empty() {
                with_state(|s| *s = CounterState::new());
                return Ok(());
            }
            <Component as LifecycleGuest>::restore(args)
                .map_err(|e| ActorError::Internal(format!("init restore failed: {e}")))
        }

        /// Route the message on its `message-type`. `payload` is only
        /// consumed by `lifecycle.restore`; every other verb's payload
        /// is ignored (all args ride in the message-type + state).
        ///
        /// Message fields beyond `message-type` and `payload`
        /// (`source`, `destination`, `correlation`, `metadata`,
        /// `timestamp`, `lane`) are intentionally ignored — this actor
        /// is stateless w.r.t. envelope metadata; the host owns
        /// correlation and delivery guarantees.
        fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
            match msg.message_type.as_str() {
                MSG_FREEZE => Ok(<Component as LifecycleGuest>::freeze()),
                MSG_THAW => {
                    <Component as LifecycleGuest>::thaw();
                    Ok(Vec::new())
                }
                MSG_RESTORE => match <Component as LifecycleGuest>::restore(msg.payload) {
                    Ok(()) => Ok(Vec::new()),
                    Err(e) => Err(ActorError::Internal(e)),
                },
                MSG_AT_SAFE_POINT => {
                    // Canonical ABI encodes bool as a single byte (0/1).
                    // The host decoder in wasm-continuity-girder reads
                    // `bytes.first() == Some(&1)`.
                    let b = <Component as LifecycleGuest>::at_safe_point();
                    Ok(vec![u8::from(b)])
                }
                MSG_INCREMENT => {
                    <Component as CounterGuest>::increment();
                    Ok(Vec::new())
                }
                MSG_GET => {
                    let value = <Component as CounterGuest>::get();
                    // Little-endian u64 — matches the Component-Model
                    // canonical ABI and the e2e test's decoder.
                    Ok(value.to_le_bytes().to_vec())
                }
                other => Err(ActorError::InvalidMessage(format!(
                    "unknown message-type: {other}"
                ))),
            }
        }
    }

    bindings::export!(Component with_types_in bindings);
} // mod component

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    //! Native tests exercising the freeze / restore surface via the
    //! same `serde_json` encoding the wasm exports use. The wasm
    //! `LifecycleGuest` implementation cannot be linked natively (it
    //! lives inside `#[cfg(target_family = "wasm")]`), so these tests
    //! hit `domain::CounterState::{to_bytes,from_bytes}` directly —
    //! the exact same code the wasm exports call.

    use super::domain::CounterState;

    #[test]
    fn round_trip_counter_state() {
        let source = CounterState::with_value(42);
        let bytes = source.to_bytes().expect("freeze serialize");
        let restored = CounterState::from_bytes(&bytes).expect("restore parse");
        assert_eq!(restored.value, 42);
        assert_eq!(source, restored);
    }

    #[test]
    fn restore_rejects_malformed_bytes() {
        let err = CounterState::from_bytes(b"not-json")
            .expect_err("malformed bytes must not parse to a CounterState");
        // The diagnostic string is what the wasm `restore` export
        // wraps into its `err(string)` return — assert the message
        // is non-empty so callers get something to log.
        assert!(!err.to_string().is_empty(), "diagnostic must be non-empty");
    }
}
