//! Sleep primitive.
//!
//! # Phase 1 status (this crate's initial impl)
//!
//! [`wait_for_nanos`] returns immediately. This is the honest scaffold — no
//! host primitive can block the guest thread today (§5.4 signoff keeps
//! host-primitives sync-only), and the `wasmos:runtime/timers` capability
//! that will provide real sleeping is Phase 2 work.
//!
//! Callers that need real timing MUST route through the CM async builtins
//! (`task.wait` on a `waitable-set` that includes a timer waitable) — but
//! there is no timer waitable producer in Phase 1. Real
//! [`wait_for_nanos`] arrives in Phase 2 by importing the timers cap.
//!
//! # Phase 2 shape (queued)
//!
//! ```ignore
//! use crate::bindings::wasmos::runtime::timers;
//! pub async fn wait_for_nanos(nanos: u64) {
//!     timers::sleep_for_nanos(nanos).await;
//! }
//! ```

/// Wait for `_nanos` nanoseconds. Currently returns immediately — see the
/// module docstring for the Phase 1/2 status.
pub async fn wait_for_nanos(_nanos: u64) {
    // Immediate return. Phase 2 replaces this body with a real timers-cap call.
}
