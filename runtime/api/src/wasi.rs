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
//!   the wasmtime adapter builds a `WasiCtxBuilder`; other runtimes
//!   build their own equivalent. Neither surface is visible to the
//!   caller.
//! - Cross-version migrations inside a single adapter (e.g. a
//!   `FsPerms` shape change between wasmtime minor versions) become
//!   a single-file change inside the adapter, not an ecosystem-
//!   wide ripple.
//!
//! ## Scope
//!
//! Phase 2b models the WASI-p2 knobs consumers typically reach for
//! (args, env, inherit-stdio, preopens, network). It does not yet
//! model:
//!
//! - Custom stdin/stdout/stderr backing (memory pipes, sockets) —
//!   deferred until a workload asks.
//! - WASI-p3 configuration knobs — deferred to the edge adapter.
//! - Custom clock resolution / random seed — deferred until a
//!   determinism-focused workload asks.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use serde::{Deserialize, Serialize};

/// Portable description of the WASI environment a component instance
/// runs under. Passed via [`crate::ExecutionContext::wasi`].
///
/// Default construction gives a fully-sandboxed environment: no args,
/// no env, no preopens, no inherited stdio, no network. Callers opt
/// in per-capability via the builder methods.
#[derive(Clone, Debug, Serialize, Deserialize)]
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
    /// Landed at ADR-0029 Phase 6.2.b.4 for integration tests that
    /// need to assert on guest-produced stdout after the run
    /// completes.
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

    /// If `Some(pipe)`, the guest's stdin is a FIFO the host feeds
    /// via [`WasiStdinPipe::push`]. Guest reads consume from the
    /// pipe; when empty and not-yet-closed the read blocks until
    /// more bytes arrive or the pipe is closed. Mutually
    /// incompatible with [`Self::inherit_stdin`] — the adapter is
    /// free to choose (pipe wins in the wasmtime-v48 adapter).
    ///
    /// Landed 2026-09-16 to serve interactive cells (a REPL
    /// running under WASI stdin) — webmachine-execd's `write_input`
    /// endpoint routes client bytes into the pipe, the guest
    /// reads them as ordinary stdin. Sync push, so a single
    /// producer (HTTP handler task) doesn't need to await the
    /// guest's consumption.
    ///
    /// `#[serde(skip, default)]` — the pipe carries runtime state
    /// that doesn't round-trip through serde.
    #[serde(skip, default)]
    pub stdin: Option<Arc<WasiStdinPipe>>,

    /// Whether the adapter should wire `wasi:http` into the guest's
    /// linker. Defaults to `true` — matches the pre-flag behaviour
    /// where every wasmos-native instance had wasi:http auto-wired
    /// regardless of whether the guest imported anything from it.
    ///
    /// Set to `false` when the guest does NOT import `wasi:http`
    /// and you want to skip the linker's wasi:http installation
    /// work. Guests that DO import wasi:http with this flag `false`
    /// hit a `MissingImport` trap at instantiate time — same
    /// diagnostic as any other unregistered interface.
    ///
    /// Motivation: recipe item 4 (fine-grained WASI opt-in).
    /// Ducklink's `handler.rs` and `driver_exec.rs` don't need
    /// wasi:http; a workload that opts out here saves the linker
    /// entries and, indirectly, any surprise trap if the guest
    /// accidentally starts importing wasi:http (early failure
    /// beats silent auto-wire).
    ///
    /// Consumers who want to override individual wasi:http hooks
    /// (per-tenant policy, mocking, interception) fall through to
    /// the escape hatch — hook customisation is deliberately not
    /// modelled on `WasiEnvironment` today (workload-derivation
    /// rule per ADR §7).
    #[serde(default = "default_true")]
    pub enable_http: bool,
}

/// serde default for [`WasiEnvironment::enable_http`] — the field
/// defaults to `true` (auto-wired wasi:http). Explicit fn so the
/// default is a compile-time constant, not a runtime `Default::default`.
fn default_true() -> bool {
    true
}

