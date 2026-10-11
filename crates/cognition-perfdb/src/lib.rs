//! §40 performance database — engine-agnostic core.
//!
//! Extracted from `cognition-llm` so bench crates (and future
//! non-LLM producers) can record `PerfRecord`s without pulling
//! the whole LlmEngine surface.  `cognition-llm::perfdb` re-
//! exports every public item here and layers `BenchHarness` +
//! `key_from_engine` on top for the LLM-specific measurement
//! path.
//!
//! # Types
//!
//! - [`PerfKey`] — identity axes: engine, engine version, model
//!   artifact, device fingerprint, runtime/browser version, and
//!   a caller-owned `configuration` string.  Two runs share a
//!   key iff every axis matches; `matches(pattern)` filters
//!   with empty fields as wildcards.
//! - [`PerfMeasurement`] — the observation: load time, prefill/
//!   decode throughput, memory peaks, first-token latency,
//!   artifact-transfer bytes.  All fields `Option` so producers
//!   fill in what they measure.
//! - [`PerfRecord`] — key + measurement + optional stamp.
//! - [`PerfSummary`] — aggregated summary over N records.
//!
//! # Store
//!
//! - [`PerfDatabase`] trait — insert / query / summary.
//! - [`InMemoryPerfDatabase`] — Vec behind a Mutex.  Fine for
//!   tests + single-process planner runs.
//! - [`JsonFilePerfDatabase`] — persists `Vec<PerfRecord>` to a
//!   JSON file on every insert.  [`open_default`] opens the
//!   canonical per-user store at `$HOME/.cognition/perf.json`.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

// ── Key / measurement / record ─────────────────────────────────

/// §40 key — identity axes for a measurement. Two runs share
/// a key iff every axis matches; the planner queries by a
/// partial key to find comparable observations.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct PerfKey {
    pub engine: String,
    pub engine_version: String,
    /// Digest or TRI of the model artifact.
    pub model_artifact: String,
    /// Device fingerprint — for CPU, something like
    /// "aarch64-neon-8core"; for GPU, adapter name + driver
    /// version.
    pub device_fingerprint: String,
    /// Runtime / browser version (empty on native).
    #[serde(default)]
    pub runtime_version: String,
    /// Configuration hash — arbitrary tag differentiating
    /// runs (context length, quantization, thread count).
    #[serde(default)]
    pub configuration: String,
}

impl PerfKey {
    /// Whether `pattern` matches `self` — every non-empty
    /// field in `pattern` must equal the corresponding field
    /// in `self`. Empty fields in `pattern` match anything.
    pub fn matches(&self, pattern: &PerfKey) -> bool {
        (pattern.engine.is_empty() || pattern.engine == self.engine)
            && (pattern.engine_version.is_empty()
                || pattern.engine_version == self.engine_version)
            && (pattern.model_artifact.is_empty()
                || pattern.model_artifact == self.model_artifact)
            && (pattern.device_fingerprint.is_empty()
                || pattern.device_fingerprint == self.device_fingerprint)
            && (pattern.runtime_version.is_empty()
                || pattern.runtime_version == self.runtime_version)
            && (pattern.configuration.is_empty()
                || pattern.configuration == self.configuration)
    }

    /// Empty pattern — matches every key. Convenience for
    /// callers walking the whole store.
    pub fn any() -> Self {
        Self {
            engine: String::new(),
            engine_version: String::new(),
            model_artifact: String::new(),
            device_fingerprint: String::new(),
            runtime_version: String::new(),
            configuration: String::new(),
        }
    }
}

/// §40 measurement — one observation of runtime performance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PerfMeasurement {
    pub load_time_ns: Option<u64>,
    /// Prefill throughput in tokens per second.
    pub prefill_tokens_per_sec: Option<f64>,
    /// Decode throughput in tokens per second.
    pub decode_tokens_per_sec: Option<f64>,
    pub peak_host_memory_bytes: Option<u64>,
    pub peak_gpu_memory_bytes: Option<u64>,
    pub first_token_latency_ns: Option<u64>,
    /// §56 addition — how many bytes the artifact transfer
    /// moved (network + disk read). Useful when comparing
    /// engines that expand artifacts differently.
    pub artifact_transfer_bytes: Option<u64>,
}

