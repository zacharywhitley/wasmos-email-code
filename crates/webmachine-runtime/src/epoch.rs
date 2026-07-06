//! Epoch bumper — a single tokio task per execd that periodically
//! calls [`Engine::increment_epoch`] so long-running guests can
//! yield cooperatively via
//! [`Store::epoch_deadline_async_yield_and_update`].
//!
//! # Why one bumper per execd
//!
//! There is one [`Engine`] per execd (built inside [`crate::Runtime`]
//! `::new`).  Wasmtime's epoch counter is `AtomicU64` on the Engine.
//! Every Store that opts in via `epoch_deadline_async_yield_and_update`
//! observes the same monotonically-increasing epoch.  A single ticker
//! task therefore serves every cell that's currently executing —
//! adding cells does not add ticker tasks, and removing cells does
//! not stop the ticker.  This is exactly the shape the wasmtime docs
//! recommend for "cooperative timeslicing of multiple CPU-bound Wasm
//! guests in different stores" (see `wasmtime-45.0.3/src/runtime/store/async_.rs:118-125`).
//!
//! # Weak-ref lifecycle
//!
//! The bumper holds a [`wasmtime::EngineWeak`] rather than an
//! [`Engine`].  Rationale (from `wasmtime-45.0.3/src/engine.rs:840-846`):
//!
//! > "When performing `increment_epoch` in a separate thread, consider
//! > using [`Engine::weak`] […] so that the epoch ticking thread does
//! > not keep an [`Engine`] alive longer than any of its consumers."
//!
//! If every strong `Engine` reference is dropped (e.g. the runtime
//! itself is torn down without the shutdown token firing), upgrading
//! the weak returns `None` and the bumper exits its loop.  This is
//! the belt to the shutdown-token's braces — the bumper terminates
//! cleanly under BOTH signals.
//!
//! # Shutdown
//!
//! The caller (execd's `main.rs` in Stage 3) holds a
//! [`CancellationToken`] and calls `.cancel()` during graceful
//! shutdown.  The bumper's `select!` loop wakes on the cancel branch,
//! returns immediately, and the [`JoinHandle`] resolves.

use std::time::Duration;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use wasmtime::Engine;

/// Spawn a tokio task that repeatedly calls
/// [`Engine::increment_epoch`] at approximately `tick` intervals.
///
/// The task exits when *either*:
///
/// * `shutdown.is_cancelled()` becomes true — the normal graceful
///   shutdown path.
/// * `engine.weak().upgrade()` yields `None` — the last strong
///   `Engine` was dropped without the token being cancelled (test
///   scenario, or a bug in the caller — still handled cleanly).
///
/// The returned [`JoinHandle`] resolves with `()` in both cases; a
/// caller who wants to wait for the loop to drain can `.await` it
/// after `shutdown.cancel()`.
///
/// # Ticker precision
///
/// This is `tokio::time::sleep`-based, not `interval`-based.
/// Precision is bounded by the tokio runtime's timer resolution
/// (typically ~1ms).  A tick of 10ms is a reasonable minimum; a tick
/// of 100ms is the phase3-isolation-design's recommended default
/// (bounds interruption latency to 100ms without spending measurable
/// CPU on the bump itself).
pub fn start_epoch_bumper(
    engine: Engine,
    tick: Duration,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    // Hold the weak, drop the strong reference — the ticker task
    // must NOT keep an Engine alive on its own.
    let weak = engine.weak();
    drop(engine);

    tokio::spawn(async move {
        loop {
            // Bias the shutdown branch by placing it first — a
            // `cancel()` racing with a `sleep` boundary should exit
            // promptly rather than getting one more bump in.
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => {
                    return;
                }
                _ = tokio::time::sleep(tick) => {}
            }

            // Upgrade the weak to a strong reference for exactly the
            // duration of the increment.  If the last strong Engine
            // ref was dropped between our sleep and the upgrade, exit
            // — nothing left to serve.
            match weak.upgrade() {
                Some(engine) => engine.increment_epoch(),
                None => return,
            }
        }
    })
}