impl Default for WasiEnvironment {
    fn default() -> Self {
        Self {
            args: Vec::new(),
            env: Vec::new(),
            inherit_stdin: false,
            inherit_stdout: false,
            inherit_stderr: false,
            preopens: Vec::new(),
            allow_network: false,
            allow_ip_name_lookup: false,
            capture_stdout: None,
            capture_stderr: None,
            stdio_sink: None,
            stdin: None,
            // enable_http defaults to true — matches the pre-flag
            // auto-wire behaviour. Consumers who don't need
            // wasi:http set it to false explicitly.
            enable_http: true,
        }
    }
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

/// A FIFO the host feeds guest stdin through. Producers call
/// [`Self::push`] to hand the guest more bytes and
/// [`Self::close`] to signal EOF; the adapter reads from the
/// pipe to satisfy the guest's `wasi:cli/stdin` reads.
///
/// # Threading
///
/// One `Mutex<VecDeque<Bytes>>` inside — all methods are `&self`
/// so a producer, consumer, and closer can share one
/// `Arc<WasiStdinPipe>` freely across tasks. `push` never blocks;
/// consumers may block waiting for bytes when the queue is
/// empty and not-yet-closed (the adapter's InputStream shim
/// handles the wait through wasi:io's Pollable).
///
/// # Wake semantics
///
/// The adapter's `ready()` implementation observes the internal
/// notification (`tokio::sync::Notify`) that `push` fires on
/// every enqueue. A guest waiting on `poll` wakes as soon as
/// bytes land.
#[derive(Debug, Default)]
pub struct WasiStdinPipe {
    inner: Mutex<StdinPipeState>,
    /// Fires on every push + on close so a blocked consumer
    /// wakes. The adapter's InputStream `ready()` awaits it.
    notify: tokio::sync::Notify,
}

#[derive(Debug, Default)]
struct StdinPipeState {
    queue: VecDeque<Bytes>,
    /// Producer has signalled no more bytes will arrive. Once
    /// true, `pop` returns `None` after the queue drains.
    closed: bool,
}

impl WasiStdinPipe {
    /// Fresh empty pipe.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Enqueue bytes for the guest's next stdin read. Never
    /// blocks; the queue is unbounded. Silently drops on a
    /// closed pipe — producers that need error signalling call
    /// [`Self::is_closed`] first.
    pub fn push(&self, bytes: impl Into<Bytes>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.closed {
            return;
        }
        inner.queue.push_back(bytes.into());
        drop(inner);
        self.notify.notify_waiters();
    }

    /// Signal EOF. Subsequent reads drain the remaining bytes
    /// and then return "closed"; subsequent pushes are dropped.
    pub fn close(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.closed = true;
        drop(inner);
        self.notify.notify_waiters();
    }

    /// True iff [`Self::close`] has been called. The queue may
    /// still hold un-drained bytes.
    pub fn is_closed(&self) -> bool {
        self.inner.lock().unwrap().closed
    }

    /// Adapter-facing: pop the next chunk, up to `max_bytes`
    /// large. Returns `Ok(bytes)` with 1..=max_bytes bytes when
    /// data is available. Returns `Ok(empty)` on closed +
    /// drained (WASI EOF shape). Returns `Err(WouldBlock)` when
    /// the queue is empty and the pipe is not yet closed —
    /// callers should `ready().await` and retry.
    pub fn try_pop(&self, max_bytes: usize) -> Result<Bytes, StdinReadError> {
        let mut inner = self.inner.lock().unwrap();
        match inner.queue.pop_front() {
            Some(chunk) if chunk.len() <= max_bytes => Ok(chunk),
            Some(mut chunk) => {
                let head = chunk.split_to(max_bytes);
                inner.queue.push_front(chunk);
                Ok(head)
            }
            None if inner.closed => Ok(Bytes::new()),
            None => Err(StdinReadError::WouldBlock),
        }
    }

    /// Adapter-facing: wait until a subsequent `try_pop` may
    /// succeed (bytes available OR pipe closed). Returns
    /// immediately if either condition already holds.
    pub async fn ready(&self) {
        loop {
            {
                let inner = self.inner.lock().unwrap();
                if !inner.queue.is_empty() || inner.closed {
                    return;
                }
            }
            self.notify.notified().await;
        }
    }
}

/// Error returned by [`WasiStdinPipe::try_pop`] when no bytes
/// are immediately available. Adapters treat as "the guest
/// would block; wait on `ready()`" — never a fatal error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdinReadError {
    /// No bytes available, and the pipe is not yet closed.
    WouldBlock,
}