impl PerfMeasurement {
    pub fn empty() -> Self {
        Self {
            load_time_ns: None,
            prefill_tokens_per_sec: None,
            decode_tokens_per_sec: None,
            peak_host_memory_bytes: None,
            peak_gpu_memory_bytes: None,
            first_token_latency_ns: None,
            artifact_transfer_bytes: None,
        }
    }
}

/// One row in the perf store — key + measurement + wall time
/// hint (opaque; callers stamp with their own clock).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PerfRecord {
    pub key: PerfKey,
    pub measurement: PerfMeasurement,
    /// Caller-provided timestamp (epoch nanoseconds or opaque
    /// tag). This crate doesn't stamp — that keeps testing
    /// deterministic.
    #[serde(default)]
    pub stamp_ns: Option<u64>,
}

/// Aggregate summary over N records matching a key pattern.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PerfSummary {
    pub sample_count: usize,
    pub mean_prefill_tokens_per_sec: Option<f64>,
    pub mean_decode_tokens_per_sec: Option<f64>,
    pub mean_first_token_latency_ns: Option<u64>,
    pub p95_first_token_latency_ns: Option<u64>,
}

// ── PerfDatabase trait + impls ─────────────────────────────────

/// The store trait — insert, query all matching a pattern,
/// aggregate summary.
pub trait PerfDatabase: Send + Sync {
    fn insert(&self, record: PerfRecord);
    fn query(&self, pattern: &PerfKey) -> Vec<PerfRecord>;
    fn summary(&self, pattern: &PerfKey) -> PerfSummary {
        let matches = self.query(pattern);
        aggregate(&matches)
    }
}

/// In-memory implementation — Vec behind a Mutex. Fine for
/// tests, single-process planner runs, and the "warm cache"
/// case where a JSON persister is layered on top.
#[derive(Default)]
pub struct InMemoryPerfDatabase {
    records: Mutex<Vec<PerfRecord>>,
}

impl std::fmt::Debug for InMemoryPerfDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.records.lock().map(|r| r.len()).unwrap_or(0);
        f.debug_struct("InMemoryPerfDatabase")
            .field("records", &n)
            .finish()
    }
}

impl InMemoryPerfDatabase {
    pub fn new() -> Self {
        Self::default()
    }
}

impl PerfDatabase for InMemoryPerfDatabase {
    fn insert(&self, record: PerfRecord) {
        self.records.lock().expect("perf db poisoned").push(record);
    }

    fn query(&self, pattern: &PerfKey) -> Vec<PerfRecord> {
        self.records
            .lock()
            .expect("perf db poisoned")
            .iter()
            .filter(|r| r.key.matches(pattern))
            .cloned()
            .collect()
    }
}

/// JSON-file persister — writes a `Vec<PerfRecord>` back to
/// disk on every insert. Suitable for per-user
/// `~/.cognition/perf.json` style stores where the record
/// count stays modest. High-write workloads should back a
/// real DB (sqlite, sled) via a custom PerfDatabase impl.
pub struct JsonFilePerfDatabase {
    inner: InMemoryPerfDatabase,
    path: std::path::PathBuf,
}

impl std::fmt::Debug for JsonFilePerfDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsonFilePerfDatabase")
            .field("path", &self.path)
            .finish()
    }
}

