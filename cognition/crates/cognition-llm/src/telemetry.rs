//! §41 derived-metrics rollup — aggregation over the
//! [`crate::UsageEvent`] stream that engines emit.
//!
//! The base `generation-stats` record (an `input_tokens` /
//! `output_tokens` per-generation pair) ships via `UsageEvent`;
//! every Backend impl emits one per generation.  Downstream
//! consumers (planner, dashboard, cost estimator) want the
//! rolled-up view: how many generations, mean/p50/p95/max
//! output-tokens, tokens-per-second, cumulative bytes.  This
//! module supplies that surface without pulling anything larger
//! than `std` — the rollup type is `Clone + Serialize` so a
//! `generation-stats-rollup` WIT record can wrap it later.
//!
//! Not on the hot decode path — samples are pushed as
//! generations complete and rollups are computed on demand.

use core::time::Duration;

use crate::types::UsageEvent;

/// One completed-generation observation.  Timings default to
/// zero when the caller doesn't track them (rollup skips the
/// rate calculation when total wall-clock is zero).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TelemetrySample {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Wall-clock time this generation took end-to-end.  Zero
    /// = untracked (the rollup treats it as "don't include in
    /// tokens-per-second").
    pub wall: Duration,
}

impl TelemetrySample {
    /// Build a sample from a UsageEvent + a wall-clock duration.
    #[must_use]
    pub fn from_usage(u: &UsageEvent, wall: Duration) -> Self {
        Self {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            wall,
        }
    }

    /// Sample with only the token counts (wall = zero — rate is
    /// omitted from the rollup).  Convenience for callers that
    /// don't track per-generation wall-clock.
    #[must_use]
    pub fn from_usage_untimed(u: &UsageEvent) -> Self {
        Self::from_usage(u, Duration::ZERO)
    }
}

/// Rolled-up derived metrics over a collection of samples.  All
/// fields are `Option` on aggregations that don't apply (e.g.
/// `output_tokens_per_second` is `None` when every sample had
/// wall = zero).  Zero samples → every field is `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageRollup {
    /// Number of samples aggregated.
    pub count: u64,
    /// Sum of `input_tokens` across every sample.
    pub input_tokens_total: u64,
    /// Sum of `output_tokens` across every sample.
    pub output_tokens_total: u64,
    /// Mean output tokens per generation (None if count == 0).
    pub output_tokens_mean: Option<f64>,
    /// Median (50th percentile) output tokens per generation
    /// via nearest-rank on the sorted samples.
    pub output_tokens_p50: Option<u64>,
    /// 95th percentile output tokens per generation via
    /// nearest-rank.
    pub output_tokens_p95: Option<u64>,
    /// Maximum output tokens across samples.
    pub output_tokens_max: Option<u64>,
    /// Sum of wall-clock across every sample that carried a
    /// non-zero wall duration.
    pub wall_total: Duration,
    /// Aggregate tokens-per-second across the timed samples —
    /// `sum(output_tokens) / sum(wall_seconds)`.  `None` when
    /// no sample carried timing.
    pub output_tokens_per_second: Option<f64>,
}

impl UsageRollup {
    /// Compute a rollup over an arbitrary sample slice.  Sorts a
    /// local copy of the output-token counts for percentiles;
    /// caller-supplied vector is untouched.
    #[must_use]
    pub fn compute(samples: &[TelemetrySample]) -> Self {
        let count = samples.len() as u64;
        if count == 0 {
            return Self::default();
        }
        let mut out_counts: Vec<u64> = samples.iter().map(|s| s.output_tokens).collect();
        out_counts.sort_unstable();
        let input_tokens_total: u64 = samples.iter().map(|s| s.input_tokens).sum();
        let output_tokens_total: u64 = out_counts.iter().copied().sum();
        let wall_total: Duration = samples.iter().map(|s| s.wall).sum();
        let output_tokens_mean = Some(output_tokens_total as f64 / count as f64);
        let output_tokens_max = out_counts.last().copied();
        let output_tokens_p50 = Some(nearest_rank(&out_counts, 0.5));
        let output_tokens_p95 = Some(nearest_rank(&out_counts, 0.95));
        let output_tokens_per_second = if wall_total > Duration::ZERO {
            let secs = wall_total.as_secs_f64();
            if secs > 0.0 {
                Some(output_tokens_total as f64 / secs)
            } else {
                None
            }
        } else {
            None
        };
        Self {
            count,
            input_tokens_total,
            output_tokens_total,
            output_tokens_mean,
            output_tokens_p50,
            output_tokens_p95,
            output_tokens_max,
            wall_total,
            output_tokens_per_second,
        }
    }
}

