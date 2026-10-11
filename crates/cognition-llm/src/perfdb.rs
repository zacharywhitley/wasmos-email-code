//! §40 performance database — LlmEngine adapter layer.
//!
//! The store/record schema + `PerfDatabase` trait + JSON-file
//! persister live in the leaf crate `cognition-perfdb` so bench
//! producers (cognition-t5-runner, piper-actor-driver, ...) can
//! record without pulling the whole LLM engine surface.  This
//! module RE-EXPORTS everything from `cognition-perfdb` and
//! layers on top:
//!
//! - [`key_from_engine`] — cheap `PerfKey` factory that reads
//!   the engine's inspect() output.
//! - [`BenchHarness`] — timing infrastructure with a
//!   configurable clock, plus `measure` that drives one
//!   generate() through a `dyn LlmEngine` and records prefill
//!   throughput / decode throughput / first-token latency.
//! - [`measure_default`] — one-shot "measure + store to
//!   $HOME/.cognition/perf.json" wrapper for producers that
//!   don't need custom keys.

use std::time::Instant;

// Re-export the leaf-crate primitives verbatim so existing
// callers of `cognition_llm::perfdb::PerfKey` etc. keep working.
pub use cognition_perfdb::{
    aggregate, default_path, open_default, InMemoryPerfDatabase, JsonFilePerfDatabase,
    PerfDatabase, PerfKey, PerfMeasurement, PerfRecord, PerfSummary, ReferenceModelClass,
    ReferenceQuantization,
};

use crate::engine::LlmEngine;
use crate::error::GenerationError;
use crate::types::{
    GenerationEvent, GenerationOptions, LoadOptions, Message, Role, SessionOptions,
};

// ── §56 measurement harness ─────────────────────────────────

/// A single measurement run — records a full generate() with
/// timing breakdowns.
///
/// The harness intentionally lives OUTSIDE the engine SPI so
/// engines can be measured without opting in. It also does NOT
/// use `Instant::now` in test mode — real runs stamp via the
/// system clock, tests inject a fake clock via
/// [`BenchHarness::with_clock`].
pub struct BenchHarness {
    clock: Box<dyn Fn() -> u64 + Send + Sync>,
}

impl std::fmt::Debug for BenchHarness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BenchHarness").finish_non_exhaustive()
    }
}

impl Default for BenchHarness {
    fn default() -> Self {
        Self::new()
    }
}

impl BenchHarness {
    /// Real-time harness — reads
    /// `Instant::now().elapsed().as_nanos()` from a stored
    /// baseline for each stage.
    pub fn new() -> Self {
        let start = Instant::now();
        Self {
            clock: Box::new(move || start.elapsed().as_nanos() as u64),
        }
    }

    /// Test harness — pass a closure returning the next
    /// timestamp. Useful for deterministic golden benches.
    pub fn with_clock(clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self {
            clock: Box::new(clock),
        }
    }

    /// Run a chat prompt through the engine end-to-end;
    /// returns the measured PerfMeasurement.
    pub fn measure(
        &self,
        engine: &dyn LlmEngine,
        model_bytes: &[u8],
        prompt: &str,
        options: &GenerationOptions,
    ) -> Result<PerfMeasurement, GenerationError> {
        let t0 = (self.clock)();
        let model = engine
            .load(model_bytes, &LoadOptions::default())
            .map_err(|e| GenerationError::EngineFailure(format!("bench load: {e}")))?;
        let t_load = (self.clock)();
        let mut session = model
            .create_session(&SessionOptions::default())
            .map_err(|e| GenerationError::EngineFailure(format!("bench session: {e}")))?;
        let msgs = vec![Message::text(Role::User, prompt)];
        let mut gen = session.generate(&msgs, options)?;

        // First-token latency: time to the first event that's
        // Text OR Token.
        let mut first_token_at: Option<u64> = None;
        let mut input_tokens: u64 = 0;
        let mut output_tokens: u64 = 0;
        while let Some(ev) = gen.next()? {
            match &ev {
                GenerationEvent::Text(_) | GenerationEvent::Token(_) => {
                    if first_token_at.is_none() {
                        first_token_at = Some((self.clock)());
                    }
                    output_tokens += 1;
                }
                GenerationEvent::Usage(u) => {
                    input_tokens = u.input_tokens;
                    output_tokens = u.output_tokens;
                }
                GenerationEvent::Finish(_) => break,
                _ => {}
            }
        }
        let t_end = (self.clock)();
        let load_ns = t_load.saturating_sub(t0);
        let prefill_ns = first_token_at.map(|t| t.saturating_sub(t_load));
        let decode_ns = first_token_at.map(|t| t_end.saturating_sub(t));

        let prefill_tps = match (input_tokens, prefill_ns) {
            (n, Some(ns)) if n > 0 && ns > 0 => {
                Some((n as f64) * 1_000_000_000.0 / (ns as f64))
            }
            _ => None,
        };
        let decode_tps = match (output_tokens, decode_ns) {
            (n, Some(ns)) if n > 0 && ns > 0 => {
                Some((n as f64) * 1_000_000_000.0 / (ns as f64))
            }
            _ => None,
        };
        let mem = model.memory_usage();

        Ok(PerfMeasurement {
            load_time_ns: Some(load_ns),
            prefill_tokens_per_sec: prefill_tps,
            decode_tokens_per_sec: decode_tps,
            peak_host_memory_bytes: Some(mem.total()),
            peak_gpu_memory_bytes: mem.gpu_buffers,
            first_token_latency_ns: prefill_ns,
            artifact_transfer_bytes: Some(model_bytes.len() as u64),
        })
    }

