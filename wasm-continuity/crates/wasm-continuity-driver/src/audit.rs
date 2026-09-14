//! Audit sinks the driver emits lifecycle events into.
//!
//! The driver holds an `Arc<dyn AuditSink>` and calls `emit` at every
//! significant lifecycle transition (freeze requested, safe point reached,
//! snapshot generated, resource rebound, effect reconciled, migration
//! rejected, …). Sinks are `Send + Sync` so a substrate can share one across
//! threads without further wrapping.
//!
//! Three implementations ship in this crate:
//!
//! * [`NoopAuditSink`] — drops every event. Only appropriate when a substrate
//!   genuinely does not want a lifecycle audit trail; real usage should log or
//!   persist events.
//! * [`VecAuditSink`] — appends every event to an in-memory `Vec`, protected
//!   by a `Mutex` for interior mutability. Intended for driver tests and
//!   small demos.
//! * [`JsonlAuditSink`] — appends every event as one JSON line to a file on
//!   disk, flushing after every write. Intended for stand-alone deployments
//!   and tests that need a durable trail without wiring the driver into
//!   `wasmos-bootstrap-log`.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use wasm_continuity::ContinuityEvent;

/// Sink for lifecycle audit traffic.
///
/// `Send + Sync + Debug` so a sink can live inside an `Arc` and cross
/// threads. `emit` takes `&self` — implementations that record events must
/// carry interior mutability.
pub trait AuditSink: std::fmt::Debug + Send + Sync {
    /// Record a single lifecycle [`ContinuityEvent`]. Called from the
    /// driver at every significant freeze/restore transition. Must not
    /// panic and must be cheap enough to run inline with the driver's
    /// fast path — the driver holds no back-pressure on this call.
    fn emit(&self, event: ContinuityEvent);
}

/// A no-op audit sink for the (rare) case a substrate genuinely wants to
/// discard events. Real usage should log or persist them.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopAuditSink;

impl AuditSink for NoopAuditSink {
    fn emit(&self, _: ContinuityEvent) {}
}

/// In-memory audit sink for driver tests and small demos. Records every
/// emitted event in insertion order.
#[derive(Debug, Default)]
pub struct VecAuditSink {
    events: Mutex<Vec<ContinuityEvent>>,
}

impl VecAuditSink {
    /// Construct an empty sink. Equivalent to `Self::default()`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of every event emitted so far, in insertion order.
    #[must_use]
    pub fn events(&self) -> Vec<ContinuityEvent> {
        self.events
            .lock()
            .expect("VecAuditSink mutex poisoned")
            .clone()
    }

    /// Drop every recorded event so a test can reuse the same sink
    /// across multiple driver interactions without inheriting earlier
    /// traffic.
    pub fn clear(&self) {
        self.events
            .lock()
            .expect("VecAuditSink mutex poisoned")
            .clear();
    }
}

impl AuditSink for VecAuditSink {
    fn emit(&self, event: ContinuityEvent) {
        self.events
            .lock()
            .expect("VecAuditSink mutex poisoned")
            .push(event);
    }
}

/// Appends events to a JSONL file (one JSON-encoded [`ContinuityEvent`]
/// per line). Writes are buffered but flushed after every event so a
/// crash mid-migration leaves a recovery-visible trail. Uses `std::fs`
/// — no tokio, blocking IO.
///
/// Not intended for high-throughput production use; the driver's audit
/// stream is low-volume (a handful of events per migration). Real WasmOS
/// integration would wire the driver to `wasmos-bootstrap-log` instead;
/// this sink is what you use for stand-alone deployments and tests.
#[derive(Debug)]
pub struct JsonlAuditSink {
    path: PathBuf,
    writer: Mutex<BufWriter<File>>,
}

