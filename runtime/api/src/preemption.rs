//! Cooperative preemption via yield-injection (ADR-0029 Phase 6.10 D1).
//!
//! Consumer-motivated by `wasm-continuity-preemption-wasmtime`,
//! which drives cooperative preemption today via a
//! `SubstrateYieldHandler` on `wasmtime::Linker` +
//! `PreemptibleRunner::run` catching a typed `YieldPreemptionTrap`
//! via `downcast_ref`. The Phase 6.10 recon designed this
//! primitive as the runtime-independent generalisation; the
//! wasm-continuity team picked D1 (bridge) over D3 (defer as
//! wasmtime-native peer) because a wasmtime-native
//! `-preemption-wasmtime` crate leaves a wasmtime API exposed —
//! exactly what ADR-0029 exists to eliminate.
//!
//! ## Mechanism
//!
//! The consumer's guest is pre-instrumented (by a tool like
//! `wasm-continuity-instrument`) to call an imported yield
//! function at every safe point — typically function entry. The
//! yield import is bound at instantiate time by the adapter to a
//! trampoline that reads the CURRENT preemption handler out of
//! the instance's per-call state. The consumer installs a
//! handler post-instantiate via [`crate::Instance::install_preemption_handler`],
//! then calls [`crate::Instance::call_export_preemptible`] to run
//! the guest under it.
//!
//! On each yield:
//!
//! 1. The trampoline invokes `handler.on_yield()`.
//! 2. [`YieldDecision::Continue`] — guest resumes normally.
//! 3. [`YieldDecision::RequestFreeze`] — the adapter traps the
//!    guest with an adapter-internal typed trap; the outer
//!    `call_export_preemptible` catches it via the adapter's
//!    own downcast (`downcast_ref::<_wasmos-owned-typed-trap_>`
//!    for wasmtime adapters; an equivalent for other runtimes)
//!    and returns [`PreemptionOutcome::Preempted`].
//!
//! ## Import binding is at instantiate time
//!
//! Because the yield-import binding is set up at instantiate
//! time, [`crate::ExecutionContext`] carries an optional
//! preemption slot the caller declares BEFORE
//! [`crate::Runtime::instantiate`]. The adapter uses the slot
//! to bind the import; [`crate::Instance::install_preemption_handler`]
//! then swaps the actual handler into the slot before the next
//! preemptible call. See `ExecutionContext::with_preemption_slot`.
//!
//! ## Capability gate
//!
//! Backed by the [`crate::capability::well_known::WASMOS_COOPERATIVE_PREEMPTION`]
//! capability. Adapters that don't implement it (WAMR, in
//! particular — WAMR's C API has no typed-trap catching
//! equivalent to `wasmtime::Error::downcast`) return
//! [`crate::RuntimeError::CapabilityUnavailable`] naming the
//! capability; consumers guard on
//! `runtime.metadata().capabilities().contains(&WASMOS_COOPERATIVE_PREEMPTION)`
//! at runtime construction.

use crate::error::{RuntimeError, RuntimeResult};

/// The consumer's per-yield decision — passed to the adapter's
/// yield trampoline via [`PreemptionHandler::on_yield`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum YieldDecision {
    /// Guest resumes normally — the yield returns to the guest
    /// with no observable effect (aside from the small handler-
    /// call overhead).
    Continue,
    /// Halt guest execution. The adapter surfaces this as a
    /// [`PreemptionOutcome::Preempted`] from the enclosing
    /// [`crate::Instance::call_export_preemptible`] call. The
    /// consumer then drives whatever freeze/thaw workflow
    /// applies (wasm-continuity's Substrate freeze pipeline,
    /// a scheduler's timeslice-swap, etc.).
    RequestFreeze,
}

/// A per-instance yield callback installed via
/// [`crate::Instance::install_preemption_handler`]. The adapter
/// invokes this synchronously on every guest yield.
///
/// `Send + 'static` because the handler crosses the adapter's
/// async trait boundary (each wasmtime `Store` runs on an
/// executor task; the handler needs to be Send-safe to move
/// there). Non-`Sync` — only the currently-installed handler
/// answers a given yield, and the adapter serialises via the
/// per-call slot.
pub trait PreemptionHandler: Send + 'static {
    /// One yield callback. Called synchronously per guest
    /// yield-import invocation.
    fn on_yield(&mut self) -> YieldDecision;
}

/// A boxed [`PreemptionHandler`] — the shape adapters store in
/// their per-instance slot. Consumer-facing APIs take
/// `impl PreemptionHandler` for ergonomic use;
/// adapter-internal storage uses this Box.
pub type BoxedPreemptionHandler = Box<dyn PreemptionHandler>;

/// The outcome of a preemptible call — surfaced from
/// [`crate::Instance::call_export_preemptible`] to the consumer.
///
/// Distinct from [`crate::RuntimeError`] because preemption is
/// not an error: it's an expected control-flow branch the
/// consumer requested. Trap-during-execution errors that are
/// NOT the preemption trap surface via the [`Self::Trapped`]
/// variant so the consumer can tell them apart.
pub enum PreemptionOutcome {
    /// Guest returned normally with the given return values.
    Completed(Vec<crate::Value>),
    /// The handler returned [`YieldDecision::RequestFreeze`] and
    /// the adapter caught the resulting trap. Guest is halted
    /// mid-call; caller drives the freeze/thaw workflow.
    Preempted,
    /// A non-preemption trap surfaced (e.g. out-of-bounds
    /// memory access, `unreachable`, divide-by-zero). Distinct
    /// from `Preempted` so the caller can distinguish
    /// consumer-requested halt from guest-side runtime error.
    Trapped(RuntimeError),
}