    /// Compose: run `measure`, insert the result into `db`
    /// keyed by `key`. Convenience for the common "run + store"
    /// path.
    pub fn measure_and_store(
        &self,
        engine: &dyn LlmEngine,
        model_bytes: &[u8],
        prompt: &str,
        options: &GenerationOptions,
        db: &dyn PerfDatabase,
        key: PerfKey,
    ) -> Result<(), GenerationError> {
        let m = self.measure(engine, model_bytes, prompt, options)?;
        db.insert(PerfRecord {
            key,
            measurement: m,
            stamp_ns: None,
        });
        Ok(())
    }
}

/// Cheap PerfKey factory from an engine's inspect() output.
/// Callers add device / configuration on top.
pub fn key_from_engine(engine: &dyn LlmEngine, model_artifact: impl Into<String>) -> PerfKey {
    let info = engine.inspect();
    PerfKey {
        engine: info.id,
        engine_version: info.version,
        model_artifact: model_artifact.into(),
        device_fingerprint: String::new(),
        runtime_version: String::new(),
        configuration: String::new(),
    }
}

/// One-shot "measure + store to default DB" — runs
/// `BenchHarness::measure` and inserts the result under
/// `key_from_engine(engine, model_artifact)`.  Convenience for
/// bench-command producers that don't need custom keys.
pub fn measure_default(
    engine: &dyn LlmEngine,
    model_bytes: &[u8],
    model_artifact: impl Into<String>,
    prompt: &str,
    options: &GenerationOptions,
) -> Result<PerfRecord, GenerationError> {
    let harness = BenchHarness::new();
    let m = harness.measure(engine, model_bytes, prompt, options)?;
    let key = key_from_engine(engine, model_artifact);
    let record = PerfRecord {
        key: key.clone(),
        measurement: m,
        stamp_ns: None,
    };
    match open_default() {
        Ok(db) => db.insert(record.clone()),
        Err(e) => eprintln!("perf db open_default failed: {e}"),
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MockEngine;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn bench_harness_produces_measurement_for_mock() {
        let engine = MockEngine::new();
        let clock = AtomicU64::new(0);
        let bench = BenchHarness::with_clock(move || {
            clock.fetch_add(1_000_000, Ordering::SeqCst)
        });
        let m = bench
            .measure(
                &engine,
                b"nonempty-artifact",
                "hello world foo",
                &GenerationOptions::default(),
            )
            .unwrap();
        assert!(m.load_time_ns.is_some());
        assert!(m.first_token_latency_ns.is_some());
        assert!(m.artifact_transfer_bytes.unwrap() > 0);
    }

    #[test]
    fn measure_and_store_deposits_into_db() {
        let engine = MockEngine::new();
        let db = InMemoryPerfDatabase::new();
        let clock = AtomicU64::new(0);
        let bench = BenchHarness::with_clock(move || {
            clock.fetch_add(1_000_000, Ordering::SeqCst)
        });
        let key = key_from_engine(&engine, "sha256:test");
        bench
            .measure_and_store(
                &engine,
                b"nonempty",
                "hello",
                &GenerationOptions::default(),
                &db,
                key,
            )
            .unwrap();
        assert_eq!(db.query(&PerfKey::any()).len(), 1);
    }
}
