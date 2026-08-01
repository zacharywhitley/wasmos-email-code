//! Runtime-agnostic yield-handler interface for the Track #1(b)
//! preemption mechanism.
//!
//! The `wasm-continuity-instrument` crate rewrites a guest so that every
//! function entry calls an imported host function
//! `wasm-continuity:substrate::yield`. On the substrate side, an
//! engine-specific adapter binds that import to a closure that consults a
//! [`SubstrateYieldHandler`] on every call. The handler answers a single
//! question — *should the guest be interrupted here?* — and returns a
//! [`YieldDecision`] describing the substrate's intent. It deliberately
//! does **not** drive `begin_freeze` itself; the engine adapter is
//! responsible for turning a [`YieldDecision::RequestFreeze`] into
//! whatever preemption primitive the engine offers (a trap, an async
//! suspend, an epoch-callback, …). That keeps this trait — and the
//! driver crate — free of any engine dependency.
//!
//! See [`wasm-continuity-instrument`'s top-of-file "Substrate
//! integration surface" doc block] for the design context. The trait
//! shape recommended there has three variants (`Continue`, `Freeze`,
//! `Trap(String)`); the MVP landed here narrows that to two variants
//! (`Continue`, `RequestFreeze`) — the freeze pipeline is driven by the
//! adapter after it catches the trap that `RequestFreeze` becomes, so
//! the trait itself does not need to carry a freeze verb or a trap
//! reason string. The narrower shape keeps the trait a pure "intent"
//! interface with no engine coupling; the widened shape can be
//! reintroduced later if the substrate needs to distinguish
//! "trap-with-a-specific-reason" from "trap-to-drive-freeze" at the
//! trait boundary.
//!
//! [`wasm-continuity-instrument`'s top-of-file "Substrate integration
//! surface" doc block]: ../../../wasm-continuity-instrument/src/lib.rs

use std::fmt;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

/// What the substrate wants to do at a yield safe point. Returned by
/// [`SubstrateYieldHandler::on_yield`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum YieldDecision {
    /// Fast path: continue execution, no side effects. This is the
    /// overwhelmingly common outcome — every yield in a hot loop resolves
    /// to `Continue` until the substrate needs to preempt.
    Continue,
    /// The substrate wants to freeze at this safe point. The engine
    /// adapter should trap the guest so the driver can drive the
    /// standard [`begin_freeze`](crate::Substrate::begin_freeze) /
    /// [`commit_fence`](crate::Substrate::commit_fence) flow after the
    /// trap unwinds.
    RequestFreeze,
}

/// Host-side yield handler for an instrumented guest.
///
/// An engine adapter (Wasmtime, WAMR, browser, …) binds the
/// `wasm-continuity:substrate::yield` import to a closure that calls
/// [`SubstrateYieldHandler::on_yield`] on every invocation. The handler
/// returns a [`YieldDecision`]; the adapter translates it into whatever
/// preemption primitive the engine exposes.
///
/// Because instrumented modules typically execute this call on every
/// function-entry — potentially millions of times per second — the fast
/// path (`Continue`) must be cheap: the reference implementations here
/// use a single atomic load + compare.
///
/// # Contract
///
/// * `on_yield` must be **cheap** on the `Continue` path; anything
///   observable per-call needs to be `Sync` and lock-free or amortized.
/// * `on_yield` must be **safe to call from any thread** — an engine may
///   invoke it from the guest's own thread, a worker thread, or (in
///   async runtimes) from a fiber.
/// * `on_yield` must be **re-entrant-safe**. A `RequestFreeze` decision
///   causes the adapter to trap; the trap unwinds and the driver may
///   invoke additional yields as part of finishing the freeze protocol.
pub trait SubstrateYieldHandler: Send + Sync {
    /// Consulted once per injected yield. Returning
    /// [`YieldDecision::Continue`] resumes the guest with no observable
    /// effect; returning [`YieldDecision::RequestFreeze`] instructs the
    /// engine adapter to interrupt the guest at this call boundary.
    fn on_yield(&self) -> YieldDecision;
}

/// A yield handler that always returns [`YieldDecision::Continue`] —
/// the "instrumented but not preempted" fast path. Useful for tests, for
/// substrates that only need instrumentation as future-proofing, and as
/// a null-object default for adapters that require a handler.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoOpYieldHandler;

impl SubstrateYieldHandler for NoOpYieldHandler {
    #[inline]
    fn on_yield(&self) -> YieldDecision {
        YieldDecision::Continue
    }
}

