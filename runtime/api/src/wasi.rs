//! WASI environment declaration — a runtime-independent *description*
//! of the WASI context a component instance runs under.
//!
//! ## Design: data, not opaque handle
//!
//! Unlike [`crate::CompiledComponent`] (which is opaque because the
//! underlying runtime type is not portable), [`WasiEnvironment`] is
//! plain data: args, env pairs, preopen list, inherit-stdio flags,
//! network permission flags. The adapter reads the description and
//! constructs its native `WasiCtx` (or equivalent) internally.
//!
//! This means:
//!
//! - Consumers assemble a `WasiEnvironment` with builder-style methods
//!   without ever naming a `wasmtime_wasi::WasiCtx`.
//! - Adapters can implement WASI on whatever primitive they have —
//!   the wasmtime adapter builds a `WasiCtxBuilder`; a hypothetical
//!   WAMR adapter builds a WAMR-native equivalent. Neither surface
//!   is visible to the caller.
//! - The 47→48 `FsPerms` migration (see
//!   `docs/design/runtime-abstraction/inventory-datalink.md`) becomes
//!   a single-file change inside the adapter, not an ecosystem-wide
//!   ripple.
//!
//! ## Scope
//!
//! Phase 2b models the WASI-p2 knobs consumed across the Phase 0
//! inventory (args, env, inherit-stdio, preopens, network). It does
//! not yet model:
//!
//! - Custom stdin/stdout/stderr backing (memory pipes, sockets) —
//!   deferred to Phase 3 when ducklink workload lands (that's the
//!   only inventory consumer of `MemoryInputPipe` /
//!   `MemoryOutputPipe`).
//! - WASI-p3 configuration knobs — deferred to the edge adapter.
//! - Custom clock resolution / random seed — deferred until a
//!   determinism-focused workload asks.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// Portable description of the WASI environment a component instance
/// runs under. Passed via [`crate::ExecutionContext::wasi`].
///
/// Default construction gives a fully-sandboxed environment: no args,
/// no env, no preopens, no inherited stdio, no network. Callers opt
/// in per-capability via the builder methods.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WasiEnvironment {
    /// Command-line arguments the guest sees. `argv[0]` convention is
    /// the component name; callers set explicitly.
    pub args: Vec<String>,

    /// Environment variables the guest sees. Order-preserving. Adapters
    /// deduplicate the last-wins way.
    pub env: Vec<(String, String)>,

    /// Whether the guest's stdin is inherited from the host process
    /// (`false` = closed stdin).
    pub inherit_stdin: bool,
    /// Whether the guest's stdout writes to the host stdout
    /// (`false` = discarded).
    pub inherit_stdout: bool,
    /// Whether the guest's stderr writes to the host stderr
    /// (`false` = discarded).
    pub inherit_stderr: bool,

    /// Preopened directories the guest may access. Each entry maps a
    /// host path onto a guest path with a read/write mode. Order is
    /// preserved; guest-side directory lookup order matches this
    /// list.
    pub preopens: Vec<Preopen>,

    /// Whether to grant the guest access to the host network
    /// (`wasi:sockets`, `wasi:http`). Independent of
    /// [`Self::allow_ip_name_lookup`] — a caller may permit outgoing
    /// TCP without DNS, or DNS without TCP, though the common case
    /// is both together.
    pub allow_network: bool,

    /// Whether to permit `wasi:sockets/ip-name-lookup`. Defaults to
    /// `false`.
    pub allow_ip_name_lookup: bool,

    /// If Some, the guest's stdout writes accumulate here instead
    /// of inheriting to the host. The `Arc<Mutex<Vec<u8>>>` shape
    /// lets callers keep a clone of the Arc, read the captured
    /// bytes during or after execution, and share the buffer
    /// across the test-instantiate boundary.
    ///
    /// Mutually incompatible with [`Self::inherit_stdout`] — if
    /// both are set, the adapter is free to choose (capture wins
    /// in the current wasmtime adapter).
    ///
    /// Landed at ADR-0029 Phase 6.2.b.4 to serve the ducklink
    /// compose_dynlink_dlopen integration test's `"HELLO FROM
    /// DLOPEN"` stdout assertion during the Phase 6.2.d.1 DynState
    /// migration.
    ///
    /// `#[serde(skip, default)]` because runtime capture state
    /// doesn't round-trip through serde — a deserialized
    /// WasiEnvironment starts with no capture buffers, and any
    /// serialization drops what was there.
    #[serde(skip, default)]
    pub capture_stdout: Option<Arc<Mutex<Vec<u8>>>>,

    /// Same as [`Self::capture_stdout`] but for stderr.
    #[serde(skip, default)]
    pub capture_stderr: Option<Arc<Mutex<Vec<u8>>>>,

    /// Per-write callback for guest stdout/stderr writes. Called
    /// from the guest's own execution task on each individual
    /// write with a stream tag; ordering across the two streams
    /// reflects wall-clock arrival at the adapter's OutputStream.
    /// Populated in parallel with `capture_stdout` / `capture_stderr`
    /// when both are set — consumers pick whichever fits.
    ///
    /// Long blocks or panics in the callback stall the guest; sinks
    /// should push into a channel and return.
    ///
    /// `#[serde(skip, default)]`: a trait object doesn't round-trip.
    #[serde(skip, default)]
    pub stdio_sink: Option<Arc<dyn WasiStdioSink>>,
}

