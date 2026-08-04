//! Observer hooks for the shared `ObjectStoreHost` impl.
//!
//! `NoopObserver` costs nothing (each hook is a `#[inline]` empty method).
//! `AtomicStatsObserver` records per-op counts, wall-time, byte totals, and a
//! high-water mark of concurrent in-flight ops -- what `bench` uses to
//! quantify the "guest is single-fibered so max-in-flight = 1" serialization.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Which object-store op is running. Kept separate from any WIT type so the
/// observer stays a pure host concern.
#[derive(Copy, Clone, Debug)]
pub enum OpKind {
    Get,
    GetRange,
    Head,
    Put,
    Delete,
    List,
    Copy,
}

/// Called before/after every `ObjectStoreHost` method. Implementations must be
/// cheap: they are called on the guest fiber's critical path.
///
/// `enter` runs before the underlying `object_store` call; `leave` runs after,
/// with the elapsed wall time and any transferred byte counts (0 when the op
/// doesn't move bytes, e.g. head/delete/list/copy).
///
/// `batch_call` records ONE WIT-boundary entry (a `*-many` invocation) with
/// the number of sub-requests it fanned out to. This is orthogonal to
/// `enter`/`leave`, which fire per sub-request; together they let a caller
/// see e.g. "2 batch calls, 30 sub-ops, max-in-flight=8".
pub trait ObjectStoreObserver: Send + Sync + 'static {
    #[inline]
    fn enter(&self, _op: OpKind) {}
    #[inline]
    fn leave(&self, _op: OpKind, _elapsed_ns: u64, _bytes_get: u64, _bytes_put: u64) {}
    #[inline]
    fn batch_call(&self, _op: OpKind, _sub_count: usize) {}
}

/// Zero-cost observer for consumers that don't need instrumentation.
pub struct NoopObserver;
impl ObjectStoreObserver for NoopObserver {}

/// Per-op counters + running byte totals + a max-in-flight high-water mark.
/// The whole struct is `Send + Sync` and can be shared through `Arc` between
/// the wasmtime `Store` and the driver that reads snapshots between phases.
#[derive(Default)]
pub struct AtomicStatsObserver {
    gets: AtomicU64,
    get_ranges: AtomicU64,
    heads: AtomicU64,
    puts: AtomicU64,
    deletes: AtomicU64,
    lists: AtomicU64,
    copies: AtomicU64,
    busy_ns: AtomicU64,
    bytes_get: AtomicU64,
    bytes_put: AtomicU64,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    /// Count of distinct `*-many` WIT invocations (guest fiber suspensions
    /// that carried a batch). Separate from `gets`/`puts`/... which count
    /// sub-requests.
    batch_calls: AtomicU64,
    /// Sum of sub-request counts across all batch calls. `batch_sub_total /
    /// batch_calls` is the mean batch size.
    batch_sub_total: AtomicU64,
}

impl AtomicStatsObserver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read every counter. `max_in_flight` reads the current high-water
    /// mark; for a per-window peak use [`Self::reset_peak`] at the window
    /// start, then compare snapshots with `Sub` -- the delta's
    /// `max_in_flight` reflects only the samples taken inside the window.
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            gets: self.gets.load(Ordering::Relaxed),
            get_ranges: self.get_ranges.load(Ordering::Relaxed),
            heads: self.heads.load(Ordering::Relaxed),
            puts: self.puts.load(Ordering::Relaxed),
            deletes: self.deletes.load(Ordering::Relaxed),
            lists: self.lists.load(Ordering::Relaxed),
            copies: self.copies.load(Ordering::Relaxed),
            busy_ns: self.busy_ns.load(Ordering::Relaxed),
            bytes_get: self.bytes_get.load(Ordering::Relaxed),
            bytes_put: self.bytes_put.load(Ordering::Relaxed),
            max_in_flight: self.max_in_flight.load(Ordering::Relaxed),
            batch_calls: self.batch_calls.load(Ordering::Relaxed),
            batch_sub_total: self.batch_sub_total.load(Ordering::Relaxed),
        }
    }

    /// Reset `max_in_flight` to the current `in_flight` value. Call this at
    /// the start of a measurement window if you want the subsequent
    /// `snapshot()` diff's `max_in_flight` to reflect the peak observed
    /// only inside that window (rather than a running high-water mark
    /// carried forward from earlier phases).
    pub fn reset_peak(&self) {
        let now = self.in_flight.load(Ordering::SeqCst);
        self.max_in_flight.store(now, Ordering::SeqCst);
    }
}