/// A yield handler that returns [`YieldDecision::RequestFreeze`] no
/// sooner than every `interval` of wall-clock time. Between requests, it
/// returns [`YieldDecision::Continue`].
///
/// The clock is `Instant`-based, monotonic, and read on the fast path
/// via a single atomic load of a "next deadline" nanosecond offset from a
/// fixed origin. The first call after construction always returns
/// `Continue` — the deadline is armed for `origin + interval`.
///
/// This is the reference "demo the mechanism" handler; production
/// substrates would layer this behind an actual policy (memory pressure,
/// tenant quota, external signal, …).
///
/// # Concurrency
///
/// Multiple threads may race a single `on_yield` past the deadline. The
/// implementation uses a compare-exchange on the next-deadline atomic so
/// that at most one racer's call returns `RequestFreeze` per interval;
/// the losers see the freshly-advanced deadline and return `Continue`.
#[derive(Debug)]
pub struct PeriodicYieldHandler {
    /// The interval between requested freezes.
    pub interval: Duration,
    /// Nanoseconds-since-`origin` at which the next freeze should be
    /// requested. Compare-exchanged forward on each successful
    /// `RequestFreeze`.
    pub next_freeze: AtomicI64,
    origin: Instant,
}

impl PeriodicYieldHandler {
    /// Construct a handler that fires `RequestFreeze` no sooner than
    /// every `interval` from now.
    #[must_use]
    pub fn new(interval: Duration) -> Self {
        let origin = Instant::now();
        let first_deadline_ns = i64::try_from(interval.as_nanos()).unwrap_or(i64::MAX);
        Self {
            interval,
            next_freeze: AtomicI64::new(first_deadline_ns),
            origin,
        }
    }
}

// ---------------------------------------------------------------------------
// YieldPreemptionTrap — typed sentinel error a runtime adapter can raise on
// RequestFreeze and a driver-side runner can downcast to.
// ---------------------------------------------------------------------------

/// The stable message body used by the [`YieldPreemptionTrap`]'s
/// [`Display`](fmt::Display) implementation. Also the string carried in
/// the older `Error::msg` path used by
/// `wasm-continuity-preemption-wasmtime::YIELD_TRAP_REASON` (see the
/// backwards-compat note there). Any change to this constant is a
/// semver-relevant break — downstream tests may pattern-match on it.
pub const YIELD_TRAP_REASON: &str = "wasm-continuity: yield preemption requested by substrate";

/// Sentinel error kind raised through a runtime (Wasmtime, WAMR, …)
/// when a [`SubstrateYieldHandler`] returned
/// [`YieldDecision::RequestFreeze`]. Adapters emit it as a trap; the
/// resume-after-freeze driver catches it via `err.downcast_ref::<Self>()`.
///
/// The trap carries an opaque `workload_id` (`String`, may be empty
/// when the adapter did not receive a per-store context). The runner
/// uses that identifier for audit tagging and to find the workload's
/// [`FenceGuard`](wasm_continuity_fencing::FenceGuard) — the freeze
/// pipeline itself lives on the runner, not on the trap.
///
/// # Detection
///
/// ```ignore
/// // Preferred (typed):
/// if let Some(trap) = err.downcast_ref::<YieldPreemptionTrap>() {
///     // preemption path
/// }
///
/// // Backwards-compat (string; kept for older consumers):
/// if format!("{err:?}").contains(YIELD_TRAP_REASON) {
///     // preemption path
/// }
/// ```
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct YieldPreemptionTrap {
    /// Opaque workload identifier — the string form the substrate uses
    /// to correlate this trap with a workload's fence. Empty when the
    /// adapter was linked without a context supplier (e.g. tests that
    /// only care about the mechanism firing).
    pub workload_id: String,
}

impl YieldPreemptionTrap {
    /// Construct a trap for a workload identified by `workload_id`.
    #[must_use]
    pub fn new(workload_id: impl Into<String>) -> Self {
        Self {
            workload_id: workload_id.into(),
        }
    }

    /// Convenience for the case where the trap carries no workload id.
    #[must_use]
    pub fn anonymous() -> Self {
        Self {
            workload_id: String::new(),
        }
    }
}

impl fmt::Display for YieldPreemptionTrap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.workload_id.is_empty() {
            f.write_str(YIELD_TRAP_REASON)
        } else {
            write!(f, "{YIELD_TRAP_REASON} (workload_id={})", self.workload_id)
        }
    }
}

impl std::error::Error for YieldPreemptionTrap {}

// ---------------------------------------------------------------------------
// YieldPreemptionContext — runtime-agnostic abstraction over "who is this
// yielding workload." Consumed by the closure-supplier variant of an adapter.
// ---------------------------------------------------------------------------

/// Abstract per-yield context an engine adapter uses to tag a
/// [`YieldPreemptionTrap`] with the identity of the workload that
/// asked to freeze.
///
/// The trait deliberately keeps only the identity string in its
/// surface — anything richer (an active fence, an audit sink, a
/// substrate handle) is what a resume-after-freeze driver already
/// holds by construction, so putting it on the trap boundary would
/// force an engine-specific shape on this trait and defeat the
/// runtime-agnostic invariant. Concrete implementations (usually
/// `Store<T>::data` types) expose whatever they need on the concrete
/// type and only surface the identity through this trait.
///
/// # Adapter contract
///
/// An adapter that accepts a context supplier calls the supplier on
/// **each** [`YieldDecision::RequestFreeze`] to obtain the identity to
/// stamp into the emitted trap. The supplier returns `None` when
/// per-store context is unavailable (unusual — typically means the
/// store is misconfigured); the adapter falls back to
/// [`YieldPreemptionTrap::anonymous`].
///
/// # Cost
///
/// The supplier is called only on the slow path (a real preemption),
/// never on the `Continue` fast path.
pub trait YieldPreemptionContext: Send + Sync {
    /// Opaque identifier for the workload — the string that ends up
    /// as [`YieldPreemptionTrap::workload_id`].
    fn workload_id(&self) -> &str;
}

