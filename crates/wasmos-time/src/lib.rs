//! `wasmos-time` — shared clock primitives.
//!
//! S0 of ADR-0015. Hoists the [`Clock`] trait so WasmOS services that
//! need wall-clock or monotonic-clock reads (`wasmos-chronos`,
//! `wasmos-scheduler`, `wasmos-capability-authority` TTL enforcement,
//! future retention compactor, audit rotation) share one abstraction
//! and one virtual clock for deterministic tests.
//!
//! The trait carries three methods:
//!
//! - [`Clock::now_unix`] — wall-clock seconds since Unix epoch.
//! - [`Clock::now_ns`] — wall-clock nanoseconds since Unix epoch.
//! - [`Clock::monotonic_ns`] — monotonic nanoseconds since an
//!   unspecified fixed epoch. Independent of wall-clock jumps.
//!
//! Wall-clock time is used for schedule semantics. Monotonic time is
//! used for lease durations, timeout measurement, retry backoff, and
//! heartbeat intervals. See Chronos design spec §37 for the split.
//!
//! [`SystemClock`] reads `SystemTime::now()` / `Instant::now()` for
//! production use. [`VirtualClock`] is a manually-advanced clock for
//! tests — its wall-clock and monotonic reads share one counter so
//! tests can advance time deterministically without threading two
//! clocks through the code under test.
//!
//! Deliberately does not depend on `tokio`. Tokio-shaped extensions
//! (`instant_at`, `sleep_until`) belong in the crates that own the
//! async runtime coupling (`wasmos-scheduler::engine::Clock` extends
//! this trait; `wasmos-chronos::calendar` will do the same).

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
// Doc-comment prose uses WasmOS / Chronos / ADR-0015 as brand nouns
// rather than rustdoc-linkable items.
#![allow(clippy::doc_markdown)]
#![allow(clippy::module_name_repetitions)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Wall-clock + monotonic-clock read surface. See crate docs.
pub trait Clock: std::fmt::Debug + Send + Sync {
    /// Wall-clock seconds since Unix epoch.
    fn now_unix(&self) -> u64;

    /// Wall-clock nanoseconds since Unix epoch.
    fn now_ns(&self) -> u128;

    /// Monotonic nanoseconds since an unspecified fixed epoch (typically
    /// the first call to the underlying clock). Independent of
    /// wall-clock jumps — use for lease durations, timeout measurement,
    /// retry backoff, and heartbeat intervals.
    fn monotonic_ns(&self) -> u64;
}

/// Production [`Clock`] reading the host wall-clock and monotonic
/// clock. Saturates rather than panics on clock skew.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl SystemClock {
    fn boot_instant() -> Instant {
        static CELL: OnceLock<Instant> = OnceLock::new();
        *CELL.get_or_init(Instant::now)
    }
}

impl Clock for SystemClock {
    fn now_unix(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    fn now_ns(&self) -> u128 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    }

    fn monotonic_ns(&self) -> u64 {
        let elapsed = Instant::now().saturating_duration_since(Self::boot_instant());
        u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX)
    }
}

/// Manually-advanced [`Clock`] for deterministic tests.
///
/// Wall-clock and monotonic reads share one counter you advance with
/// [`VirtualClock::advance`] or set with [`VirtualClock::set_unix`].
/// Cheap to clone (state lives behind an [`Arc`]) so tests can hand
/// copies to multiple services without threading a lock through the
/// code under test.
#[derive(Debug, Default, Clone)]
pub struct VirtualClock {
    inner: Arc<VirtualState>,
}

#[derive(Debug, Default)]
struct VirtualState {
    ns: AtomicU64,
}

impl VirtualClock {
    /// Construct a clock at time zero.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the wall-clock instant. Also becomes the monotonic anchor.
    pub fn set_unix(&self, seconds: u64) {
        self.inner
            .ns
            .store(seconds.saturating_mul(1_000_000_000), Ordering::SeqCst);
    }

    /// Advance the clock by `nanos`. Applies to both wall-clock and
    /// monotonic reads.
    pub fn advance(&self, nanos: u64) {
        self.inner.ns.fetch_add(nanos, Ordering::SeqCst);
    }
}

impl Clock for VirtualClock {
    fn now_unix(&self) -> u64 {
        self.inner.ns.load(Ordering::SeqCst) / 1_000_000_000
    }

    fn now_ns(&self) -> u128 {
        u128::from(self.inner.ns.load(Ordering::SeqCst))
    }

    fn monotonic_ns(&self) -> u64 {
        self.inner.ns.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::{Clock, SystemClock, VirtualClock};

    #[test]
    fn system_clock_reads_time() {
        let clock = SystemClock;
        // Sanity: after 2023-11-14 the unix time exceeds 1.7e9.
        assert!(clock.now_unix() > 1_700_000_000);
        assert!(clock.now_ns() > 1_700_000_000_000_000_000);
    }

    #[test]
    fn virtual_clock_advances() {
        let clock = VirtualClock::new();
        clock.set_unix(1_800_000_000);
        assert_eq!(clock.now_unix(), 1_800_000_000);
        clock.advance(500_000_000);
        assert_eq!(clock.now_ns(), 1_800_000_000_500_000_000);
    }

    #[test]
    fn virtual_clock_monotonic_matches_wall() {
        let clock = VirtualClock::new();
        clock.advance(1_000_000_000);
        assert_eq!(clock.monotonic_ns(), 1_000_000_000);
        assert_eq!(clock.now_unix(), 1);
    }
}