impl std::fmt::Debug for PreemptionOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Completed(vs) => f.debug_tuple("Completed").field(vs).finish(),
            Self::Preempted => f.debug_tuple("Preempted").finish(),
            Self::Trapped(e) => f.debug_tuple("Trapped").field(e).finish(),
        }
    }
}

/// **Adapter-facing.** The `(module, name)` pair the yield
/// import is bound to, plus the current handler slot. Populated
/// on [`crate::ExecutionContext::with_preemption_slot`] before
/// [`crate::Runtime::instantiate`] so the adapter can bind the
/// import at instantiate time; the actual handler is swapped in
/// via [`crate::Instance::install_preemption_handler`] later.
///
/// Consumers don't construct this directly — they call
/// [`crate::ExecutionContext::with_preemption_slot`] with the
/// import pair; the adapter takes it from there.
pub struct PreemptionSlot {
    /// The `(module, name)` pair the guest imports for its
    /// yield callback. wasm-continuity's convention:
    /// `("wasm-continuity:substrate", "yield")`.
    pub yield_import: (String, String),
}

impl PreemptionSlot {
    /// Construct a slot naming the yield import's `(module,
    /// name)` pair.
    pub fn new(module: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            yield_import: (module.into(), name.into()),
        }
    }
}

impl std::fmt::Debug for PreemptionSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreemptionSlot")
            .field("yield_import", &self.yield_import)
            .finish()
    }
}

impl Clone for PreemptionSlot {
    fn clone(&self) -> Self {
        Self {
            yield_import: self.yield_import.clone(),
        }
    }
}

/// Adapter-facing helper: build the canonical
/// `CapabilityUnavailable` error naming
/// [`WASMOS_COOPERATIVE_PREEMPTION`]. The default trait impls in
/// `runtime.rs` use this so adapters that opt out share one
/// error shape.
///
/// [`WASMOS_COOPERATIVE_PREEMPTION`]: crate::capability::well_known::WASMOS_COOPERATIVE_PREEMPTION
pub fn cooperative_preemption_unavailable(available: Vec<crate::CapabilityId>) -> RuntimeError {
    RuntimeError::CapabilityUnavailable(crate::CapabilityError::new(
        crate::capability::well_known::WASMOS_COOPERATIVE_PREEMPTION,
        available,
    ))
}

/// **Test-only** — a `PreemptionHandler` that always returns
/// `Continue`. Useful for adapter tests + conformance shape
/// checks; hidden from the docs because production code should
/// implement its own handler.
#[doc(hidden)]
pub struct AlwaysContinue;

impl PreemptionHandler for AlwaysContinue {
    fn on_yield(&mut self) -> YieldDecision {
        YieldDecision::Continue
    }
}

/// **Test-only** — a `PreemptionHandler` that fires
/// `RequestFreeze` after the Nth yield. Useful for testing the
/// freeze-trap path.
#[doc(hidden)]
pub struct FreezeAfterN {
    remaining: usize,
}

impl FreezeAfterN {
    /// Construct a handler that returns `Continue` for the
    /// first `n` yields and `RequestFreeze` on the (n+1)th.
    pub fn new(n: usize) -> Self {
        Self { remaining: n }
    }
}

impl PreemptionHandler for FreezeAfterN {
    fn on_yield(&mut self) -> YieldDecision {
        if self.remaining == 0 {
            YieldDecision::RequestFreeze
        } else {
            self.remaining -= 1;
            YieldDecision::Continue
        }
    }
}

/// Re-export of [`RuntimeResult`] under the module namespace
/// so the doc links in this module resolve without pulling in
/// the crate-root re-export.
pub type PreemptionResult<T> = RuntimeResult<T>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_continue_returns_continue() {
        let mut h = AlwaysContinue;
        for _ in 0..10 {
            assert_eq!(h.on_yield(), YieldDecision::Continue);
        }
    }

    #[test]
    fn freeze_after_n_returns_continue_then_freeze() {
        let mut h = FreezeAfterN::new(3);
        assert_eq!(h.on_yield(), YieldDecision::Continue);
        assert_eq!(h.on_yield(), YieldDecision::Continue);
        assert_eq!(h.on_yield(), YieldDecision::Continue);
        assert_eq!(h.on_yield(), YieldDecision::RequestFreeze);
        assert_eq!(h.on_yield(), YieldDecision::RequestFreeze);
    }

    #[test]
    fn preemption_outcome_debug_shape() {
        let completed = PreemptionOutcome::Completed(vec![]);
        assert!(format!("{completed:?}").starts_with("Completed"));
        let preempted = PreemptionOutcome::Preempted;
        assert_eq!(format!("{preempted:?}"), "Preempted");
        let trapped = PreemptionOutcome::Trapped(RuntimeError::msg("test trap"));
        assert!(format!("{trapped:?}").starts_with("Trapped"));
    }

    #[test]
    fn preemption_slot_names_the_yield_import() {
        let slot = PreemptionSlot::new("wasm-continuity:substrate", "yield");
        assert_eq!(
            slot.yield_import,
            ("wasm-continuity:substrate".to_string(), "yield".to_string())
        );
    }
}