impl SubstrateYieldHandler for PeriodicYieldHandler {
    fn on_yield(&self) -> YieldDecision {
        let now_ns = i64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(i64::MAX);
        let deadline = self.next_freeze.load(Ordering::Acquire);
        if now_ns < deadline {
            return YieldDecision::Continue;
        }
        // Advance the deadline. The compare-exchange serializes racing
        // handlers so at most one sees `RequestFreeze` per interval.
        let interval_ns = i64::try_from(self.interval.as_nanos()).unwrap_or(i64::MAX);
        let next = now_ns.saturating_add(interval_ns);
        if self
            .next_freeze
            .compare_exchange(deadline, next, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            YieldDecision::RequestFreeze
        } else {
            YieldDecision::Continue
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn no_op_always_continues() {
        let h = NoOpYieldHandler;
        for _ in 0..1_000 {
            assert_eq!(h.on_yield(), YieldDecision::Continue);
        }
    }

    #[test]
    fn periodic_first_calls_are_continue_then_flips_to_request_freeze() {
        let h = PeriodicYieldHandler::new(Duration::from_millis(30));
        // Immediately after construction: below the deadline.
        assert_eq!(h.on_yield(), YieldDecision::Continue);
        thread::sleep(Duration::from_millis(50));
        // After the interval elapses, exactly one call flips.
        let mut freezes = 0;
        for _ in 0..10 {
            if h.on_yield() == YieldDecision::RequestFreeze {
                freezes += 1;
            }
        }
        assert_eq!(freezes, 1, "exactly one RequestFreeze per elapsed interval");
    }

    #[test]
    fn periodic_races_produce_exactly_one_request_freeze_per_interval() {
        let h = std::sync::Arc::new(PeriodicYieldHandler::new(Duration::from_millis(20)));
        thread::sleep(Duration::from_millis(40));

        // Race 8 threads at the deadline. At most one should observe
        // RequestFreeze for this interval.
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let h = h.clone();
                thread::spawn(move || h.on_yield())
            })
            .collect();
        let outcomes: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let freezes = outcomes
            .iter()
            .filter(|d| **d == YieldDecision::RequestFreeze)
            .count();
        assert_eq!(
            freezes, 1,
            "racing threads must not double-fire a single interval; got {outcomes:?}"
        );
    }

    #[test]
    fn periodic_yield_is_object_safe_via_arc_dyn() {
        // Confirms the trait bounds let us treat the concrete handler as
        // a runtime-selectable `Arc<dyn SubstrateYieldHandler>`.
        let h: std::sync::Arc<dyn SubstrateYieldHandler> =
            std::sync::Arc::new(PeriodicYieldHandler::new(Duration::from_millis(100)));
        assert_eq!(h.on_yield(), YieldDecision::Continue);
    }

    #[test]
    fn yield_preemption_trap_display_carries_reason_and_optional_id() {
        // Anonymous trap: just the reason.
        let anon = YieldPreemptionTrap::anonymous();
        assert_eq!(format!("{anon}"), YIELD_TRAP_REASON);

        // Identified trap: reason + id.
        let named = YieldPreemptionTrap::new("wl-42");
        let msg = format!("{named}");
        assert!(msg.contains(YIELD_TRAP_REASON));
        assert!(msg.contains("wl-42"));
    }

    #[test]
    fn yield_preemption_trap_is_std_error_and_downcastable_via_boxed_error() {
        // Prove the trap type behaves as a std::error::Error and
        // survives boxing — the shape a runtime adapter round-trips it
        // through.
        let trap = YieldPreemptionTrap::new("wl-A");
        let boxed: Box<dyn std::error::Error + Send + Sync + 'static> = Box::new(trap.clone());
        // Downcast back — the operation embedders will perform on the
        // slow path after catching the trap.
        let recovered = boxed
            .downcast_ref::<YieldPreemptionTrap>()
            .expect("downcast_ref to YieldPreemptionTrap");
        assert_eq!(recovered.workload_id, "wl-A");
    }

    #[test]
    fn yield_preemption_context_trait_is_object_safe_via_arc_dyn() {
        struct Ctx {
            id: String,
        }
        impl YieldPreemptionContext for Ctx {
            fn workload_id(&self) -> &str {
                &self.id
            }
        }
        let ctx: std::sync::Arc<dyn YieldPreemptionContext> = std::sync::Arc::new(Ctx {
            id: "wl-B".into(),
        });
        assert_eq!(ctx.workload_id(), "wl-B");
    }
}