impl ObjectStoreObserver for AtomicStatsObserver {
    fn enter(&self, op: OpKind) {
        let counter = match op {
            OpKind::Get => &self.gets,
            OpKind::GetRange => &self.get_ranges,
            OpKind::Head => &self.heads,
            OpKind::Put => &self.puts,
            OpKind::Delete => &self.deletes,
            OpKind::List => &self.lists,
            OpKind::Copy => &self.copies,
        };
        counter.fetch_add(1, Ordering::Relaxed);

        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        let mut cur = self.max_in_flight.load(Ordering::SeqCst);
        while now > cur {
            match self.max_in_flight.compare_exchange(
                cur,
                now,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(v) => cur = v,
            }
        }
    }

    fn leave(&self, _op: OpKind, elapsed_ns: u64, bytes_get: u64, bytes_put: u64) {
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.busy_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
        if bytes_get > 0 {
            self.bytes_get.fetch_add(bytes_get, Ordering::Relaxed);
        }
        if bytes_put > 0 {
            self.bytes_put.fetch_add(bytes_put, Ordering::Relaxed);
        }
    }

    fn batch_call(&self, _op: OpKind, sub_count: usize) {
        self.batch_calls.fetch_add(1, Ordering::Relaxed);
        self.batch_sub_total
            .fetch_add(sub_count as u64, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Default)]
pub struct StatsSnapshot {
    pub gets: u64,
    pub get_ranges: u64,
    pub heads: u64,
    pub puts: u64,
    pub deletes: u64,
    pub lists: u64,
    pub copies: u64,
    pub busy_ns: u64,
    pub bytes_get: u64,
    pub bytes_put: u64,
    pub max_in_flight: usize,
    /// Count of distinct `*-many` WIT invocations.
    pub batch_calls: u64,
    /// Sum of sub-request counts across `batch_calls`.
    pub batch_sub_total: u64,
}

impl std::ops::Sub for StatsSnapshot {
    type Output = StatsSnapshot;
    fn sub(self, o: StatsSnapshot) -> StatsSnapshot {
        StatsSnapshot {
            gets: self.gets - o.gets,
            get_ranges: self.get_ranges - o.get_ranges,
            heads: self.heads - o.heads,
            puts: self.puts - o.puts,
            deletes: self.deletes - o.deletes,
            lists: self.lists - o.lists,
            copies: self.copies - o.copies,
            busy_ns: self.busy_ns - o.busy_ns,
            bytes_get: self.bytes_get - o.bytes_get,
            bytes_put: self.bytes_put - o.bytes_put,
            // max_in_flight is NOT a delta: it's the peak reported by the
            // most recent snapshot. If the caller reset the peak at the
            // window start (see AtomicStatsObserver::reset_peak), this
            // reflects the peak inside the window; otherwise it's a
            // running high-water mark up to `self`.
            max_in_flight: self.max_in_flight,
            batch_calls: self.batch_calls - o.batch_calls,
            batch_sub_total: self.batch_sub_total - o.batch_sub_total,
        }
    }
}

impl StatsSnapshot {
    pub fn add(self, o: StatsSnapshot) -> StatsSnapshot {
        StatsSnapshot {
            gets: self.gets + o.gets,
            get_ranges: self.get_ranges + o.get_ranges,
            heads: self.heads + o.heads,
            puts: self.puts + o.puts,
            deletes: self.deletes + o.deletes,
            lists: self.lists + o.lists,
            copies: self.copies + o.copies,
            busy_ns: self.busy_ns + o.busy_ns,
            bytes_get: self.bytes_get + o.bytes_get,
            bytes_put: self.bytes_put + o.bytes_put,
            max_in_flight: self.max_in_flight.max(o.max_in_flight),
            batch_calls: self.batch_calls + o.batch_calls,
            batch_sub_total: self.batch_sub_total + o.batch_sub_total,
        }
    }

    pub fn calls(&self) -> u64 {
        self.gets
            + self.get_ranges
            + self.heads
            + self.puts
            + self.deletes
            + self.lists
            + self.copies
    }

    pub fn print(&self, label: &str, wall_ms: f64) {
        let calls = self.calls();
        let busy_ms = self.busy_ns as f64 / 1e6;
        println!(
            "  [{label}] wall {wall_ms:.1} ms | {calls} import calls | host-busy {busy_ms:.1} ms \
             ({:.1}% of wall) | max-in-flight {}",
            if wall_ms > 0.0 {
                100.0 * busy_ms / wall_ms
            } else {
                0.0
            },
            self.max_in_flight,
        );
        println!(
            "        get={} get_range={} head={} put={} delete={} list={} copy={} | \
             GET {} KiB, PUT {} KiB",
            self.gets,
            self.get_ranges,
            self.heads,
            self.puts,
            self.deletes,
            self.lists,
            self.copies,
            self.bytes_get / 1024,
            self.bytes_put / 1024,
        );
        if calls > 0 {
            println!(
                "        mean host latency/call: {:.2} ms",
                busy_ms / calls as f64
            );
        }
    }
}
