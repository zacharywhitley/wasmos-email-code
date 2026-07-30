// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Portable Runtime / Clock / Random traits for zenoh-wasm.
// See docs/milestone-2b-runtime-abstraction.md for the design decisions and
// docs/wasm-portability-audit.md sec 3 (Buckets B, G, H) for the audit
// context.

#![deny(missing_docs)]

//! Portable runtime primitives for Zenoh on wasm targets.
//!
//! This crate defines three orthogonal capability traits — [`Runtime`],
//! [`Clock`], and [`Random`] — plus a [`RandomError`] type. It has no
//! knowledge of any concrete executor, clock source, or RNG backend.
//! Concrete implementations live in the [`impls`] module and are gated
//! per target: today only the tokio-based impl (native + `wasm32-wasip2`)
//! is present; a browser impl for `wasm32-unknown-unknown` is deferred
//! (see the decision record).
//!
//! # Why three traits and not one
//!
//! `wasi:clocks/monotonic-clock`, `wasi:random/random`, and any future
//! task-spawning capability are three distinct WASI imports with three
//! distinct capability grants. Different browser APIs supply each. A
//! caller wanting only randomness should not have to implement spawning.
//! See the design record sec 3 for the full rationale.
//!
//! # `Send` handling
//!
//! The `send` Cargo feature (default on) toggles whether the
//! [`async_trait`]-produced futures are `Send`. This matches the
//! `zenoh-wasm-link` crate's pattern (M2a decision record sec 3.3):
//! native multi-thread runtimes need `Send`; the browser wasm executor
//! and tokio's `LocalSet` do not. When the feature is on,
//! [`Runtime::spawn`]'s future argument is also required to be `Send +
//! 'static`, matching `tokio::spawn`.

use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::time::Duration;

/// A boxed future returned by [`Runtime::spawn`]. Its `Send`-ness follows
/// the `send` Cargo feature so that native tokio multi-thread runtimes
/// can move the returned future between worker threads.
#[cfg(feature = "send")]
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A boxed future returned by [`Runtime::spawn`]. Its `Send`-ness follows
/// the `send` Cargo feature.
#[cfg(not(feature = "send"))]
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

// ---------------------------------------------------------------------------
// Runtime — task spawning
// ---------------------------------------------------------------------------

/// Ability to launch a cooperative future for concurrent execution.
///
/// Does not include `block_on` — callers use their own executor to run
/// the top-level future. Does not include `spawn_blocking` — the wasm
/// impls have no worker pool to offload to (see audit sec 3 Bucket E).
///
/// The returned [`BoxFuture`] is what the caller `.await`s to observe
/// the spawned future's output. The concrete impl decides when the
/// spawned future actually runs (tokio makes progress on it in parallel
/// with the returned future; `wasm-bindgen-futures::spawn_local` makes
/// progress cooperatively).
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Runtime {
    /// Spawn `fut` to run concurrently, and return a future that resolves
    /// to its output.
    ///
    /// With the `send` feature (default), `fut` and `T` must both be
    /// `Send + 'static` — matching `tokio::spawn`. Without it, the bound
    /// is dropped so single-threaded executors (browser, `LocalSet`) can
    /// accept `!Send` futures.
    ///
    /// If the spawned future panics, awaiting the returned future
    /// re-raises the panic in the caller's task (matching tokio's
    /// default of `JoinHandle::unwrap()`).
    #[cfg(feature = "send")]
    fn spawn<F, T>(&self, fut: F) -> BoxFuture<'static, T>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static;

    /// Spawn `fut` to run concurrently, and return a future that resolves
    /// to its output. See the `send`-feature form for full docs.
    #[cfg(not(feature = "send"))]
    fn spawn<F, T>(&self, fut: F) -> BoxFuture<'static, T>
    where
        F: Future<Output = T> + 'static,
        T: 'static;
}

// ---------------------------------------------------------------------------
// Clock — monotonic time + sleep
// ---------------------------------------------------------------------------

/// Ability to read a monotonic clock and sleep until a monotonic
/// deadline.
///
/// The clock's zero is impl-defined. Callers must only use the returned
/// [`Duration`]s to compute other durations (e.g. `deadline - now`) —
/// never to display an absolute time. See handoff sec 32.
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Clock {
    /// Read the monotonic clock. Successive calls return non-decreasing
    /// values. The zero point is impl-defined and may differ between
    /// [`Clock`] instances in the same process.
    fn monotonic_now(&self) -> Duration;

    /// Sleep for at least `duration`. May sleep longer at the impl's
    /// discretion (scheduler jitter, coarse timer resolution). Callers
    /// that need a hard deadline should compare against
    /// [`Self::monotonic_now`] after waking.
    async fn sleep(&self, duration: Duration);
}

