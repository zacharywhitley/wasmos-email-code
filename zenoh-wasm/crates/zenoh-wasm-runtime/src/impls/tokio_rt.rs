// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Tokio-based implementation of Runtime, Clock, and Random.
// See docs/milestone-2b-runtime-abstraction.md sec 5.1 and 5.2.
//
// This module is gated at the parent module level on
// `cfg(any(not(target_family = "wasm"), target_os = "wasi"))` so it
// compiles on native and on wasm32-wasip2 but not on
// wasm32-unknown-unknown (which will get its own impl in a follow-up
// milestone).

//! Tokio + `std::time::Instant` + `getrandom` implementation of the
//! three runtime capability traits.
//!
//! On native this uses tokio directly. On `wasm32-wasip2` tokio's
//! `{sync, macros, io-util, rt, time}` featureset (the only one tokio
//! permits on wasm targets) is enough, `std::time::Instant`
//! transparently routes to `wasi:clocks/monotonic-clock`, and
//! `getrandom` transparently routes to `wasi:random/random`. See
//! `docs/wasi-capability-map.md` sec 5.

use core::future::Future;
use core::time::Duration;
use std::time::Instant;

use async_trait::async_trait;

use crate::{BoxFuture, Clock, Random, RandomError, Runtime};

/// Tokio-backed implementation of [`Runtime`], [`Clock`], and [`Random`].
///
/// One struct implementing all three because on native + wasip2 the same
/// concrete backing (`tokio::spawn`, `tokio::time::sleep`,
/// `std::time::Instant`, `getrandom`) works for every capability — see
/// the design record sec 3 for why the *traits* are still separate even
/// though a single struct satisfies them all.
///
/// Callers must be inside a tokio runtime when calling
/// [`Runtime::spawn`] or [`Clock::sleep`]; otherwise tokio will panic
/// (its own convention). Construction does not spin up a runtime — this
/// crate deliberately does not own its executor. See design record
/// sec 5.1 for why we depart from upstream `zenoh-runtime`'s
/// `lazy_static!` pool.
///
/// # Caveats
///
/// - [`Clock::monotonic_now`] returns a [`Duration`] measured from an
///   arbitrary base captured at construction. Two `TokioRuntime`
///   instances therefore report *different* absolute values; only
///   differences (`now - earlier_now`) are meaningful across instances.
pub struct TokioRuntime {
    // Base for monotonic clock reads — subtracted from each
    // `Instant::now()` to produce a small non-decreasing `Duration`.
    // Captured at construction. See caveats above.
    base: Instant,
}

impl TokioRuntime {
    /// Construct a new `TokioRuntime`.
    ///
    /// Does not start a tokio runtime. Callers must ensure a runtime is
    /// available when they invoke [`Runtime::spawn`] or
    /// [`Clock::sleep`] on the returned value.
    pub fn new() -> Self {
        Self {
            base: Instant::now(),
        }
    }
}

impl Default for TokioRuntime {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Runtime impl
// ---------------------------------------------------------------------------

#[cfg_attr(feature = "send", async_trait)]
#[cfg_attr(not(feature = "send"), async_trait(?Send))]
impl Runtime for TokioRuntime {
    #[cfg(feature = "send")]
    fn spawn<F, T>(&self, fut: F) -> BoxFuture<'static, T>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        // Spawn on tokio, then wrap the JoinHandle in a future that
        // unwraps its result. We unwrap because JoinError only occurs on
        // panic-or-cancel; propagating the panic to the awaiter matches
        // tokio's own default and matches what most call sites want.
        let handle = tokio::task::spawn(fut);
        Box::pin(async move {
            match handle.await {
                Ok(v) => v,
                Err(e) => {
                    // Re-raise the spawned panic in the awaiter.
                    if e.is_panic() {
                        std::panic::resume_unwind(e.into_panic());
                    }
                    // Cancellation on a JoinHandle we own is a bug — we
                    // never abort. Panic loudly.
                    panic!("spawned task cancelled unexpectedly: {e}");
                }
            }
        })
    }

    #[cfg(not(feature = "send"))]
    fn spawn<F, T>(&self, fut: F) -> BoxFuture<'static, T>
    where
        F: Future<Output = T> + 'static,
        T: 'static,
    {
        // On !send builds we can't require Send on the future, so
        // tokio::task::spawn (which does require Send) is unusable.
        // The only tokio API that accepts !Send futures is
        // tokio::task::spawn_local, which requires a LocalSet to be
        // running. That is what a browser-style build would do; here
        // we mirror that assumption. Callers building with
        // --no-default-features must have a LocalSet on the current
        // thread.
        let handle = tokio::task::spawn_local(fut);
        Box::pin(async move {
            match handle.await {
                Ok(v) => v,
                Err(e) => {
                    if e.is_panic() {
                        std::panic::resume_unwind(e.into_panic());
                    }
                    panic!("spawned task cancelled unexpectedly: {e}");
                }
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Clock impl
// ---------------------------------------------------------------------------

#[cfg_attr(feature = "send", async_trait)]
#[cfg_attr(not(feature = "send"), async_trait(?Send))]
impl Clock for TokioRuntime {
    fn monotonic_now(&self) -> Duration {
        // Instant::now on native, wasi:clocks/monotonic-clock on
        // wasip2 (transparently — no cfg needed). saturating_duration_since
        // guards against a hypothetical clock going backwards, though
        // std guarantees it won't.
        Instant::now().saturating_duration_since(self.base)
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

// ---------------------------------------------------------------------------
// Random impl
// ---------------------------------------------------------------------------

impl Random for TokioRuntime {
    fn fill(&self, buf: &mut [u8]) -> Result<(), RandomError> {
        // getrandom::fill (0.3 API) writes `buf.len()` cryptographic
        // bytes. On native it calls the OS RNG syscall; on wasip2 it
        // calls wasi:random/random.get-random-bytes; on the (deferred)
        // browser target it would call crypto.getRandomValues via
        // wasm-bindgen glue.
        getrandom::fill(buf).map_err(|e| RandomError::new(e.to_string()))
    }
}