impl std::fmt::Display for StdinReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StdinReadError::WouldBlock => f.write_str("stdin pipe would block"),
        }
    }
}

impl std::error::Error for StdinReadError {}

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

    /// Inherit the host's stdin. Sugar for setting
    /// [`Self::inherit_stdin`] to `true`. Wins is decided by the
    /// adapter: an explicit [`Self::with_stdin`] pipe beats this
    /// flag when both are set.
    pub fn inherit_stdin(mut self) -> Self {
        self.inherit_stdin = true;
        self
    }

    /// Inherit the host's stdout. Sugar for setting
    /// [`Self::inherit_stdout`] to `true`. An explicit
    /// [`Self::with_stdout_capture`] or [`Self::with_stdio_sink`]
    /// wins when both are set.
    pub fn inherit_stdout(mut self) -> Self {
        self.inherit_stdout = true;
        self
    }

    /// Inherit the host's stderr. Sugar for setting
    /// [`Self::inherit_stderr`] to `true`. An explicit
    /// [`Self::with_stderr_capture`] or [`Self::with_stdio_sink`]
    /// wins when both are set.
    pub fn inherit_stderr(mut self) -> Self {
        self.inherit_stderr = true;
        self
    }

    /// Snapshot the current process environment into the wasmos
    /// [`WasiEnvironment::env`] list, in the order
    /// [`std::env::vars`] yields (which is the order wasmtime-wasi's
    /// `WasiCtxBuilder::inherit_env` uses on the wasmtime-native
    /// side). Builder-style; returns self.
    ///
    /// Note: this is a one-shot snapshot taken at the time the
    /// method runs. Later changes to the host process environment
    /// do not propagate into an already-built `WasiEnvironment`.
    /// Callers who want the guest to see the current-at-instantiate
    /// state should call this on the same tick they build the
    /// context, not earlier.
    ///
    /// Non-UTF-8 environment entries are silently skipped, matching
    /// [`std::env::vars`]'s panic-avoiding contract. A more
    /// forgiving `vars_os()` variant is deferred until a workload
    /// asks for it.
    pub fn inherit_env(mut self) -> Self {
        self.env.extend(std::env::vars());
        self
    }

    /// Append a preopen. Builder-style; returns self.
    pub fn with_preopen(mut self, preopen: Preopen) -> Self {
        self.preopens.push(preopen);
        self
    }

    /// Grant network + name-lookup access. Sugar for the common case
    /// of "allow outgoing HTTP". Sets both
    /// [`Self::allow_network`] and [`Self::allow_ip_name_lookup`];
    /// finer-grained control (network without DNS, or DNS without
    /// network) can flip either flag directly or use the
    /// [`Self::with_ip_name_lookup`] sugar below.
    pub fn with_network(mut self) -> Self {
        self.allow_network = true;
        self.allow_ip_name_lookup = true;
        self
    }

    /// Grant `wasi:sockets/ip-name-lookup` alone (DNS without
    /// network). Sets only [`Self::allow_ip_name_lookup`] — pair
    /// with [`Self::with_network`] for the common case.
    /// Builder-style; returns self.
    pub fn with_ip_name_lookup(mut self) -> Self {
        self.allow_ip_name_lookup = true;
        self
    }

    /// Disable auto-wiring of `wasi:http`. Builder-style; returns
    /// self. Consumers whose guests don't import wasi:http can call
    /// this to skip the linker's wasi:http installation. Guests
    /// that DO import wasi:http after this flag is set hit a
    /// `MissingImport` trap at instantiate time.
    ///
    /// See [`Self::enable_http`] for the underlying field + full
    /// semantics.
    pub fn without_http(mut self) -> Self {
        self.enable_http = false;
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

    /// Attach a host-fed stdin pipe. Producers call
    /// [`WasiStdinPipe::push`] to feed the guest bytes;
    /// [`WasiStdinPipe::close`] signals EOF. Wins over
    /// [`Self::inherit_stdin`] when both are set on the same
    /// environment.
    ///
    /// Convenience wrapper: `let (env, pipe) =
    /// env.with_stdin(WasiStdinPipe::new());` lets the caller
    /// keep the pipe handle for pushing.
    pub fn with_stdin(mut self, pipe: Arc<WasiStdinPipe>) -> Self {
        self.stdin = Some(pipe);
        self
    }

    /// Feed the guest a fixed byte payload as stdin. Convenience
    /// over the [`WasiStdinPipe`] + `push` + `close` sequence for
    /// consumers whose stdin bytes are known up-front — matches
    /// the shape of sqlink-host's `run_cli_capture` and ChimeraDB
    /// in-process bridge, which construct the SQL script before
    /// instantiation and never need incremental push.
    ///
    /// Closes the pipe immediately so the guest sees EOF after
    /// draining the bytes.
    ///
    /// Landed at ADR-0030 Phase 2 (WASI capability sketch) —
    /// intent-shape IS1 from
    /// `docs/design/wasmos-api-redesign/walkthrough-p1-wasi-capability-sqlink.md`.
    pub fn with_stdin_bytes(self, bytes: impl Into<Bytes>) -> Self {
        let pipe = WasiStdinPipe::new();
        pipe.push(bytes);
        pipe.close();
        self.with_stdin(pipe)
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

    // ── WasiStdinPipe ────────────────────────────────────────────

    #[test]
    fn stdin_pipe_push_then_pop_returns_bytes_verbatim() {
        let pipe = WasiStdinPipe::new();
        pipe.push(&b"hello"[..]);
        let out = pipe.try_pop(64).unwrap();
        assert_eq!(&*out, b"hello");
    }

    #[test]
    fn stdin_pipe_try_pop_when_empty_would_block() {
        let pipe = WasiStdinPipe::new();
        assert_eq!(pipe.try_pop(64), Err(StdinReadError::WouldBlock));
    }

    #[test]
    fn stdin_pipe_after_close_returns_empty_eof_shape() {
        let pipe = WasiStdinPipe::new();
        pipe.close();
        // No queued bytes + closed → empty Bytes (EOF).
        assert_eq!(pipe.try_pop(64).unwrap().len(), 0);
        assert!(pipe.is_closed());
    }

    #[test]
    fn stdin_pipe_drains_before_returning_eof() {
        let pipe = WasiStdinPipe::new();
        pipe.push(&b"first"[..]);
        pipe.close();
        // Queued bytes first, then EOF.
        assert_eq!(&*pipe.try_pop(64).unwrap(), b"first");
        assert_eq!(pipe.try_pop(64).unwrap().len(), 0);
    }

    #[test]
    fn stdin_pipe_partial_pop_returns_head_and_keeps_tail() {
        let pipe = WasiStdinPipe::new();
        pipe.push(&b"abcdef"[..]);
        assert_eq!(&*pipe.try_pop(3).unwrap(), b"abc");
        assert_eq!(&*pipe.try_pop(64).unwrap(), b"def");
    }

    #[test]
    fn stdin_pipe_push_after_close_is_silently_dropped() {
        let pipe = WasiStdinPipe::new();
        pipe.close();
        pipe.push(&b"late"[..]);
        assert_eq!(pipe.try_pop(64).unwrap().len(), 0);
    }

    #[tokio::test]
    async fn stdin_pipe_ready_returns_immediately_when_bytes_available() {
        let pipe = WasiStdinPipe::new();
        pipe.push(&b"ready"[..]);
        // No await needed — should complete synchronously.
        pipe.ready().await;
    }

    #[tokio::test]
    async fn stdin_pipe_ready_returns_immediately_when_closed() {
        let pipe = WasiStdinPipe::new();
        pipe.close();
        pipe.ready().await;
    }

    #[tokio::test]
    async fn stdin_pipe_ready_wakes_on_push() {
        let pipe = WasiStdinPipe::new();
        let pipe_producer = pipe.clone();
        tokio::spawn(async move {
            // Small delay to prove the ready() actually waits.
            // `yield_now` in a tight loop stands in for a timer —
            // the dev-dep tokio doesn't bring `time` and the test
            // doesn't need clock precision, just an await point.
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            pipe_producer.push(&b"woken"[..]);
        });
        pipe.ready().await;
        assert_eq!(&*pipe.try_pop(64).unwrap(), b"woken");
    }

    #[test]
    fn with_stdin_stores_pipe_on_environment() {
        let pipe = WasiStdinPipe::new();
        let env = WasiEnvironment::sandboxed().with_stdin(pipe.clone());
        assert!(env.stdin.is_some());
    }

    #[test]
    fn with_stdin_bytes_pushes_then_closes() {
        let env = WasiEnvironment::sandboxed().with_stdin_bytes(b"hello".to_vec());
        let pipe = env.stdin.expect("stdin set");
        // Bytes should be readable, then the next read returns EOF
        // (empty payload) because with_stdin_bytes closes the pipe.
        let popped = pipe
            .try_pop(64)
            .expect("first pop yields the payload");
        assert_eq!(&popped[..], b"hello");
        assert!(pipe.is_closed(), "pipe should be closed after with_stdin_bytes");
    }

    #[test]
    fn inherit_env_snapshots_process_environment() {
        // Pick a var the harness always sets. `PATH` is universal
        // across Linux / macOS test environments; `HOME` is set on
        // both. If both are absent (a stripped-env test runner),
        // this test still passes trivially — we just assert that
        // inherit_env at least didn't PANIC and that if any pairs
        // came back, they matched what std::env::vars saw.
        let env = WasiEnvironment::sandboxed().inherit_env();
        let snapshot: std::collections::HashMap<String, String> =
            std::env::vars().collect();
        // Every pair in the environment must have made it in.
        for (k, v) in &snapshot {
            let hit = env.env.iter().find(|(ek, _)| ek == k);
            assert!(hit.is_some(), "inherit_env dropped key {k:?}");
            assert_eq!(hit.unwrap().1, *v, "inherit_env changed value for {k:?}");
        }
        // No spurious pairs beyond what the snapshot had.
        assert_eq!(env.env.len(), snapshot.len());
    }

    #[test]
    fn default_wasi_env_enables_http() {
        // The pre-flag behaviour: wasi:http auto-wired on every
        // instance. `Default::default()` and `sandboxed()` both
        // preserve this so existing consumers see zero change.
        let env = WasiEnvironment::default();
        assert!(env.enable_http, "default() should enable wasi:http");
        let env = WasiEnvironment::sandboxed();
        assert!(env.enable_http, "sandboxed() should enable wasi:http");
    }

    #[test]
    fn without_http_flag_disables_the_wire() {
        let env = WasiEnvironment::sandboxed().without_http();
        assert!(!env.enable_http, "without_http() should clear the flag");
        // Other flags stay as-is.
        assert!(!env.inherit_stdout);
        assert!(!env.allow_network);
    }

    #[test]
    fn with_ip_name_lookup_grants_dns_without_network() {
        let env = WasiEnvironment::sandboxed().with_ip_name_lookup();
        assert!(!env.allow_network, "network stays denied");
        assert!(env.allow_ip_name_lookup, "DNS granted");
    }

    #[test]
    fn with_network_grants_both_network_and_dns() {
        let env = WasiEnvironment::sandboxed().with_network();
        assert!(env.allow_network);
        assert!(env.allow_ip_name_lookup);
    }

    #[test]
    fn inherit_stdio_builder_methods_set_only_their_own_flag() {
        let env = WasiEnvironment::sandboxed().inherit_stdout();
        assert!(!env.inherit_stdin);
        assert!(env.inherit_stdout);
        assert!(!env.inherit_stderr);

        let env = WasiEnvironment::sandboxed().inherit_stderr();
        assert!(!env.inherit_stdin);
        assert!(!env.inherit_stdout);
        assert!(env.inherit_stderr);

        let env = WasiEnvironment::sandboxed().inherit_stdin();
        assert!(env.inherit_stdin);
        assert!(!env.inherit_stdout);
        assert!(!env.inherit_stderr);
    }

    #[test]
    fn inherit_stdio_chains_stack_flags_additively() {
        let env = WasiEnvironment::sandboxed()
            .inherit_stdout()
            .inherit_stderr();
        assert!(!env.inherit_stdin);
        assert!(env.inherit_stdout);
        assert!(env.inherit_stderr);
    }

    #[test]
    fn inherit_env_appends_after_existing_pairs() {
        // A user who set an explicit pair before inheriting keeps
        // theirs — inherit_env appends rather than replaces.
        let env = WasiEnvironment::sandboxed()
            .with_env("EXPLICIT", "value")
            .inherit_env();
        // The first pair is the explicit one; process env entries
        // follow.
        assert_eq!(env.env.first().map(|(k, _)| k.as_str()), Some("EXPLICIT"));
    }

    // ── WasiStdioSink ────────────────────────────────────────────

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