/// Nearest-rank percentile over a sorted slice.  `p` is in
/// `[0.0, 1.0]`; the return is `sorted[⌈p·N⌉ - 1]` clamped to
/// the slice length so `p == 0.0` yields the min and `p ==
/// 1.0` yields the max.  Panics on empty input — callers must
/// guard.
fn nearest_rank(sorted: &[u64], p: f64) -> u64 {
    debug_assert!(!sorted.is_empty(), "percentile of empty sample");
    let n = sorted.len();
    // rank in 1..=n
    let mut rank = (p * n as f64).ceil() as usize;
    if rank == 0 {
        rank = 1;
    }
    if rank > n {
        rank = n;
    }
    sorted[rank - 1]
}

/// Mutable accumulator — same wire as [`UsageRollup::compute`]
/// but lets callers push samples over time and rollup on
/// demand.  Reserves the sample buffer to `initial_capacity` at
/// construction; every subsequent `push` is amortized O(1).
#[derive(Clone, Debug, Default)]
pub struct UsageAggregator {
    samples: Vec<TelemetrySample>,
}

impl UsageAggregator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            samples: Vec::with_capacity(cap),
        }
    }

    pub fn push(&mut self, sample: TelemetrySample) {
        self.samples.push(sample);
    }

    pub fn push_usage(&mut self, u: &UsageEvent, wall: Duration) {
        self.push(TelemetrySample::from_usage(u, wall));
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    #[must_use]
    pub fn rollup(&self) -> UsageRollup {
        UsageRollup::compute(&self.samples)
    }

    /// Return every accumulated sample, in insertion order.
    /// Consumers building their own derived views (dashboards,
    /// cost reports) may want the raw stream.
    #[must_use]
    pub fn samples(&self) -> &[TelemetrySample] {
        &self.samples
    }

    /// Drop every accumulated sample.  Constructor-cheap
    /// counterpart to `new` for callers that want to reuse the
    /// buffer.
    pub fn clear(&mut self) {
        self.samples.clear();
    }

    /// Push every `GenerationEvent::Usage(_)` from a slice of
    /// events, pairing each with the caller-supplied `wall`
    /// duration for the generation that produced it.  Every
    /// backend already emits UsageEvents on its
    /// `Stream<GenerationEvent>`; this helper lets a caller
    /// roll telemetry up without every Backend impl reaching
    /// into UsageAggregator directly.
    ///
    /// Note that a single generation emits at most one
    /// UsageEvent per invocation (per Backend contract), so
    /// `wall` is the wall-clock for the WHOLE generation — the
    /// caller measures it around the generate() call and passes
    /// it in verbatim.  Callers with per-token wall-clock (e.g.
    /// speculative decoding that emits multiple usage
    /// checkpoints) can drive `push_usage` directly instead.
    pub fn consume_events(
        &mut self,
        events: &[crate::GenerationEvent],
        wall: core::time::Duration,
    ) {
        for e in events {
            if let crate::GenerationEvent::Usage(u) = e {
                self.push_usage(u, wall);
            }
        }
    }
}

/// Shared, thread-safe handle around a [`UsageAggregator`] —
/// the wire adapters use to route per-generation telemetry
/// into one caller-owned rollup without each backend growing
/// its own aggregator field.
///
/// Constructed once by the app / harness, cloned into every
/// generation site.  `record_from_events` is the fast-path
/// helper on the terminal event slice; `record_sample` is the
/// primitive.
#[derive(Clone, Debug, Default)]
pub struct SharedUsageAggregator {
    inner: std::sync::Arc<std::sync::Mutex<UsageAggregator>>,
}