impl JsonFilePerfDatabase {
    /// Load from disk (empty on ENOENT) and remember the path
    /// for subsequent writes.
    pub fn open(path: impl Into<std::path::PathBuf>) -> std::io::Result<Self> {
        let path = path.into();
        let inner = InMemoryPerfDatabase::new();
        match std::fs::read(&path) {
            Ok(bytes) => {
                let records: Vec<PerfRecord> = serde_json::from_slice(&bytes)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                for r in records {
                    inner.insert(r);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(Self { inner, path })
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    fn persist(&self) -> std::io::Result<()> {
        let records = self.inner.records.lock().expect("perf db poisoned").clone();
        let bytes = serde_json::to_vec_pretty(&records)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(&self.path, bytes)
    }
}

impl PerfDatabase for JsonFilePerfDatabase {
    fn insert(&self, record: PerfRecord) {
        self.inner.insert(record);
        if let Err(e) = self.persist() {
            eprintln!("perf db persist failed: {e}");
        }
    }
    fn query(&self, pattern: &PerfKey) -> Vec<PerfRecord> {
        self.inner.query(pattern)
    }
}

/// Aggregate a slice of records into mean prefill / decode
/// throughput + first-token latency stats.  Public because
/// downstream tools that read the JSON directly may want the
/// same aggregation without going through a `PerfDatabase`
/// implementation.
pub fn aggregate(records: &[PerfRecord]) -> PerfSummary {
    if records.is_empty() {
        return PerfSummary {
            sample_count: 0,
            mean_prefill_tokens_per_sec: None,
            mean_decode_tokens_per_sec: None,
            mean_first_token_latency_ns: None,
            p95_first_token_latency_ns: None,
        };
    }
    let prefills: Vec<f64> = records
        .iter()
        .filter_map(|r| r.measurement.prefill_tokens_per_sec)
        .collect();
    let decodes: Vec<f64> = records
        .iter()
        .filter_map(|r| r.measurement.decode_tokens_per_sec)
        .collect();
    let mut ttfts: Vec<u64> = records
        .iter()
        .filter_map(|r| r.measurement.first_token_latency_ns)
        .collect();
    ttfts.sort_unstable();
    let mean = |v: &[f64]| -> Option<f64> {
        if v.is_empty() { None } else { Some(v.iter().sum::<f64>() / v.len() as f64) }
    };
    let mean_u64 = |v: &[u64]| -> Option<u64> {
        if v.is_empty() {
            None
        } else {
            Some(v.iter().sum::<u64>() / v.len() as u64)
        }
    };
    let p95 = |v: &[u64]| -> Option<u64> {
        if v.is_empty() {
            None
        } else {
            let idx = ((v.len() as f64) * 0.95).ceil() as usize;
            v.get(idx.saturating_sub(1)).copied()
        }
    };
    PerfSummary {
        sample_count: records.len(),
        mean_prefill_tokens_per_sec: mean(&prefills),
        mean_decode_tokens_per_sec: mean(&decodes),
        mean_first_token_latency_ns: mean_u64(&ttfts),
        p95_first_token_latency_ns: p95(&ttfts),
    }
}

// ── Default-path helpers ────────────────────────────────────

/// The canonical per-user perf-database path:
/// `$HOME/.cognition/perf.json` on Unix, or the platform's
/// home-directory equivalent.  Falls back to
/// `./cognition-perf.json` when `HOME` is unset.
pub fn default_path() -> std::path::PathBuf {
    match std::env::var_os("HOME") {
        Some(home) => {
            let mut p = std::path::PathBuf::from(home);
            p.push(".cognition");
            p.push("perf.json");
            p
        }
        None => std::path::PathBuf::from("cognition-perf.json"),
    }
}

/// Open (or create) the canonical per-user perf database.
/// Creates the parent directory on demand.
pub fn open_default() -> std::io::Result<JsonFilePerfDatabase> {
    let path = default_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    JsonFilePerfDatabase::open(path)
}

// ── §60 reference model classes ─────────────────────────────

/// Reference model classes the spec §56 benchmarks target.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReferenceModelClass {
    /// ~0.5B parameters (Qwen2.5-0.5B etc.).
    P05B,
    /// ~1.5B parameters (Qwen2.5-1.5B etc.).
    P15B,
    /// ~3B parameters (Phi-3-mini etc.).
    P3B,
    /// ~7B parameters (Llama-3-8B, Qwen-7B etc.).
    P7B,
}

impl ReferenceModelClass {
    pub fn label(self) -> &'static str {
        match self {
            Self::P05B => "0.5B",
            Self::P15B => "1.5B",
            Self::P3B => "3B",
            Self::P7B => "7B",
        }
    }
}

/// Reference quantizations the spec §56 benchmarks target.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReferenceQuantization {
    Q4,
    Q8,
    Fp16,
}

impl ReferenceQuantization {
    pub fn label(self) -> &'static str {
        match self {
            Self::Q4 => "q4",
            Self::Q8 => "q8",
            Self::Fp16 => "fp16",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(engine: &str, mode: &str) -> PerfRecord {
        PerfRecord {
            key: PerfKey {
                engine: engine.into(),
                engine_version: "0.1".into(),
                model_artifact: "sha256:abc".into(),
                device_fingerprint: "cpu-x86_64".into(),
                runtime_version: String::new(),
                configuration: mode.into(),
            },
            measurement: PerfMeasurement {
                load_time_ns: Some(1_000_000_000),
                prefill_tokens_per_sec: Some(1000.0),
                decode_tokens_per_sec: Some(40.0),
                peak_host_memory_bytes: Some(4 * 1024 * 1024 * 1024),
                peak_gpu_memory_bytes: None,
                first_token_latency_ns: Some(200_000_000),
                artifact_transfer_bytes: Some(2 * 1024 * 1024 * 1024),
            },
            stamp_ns: None,
        }
    }

    #[test]
    fn insert_and_query_roundtrips() {
        let db = InMemoryPerfDatabase::new();
        db.insert(record("cognition.ggml", "q4"));
        db.insert(record("cognition.mock", "greedy"));

        let all = db.query(&PerfKey::any());
        assert_eq!(all.len(), 2);

        let mut pat = PerfKey::any();
        pat.engine = "cognition.ggml".into();
        let filtered = db.query(&pat);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].key.engine, "cognition.ggml");
    }