/// D-97: per-write stdio callback. The adapter invokes this once
/// per guest write with the stream tag and the byte payload —
/// enabling per-write granularity + interleaved ordering that the
/// growing `Arc<Mutex<Vec<u8>>>` capture surface cannot offer
/// (writes there merge without boundaries).
pub trait WasiStdioSink: Send + Sync + std::fmt::Debug + 'static {
    /// Called once per guest write. `stream` distinguishes stdout
    /// from stderr; `bytes` is the exact payload the guest wrote.
    fn on_write(&self, stream: WasiStdioStream, bytes: &[u8]);
}

/// Which of the guest's two default output streams a write came
/// from. Matches wasi:cli's `stdout` / `stderr` split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasiStdioStream {
    /// wasi:cli/stdout — the guest's primary output stream.
    Stdout,
    /// wasi:cli/stderr — the guest's diagnostic stream.
    Stderr,
}

impl WasiEnvironment {
    /// Construct a fully-sandboxed environment (no args, no env, no
    /// stdio, no preopens, no network). Sugar for `Default::default()`.
    pub fn sandboxed() -> Self {
        Self::default()
    }

    /// Construct an environment that inherits stdio from the host —
    /// the "smoke test" default that lets a hello-world component
    /// print to the operator's terminal.
    pub fn inherit_stdio() -> Self {
        Self {
            inherit_stdin: true,
            inherit_stdout: true,
            inherit_stderr: true,
            ..Default::default()
        }
    }

    /// Append an argv entry. Builder-style; returns self.
    pub fn with_arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Set argv from an iterator, replacing whatever was there.
    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Append an env pair. Builder-style; returns self.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Append a preopen. Builder-style; returns self.
    pub fn with_preopen(mut self, preopen: Preopen) -> Self {
        self.preopens.push(preopen);
        self
    }

    /// Grant network + name-lookup access. Sugar for the common case
    /// of "allow outgoing HTTP".
    pub fn with_network(mut self) -> Self {
        self.allow_network = true;
        self.allow_ip_name_lookup = true;
        self
    }