impl JsonlAuditSink {
    /// Open (or create) `path` and append events to it. If the file
    /// already exists, appends to the end — never truncates.
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            path,
            writer: Mutex::new(BufWriter::new(file)),
        })
    }

    /// Escape hatch to force-flush the underlying writer. [`emit`] flushes
    /// automatically; this is for callers that want to verify buffered
    /// state.
    ///
    /// [`emit`]: JsonlAuditSink::emit
    pub fn flush(&self) -> std::io::Result<()> {
        let mut guard = self.writer.lock().expect("JsonlAuditSink mutex poisoned");
        guard.flush()
    }

    /// Path this sink is writing to. Available for tests.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl AuditSink for JsonlAuditSink {
    fn emit(&self, event: ContinuityEvent) {
        let line = match serde_json::to_string(&event) {
            Ok(line) => line,
            Err(e) => {
                eprintln!("JsonlAuditSink: failed to serialize event: {e}");
                return;
            }
        };
        let mut guard = self.writer.lock().expect("JsonlAuditSink mutex poisoned");
        if let Err(e) = writeln!(guard, "{line}") {
            eprintln!(
                "JsonlAuditSink: failed to write event to {}: {e}",
                self.path.display()
            );
            return;
        }
        if let Err(e) = guard.flush() {
            eprintln!(
                "JsonlAuditSink: failed to flush {}: {e}",
                self.path.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::{BufRead, BufReader};
    use std::sync::Arc;
    use std::thread;

    use wasm_continuity::{Generation, WorkloadId};

    fn sample_event() -> ContinuityEvent {
        ContinuityEvent::SafePointReached {
            workload_id: WorkloadId::new(),
            source_generation: Generation::new(1),
        }
    }

    #[test]
    fn noop_sink_discards() {
        let sink = NoopAuditSink;
        sink.emit(sample_event());
    }

    #[test]
    fn vec_sink_records_in_order_and_clears() {
        let sink = VecAuditSink::new();
        sink.emit(sample_event());
        sink.emit(sample_event());
        assert_eq!(sink.events().len(), 2);
        sink.clear();
        assert!(sink.events().is_empty());
    }

    struct TempPath(PathBuf);

    impl TempPath {
        fn new(name: &str) -> Self {
            let mut dir = std::env::temp_dir();
            let pid = std::process::id();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default();
            dir.push(format!("wasm-continuity-jsonl-{pid}-{nanos}-{name}.jsonl"));
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempPath {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn open_creates_file_when_missing() {
        let tmp = TempPath::new("create");
        assert!(!tmp.path().exists());
        let sink = JsonlAuditSink::open(tmp.path()).expect("open should create the file");
        assert_eq!(sink.path(), tmp.path());
        assert!(tmp.path().exists());
    }

    #[test]
    fn open_appends_when_file_exists() {
        let tmp = TempPath::new("append");
        {
            let sink = JsonlAuditSink::open(tmp.path()).unwrap();
            sink.emit(sample_event());
        }
        {
            let sink = JsonlAuditSink::open(tmp.path()).unwrap();
            sink.emit(sample_event());
        }
        let file = File::open(tmp.path()).unwrap();
        let lines: Vec<_> = BufReader::new(file)
            .lines()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(lines.len(), 2);
        for line in lines {
            serde_json::from_str::<ContinuityEvent>(&line)
                .expect("each line parses as ContinuityEvent");
        }
    }

    #[test]
    fn emit_writes_one_parseable_line_per_event() {
        let tmp = TempPath::new("emit");
        let sink = JsonlAuditSink::open(tmp.path()).unwrap();
        for _ in 0..5 {
            sink.emit(sample_event());
        }
        let file = File::open(tmp.path()).unwrap();
        let lines: Vec<_> = BufReader::new(file)
            .lines()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(lines.len(), 5);
        for line in lines {
            let event: ContinuityEvent = serde_json::from_str(&line).unwrap();
            assert!(matches!(event, ContinuityEvent::SafePointReached { .. }));
        }
    }

    #[test]
    fn shared_arc_across_threads_writes_cleanly() {
        let tmp = TempPath::new("threaded");
        let sink = Arc::new(JsonlAuditSink::open(tmp.path()).unwrap());
        let threads = 8;
        let per_thread = 25;
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                let sink = Arc::clone(&sink);
                thread::spawn(move || {
                    for _ in 0..per_thread {
                        sink.emit(sample_event());
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        sink.flush().unwrap();

        let file = File::open(tmp.path()).unwrap();
        let lines: Vec<_> = BufReader::new(file)
            .lines()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(lines.len(), threads * per_thread);
        for line in lines {
            serde_json::from_str::<ContinuityEvent>(&line)
                .expect("each line parses as ContinuityEvent even under contention");
        }
    }
}