// ---------------------------------------------------------------------------
// Random — cryptographic randomness
// ---------------------------------------------------------------------------

/// Ability to fill a buffer with cryptographic-quality random bytes.
///
/// Impls must use a CSPRNG suitable for Zenoh IDs and protocol nonces.
/// No non-crypto fallback is permitted — per handoff sec 33, hosts that
/// can't supply cryptographic randomness must return an error rather
/// than downgrade to `Math.random()`-quality entropy.
///
/// The method is synchronous because both native `getrandom` (a syscall)
/// and WASI `wasi:random/random` (a host call) return immediately;
/// browser `crypto.getRandomValues` is also synchronous. No known target
/// has an async CSRNG surface that would justify the wrapper cost.
pub trait Random {
    /// Fill `buf` with cryptographic-quality random bytes.
    fn fill(&self, buf: &mut [u8]) -> Result<(), RandomError>;
}

/// Error reported by [`Random::fill`].
///
/// String payload rather than boxed `dyn Error` — same rationale as
/// M2a's [`zenoh_wasm_link::LinkError`] (docs record sec 3.4): no
/// downstream consumer of the polymorphism, `Send`-bound conflicts with
/// the `!send` featureset, and the underlying errors (`getrandom::Error`,
/// browser `QuotaExceededError`) carry information callers do not act
/// on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RandomError {
    /// Human-readable message from the underlying RNG impl.
    pub message: String,
}

impl RandomError {
    /// Construct a [`RandomError`] with the given message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for RandomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "random error: {}", self.message)
    }
}

impl std::error::Error for RandomError {}

// ---------------------------------------------------------------------------
// Concrete implementations
// ---------------------------------------------------------------------------

/// Concrete implementations of the traits above.
///
/// The `tokio_rt` submodule is present on native and on `wasm32-wasip2`;
/// it uses `tokio` for [`Runtime`] and [`Clock`], and `getrandom` for
/// [`Random`]. See the design record sec 5.1 and 5.2.
///
/// The `browser` submodule is present on `wasm32-unknown-unknown` only;
/// it uses `wasm-bindgen-futures` for [`Runtime`], `performance.now()` /
/// `setTimeout` for [`Clock`], and `crypto.getRandomValues` for
/// [`Random`]. See the design record sec 5.5 (originally deferred in
/// sec 5.3, landed in M4c-prep).
pub mod impls {
    #[cfg(any(not(target_family = "wasm"), target_os = "wasi"))]
    pub mod tokio_rt;

    // Convenience re-export: when the tokio impl is compiled in, expose
    // [`TokioRuntime`] at `impls::TokioRuntime` for shorter caller
    // paths.
    #[cfg(any(not(target_family = "wasm"), target_os = "wasi"))]
    pub use tokio_rt::TokioRuntime;

    #[cfg(all(target_family = "wasm", not(target_os = "wasi")))]
    pub mod browser;

    // Convenience re-export mirroring [`TokioRuntime`]: when the browser
    // impl is compiled in, expose [`BrowserRuntime`] at
    // `impls::BrowserRuntime` for shorter caller paths.
    #[cfg(all(target_family = "wasm", not(target_os = "wasi")))]
    pub use browser::BrowserRuntime;
}

// ---------------------------------------------------------------------------
// Tests — native only. The tokio impl is required, so tests only compile
// where the impl is compiled.
// ---------------------------------------------------------------------------

#[cfg(all(test, any(not(target_family = "wasm"), target_os = "wasi")))]
mod tests {
    use core::time::Duration;

    use super::impls::TokioRuntime;
    use super::{Clock, Random, Runtime};

    // Small tokio runtime wrapper — each test constructs its own to
    // avoid any shared-state coupling. Under `!send` we wrap in a
    // `LocalSet` because tokio's `spawn_local` (which our `!send`
    // Runtime impl uses) requires one; under `send` a plain
    // `block_on` is enough.
    #[cfg(feature = "send")]
    fn tokio_test<F>(fut: F) -> F::Output
    where
        F: core::future::Future,
    {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("build tokio current-thread runtime");
        rt.block_on(fut)
    }

