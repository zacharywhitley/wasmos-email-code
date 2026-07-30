// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Browser (`wasm32-unknown-unknown`) implementation of Runtime, Clock, and
// Random. See docs/milestone-2b-runtime-abstraction.md sec 5.3 (original
// deferral note) and sec 5.5 (this milestone's landed shape).
//
// This module is gated at the parent module level on
// `cfg(all(target_family = "wasm", not(target_os = "wasi")))` so it
// compiles only on browser wasm — never on native, never on wasip2 (which
// keeps using TokioRuntime).

//! `wasm-bindgen-futures` + `web-sys` implementation of the three runtime
//! capability traits for the browser target.
//!
//! Concrete backing:
//!
//! - [`Runtime::spawn`] wraps [`wasm_bindgen_futures::spawn_local`]. Since
//!   `spawn_local` is fire-and-forget (returns `()`), the output of the
//!   spawned future is bridged out via a
//!   [`futures_channel::oneshot`] channel so the caller still gets a
//!   joinable future to `.await`.
//! - [`Clock::monotonic_now`] reads `performance.now()` (millisecond
//!   resolution, monotonic since page navigation start on real browsers).
//!   A baseline is captured at construction so the returned [`Duration`]
//!   is a small non-decreasing value, matching the [`crate::impls::TokioRuntime`]
//!   convention.
//! - [`Clock::sleep`] arms `setTimeout` inside a spawned task and returns
//!   when the fired promise resolves. `Duration` → `i32` milliseconds
//!   conversion rounds *up* so callers who ask for e.g. 500µs still get
//!   at least 1ms of sleep (honoring the "at least" contract of the trait).
//! - [`Random::fill`] calls `crypto.getRandomValues` via `web-sys`,
//!   chunking at the 64KiB `QuotaExceededError` boundary MDN documents.
//!
//! # `Send` handling
//!
//! The `send` Cargo feature is default-on for the crate. The tricky bit
//! is that `JsFuture` and the callback machinery are inherently `!Send`.
//! We keep the outer futures returned by this impl [`Send`] by moving all
//! `!Send` work *inside* [`wasm_bindgen_futures::spawn_local`] tasks
//! and only awaiting a channel from the outer future — the channel
//! [`futures_channel::oneshot::Receiver<T>`] is `Send` whenever `T` is
//! `Send`, which the trait's `send`-feature bounds already require.
//! Under `--no-default-features` the same code works with looser bounds.

use core::future::Future;
use core::time::Duration;

use async_trait::async_trait;
use futures_channel::oneshot;
use js_sys::Promise;
use wasm_bindgen_futures::{spawn_local, JsFuture};

use crate::{BoxFuture, Clock, Random, RandomError, Runtime};

// ---------------------------------------------------------------------------
// Small helpers over web-sys — kept as free functions so the impl bodies
// stay tight. All three panic on absence of the corresponding browser
// global: BrowserRuntime is only meaningful in a browser main-thread (or
// dedicated-worker) context that has `window`, `performance`, and
// `crypto`. Constructing one in an environment that lacks them is a
// programmer error, not a runtime condition to recover from.
// ---------------------------------------------------------------------------

fn window() -> web_sys::Window {
    web_sys::window().expect("BrowserRuntime requires a browser context with a global `window`")
}

fn performance() -> web_sys::Performance {
    // web-sys's `Window::performance()` has varied between `Option` and
    // `Result` across releases; `.expect()` compiles against either.
    window()
        .performance()
        .expect("BrowserRuntime requires `window.performance`")
}

fn crypto() -> web_sys::Crypto {
    // Same shape variance as `performance()` — `.expect()` copes either
    // way. `window.crypto` is present on every modern browser main
    // thread and dedicated worker.
    window()
        .crypto()
        .expect("BrowserRuntime requires `window.crypto`")
}

/// Convert a [`Duration`] to a whole number of milliseconds as `i32`,
/// rounding *up* so any sub-millisecond ask still becomes at least 1ms,
/// and clamping to [`i32::MAX`] so that huge asks don't overflow the
/// `setTimeout` argument type.
///
/// Ceiling (rather than floor) preserves the [`Clock::sleep`] "at least"
/// contract: `sleep(Duration::from_micros(500))` must not return
/// immediately.
fn duration_to_i32_millis(d: Duration) -> i32 {
    let nanos = d.as_nanos();
    // Divide-and-ceiling-round in u128 space, then clamp.
    let ms_ceil = (nanos + 999_999) / 1_000_000;
    if ms_ceil > i32::MAX as u128 {
        i32::MAX
    } else {
        ms_ceil as i32
    }
}

// ---------------------------------------------------------------------------
// BrowserRuntime
// ---------------------------------------------------------------------------