impl SharedUsageAggregator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Push a pre-built sample.  Silently no-ops if the mutex
    /// is poisoned so a telemetry sink NEVER kills the decode
    /// path — the whole point is bounded blast radius.
    pub fn record_sample(&self, sample: TelemetrySample) {
        if let Ok(mut g) = self.inner.lock() {
            g.push(sample);
        }
    }

    /// Convenience: fold every `Usage(_)` in a slice of
    /// terminal generation events into the shared aggregator
    /// with a single `wall` reading — the same shape every
    /// LlmEngine adapter's `generate()` epilogue can use.
    pub fn record_from_events(
        &self,
        events: &[crate::GenerationEvent],
        wall: core::time::Duration,
    ) {
        if let Ok(mut g) = self.inner.lock() {
            g.consume_events(events, wall);
        }
    }

    /// Snapshot the current rollup.  Cheap — clones the sample
    /// vector under the mutex, then computes outside.
    #[must_use]
    pub fn snapshot(&self) -> UsageRollup {
        match self.inner.lock() {
            Ok(g) => g.rollup(),
            Err(_) => UsageRollup::default(),
        }
    }

    /// How many samples have been recorded.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.lock().map(|g| g.len()).unwrap_or(0)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drop every sample; keeps the buffer allocation.
    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.clear();
        }
    }
}

/// Wrapper around any `Box<dyn Generation>` that times the
/// generation end-to-end and folds the terminal `Usage(_)`
/// event(s) into a [`SharedUsageAggregator`] on drop.
///
/// # Contract
///
/// - `next()` forwards to the wrapped generation, buffering the
///   final `Usage(_)` event(s) so drop-time flush has them.
/// - Wall-clock is measured from construction to drop.
/// - `flush_now()` is provided for callers that want a mid-life
///   flush; drop is idempotent (already-flushed state is a
///   no-op).
///
/// The wrapper is `Send` only, matching `dyn Generation`.
pub struct InstrumentedGeneration {
    inner: Box<dyn crate::engine::Generation>,
    sink: SharedUsageAggregator,
    started: std::time::Instant,
    pending: Vec<crate::UsageEvent>,
    flushed: bool,
}

impl std::fmt::Debug for InstrumentedGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstrumentedGeneration")
            .field("pending_usage_events", &self.pending.len())
            .field("flushed", &self.flushed)
            .finish()
    }
}

impl InstrumentedGeneration {
    pub fn new(
        inner: Box<dyn crate::engine::Generation>,
        sink: SharedUsageAggregator,
    ) -> Self {
        Self {
            inner,
            sink,
            started: std::time::Instant::now(),
            pending: Vec::new(),
            flushed: false,
        }
    }

    /// Push the buffered usage samples into the sink NOW.
    /// Subsequent `flush_now` / drop are no-ops.
    pub fn flush_now(&mut self) {
        if self.flushed {
            return;
        }
        let wall = self.started.elapsed();
        for u in self.pending.drain(..) {
            self.sink
                .record_sample(TelemetrySample::from_usage(&u, wall));
        }
        self.flushed = true;
    }
}

impl crate::engine::Generation for InstrumentedGeneration {
    fn next(
        &mut self,
    ) -> Result<Option<crate::GenerationEvent>, crate::error::GenerationError> {
        let ev = self.inner.next()?;
        if let Some(crate::GenerationEvent::Usage(u)) = &ev {
            self.pending.push(u.clone());
        }
        Ok(ev)
    }

    fn cancel(&mut self) {
        self.inner.cancel();
    }
}