    #[cfg(not(feature = "send"))]
    fn tokio_test<F>(fut: F) -> F::Output
    where
        F: core::future::Future,
    {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("build tokio current-thread runtime");
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, fut)
    }

    // -----------------------------------------------------------------------
    // Clock tests
    // -----------------------------------------------------------------------

    #[test]
    fn monotonic_now_is_non_decreasing() {
        let clock = TokioRuntime::new();
        let a = clock.monotonic_now();
        // Two successive reads with no sleep — the second must be >=
        // the first. This is monotonicity in the weak sense.
        let b = clock.monotonic_now();
        assert!(b >= a, "monotonic clock went backwards: {a:?} -> {b:?}");
    }

    #[test]
    fn sleep_advances_monotonic_clock_by_requested_duration() {
        tokio_test(async {
            let clock = TokioRuntime::new();
            let before = clock.monotonic_now();
            let asked = Duration::from_millis(5);
            clock.sleep(asked).await;
            let after = clock.monotonic_now();
            let elapsed = after - before;
            // Assert at least the requested duration passed. tokio's
            // timer only guarantees "at least" — no upper bound.
            // Allow a tiny slack (1ms) because tokio's timer wheel
            // resolution on some platforms is coarser than the ask;
            // if this test flakes we widen it.
            assert!(
                elapsed + Duration::from_millis(1) >= asked,
                "sleep too short: asked {asked:?}, elapsed {elapsed:?}"
            );
        });
    }

    // -----------------------------------------------------------------------
    // Random tests
    // -----------------------------------------------------------------------

    #[test]
    fn fill_produces_bytes() {
        let rng = TokioRuntime::new();
        let mut buf = [0u8; 32];
        rng.fill(&mut buf).expect("fill should succeed");
        // Statistical smoke test: the probability that a CSPRNG returns
        // 32 zero bytes is 2^-256, so treating any all-zero result as a
        // test failure is fine.
        assert_ne!(buf, [0u8; 32], "CSPRNG returned all-zero buffer");
    }

    #[test]
    fn fill_produces_different_bytes_on_successive_calls() {
        let rng = TokioRuntime::new();
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        rng.fill(&mut a).expect("fill a");
        rng.fill(&mut b).expect("fill b");
        // Probability of a full 32-byte collision from a CSPRNG is
        // 2^-256 — a test asserting inequality is effectively certain
        // to hold.
        assert_ne!(a, b, "two CSPRNG fills produced identical output");
    }

    #[test]
    fn empty_fill_is_ok() {
        let rng = TokioRuntime::new();
        let mut buf: [u8; 0] = [];
        rng.fill(&mut buf).expect("empty fill should succeed");
    }

    // -----------------------------------------------------------------------
    // Runtime (spawn) tests
    // -----------------------------------------------------------------------

    #[test]
    fn spawn_returns_future_output() {
        tokio_test(async {
            let rt = TokioRuntime::new();
            let fut = rt.spawn(async { 42u32 });
            assert_eq!(fut.await, 42);
        });
    }

    #[test]
    fn spawn_runs_future_concurrently() {
        // Verify the spawned future makes progress even while the parent
        // is doing other work. We use a oneshot channel: the spawned
        // future signals ready, then the parent asserts it observed the
        // signal before awaiting the spawn result.
        tokio_test(async {
            use tokio::sync::oneshot;
            let rt = TokioRuntime::new();
            let (tx, rx) = oneshot::channel::<()>();
            let fut = rt.spawn(async move {
                tx.send(()).expect("send to parent");
                "hello".to_string()
            });
            // The spawned future must run to at least the send point
            // before we `.await` the spawn's returned future. On a
            // current-thread runtime this exercises tokio's scheduler.
            rx.await.expect("receive from spawned future");
            assert_eq!(fut.await, "hello");
        });
    }

    // -----------------------------------------------------------------------
    // Object-safety sanity — the traits should be usable as `dyn`.
    // (Runtime is NOT object-safe on account of its generic method; that
    // is intentional — you can't spawn a heterogeneous future through a
    // dyn call anyway. Clock and Random should be object-safe.)
    // -----------------------------------------------------------------------

    #[test]
    fn clock_and_random_are_object_safe() {
        let rt = TokioRuntime::new();
        let _dyn_clock: &dyn Clock = &rt;
        let _dyn_random: &dyn Random = &rt;
    }
}