    /// Attach a fresh stdout capture buffer, returning both self and
    /// a clone of the shared `Arc<Mutex<Vec<u8>>>` the caller reads
    /// after execution. Convenience over manual
    /// `Arc::new(Mutex::new(Vec::new()))` construction.
    ///
    /// ```rust,ignore
    /// let (env, stdout) = WasiEnvironment::sandboxed().with_stdout_capture();
    /// // ... instantiate + run ...
    /// let bytes = stdout.lock().unwrap().clone();
    /// ```
    pub fn with_stdout_capture(mut self) -> (Self, Arc<Mutex<Vec<u8>>>) {
        let buf = Arc::new(Mutex::new(Vec::new()));
        self.capture_stdout = Some(Arc::clone(&buf));
        (self, buf)
    }

    /// Same as [`Self::with_stdout_capture`] but for stderr.
    pub fn with_stderr_capture(mut self) -> (Self, Arc<Mutex<Vec<u8>>>) {
        let buf = Arc::new(Mutex::new(Vec::new()));
        self.capture_stderr = Some(Arc::clone(&buf));
        (self, buf)
    }

    /// Attach a per-write stdio sink. The adapter's OutputStream
    /// forwards each guest write to the sink on the same task
    /// that ran the guest, preserving wall-clock ordering across
    /// stdout / stderr. Combinable with `capture_stdout` /
    /// `capture_stderr` — writes land in both.
    pub fn with_stdio_sink(mut self, sink: Arc<dyn WasiStdioSink>) -> Self {
        self.stdio_sink = Some(sink);
        self
    }
}

/// A preopen entry — a host filesystem path exposed to the guest at
/// a guest-visible path with a read/write mode.
///
/// The permissions model deliberately follows the wasmtime-wasi 48
/// `FsPerms` collapse (see the 47→48 migration): dirs are either
/// read-write or read-only, not the granular per-op grid the older
/// `DirPerms + FilePerms` split allowed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preopen {
    /// The host-filesystem absolute path the guest sees a view onto.
    pub host_path: PathBuf,
    /// The path the guest uses to refer to this preopen — a virtual
    /// path in the guest's filesystem namespace.
    pub guest_path: String,
    /// `true` means the guest may only read; `false` means read-write.
    pub read_only: bool,
}

impl Preopen {
    /// Construct a read-write preopen.
    pub fn read_write(host_path: impl Into<PathBuf>, guest_path: impl Into<String>) -> Self {
        Self {
            host_path: host_path.into(),
            guest_path: guest_path.into(),
            read_only: false,
        }
    }
    /// Construct a read-only preopen.
    pub fn read_only(host_path: impl Into<PathBuf>, guest_path: impl Into<String>) -> Self {
        Self {
            host_path: host_path.into(),
            guest_path: guest_path.into(),
            read_only: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default)]
    struct RecordingSink {
        writes: Mutex<Vec<(WasiStdioStream, Vec<u8>)>>,
    }

    impl WasiStdioSink for RecordingSink {
        fn on_write(&self, stream: WasiStdioStream, bytes: &[u8]) {
            self.writes.lock().unwrap().push((stream, bytes.to_vec()));
        }
    }

    #[test]
    fn with_stdio_sink_records_writes_in_order() {
        // D-97 shape test — the sink trait accepts writes, orders
        // them, and preserves stream tags. Adapter-side wiring is
        // exercised by the wasmtime-v48 crate's tests.
        let sink = Arc::new(RecordingSink::default());
        let env = WasiEnvironment::sandboxed().with_stdio_sink(sink.clone());
        assert!(env.stdio_sink.is_some(), "stdio_sink should be Some");

        // Simulate three writes.
        sink.on_write(WasiStdioStream::Stdout, b"hello ");
        sink.on_write(WasiStdioStream::Stderr, b"warn\n");
        sink.on_write(WasiStdioStream::Stdout, b"world\n");

        let writes = sink.writes.lock().unwrap().clone();
        assert_eq!(writes.len(), 3);
        assert_eq!(writes[0], (WasiStdioStream::Stdout, b"hello ".to_vec()));
        assert_eq!(writes[1], (WasiStdioStream::Stderr, b"warn\n".to_vec()));
        assert_eq!(writes[2], (WasiStdioStream::Stdout, b"world\n".to_vec()));
    }
}
