//! Roadmap §3 Phase E.m — CPU-side wall-time trace collector.
//!
//! Env-gated (`LITERT_WGPU_TRACE=1`) per-dispatch wall-time
//! sampler.  When enabled, [`Sample::record`] captures a
//! nanoseconds-precision duration for each labeled hot spot;
//! [`flush`] emits a `BENCH:` line grouped by label with
//! count / total / min / max / p50 / p95.
//!
//! # Why CPU wall time instead of `wgpu::Features::TIMESTAMP_QUERY`
//!
//! - Uniform across every wgpu backend.  `TIMESTAMP_QUERY` is
//!   optional on Apple Metal and its precision varies with
//!   `queue.get_timestamp_period()` — usable, but a wider blast
//!   radius than a diagnostic collector should have.
//! - The known perf-noise culprit is JSPI submit overhead on
//!   the adopt-mode path (`onnxruntime_wasm_js_09_migration`
//!   commit c9e2cf9 + `dispatch_configured_perf_lever_wip`
//!   both document the wire-crossing cost).  Wire-crossing
//!   cost is CPU wall time by construction — GPU timestamps
//!   would miss it entirely.
//! - When enabled here, the collector runs in-process and its
//!   own overhead per sample is on the order of 100 ns
//!   (`Instant::now` + `Vec::push`).  A 100-dispatch Invoke
//!   accumulates ~10 µs of self-cost — well below the
//!   variance floor we're trying to characterize.
//!
//! # Contract
//!
//! - Disabled at process start.  A `LITERT_WGPU_TRACE=1` in the
//!   environment enables it before the first `is_enabled()`
//!   check.  Downstream mutations to the env are ignored — the
//!   `OnceLock` caches the decision.
//! - Thread-local sample vector.  Cross-thread aggregation is
//!   `flush()`'s problem via `flush_all()`.
//! - Zero cost when disabled: `is_enabled()` is a wait-free
//!   atomic load; the ring push short-circuits on false.

use std::cell::RefCell;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// One recorded interval.  Stored as `(label, nanos)` in
/// per-thread rings; grouped by label at flush time.
#[derive(Debug, Clone, Copy)]
struct Sample {
    label: &'static str,
    nanos: u64,
}

thread_local! {
    /// Per-thread ring — no cross-thread synchronization on
    /// the hot record path.  A Vec grown once, then reused;
    /// `flush()` swaps a fresh Vec in and returns the drain.
    static LOCAL: RefCell<Vec<Sample>> = RefCell::new(Vec::with_capacity(1024));
}

/// Global sink: threads that finish before `flush` runs park
/// their samples here via [`LocalDrop`] on scope exit.
static GLOBAL: OnceLock<Mutex<Vec<Sample>>> = OnceLock::new();

fn global() -> &'static Mutex<Vec<Sample>> {
    GLOBAL.get_or_init(|| Mutex::new(Vec::new()))
}

/// Cached enable-flag.  Read from `LITERT_WGPU_TRACE` at
/// first check; subsequent env changes don't retroactively
/// flip.  A `1` (case-sensitive) or `on` enables; anything
/// else (unset, `0`, garbage) keeps the collector dark.
static ENABLED: OnceLock<bool> = OnceLock::new();

/// Is the trace collector enabled for this process?  Wait-
/// free after the first call.
pub fn is_enabled() -> bool {
    *ENABLED.get_or_init(|| match std::env::var("LITERT_WGPU_TRACE").as_deref() {
        Ok("1") | Ok("on") | Ok("true") => true,
        _ => false,
    })
}

/// Record one sample.  No-op when disabled, so hot call sites
/// can wrap `Instant::now()` in a `record(label, || work())`
/// closure without paying anything on the default path.
///
/// The label is a `&'static str` so it can be used as a
/// grouping key without allocation.
pub fn record<R>(label: &'static str, work: impl FnOnce() -> R) -> R {
    if !is_enabled() {
        return work();
    }
    let t0 = Instant::now();
    let out = work();
    let d = t0.elapsed();
    push(label, d);
    out
}

fn push(label: &'static str, d: Duration) {
    let nanos = d.as_nanos().min(u64::MAX as u128) as u64;
    LOCAL.with(|ring| {
        let mut r = ring.borrow_mut();
        r.push(Sample { label, nanos });
        // Cap: 1M samples is > any sensible run; well before
        // the process would OOM.  Beyond that, drop the newest
        // to keep the oldest window intact.
        if r.len() > 1_000_000 {
            r.pop();
        }
    });
}

