//! ADR-0029 Phase 6.5.e Session A (2026-09-02) — the epoch-callback
//! primitive.
//!
//! Bridges the wasmos abstraction to wasmtime's
//! `store.epoch_deadline_callback(...)` model — a callback fired
//! on each epoch tick that inspects consumer state and returns
//! either "yield with new deadline" or "trap the current call".
//! Motivating workload: girder-runtime's per-turn fairness
//! reduction model (§7.4/§8.4 of the girder DESIGN doc) where a
//! turn-actor's `handle` should yield to Tokio between epochs
//! under budget and trap over budget.
//!
//! # Distinction from `wasmos:cooperative-preemption`
//!
//! [`crate::PreemptionSlot`] is a *cooperative* yield-import
//! trampoline: the guest declares an import the host binds to a
//! yield hook, and the guest calls it at safe points. Wasm-
//! continuity uses this shape.
//!
//! `EpochCallback` is *preemptive*: the runtime periodically
//! advances an engine-global epoch counter, and the callback
//! fires WITHOUT guest cooperation. Girder uses this shape for
//! fairness (host takes control periodically whether the guest
//! yielded or not).
//!
//! # Distinction from `execution_deadline`
//!
//! [`crate::ExecutionLimits::execution_deadline`] is a
//! per-instance HARD deadline — one-shot timer that traps the
//! guest when it fires. No callback, no decision, no
//! consumer-state inspection. `EpochCallback` is the general
//! shape: repeats, decides per tick, sees state.
//!
//! When both are attached to the same instance, `EpochCallback`
//! takes precedence (its store closure overwrites the hard-trap
//! configuration).

use crate::error::RuntimeResult;

/// Decision returned by [`EpochCallback::on_tick`] — one per
/// epoch tick during a guest call.
#[derive(Debug, Clone)]
pub enum EpochDecision {
    /// Continue the guest call, yield to the executor between
    /// now and the next tick. `u64` is the number of epoch ticks
    /// to wait before the next `on_tick` fires. Adapter-defined
    /// units (typically the engine's own tick period, e.g. 5
    /// engine-ticks = 50ms if the runtime tick period is 10ms).
    /// Passed through to
    /// `wasmtime::Store::epoch_deadline_async_yield_and_update`
    /// on the v48 adapter.
    YieldAndUpdate(u64),

    /// Trap the current guest call. Message is surfaced through
    /// the runtime's error chain to the caller. Girder uses this
    /// for "per-turn deadline exceeded" + "actor killed"
    /// classifications.
    Trap(String),
}

/// Callback attached to an [`crate::ExecutionContext`] via
/// [`crate::ExecutionContext::with_epoch_callback`]. Fires on each
/// epoch tick during a guest call, inspecting consumer state
/// (plumbed via [`crate::ExecutionContext::consumer_state`]) and
/// returning an [`EpochDecision`].
///
/// # Threading + storage
///
/// `Send + Sync + 'static` so the callback survives across the
/// `Store::epoch_deadline_callback` `FnMut` bound the wasmtime
/// adapter uses internally. The callback is `Arc`-shared inside
/// [`ExecutionContext`] so multiple instances can share the same
/// policy (Girder's `epoch_deadline_callback` semantics).
///
/// # Consumer state access
///
/// The callback receives `Option<&mut dyn Any + Send>` — the
/// same `consumer_state` handle host-import handlers get through
/// [`crate::HostCallContext::consumer_state`]. Callbacks
/// typically downcast to their own concrete type. Returns None
/// when the instance was constructed without
/// [`ExecutionContext::with_consumer_state`].
///
/// # Motivating workload
///
/// Girder's turn-actor implements this as:
///
/// ```rust,ignore
/// struct TurnActorEpoch;
/// impl EpochCallback for TurnActorEpoch {
///     fn on_tick(
///         &self,
///         state: Option<&mut (dyn std::any::Any + Send)>,
///     ) -> RuntimeResult<EpochDecision> {
///         let hs = state
///             .and_then(|s| s.downcast_mut::<HostState>())
///             .ok_or_else(|| RuntimeError::msg("no HostState"))?;
///         if hs.routing.cancel.load(SeqCst) {
///             return Ok(EpochDecision::Trap("actor killed".into()));
///         }
///         hs.turn_slices += 1;
///         if hs.turn_slices <= hs.max_turn_slices {
///             Ok(EpochDecision::YieldAndUpdate(EPOCH_SLICE))
///         } else {
///             Ok(EpochDecision::Trap("per-turn deadline exceeded".into()))
///         }
///     }
/// }
/// ```
pub trait EpochCallback: Send + Sync + 'static {
    /// Fire on epoch tick. Returns the runtime's decision for
    /// the current guest call.
    fn on_tick(
        &self,
        consumer_state: Option<&mut (dyn std::any::Any + Send)>,
    ) -> RuntimeResult<EpochDecision>;
}