    #[test]
    fn summary_aggregates_matching_records() {
        let db = InMemoryPerfDatabase::new();
        db.insert(record("cognition.mock", "a"));
        db.insert(record("cognition.mock", "b"));
        let sum = db.summary(&PerfKey::any());
        assert_eq!(sum.sample_count, 2);
        assert!((sum.mean_decode_tokens_per_sec.unwrap() - 40.0).abs() < 1e-6);
    }

    #[test]
    fn matches_ignores_empty_pattern_fields() {
        let full = PerfKey {
            engine: "a".into(),
            engine_version: "0.1".into(),
            model_artifact: "m".into(),
            device_fingerprint: "d".into(),
            runtime_version: "r".into(),
            configuration: "c".into(),
        };
        assert!(full.matches(&PerfKey::any()));
        let mut pat = PerfKey::any();
        pat.engine = "a".into();
        assert!(full.matches(&pat));
        pat.engine = "different".into();
        assert!(!full.matches(&pat));
    }

    #[test]
    fn json_file_persister_survives_reopen() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("perf.json");

        let db1 = JsonFilePerfDatabase::open(&path).unwrap();
        db1.insert(record("cognition.mock", "q4"));
        db1.insert(record("cognition.ggml", "q4"));
        drop(db1);

        let db2 = JsonFilePerfDatabase::open(&path).unwrap();
        assert_eq!(db2.query(&PerfKey::any()).len(), 2);
    }

    #[test]
    fn json_file_persister_ignores_missing_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("does-not-exist.json");
        let db = JsonFilePerfDatabase::open(&path).unwrap();
        assert_eq!(db.query(&PerfKey::any()).len(), 0);
    }

    #[test]
    fn reference_labels_are_stable() {
        assert_eq!(ReferenceModelClass::P05B.label(), "0.5B");
        assert_eq!(ReferenceModelClass::P7B.label(), "7B");
        assert_eq!(ReferenceQuantization::Q4.label(), "q4");
        assert_eq!(ReferenceQuantization::Fp16.label(), "fp16");
    }
}