impl Drop for InstrumentedGeneration {
    fn drop(&mut self) {
        // Auto-flush anything buffered — the common case for
        // adapter epilogues that just iterate and let the
        // wrapper close over.
        self.flush_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(input: u64, output: u64, wall_ms: u64) -> TelemetrySample {
        TelemetrySample {
            input_tokens: input,
            output_tokens: output,
            wall: Duration::from_millis(wall_ms),
        }
    }

    #[test]
    fn empty_rollup_is_all_none() {
        let r = UsageRollup::compute(&[]);
        assert_eq!(r.count, 0);
        assert_eq!(r.output_tokens_mean, None);
        assert_eq!(r.output_tokens_p50, None);
        assert_eq!(r.output_tokens_p95, None);
        assert_eq!(r.output_tokens_max, None);
        assert_eq!(r.output_tokens_per_second, None);
        assert_eq!(r.wall_total, Duration::ZERO);
    }

    #[test]
    fn single_sample_percentiles_all_match() {
        let r = UsageRollup::compute(&[u(10, 42, 100)]);
        assert_eq!(r.count, 1);
        assert_eq!(r.input_tokens_total, 10);
        assert_eq!(r.output_tokens_total, 42);
        assert_eq!(r.output_tokens_mean, Some(42.0));
        assert_eq!(r.output_tokens_p50, Some(42));
        assert_eq!(r.output_tokens_p95, Some(42));
        assert_eq!(r.output_tokens_max, Some(42));
        assert_eq!(r.wall_total, Duration::from_millis(100));
        // 42 tokens / 0.1 s = 420 tokens/s
        assert!((r.output_tokens_per_second.unwrap() - 420.0).abs() < 1e-9);
    }

    #[test]
    fn hundred_sample_percentiles_nearest_rank() {
        // 100 samples with output = 1..=100.
        let samples: Vec<_> = (1..=100u64).map(|k| u(0, k, 0)).collect();
        let r = UsageRollup::compute(&samples);
        assert_eq!(r.count, 100);
        // nearest-rank(p=0.5, n=100) = sorted[⌈50⌉ - 1] = sorted[49] = 50
        assert_eq!(r.output_tokens_p50, Some(50));
        // nearest-rank(p=0.95, n=100) = sorted[⌈95⌉ - 1] = sorted[94] = 95
        assert_eq!(r.output_tokens_p95, Some(95));
        assert_eq!(r.output_tokens_max, Some(100));
        // sum(1..=100) = 5050, mean = 50.5
        assert_eq!(r.output_tokens_total, 5050);
        assert!((r.output_tokens_mean.unwrap() - 50.5).abs() < 1e-9);
        assert_eq!(r.output_tokens_per_second, None);
    }

    #[test]
    fn untimed_samples_skip_rate() {
        let r = UsageRollup::compute(&[u(1, 5, 0), u(2, 7, 0)]);
        assert_eq!(r.wall_total, Duration::ZERO);
        assert_eq!(r.output_tokens_per_second, None);
    }

    #[test]
    fn aggregator_push_and_rollup() {
        let mut a = UsageAggregator::with_capacity(4);
        a.push(u(1, 10, 100));
        a.push(u(1, 20, 100));
        a.push(u(1, 30, 100));
        assert_eq!(a.len(), 3);
        let r = a.rollup();
        assert_eq!(r.count, 3);
        assert_eq!(r.input_tokens_total, 3);
        assert_eq!(r.output_tokens_total, 60);
        assert_eq!(r.output_tokens_mean, Some(20.0));
        // Sorted [10, 20, 30]: p50 rank=⌈1.5⌉=2 → 20; p95 rank=⌈2.85⌉=3 → 30
        assert_eq!(r.output_tokens_p50, Some(20));
        assert_eq!(r.output_tokens_p95, Some(30));
        // 60 tokens / 0.3 s = 200 tokens/s
        assert!((r.output_tokens_per_second.unwrap() - 200.0).abs() < 1e-9);
        a.clear();
        assert!(a.is_empty());
    }

    #[test]
    fn consume_events_walks_generation_stream() {
        use crate::GenerationEvent;
        let events = vec![
            GenerationEvent::Text(crate::types::TextEvent { text: "hi".into() }),
            GenerationEvent::Usage(UsageEvent { input_tokens: 3, output_tokens: 5 }),
            // A stream with two usage events (rare — speculative
            // decoding shape) folds both.
            GenerationEvent::Usage(UsageEvent { input_tokens: 3, output_tokens: 7 }),
        ];
        let mut a = UsageAggregator::new();
        a.consume_events(&events, Duration::from_millis(100));
        let r = a.rollup();
        assert_eq!(r.count, 2);
        assert_eq!(r.output_tokens_total, 12);
        assert_eq!(r.wall_total, Duration::from_millis(200));
    }

    #[test]
    fn shared_aggregator_records_across_clones() {
        let s = SharedUsageAggregator::new();
        let s2 = s.clone();
        s.record_sample(u(1, 5, 100));
        s2.record_sample(u(1, 15, 100));
        assert_eq!(s.len(), 2);
        assert_eq!(s2.len(), 2, "clones share the underlying aggregator");
        let r = s.snapshot();
        assert_eq!(r.count, 2);
        assert_eq!(r.output_tokens_total, 20);
    }

    #[test]
    fn shared_aggregator_folds_events() {
        use crate::{GenerationEvent, UsageEvent};
        let s = SharedUsageAggregator::new();
        let events = vec![
            GenerationEvent::Usage(UsageEvent { input_tokens: 2, output_tokens: 8 }),
        ];
        s.record_from_events(&events, Duration::from_millis(50));
        let r = s.snapshot();
        assert_eq!(r.count, 1);
        assert_eq!(r.output_tokens_total, 8);
    }

    /// Fake Generation for InstrumentedGeneration tests —
    /// emits a scripted event sequence.
    #[derive(Debug)]
    struct ScriptedGen {
        remaining: std::collections::VecDeque<crate::GenerationEvent>,
        cancelled: bool,
    }

    impl crate::engine::Generation for ScriptedGen {
        fn next(&mut self) -> Result<Option<crate::GenerationEvent>, crate::error::GenerationError> {
            if self.cancelled {
                return Ok(None);
            }
            Ok(self.remaining.pop_front())
        }
        fn cancel(&mut self) {
            self.cancelled = true;
        }
    }

    #[test]
    fn instrumented_generation_flushes_on_drain_drop() {
        use crate::{engine::Generation, GenerationEvent, UsageEvent, TextEvent};
        let sink = SharedUsageAggregator::new();
        let script = std::collections::VecDeque::from(vec![
            GenerationEvent::Text(TextEvent { text: "hi".into() }),
            GenerationEvent::Usage(UsageEvent { input_tokens: 4, output_tokens: 11 }),
        ]);
        {
            let mut g = InstrumentedGeneration::new(
                Box::new(ScriptedGen { remaining: script, cancelled: false }),
                sink.clone(),
            );
            while let Some(_) = g.next().expect("drain ok") {}
            // Drop here flushes.
        }
        let r = sink.snapshot();
        assert_eq!(r.count, 1);
        assert_eq!(r.output_tokens_total, 11);
        assert_eq!(r.input_tokens_total, 4);
    }

    #[test]
    fn instrumented_generation_flush_now_is_idempotent() {
        use crate::{engine::Generation, GenerationEvent, UsageEvent};
        let sink = SharedUsageAggregator::new();
        let script = std::collections::VecDeque::from(vec![
            GenerationEvent::Usage(UsageEvent { input_tokens: 1, output_tokens: 2 }),
        ]);
        let mut g = InstrumentedGeneration::new(
            Box::new(ScriptedGen { remaining: script, cancelled: false }),
            sink.clone(),
        );
        while let Some(_) = g.next().expect("drain ok") {}
        g.flush_now();
        g.flush_now();
        drop(g);
        assert_eq!(sink.len(), 1, "flushed exactly once");
    }

    #[test]
    fn push_usage_from_usage_event() {
        let mut a = UsageAggregator::new();
        a.push_usage(
            &UsageEvent {
                input_tokens: 3,
                output_tokens: 9,
            },
            Duration::from_millis(50),
        );
        let r = a.rollup();
        assert_eq!(r.input_tokens_total, 3);
        assert_eq!(r.output_tokens_total, 9);
        assert_eq!(r.wall_total, Duration::from_millis(50));
    }
}