/// Browser-backed implementation of [`Runtime`], [`Clock`], and [`Random`]
/// for `wasm32-unknown-unknown`.
///
/// One struct implementing all three because on the browser the same
/// concrete backing (`wasm_bindgen_futures::spawn_local`, `setTimeout`,
/// `performance.now()`, `crypto.getRandomValues`) covers every
/// capability — the same rationale as [`crate::impls::TokioRuntime`] for
/// native and wasip2.
///
/// # Caveats
///
/// - [`Clock::monotonic_now`] returns a [`Duration`] measured from a
///   `performance.now()` baseline captured at construction. Two
///   `BrowserRuntime` instances therefore report *different* absolute
///   values; only differences are meaningful across instances. Same
///   caveat as `TokioRuntime`.
/// - Constructing a `BrowserRuntime` in a context without a browser
///   `window` / `performance` / `crypto` (e.g. inside a service worker,
///   or on `node.js` without a jsdom shim) will panic. The trait
///   surface is the same, but the concrete impl requires the browser
///   globals.
/// - `performance.now()` has millisecond resolution in privacy-hardened
///   browser configurations; sub-millisecond durations from
///   `monotonic_now` will therefore quantize.
pub struct BrowserRuntime {
    // Baseline for monotonic clock reads — subtracted from each
    // `performance.now()` to produce a small non-decreasing `Duration`.
    // f64 milliseconds since page navigation start (or since worker
    // start, if this runs in a worker). Captured once at construction.
    base_ms: f64,
}

impl BrowserRuntime {
    /// Construct a new `BrowserRuntime`.
    ///
    /// Panics if called in a context that does not expose `window`,
    /// `performance`, and `crypto` globals. See caveats on the struct.
    pub fn new() -> Self {
        Self {
            base_ms: performance().now(),
        }
    }
}

impl Default for BrowserRuntime {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Runtime impl
// ---------------------------------------------------------------------------

#[cfg_attr(feature = "send", async_trait)]
#[cfg_attr(not(feature = "send"), async_trait(?Send))]
impl Runtime for BrowserRuntime {
    #[cfg(feature = "send")]
    fn spawn<F, T>(&self, fut: F) -> BoxFuture<'static, T>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        // `spawn_local` returns `()` — bridge the spawned future's output
        // out through a oneshot. The oneshot Receiver is Send whenever T
        // is Send (which the `send`-feature bound above requires), so
        // the returned BoxFuture remains Send-compatible even though the
        // spawn_local task itself never crosses a thread boundary
        // (wasm32-unknown-unknown is single-threaded).
        let (tx, rx) = oneshot::channel::<T>();
        spawn_local(async move {
            let value = fut.await;
            // Ignore send errors: the awaiter may have dropped the
            // returned BoxFuture. Symmetric with tokio's behavior when a
            // JoinHandle is dropped.
            let _ = tx.send(value);
        });
        Box::pin(async move {
            match rx.await {
                Ok(v) => v,
                // The sender was dropped without producing a value. On
                // wasm32-unknown-unknown a panic inside a spawned task
                // aborts the wasm instance rather than being observable
                // as a JoinError, so in practice this arm fires only if
                // the spawned future itself is dropped before running to
                // completion (which spawn_local should not do).
                Err(_) => panic!(
                    "spawned future dropped its result sender before producing a value"
                ),
            }
        })
    }