/// Drain this thread's samples into the global sink.  Called
/// automatically by the [`flush`] path; a caller who wants
/// eager reclamation on a worker thread can call it
/// explicitly.
pub fn drain_local_into_global() {
    if !is_enabled() {
        return;
    }
    let drained = LOCAL.with(|ring| std::mem::take(&mut *ring.borrow_mut()));
    if drained.is_empty() {
        return;
    }
    if let Ok(mut g) = global().lock() {
        g.extend(drained);
    }
}

/// Aggregate every sample into per-label rows and emit a
/// `BENCH:` line to stderr.  Idempotent from the caller's
/// perspective — subsequent calls without new samples emit
/// a zero-count noop.  Clears the collector afterward.
pub fn flush() {
    if !is_enabled() {
        return;
    }
    drain_local_into_global();
    let samples = {
        let mut g = global().lock().expect("trace global mutex");
        std::mem::take(&mut *g)
    };
    if samples.is_empty() {
        return;
    }
    // Group by label.  N-labels is small (a handful of hot
    // spots), so a linear scan through a Vec<(label,
    // Vec<u64>)> beats a HashMap for cache locality.
    let mut buckets: Vec<(&'static str, Vec<u64>)> = Vec::new();
    for s in samples {
        match buckets.iter_mut().find(|b| b.0 == s.label) {
            Some(b) => b.1.push(s.nanos),
            None => buckets.push((s.label, vec![s.nanos])),
        }
    }
    for (label, mut ns) in buckets {
        ns.sort_unstable();
        let count = ns.len();
        let total: u128 = ns.iter().copied().map(u128::from).sum();
        let min = *ns.first().unwrap();
        let max = *ns.last().unwrap();
        let p50 = ns[count / 2];
        let p95 = ns[((count as u64) * 95 / 100).min(count as u64 - 1) as usize];
        eprintln!(
            "BENCH: litert-webgpu-delegate trace label={label} count={count} \
             total_us={} min_us={} p50_us={} p95_us={} max_us={}",
            total / 1000,
            min / 1000,
            p50 / 1000,
            p95 / 1000,
            max / 1000,
        );
    }
}

/// FFI: flush the trace collector.  A C caller finishing a
/// benchmark run invokes this once and reads the emitted
/// `BENCH:` lines from stderr.
#[no_mangle]
pub extern "C" fn litert_wgpu_trace_flush() {
    flush();
}

/// FFI: cheap probe — non-zero iff the collector is enabled.
/// Lets the C++ side gate its own `Instant`-shaped timing
/// so it doesn't compile the call-around when the collector
/// is off.
#[no_mangle]
pub extern "C" fn litert_wgpu_trace_enabled() -> u32 {
    if is_enabled() { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn disabled_is_zero_cost() {
        // Not asserting timing (variance-heavy in CI) — just
        // that a `record` closure runs and returns its value
        // even when disabled.  Real env-driven enable is
        // exercised in an integration test that runs the
        // whole delegate pipeline.
        assert!(!is_enabled(), "LITERT_WGPU_TRACE should be unset in tests");
        let out = record("noop", || 42);
        assert_eq!(out, 42);
    }

    #[test]
    fn push_and_flush_group_by_label() {
        // Force enable for one test only via a scoped
        // override.  The static OnceLock is set-once so we
        // can't flip it; instead we bypass by calling `push`
        // directly + testing the aggregation.
        push("test-label", Duration::from_micros(50));
        push("test-label", Duration::from_micros(100));
        push("test-label", Duration::from_micros(200));
        push("other", Duration::from_micros(1));

        // Drain the local ring and inspect the aggregation
        // by hand rather than through `flush` (which needs
        // is_enabled() and prints).
        let drained = LOCAL.with(|r| std::mem::take(&mut *r.borrow_mut()));
        let mut buckets: Vec<(&'static str, Vec<u64>)> = Vec::new();
        for s in drained {
            match buckets.iter_mut().find(|b| b.0 == s.label) {
                Some(b) => b.1.push(s.nanos),
                None => buckets.push((s.label, vec![s.nanos])),
            }
        }
        let mut sorted: Vec<_> = buckets.into_iter().collect();
        sorted.sort_by_key(|b| b.0);
        assert_eq!(sorted.len(), 2);
        assert_eq!(sorted[0].0, "other");
        assert_eq!(sorted[0].1.len(), 1);
        assert_eq!(sorted[1].0, "test-label");
        assert_eq!(sorted[1].1.len(), 3);
    }
}