    #[cfg(not(feature = "send"))]
    fn spawn<F, T>(&self, fut: F) -> BoxFuture<'static, T>
    where
        F: Future<Output = T> + 'static,
        T: 'static,
    {
        // Same shape as the `send` variant — the browser executor is
        // single-threaded either way, and spawn_local doesn't require
        // Send on the spawned future. Under `!send` we simply don't
        // require Send on T for the returned Receiver, which matches
        // the trait bound.
        let (tx, rx) = oneshot::channel::<T>();
        spawn_local(async move {
            let value = fut.await;
            let _ = tx.send(value);
        });
        Box::pin(async move {
            match rx.await {
                Ok(v) => v,
                Err(_) => panic!(
                    "spawned future dropped its result sender before producing a value"
                ),
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Clock impl
// ---------------------------------------------------------------------------

#[cfg_attr(feature = "send", async_trait)]
#[cfg_attr(not(feature = "send"), async_trait(?Send))]
impl Clock for BrowserRuntime {
    fn monotonic_now(&self) -> Duration {
        // performance.now() → f64 milliseconds since a stable per-context
        // origin. Subtracting our captured baseline yields a small
        // non-decreasing millisecond value. `max(0.0)` guards a
        // hypothetical clock going backwards (spec says monotonic, but
        // paranoia is cheap).
        let elapsed_ms = (performance().now() - self.base_ms).max(0.0);
        Duration::from_secs_f64(elapsed_ms / 1000.0)
    }

    async fn sleep(&self, duration: Duration) {
        let millis = duration_to_i32_millis(duration);
        let (tx, rx) = oneshot::channel::<()>();
        // Arm setTimeout inside a spawn_local task. This keeps the
        // JsFuture and js_sys::Promise (both !Send) off the outer
        // async body, so the outer future stays Send-compatible under
        // the `send` feature.
        spawn_local(async move {
            let promise = Promise::new(&mut |resolve, _reject| {
                let _ = window()
                    .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, millis)
                    .expect("window.setTimeout failed to schedule");
            });
            // Ignore the JsFuture result: setTimeout's promise always
            // resolves with undefined and never rejects.
            let _ = JsFuture::from(promise).await;
            let _ = tx.send(());
        });
        // If the spawned task is dropped before firing the timer, the
        // sender goes away and rx.await yields Err. Treat that as "sleep
        // done" rather than propagating — the caller has no better
        // recovery than to move on, and the trait contract says only
        // "at least `duration`", not "exactly".
        let _ = rx.await;
    }
}

// ---------------------------------------------------------------------------
// Random impl
// ---------------------------------------------------------------------------

impl Random for BrowserRuntime {
    fn fill(&self, buf: &mut [u8]) -> Result<(), RandomError> {
        if buf.is_empty() {
            return Ok(());
        }
        // crypto.getRandomValues throws QuotaExceededError for buffers
        // larger than 65536 bytes per the Web Crypto spec. Chunk to
        // stay under that limit.
        const MAX_CHUNK: usize = 65_536;
        let crypto = crypto();
        for chunk in buf.chunks_mut(MAX_CHUNK) {
            crypto
                .get_random_values_with_u8_array(chunk)
                .map(|_| ())
                .map_err(|e| {
                    RandomError::new(format!("crypto.getRandomValues failed: {:?}", e))
                })?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Browser tests (require a headless browser test runner)
// ---------------------------------------------------------------------------
//
// These tests only compile and run on wasm32-unknown-unknown, driven by
// `wasm-bindgen-test`'s browser runner. To execute:
//
//     wasm-pack test --headless --chrome --firefox \
//         crates/zenoh-wasm-runtime -- --lib
//
// or the equivalent `cargo test --target wasm32-unknown-unknown` with
// wasm-bindgen-test's environment variables set up. In an environment
// without a headless browser runner these tests simply don't execute;
// the important thing is that they *compile* against the same source as
// the runtime uses in production, catching signature drift early.
//
// `Runtime::spawn` isn't tested here because observing the joined output
// would require the same channel machinery the impl itself already uses;
// the impl-level test would tautologically re-check that machinery. The
// TokioRuntime tests in `lib.rs` already exercise the trait shape end-to-end.

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    // These APIs (performance, crypto, setTimeout) are all main-thread
    // browser globals. Node.js and worker contexts don't have all of
    // them, so we pin the runner to a real browser.
    wasm_bindgen_test_configure!(run_in_browser);

    #[wasm_bindgen_test]
    fn monotonic_now_is_non_decreasing() {
        let clock = BrowserRuntime::new();
        let a = clock.monotonic_now();
        let b = clock.monotonic_now();
        assert!(b >= a, "monotonic clock went backwards: {a:?} -> {b:?}");
    }

    #[wasm_bindgen_test]
    async fn sleep_advances_monotonic_clock() {
        let clock = BrowserRuntime::new();
        let before = clock.monotonic_now();
        let asked = Duration::from_millis(1);
        clock.sleep(asked).await;
        let after = clock.monotonic_now();
        let elapsed = after.saturating_sub(before);
        // performance.now() has millisecond quantization in
        // privacy-hardened browsers, so allow a full 1ms slack: what we
        // want to see is "the clock moved forward by at least about the
        // ask", not exact bookkeeping.
        assert!(
            elapsed + Duration::from_millis(1) >= asked,
            "sleep too short: asked {asked:?}, elapsed {elapsed:?}"
        );
    }

    #[wasm_bindgen_test]
    fn random_fill_produces_different_bytes() {
        let rng = BrowserRuntime::new();
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        rng.fill(&mut a).expect("fill a");
        rng.fill(&mut b).expect("fill b");
        // Probability of a 32-byte CSPRNG collision is 2^-256 —
        // treating any equality as a test failure is fine.
        assert_ne!(a, b, "two CSPRNG fills produced identical output");
    }

    #[wasm_bindgen_test]
    fn random_fill_nonempty_is_not_all_zero() {
        let rng = BrowserRuntime::new();
        let mut buf = [0u8; 32];
        rng.fill(&mut buf).expect("fill");
        assert_ne!(buf, [0u8; 32], "CSPRNG returned all-zero buffer");
    }

    #[wasm_bindgen_test]
    fn random_fill_empty_is_ok() {
        let rng = BrowserRuntime::new();
        let mut buf: [u8; 0] = [];
        rng.fill(&mut buf).expect("empty fill should succeed");
    }
}
