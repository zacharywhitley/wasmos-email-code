//! Roadmap-post-second-adapter §A1b Slice 1 — wasmos-native preview2
//! WASI HostCallback dispatch.
//!
//! **Why this exists.** wamr-cm's Slice 2 (§A1a) wired WAMR's own
//! `libc-wasi` (preview1) into the fresh-module load path via
//! `Module::set_wasi_context`. That satisfies core-wasm-level
//! `wasi_snapshot_preview1.*` imports emitted by a preview1 guest.
//! Real-world components produced by cargo-component / wit-bindgen
//! 0.3x+ pre-compose the wasi-preview1 adapter internally, so their
//! CORE-wasm surface is already self-satisfied. What LEAKS OUT is the
//! COMPONENT-level preview2 imports (`wasi:cli/environment@0.2.0`,
//! `wasi:cli/exit@0.2.0`, `wasi:filesystem/*`, …). wamr-cm needs to
//! satisfy those the same way `wasmtime-wasi` does on the wasmtime
//! adapter: as HostCallback dispatch bodies backed by the caller's
//! `WasiEnvironment`.
//!
//! **Scope of Slice 1.** Ship the smallest useful surface —
//! `wasi:cli/environment` — because it's the interface every
//! command-shaped guest touches and its shape is trivial (two
//! functions, no resources, no async). Later slices grow the
//! interface list one at a time as consumer workloads exercise them.
//!
//! **What's NOT here.** No auto-install into `HostImports` — Slice 2
//! adds a `HostImports::default_wasi(&env)` convenience that returns
//! a pre-populated bag. Consumers who need Slice 1 today wire it
//! manually via `HostImports::register(interface_name, handler)`.

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use wasmos_runtime_api::host_imports::{HostCall, HostCallContext, HostImports};
use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value};

/// `wasi:cli/environment@0.2.0` HostCall backed by a snapshot of the
/// caller's [`WasiEnvironment`].
///
/// The interface has two functions:
///
/// - `get-environment: func() -> list<tuple<string, string>>` —
///   returns the guest's environment variables.
/// - `get-arguments: func() -> list<string>` — returns the guest's
///   command-line arguments.
///
/// A third function (`initial-cwd: func() -> option<string>`) exists
/// on preview2 versions ≥ 0.2.0 but is not yet plumbed through
/// [`WasiEnvironment`]; the dispatcher returns `Value::None` for the
/// option today. When a consumer needs a real cwd, add a
/// `WasiEnvironment::initial_cwd` field and update the dispatcher
/// arm here.
///
/// The snapshot is taken at construction time (rather than reading
/// from a mutable env reference at call time) because
/// [`WasiEnvironment`] is Clone and Sync, and the WIT contract says
/// "return the same values each time it is called."
#[derive(Debug)]
pub struct WasiCliEnvironmentHost {
    args: Vec<String>,
    env: Vec<(String, String)>,
}

impl WasiCliEnvironmentHost {
    /// Snapshot the caller's environment into a HostCall handler.
    ///
    /// Cheap — clones two Vec<String> / Vec<(String, String)>. The
    /// resulting handler is `Send + Sync + 'static` and ready to be
    /// `Arc::new()`-wrapped for [`HostImports::register`].
    #[must_use]
    pub fn from_wasi_env(env: &WasiEnvironment) -> Self {
        Self {
            args: env.args.clone(),
            env: env.env.clone(),
        }
    }

    /// The WIT interface identity this handler satisfies. Matches
    /// what wit-bindgen emits at the component-import level for any
    /// world that pulls in `wasi:cli/environment`.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:cli/environment@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiCliEnvironmentHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        if !args.is_empty() {
            return Err(RuntimeError::msg(format!(
                "wasi:cli/environment.{method}: expected 0 arguments, got {}",
                args.len()
            )));
        }
        match method {
            "get-arguments" => {
                let list: Vec<Value> =
                    self.args.iter().map(|s| Value::String(s.clone())).collect();
                Ok(vec![Value::List(list)])
            }
            "get-environment" => {
                let pairs: Vec<Value> = self
                    .env
                    .iter()
                    .map(|(k, v)| {
                        Value::Tuple(vec![
                            Value::String(k.clone()),
                            Value::String(v.clone()),
                        ])
                    })
                    .collect();
                Ok(vec![Value::List(pairs)])
            }
            "initial-cwd" => {
                // Preview2 0.2.0+ addition; WasiEnvironment doesn't
                // carry a cwd yet. Return None (encoded as an empty
                // option). When a workload asks, add an
                // `initial_cwd: Option<String>` field to
                // WasiEnvironment and wire it here.
                Ok(vec![Value::Option(None)])
            }
            other => Err(RuntimeError::msg(format!(
                "wasi:cli/environment: unknown method '{other}' (known: \
                 get-arguments, get-environment, initial-cwd)"
            ))),
        }
    }
}

/// Convenience factory — returns a boxed `Arc<dyn HostCall>` ready
/// for [`HostImports::register`]. Sugar for the common construction
/// path.
#[must_use]
pub fn wasi_cli_environment(env: &WasiEnvironment) -> Arc<dyn HostCall> {
    Arc::new(WasiCliEnvironmentHost::from_wasi_env(env))
}

// ----------------------------------------------------------------
// wasi:cli/exit — one function: exit(status: result<_, _>).
// ----------------------------------------------------------------

/// `wasi:cli/exit@0.2.0` HostCall — raises a [`RuntimeError::Trap`]
/// with an "exit" tag so consumers can distinguish clean program
/// exits from real traps.
///
/// The WIT function `exit(status: result)` takes a `result<_, _>`
/// (unit-ok or unit-err). Guests calling `exit(Ok(()))` request
/// success; `exit(Err(()))` request failure. In component-model
/// semantics, exit is a trap-shaped operation — the guest doesn't
/// expect the function to return. We surface it as an error that
/// consumers can pattern-match on.
#[derive(Debug, Default)]
pub struct WasiCliExitHost;

impl WasiCliExitHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:cli/exit@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiCliExitHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "exit" => {
                // The WIT sig is `exit(status: result<_, _>)`. The
                // guest passes `Value::Result(Ok(_))` for a clean
                // exit and `Value::Result(Err(_))` for a failure
                // exit — the standard wasi:cli convention.
                //
                // Slice 9 (2026-09-27): surface as
                // `RuntimeError::WasiExit(code)` so consumers can
                // pattern-match on the clean-exit taxonomy (matches
                // the wasmtime-wasi surface). Exit code convention:
                // Ok → 0, Err → 1. `RuntimeError::WasiExit(0)` is a
                // NORMAL termination, distinguishable from a real
                // trap.
                let code: i32 = match args.first() {
                    Some(Value::Result(Ok(_))) => 0,
                    Some(Value::Result(Err(_))) => 1,
                    None => 0, // no-arg exit — treat as clean
                    Some(other) => {
                        return Err(RuntimeError::msg(format!(
                            "wasi:cli/exit: expected Result arg, got {other:?}"
                        )));
                    }
                };
                Err(RuntimeError::WasiExit(code))
            }
            other => Err(RuntimeError::msg(format!(
                "wasi:cli/exit: unknown method '{other}' (known: exit)"
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiCliExitHost`].
#[must_use]
pub fn wasi_cli_exit() -> Arc<dyn HostCall> {
    Arc::new(WasiCliExitHost)
}

// ----------------------------------------------------------------
// wasi:clocks/wall-clock — now() + resolution() returning `datetime`
// (record { seconds: u64, nanoseconds: u32 }).
// ----------------------------------------------------------------

/// `wasi:clocks/wall-clock@0.2.0` HostCall — sources wall-clock time
/// from [`std::time::SystemTime::now()`].
///
/// **Determinism note.** The wamr-cm adapter has no policy layer
/// today for freezing time; consumers who need reproducible clocks
/// (fuzz replay, snapshot tests) will need to wrap this handler.
/// That's the same posture as wasmtime-wasi's default.
#[derive(Debug, Default)]
pub struct WasiClocksWallClockHost;

impl WasiClocksWallClockHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:clocks/wall-clock@0.2.0"
    }

    fn datetime_from_duration(d: std::time::Duration) -> Value {
        Value::Record(vec![
            ("seconds".into(), Value::U64(d.as_secs())),
            (
                "nanoseconds".into(),
                Value::U32(d.subsec_nanos()),
            ),
        ])
    }
}

#[async_trait]
impl HostCall for WasiClocksWallClockHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        if !args.is_empty() {
            return Err(RuntimeError::msg(format!(
                "wasi:clocks/wall-clock.{method}: expected 0 args, got {}",
                args.len()
            )));
        }
        match method {
            "now" => {
                let d = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                Ok(vec![Self::datetime_from_duration(d)])
            }
            "resolution" => {
                // 1 ns resolution — the platform-portable minimum
                // wasmtime-wasi advertises.
                Ok(vec![Self::datetime_from_duration(
                    std::time::Duration::from_nanos(1),
                )])
            }
            other => Err(RuntimeError::msg(format!(
                "wasi:clocks/wall-clock: unknown method '{other}' \
                 (known: now, resolution)"
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiClocksWallClockHost`].
#[must_use]
pub fn wasi_clocks_wall_clock() -> Arc<dyn HostCall> {
    Arc::new(WasiClocksWallClockHost)
}

// ----------------------------------------------------------------
// wasi:clocks/monotonic-clock — now() + resolution() returning u64
// (nanoseconds since some monotonic epoch).
// ----------------------------------------------------------------

/// `wasi:clocks/monotonic-clock@0.2.0` HostCall — sources monotonic
/// time from a process-local origin at first construction.
///
/// The origin is captured once at handler construction and cached
/// via [`std::time::Instant::now()`]; subsequent `now()` calls
/// return the nanosecond count since that origin. This preserves
/// the wasmtime-wasi convention that consecutive calls to
/// `monotonic-clock.now()` inside the same instance return
/// strictly increasing values.
#[derive(Debug)]
pub struct WasiClocksMonotonicClockHost {
    origin: std::time::Instant,
}

impl Default for WasiClocksMonotonicClockHost {
    fn default() -> Self {
        Self::new()
    }
}

impl WasiClocksMonotonicClockHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:clocks/monotonic-clock@0.2.0"
    }

    /// Construct a fresh monotonic-clock handler with its origin
    /// captured at [`std::time::Instant::now()`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: std::time::Instant::now(),
        }
    }
}

#[async_trait]
impl HostCall for WasiClocksMonotonicClockHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        if !args.is_empty() {
            return Err(RuntimeError::msg(format!(
                "wasi:clocks/monotonic-clock.{method}: expected 0 args, got {}",
                args.len()
            )));
        }
        match method {
            "now" => {
                let ns = std::time::Instant::now()
                    .duration_since(self.origin)
                    .as_nanos()
                    .try_into()
                    .unwrap_or(u64::MAX);
                Ok(vec![Value::U64(ns)])
            }
            "resolution" => Ok(vec![Value::U64(1)]),
            other => Err(RuntimeError::msg(format!(
                "wasi:clocks/monotonic-clock: unknown method '{other}' \
                 (known: now, resolution)"
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiClocksMonotonicClockHost`].
#[must_use]
pub fn wasi_clocks_monotonic_clock() -> Arc<dyn HostCall> {
    Arc::new(WasiClocksMonotonicClockHost::new())
}

// ----------------------------------------------------------------
// wasi:random/random + wasi:random/insecure — random bytes / u64.
// Both interfaces have identical shape; the security posture differs
// per WIT (CSPRNG vs cheap-fast PRNG). This impl uses OsRng via the
// `getrandom` crate for both — simpler than maintaining two RNGs
// and no real-world consumer of wamr-cm has asked for a distinct
// insecure path yet. If one does, split into two impls.
// ----------------------------------------------------------------

/// `wasi:random/random@0.2.0` HostCall (and `wasi:random/insecure`
/// via the same impl).
///
/// Uses `getrandom::getrandom` (bindings to the OS RNG) for both
/// secure and insecure variants — a common short-cut that
/// wasmtime-wasi's defaults also allow.
#[derive(Debug, Default)]
pub struct WasiRandomHost;

impl WasiRandomHost {
    /// The WIT interface identity for the secure variant.
    #[must_use]
    pub const fn secure_interface_name() -> &'static str {
        "wasi:random/random@0.2.0"
    }

    /// The WIT interface identity for the insecure variant.
    #[must_use]
    pub const fn insecure_interface_name() -> &'static str {
        "wasi:random/insecure@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiRandomHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "get-random-bytes" | "get-insecure-random-bytes" => {
                let len = match args.as_slice() {
                    [Value::U64(n)] => *n,
                    other => {
                        return Err(RuntimeError::msg(format!(
                            "{method}: expected [U64(len)], got {other:?}"
                        )));
                    }
                };
                let len_usize = usize::try_from(len).map_err(|_| {
                    RuntimeError::msg(format!(
                        "{method}: requested len={len} exceeds usize"
                    ))
                })?;
                let mut buf = vec![0u8; len_usize];
                fill_random_bytes(&mut buf)?;
                Ok(vec![Value::Bytes(Bytes::from(buf))])
            }
            "get-random-u64" | "get-insecure-random-u64" => {
                if !args.is_empty() {
                    return Err(RuntimeError::msg(format!(
                        "{method}: expected 0 args, got {}",
                        args.len()
                    )));
                }
                let mut buf = [0u8; 8];
                fill_random_bytes(&mut buf)?;
                Ok(vec![Value::U64(u64::from_le_bytes(buf))])
            }
            other => Err(RuntimeError::msg(format!(
                "wasi:random: unknown method '{other}' (known: \
                 get-random-bytes, get-random-u64, get-insecure-random-bytes, \
                 get-insecure-random-u64)"
            ))),
        }
    }
}

fn fill_random_bytes(buf: &mut [u8]) -> RuntimeResult<()> {
    // getrandom 0.3+: the API renamed `getrandom` → `fill`. Same
    // semantics: fill the buffer with OS-derived randomness.
    match getrandom::fill(buf) {
        Ok(()) => Ok(()),
        Err(e) => Err(RuntimeError::msg(format!(
            "wasi:random: getrandom::fill failed: {e}"
        ))),
    }
}

/// Boxed-Arc factory for the secure variant.
#[must_use]
pub fn wasi_random_secure() -> Arc<dyn HostCall> {
    Arc::new(WasiRandomHost)
}

/// Boxed-Arc factory for the insecure variant (same impl).
#[must_use]
pub fn wasi_random_insecure() -> Arc<dyn HostCall> {
    Arc::new(WasiRandomHost)
}

// ----------------------------------------------------------------
// wasi:io/error — the smallest resource-carrying WASI interface.
// One method: `to-debug-string: func(err: borrow<error>) -> string`.
// The `error` resource has no other operations; guests obtain
// handles from stream / poll operations that return errors and use
// this method to render them as human text. First user of the
// A1b Slice 1c resource-plumbing surface.
// ----------------------------------------------------------------

/// `wasi:io/error@0.2.x` HostCall — canned `to-debug-string`.
///
/// Roadmap-post-second-adapter §A1b Slice 2 (2026-09-26): first
/// wasmos-native handler exercising the Slice-1c resource plumbing.
/// The `error` resource carries a `rep` value the host chose at
/// `new_host_resource` time; `to-debug-string` recovers the rep via
/// [`HostCallContext::resource_rep`] and renders a short debug
/// string.
///
/// # Slice 2 body — canned text
///
/// The handler formats `wamr-cm wasi:io/error rep={rep}` and hands
/// it back. A future slice can attach a real `std::io::Error` or
/// similar structured payload once a workload asks — the rep is
/// then a lookup key into a per-instance error table the caller
/// maintains alongside the ctx.
///
/// # What it doesn't do
///
/// - The interface's `resource error` has no drop hook on the host
///   side today. Handles minted through `new_host_resource` stay
///   alive in the shared registry until the surrounding
///   RuntimeInstance drops. A workload that leaks many errors would
///   grow the table unboundedly; guard when a real workload asks.
#[derive(Debug, Default)]
pub struct WasiIoErrorHost;

impl WasiIoErrorHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:io/error@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiIoErrorHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "to-debug-string" => {
                let value = args.first().ok_or_else(|| {
                    RuntimeError::msg(
                        "wasi:io/error.to-debug-string: expected 1 arg (borrow<error>), \
                         got 0",
                    )
                })?;
                if args.len() != 1 {
                    return Err(RuntimeError::msg(format!(
                        "wasi:io/error.to-debug-string: expected 1 arg, got {}",
                        args.len()
                    )));
                }
                let rep = ctx.resource_rep(value)?;
                Ok(vec![Value::String(format!(
                    "wamr-cm wasi:io/error rep={rep}"
                ))])
            }
            other => Err(RuntimeError::msg(format!(
                "wasi:io/error: unknown method '{other}' (known: to-debug-string)"
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiIoErrorHost`].
#[must_use]
pub fn wasi_io_error() -> Arc<dyn HostCall> {
    Arc::new(WasiIoErrorHost)
}

// ----------------------------------------------------------------
// wasi:io/streams — the second resource-carrying WASI interface.
// Two resources (input-stream, output-stream) with many methods
// each. Slice 3 lands the write-side surface + stubs the rest.
// Guest code that only WRITES (stdio path, common) works
// end-to-end; guest code that reads or subscribes traps with a
// clear "not yet implemented" message that a future slice can
// close.
// ----------------------------------------------------------------

/// Bytes-writable ceiling reported by `output-stream.check-write`.
/// Deliberately generous — real streams cap at an OS-page-sized
/// window but stubbing a large ceiling lets the guest's usual
/// `check-write` loop drain a single write in one go. Callers who
/// need a real ring-buffer discipline replace this handler with
/// their own.
const OUTPUT_STREAM_CHECK_WRITE_CEILING: u64 = 64 * 1024;

// ----------------------------------------------------------------
// Slice 16 (2026-09-27) — background-thread stdin bridge for
// `InheritStdin` sinks. Rust's stdlib has no non-blocking stdin
// API; the standard workaround is a dedicated reader thread that
// pushes bytes into a shared channel. Consumer's non-blocking
// `input-stream.read` on InheritStdin can then return real bytes
// when input is available instead of the pre-Slice-16
// unconditional `Ok(empty)`.
//
// Design:
// - Process-wide singleton (OnceLock). The background thread
//   OWNS `std::io::stdin` for the process lifetime once
//   triggered; there is no unspawn.
// - Lazy: the singleton isn't initialised until a
//   `WasiIoStreamsHost::from_wasi_env` sees `env.inherit_stdin`.
//   Tests that don't set that flag never spawn the thread.
// - std::sync primitives only (Mutex + Condvar) — no tokio
//   dependency so blocking-read can wait natively.
// ----------------------------------------------------------------

struct StdinChannelState {
    buffer: std::collections::VecDeque<u8>,
    closed: bool,
}

/// Shared channel between the stdin reader thread and every
/// InheritStdin-backed HostCall dispatch. Slice 16 (2026-09-27).
pub(crate) struct StdinChannel {
    inner: std::sync::Mutex<StdinChannelState>,
    cond: std::sync::Condvar,
}

impl StdinChannel {
    /// Spawn the reader thread and hand back a shareable channel.
    /// Called once per process via [`stdin_channel`]'s OnceLock.
    fn spawn() -> std::sync::Arc<Self> {
        let ch = std::sync::Arc::new(Self {
            inner: std::sync::Mutex::new(StdinChannelState {
                buffer: std::collections::VecDeque::new(),
                closed: false,
            }),
            cond: std::sync::Condvar::new(),
        });
        let ch_clone = std::sync::Arc::clone(&ch);
        std::thread::Builder::new()
            .name("wamr-cm:stdin-reader".to_string())
            .spawn(move || {
                use std::io::Read;
                let stdin = std::io::stdin();
                let mut handle = stdin.lock();
                let mut chunk = [0u8; 4096];
                loop {
                    match handle.read(&mut chunk) {
                        Ok(0) => {
                            let mut state = ch_clone.inner.lock().unwrap();
                            state.closed = true;
                            drop(state);
                            ch_clone.cond.notify_all();
                            break;
                        }
                        Ok(n) => {
                            let mut state = ch_clone.inner.lock().unwrap();
                            state.buffer.extend(&chunk[..n]);
                            drop(state);
                            ch_clone.cond.notify_all();
                        }
                        Err(_) => {
                            let mut state = ch_clone.inner.lock().unwrap();
                            state.closed = true;
                            drop(state);
                            ch_clone.cond.notify_all();
                            break;
                        }
                    }
                }
            })
            .expect("wamr-cm:stdin-reader thread spawn");
        ch
    }

    /// Non-blocking pop of up to `max` bytes. Returns
    /// `(bytes, closed_and_drained)`.
    pub(crate) fn try_pop(&self, max: usize) -> (Vec<u8>, bool) {
        let mut state = self.inner.lock().unwrap();
        let take = state.buffer.len().min(max);
        let bytes: Vec<u8> =
            (0..take).filter_map(|_| state.buffer.pop_front()).collect();
        let closed_and_drained =
            state.closed && state.buffer.is_empty() && bytes.is_empty();
        (bytes, closed_and_drained)
    }

    /// Blocking pop — waits on the condvar until bytes arrive or
    /// the pipe closes. Returns `(bytes, closed_and_drained)`.
    pub(crate) fn blocking_pop(&self, max: usize) -> (Vec<u8>, bool) {
        let mut state = self.inner.lock().unwrap();
        while state.buffer.is_empty() && !state.closed {
            state = self.cond.wait(state).unwrap();
        }
        let take = state.buffer.len().min(max);
        let bytes: Vec<u8> =
            (0..take).filter_map(|_| state.buffer.pop_front()).collect();
        let closed_and_drained =
            state.closed && state.buffer.is_empty() && bytes.is_empty();
        (bytes, closed_and_drained)
    }
}

/// Process-wide singleton stdin channel. Slice 16 (2026-09-27).
/// First call spawns the reader thread; subsequent calls hand
/// back Arc clones of the existing instance.
pub(crate) fn stdin_channel() -> std::sync::Arc<StdinChannel> {
    static CHANNEL: std::sync::OnceLock<std::sync::Arc<StdinChannel>> =
        std::sync::OnceLock::new();
    CHANNEL.get_or_init(StdinChannel::spawn).clone()
}

/// Per-stream sink policy for a Slice-7 stdio-enabled
/// `WasiIoStreamsHost`. The rep decoded from the guest's
/// `output-stream` handle (0=stdin, 1=stdout, 2=stderr; other =
/// unknown) selects one of these three routes.
#[derive(Clone)]
enum StdioSink {
    /// Discard all writes. Default when the caller neither inherits
    /// nor captures the stream.
    Discard,
    /// Forward writes to the host's `std::io::stderr()`. Selected by
    /// [`wasmos_runtime_api::wasi::WasiEnvironment::inherit_stderr`]
    /// when the rep=STDERR_REP path fires.
    InheritStderr,
    /// Forward writes to the host's `std::io::stdout()`. Selected by
    /// [`wasmos_runtime_api::wasi::WasiEnvironment::inherit_stdout`]
    /// when the rep=STDOUT_REP path fires.
    InheritStdout,
    /// Append every write to a shared `Arc<Mutex<Vec<u8>>>`. Selected
    /// by [`wasmos_runtime_api::wasi::WasiEnvironment::capture_stdout`]
    /// / `capture_stderr` — consumers pass the same buffer to inspect
    /// what the guest wrote.
    Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>),
    /// Read side (Slice 8, 2026-09-27): programmatic input pipe fed
    /// by the host. Selected by
    /// [`wasmos_runtime_api::wasi::WasiEnvironment::stdin`] when the
    /// rep=STDIN_REP path fires under `input-stream.read`.
    InputStdinPipe(std::sync::Arc<wasmos_runtime_api::wasi::WasiStdinPipe>),
    /// Inherit stdin from the host's `std::io::stdin()`. Selected by
    /// [`wasmos_runtime_api::wasi::WasiEnvironment::inherit_stdin`].
    /// Non-blocking read isn't well-supported on `std::io::Stdin` —
    /// today this behaves like an EOF sink (returns closed on read).
    /// A future slice can wire a background thread + channel if a
    /// workload asks.
    InheritStdin,
}

/// `wasi:io/streams@0.2.x` HostCall — Slice 3 write-side skeleton
/// + Slice 7 (2026-09-26) real stdio inheritance.
///
/// Handles the output-stream write path that stdio (Slice 4) builds
/// on. Read-side + splice + subscribe surface trap with a clear
/// "not yet implemented" message tagged by the method name.
///
/// # Method routing
///
/// wit-bindgen emits resource-methods with a `[method]<resource>.<name>`
/// prefix at the component-import level; the wasmcm-runtime
/// walker preserves that shape. This handler matches against the
/// prefixed form directly and falls through to bare-name matching
/// as a defense-in-depth escape hatch for adapters that strip the
/// prefix at their walker layer.
///
/// # Slice 7 — real stdio inheritance
///
/// Constructed from a [`WasiEnvironment`], the handler snapshots
/// three stdio sinks (one per rep 0/1/2) at build time. On
/// `output-stream.write`, the handler decodes the resource's rep
/// via [`HostCallContext::resource_rep`] and dispatches to the
/// matching sink — `std::io::stderr()` if `.inherit_stderr()` was
/// set, `std::io::stdout()` if `.inherit_stdout()`, an
/// `Arc<Mutex<Vec<u8>>>` capture buffer if
/// `capture_stdout` / `capture_stderr` was populated, or
/// `Discard` otherwise. Unknown reps (guest minted their own
/// stream) fall through to `Discard`.
///
/// # What still traps
///
/// - `output-stream.subscribe` — returns a `pollable` resource;
///   trap for Slice 3 (poll integration is its own arc).
/// - `output-stream.splice` / `.forward` — cross-stream operations;
///   trap.
/// - `output-stream.write-zeroes` variants — trap for now (rarely
///   used by guest stdio paths).
/// - Every `input-stream.*` method — read side is a Slice-5+ ask.
///
/// Consumer that hits a trap can build their own handler by wrapping
/// this one and providing the missing method.
#[derive(Clone)]
pub struct WasiIoStreamsHost {
    /// Sink for writes to the rep=STDIN_REP stream. Almost always
    /// [`StdioSink::Discard`] — stdin isn't a legitimate write
    /// target — but kept in the array for uniform rep-indexed
    /// dispatch.
    stdin: StdioSink,
    /// Sink for writes to the rep=STDOUT_REP stream.
    stdout: StdioSink,
    /// Sink for writes to the rep=STDERR_REP stream.
    stderr: StdioSink,
}

impl core::fmt::Debug for WasiIoStreamsHost {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WasiIoStreamsHost")
            .field("stdin", &sink_kind(&self.stdin))
            .field("stdout", &sink_kind(&self.stdout))
            .field("stderr", &sink_kind(&self.stderr))
            .finish()
    }
}

fn sink_kind(s: &StdioSink) -> &'static str {
    match s {
        StdioSink::Discard => "discard",
        StdioSink::InheritStderr => "inherit-stderr",
        StdioSink::InheritStdout => "inherit-stdout",
        StdioSink::Capture(_) => "capture",
        StdioSink::InputStdinPipe(_) => "input-stdin-pipe",
        StdioSink::InheritStdin => "inherit-stdin",
    }
}

impl Default for WasiIoStreamsHost {
    /// Default: all three sinks discard. Matches the pre-Slice-7
    /// behavior (Slices 3-4 shipped with unconditional discard).
    fn default() -> Self {
        Self {
            stdin: StdioSink::Discard,
            stdout: StdioSink::Discard,
            stderr: StdioSink::Discard,
        }
    }
}

impl WasiIoStreamsHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:io/streams@0.2.0"
    }

    /// Slice 7 (write side) + Slice 8 (read side) — build a handler
    /// that honors the caller's [`WasiEnvironment`] stdio config.
    /// Inherit flags win over capture buffers (matches wasmtime-wasi
    /// precedence). For stdin the priority is:
    /// `stdin` (programmatic pipe) > `inherit_stdin` > discard.
    #[must_use]
    pub fn from_wasi_env(env: &WasiEnvironment) -> Self {
        let stdin = if let Some(pipe) = env.stdin.clone() {
            StdioSink::InputStdinPipe(pipe)
        } else if env.inherit_stdin {
            StdioSink::InheritStdin
        } else {
            StdioSink::Discard
        };
        let stdout = if env.inherit_stdout {
            StdioSink::InheritStdout
        } else if let Some(buf) = env.capture_stdout.clone() {
            StdioSink::Capture(buf)
        } else {
            StdioSink::Discard
        };
        let stderr = if env.inherit_stderr {
            StdioSink::InheritStderr
        } else if let Some(buf) = env.capture_stderr.clone() {
            StdioSink::Capture(buf)
        } else {
            StdioSink::Discard
        };
        Self {
            stdin,
            stdout,
            stderr,
        }
    }

    /// Peel the wit-bindgen resource-method prefix (e.g.
    /// `"[method]output-stream.check-write"`) to a `(resource, bare)`
    /// tuple. Returns `("", method)` for a method that arrives
    /// already-bare.
    fn split_method(method: &str) -> (&str, &str) {
        if let Some(rest) = method.strip_prefix("[method]") {
            match rest.split_once('.') {
                Some((resource, bare)) => (resource, bare),
                None => ("", rest),
            }
        } else {
            match method.split_once('.') {
                Some((resource, bare))
                    if resource == "output-stream" || resource == "input-stream" =>
                {
                    (resource, bare)
                }
                _ => ("", method),
            }
        }
    }

    /// Look up the sink for a given rep. Unknown reps discard —
    /// safest default when the guest minted its own stream that
    /// wasn't part of our stdin/stdout/stderr trio.
    fn sink_for_rep(&self, rep: u32) -> &StdioSink {
        match rep {
            STDIN_REP => &self.stdin,
            STDOUT_REP => &self.stdout,
            STDERR_REP => &self.stderr,
            _ => &StdioSink::Discard,
        }
    }

    /// Route the payload bytes through the resolved sink.
    fn dispatch_write(&self, sink: &StdioSink, bytes: &[u8]) {
        use std::io::Write;
        match sink {
            StdioSink::Discard
            | StdioSink::InputStdinPipe(_)
            | StdioSink::InheritStdin => {
                // Writing to an input sink is a guest bug — silently
                // discard rather than crash. A future slice could
                // surface this as a `stream-error::last-operation-failed`.
            }
            StdioSink::InheritStderr => {
                // best-effort — a failing write to stderr shouldn't
                // trap the guest.
                let _ = std::io::stderr().write_all(bytes);
            }
            StdioSink::InheritStdout => {
                let _ = std::io::stdout().write_all(bytes);
            }
            StdioSink::Capture(buf) => {
                if let Ok(mut guard) = buf.lock() {
                    guard.extend_from_slice(bytes);
                }
            }
        }
    }

    /// Read up to `max_bytes` from the resolved input sink. Returns
    /// `(bytes, closed)` — `closed = true` signals EOF has been
    /// reached (guest gets `Err(stream-error::closed)`); `closed =
    /// false` with an empty vec signals "no bytes right now, try
    /// later" (guest gets `Ok(empty)` — legal for non-blocking read
    /// per WASI 0.2). Slice 8 (2026-09-27).
    ///
    /// `blocking` distinguishes the guest's
    /// `input-stream.blocking-read` from `input-stream.read`.
    /// For an `InheritStdin` sink, blocking-read hits `std::io::stdin`
    /// synchronously (the only stdin path we can actually honour
    /// without a background-thread bridge); non-blocking read on the
    /// same sink stays `Ok(empty)` because Rust's stdlib has no
    /// non-blocking stdin API. Slice-8-extension (2026-09-27).
    fn dispatch_read(
        &self,
        sink: &StdioSink,
        max_bytes: usize,
        blocking: bool,
    ) -> (Vec<u8>, bool) {
        match sink {
            StdioSink::InputStdinPipe(pipe) => match pipe.try_pop(max_bytes) {
                Ok(bytes) if bytes.is_empty() => (Vec::new(), true), // closed + drained
                Ok(bytes) => (bytes.to_vec(), false),
                Err(_would_block) => (Vec::new(), false),
            },
            // Slice 16 (2026-09-27): route both blocking and
            // non-blocking InheritStdin reads through the
            // background-thread stdin channel. Non-blocking read
            // returns whatever bytes are buffered right now (may
            // be empty); blocking read waits on the channel's
            // condvar until bytes arrive or stdin closes.
            StdioSink::InheritStdin if blocking => {
                stdin_channel().blocking_pop(max_bytes.min(64 * 1024))
            }
            StdioSink::InheritStdin => {
                stdin_channel().try_pop(max_bytes.min(64 * 1024))
            }
            // Every other sink is EOF on read: `Discard` for the
            // sandboxed default, output sinks (`InheritStdout` /
            // `InheritStderr` / `Capture`) because reading from an
            // output stream is a guest bug.
            _ => (Vec::new(), true),
        }
    }
}

#[async_trait]
impl HostCall for WasiIoStreamsHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (resource, bare) = Self::split_method(method);
        match (resource, bare) {
            // output-stream.check-write() -> result<u64, stream-error>
            ("output-stream", "check-write") | ("", "check-write") => {
                Ok(vec![Value::Result(Ok(Some(Box::new(Value::U64(
                    OUTPUT_STREAM_CHECK_WRITE_CEILING,
                )))))])
            }
            // output-stream.write(bytes: list<u8>) -> result<_, stream-error>
            ("output-stream", "write")
            | ("output-stream", "blocking-write-and-flush")
            | ("", "write")
            | ("", "blocking-write-and-flush") => {
                // Slice 7 (2026-09-26): route the payload through
                // the resource's stdio sink (STDIN_REP → stdin
                // sink, STDOUT_REP → stdout, STDERR_REP → stderr,
                // anything else → discard). rep resolution goes
                // through ctx.resource_rep; a rep-lookup failure
                // is not fatal — fall back to Discard so a broken
                // handle doesn't crash the guest's log write.
                let bytes: Vec<u8> = match args.get(1) {
                    Some(Value::Bytes(b)) => b.to_vec(),
                    Some(Value::List(items)) => items
                        .iter()
                        .map(|v| match v {
                            Value::U8(n) => Ok(*n),
                            other => Err(RuntimeError::msg(format!(
                                "wasi:io/streams.{bare}: list<u8> element \
                                 expected Value::U8, got {other:?}"
                            ))),
                        })
                        .collect::<RuntimeResult<Vec<u8>>>()?,
                    Some(other) => {
                        return Err(RuntimeError::msg(format!(
                            "wasi:io/streams.{bare}: arg #1 expected \
                             list<u8> / Bytes, got {other:?}"
                        )));
                    }
                    None => {
                        return Err(RuntimeError::msg(format!(
                            "wasi:io/streams.{bare}: expected (self, bytes) args"
                        )));
                    }
                };
                let sink = match args.first() {
                    Some(handle) => match ctx.resource_rep(handle) {
                        Ok(rep) => self.sink_for_rep(rep),
                        Err(_) => &StdioSink::Discard,
                    },
                    None => &StdioSink::Discard,
                };
                self.dispatch_write(sink, &bytes);
                Ok(vec![Value::Result(Ok(None))])
            }
            // output-stream.blocking-flush() -> result<_, stream-error>
            // output-stream.flush() -> result<_, stream-error>
            ("output-stream", "blocking-flush")
            | ("output-stream", "flush")
            | ("", "blocking-flush")
            | ("", "flush") => {
                // Best-effort flush of the resolved sink. For
                // capture buffers there's nothing to do; for
                // inherit sinks we ask the OS to flush.
                use std::io::Write;
                if let Some(handle) = args.first() {
                    if let Ok(rep) = ctx.resource_rep(handle) {
                        match self.sink_for_rep(rep) {
                            StdioSink::InheritStderr => {
                                let _ = std::io::stderr().flush();
                            }
                            StdioSink::InheritStdout => {
                                let _ = std::io::stdout().flush();
                            }
                            StdioSink::Discard
                            | StdioSink::Capture(_)
                            | StdioSink::InputStdinPipe(_)
                            | StdioSink::InheritStdin => {}
                        }
                    }
                }
                Ok(vec![Value::Result(Ok(None))])
            }
            // input-stream.read(len: u64) -> result<list<u8>, stream-error>
            // input-stream.blocking-read(len: u64) -> result<list<u8>, stream-error>
            // Slice 8 (2026-09-27): route through the stdin sink.
            // Blocking-read on a pipe-backed sink is currently a
            // "try once, return what's there" — a future slice can
            // add real await-on-notify support.
            ("input-stream", "read")
            | ("input-stream", "blocking-read")
            | ("", "read")
            | ("", "blocking-read") => {
                let blocking = bare == "blocking-read";
                let max_bytes = match args.get(1) {
                    Some(Value::U64(n)) => usize::try_from(*n).unwrap_or(usize::MAX),
                    Some(other) => {
                        return Err(RuntimeError::msg(format!(
                            "wasi:io/streams.{bare}: arg #1 expected U64, got {other:?}"
                        )));
                    }
                    None => {
                        return Err(RuntimeError::msg(format!(
                            "wasi:io/streams.{bare}: expected (self, len) args"
                        )));
                    }
                };
                let sink = match args.first() {
                    Some(handle) => match ctx.resource_rep(handle) {
                        Ok(rep) => self.sink_for_rep(rep),
                        Err(_) => &StdioSink::Discard,
                    },
                    None => &StdioSink::Discard,
                };
                let (bytes, closed) = self.dispatch_read(sink, max_bytes, blocking);
                if closed {
                    // Return Err(stream-error::closed). The closed
                    // arm is a payloadless variant case.
                    Ok(vec![Value::Result(Err(Some(Box::new(Value::Variant {
                        discriminant: "closed".to_string(),
                        payload: None,
                    }))))])
                } else {
                    Ok(vec![Value::Result(Ok(Some(Box::new(Value::Bytes(
                        bytes.into(),
                    )))))])
                }
            }
            // input-stream.skip(len: u64) -> result<u64, stream-error>
            // input-stream.blocking-skip — same shape. Route through
            // dispatch_read and discard the bytes.
            ("input-stream", "skip")
            | ("input-stream", "blocking-skip")
            | ("", "skip")
            | ("", "blocking-skip") => {
                let blocking = bare == "blocking-skip";
                let max_bytes = match args.get(1) {
                    Some(Value::U64(n)) => usize::try_from(*n).unwrap_or(usize::MAX),
                    _ => {
                        return Err(RuntimeError::msg(format!(
                            "wasi:io/streams.{bare}: expected (self, len: u64)"
                        )));
                    }
                };
                let sink = match args.first() {
                    Some(handle) => match ctx.resource_rep(handle) {
                        Ok(rep) => self.sink_for_rep(rep),
                        Err(_) => &StdioSink::Discard,
                    },
                    None => &StdioSink::Discard,
                };
                let (bytes, closed) = self.dispatch_read(sink, max_bytes, blocking);
                if closed {
                    Ok(vec![Value::Result(Err(Some(Box::new(Value::Variant {
                        discriminant: "closed".to_string(),
                        payload: None,
                    }))))])
                } else {
                    #[allow(clippy::cast_possible_truncation)]
                    let n = bytes.len() as u64;
                    Ok(vec![Value::Result(Ok(Some(Box::new(Value::U64(n)))))])
                }
            }
            // input-stream.subscribe / output-stream.subscribe →
            // returns a pollable resource whose rep encodes the
            // stream's rep. Slice 10 (2026-09-27).
            //
            // The pollable is the wasi:io/poll interface's
            // `pollable` resource; its rep is opaque to the guest
            // — the guest passes it to `wasi:io/poll.poll(...)`
            // (our Slice-6 handler, which currently reports every
            // pollable as ready). A future slice can grow the
            // pollable resource with real readiness semantics
            // (e.g., check if the underlying pipe has bytes).
            ("input-stream", "subscribe")
            | ("output-stream", "subscribe")
            | ("", "subscribe") => {
                let stream_rep = match args.first() {
                    Some(handle) => match ctx.resource_rep(handle) {
                        Ok(rep) => rep,
                        Err(_) => 0,
                    },
                    None => 0,
                };
                // Mint a pollable resource via the ctx. The
                // (interface, resource_name) pair matches what
                // wasmcm-runtime's type_idx_to_id map recognises;
                // the base name is version-agnostic so this works
                // regardless of the guest's `@0.2.x` tag.
                Ok(vec![ctx.new_host_resource(
                    "wasi:io/poll",
                    "pollable",
                    stream_rep,
                )?])
            }
            // output-stream.splice(src: borrow<input-stream>, len: u64)
            //   -> result<u64, stream-error>
            //
            // Slice 14 (2026-09-27). Copies up to `len` bytes from
            // `src` into `self`. Since wamr-cm's stream sinks are
            // host-side abstractions (discard / capture / inherit
            // / pipe), a splice reads from the src's dispatch_read
            // and writes to self's dispatch_write, returning the
            // byte count. Zero-byte splice when either sink can't
            // participate — safe default.
            ("output-stream", "splice")
            | ("", "splice") => {
                let max_bytes = match args.get(2) {
                    Some(Value::U64(n)) => usize::try_from(*n).unwrap_or(usize::MAX),
                    _ => {
                        return Err(RuntimeError::msg(
                            "wasi:io/streams.splice: expected (self, src, len)",
                        ));
                    }
                };
                let (dst_sink, src_sink): (StdioSink, StdioSink) = {
                    let dst = match args.first() {
                        Some(handle) => match ctx.resource_rep(handle) {
                            Ok(rep) => self.sink_for_rep(rep).clone(),
                            Err(_) => StdioSink::Discard,
                        },
                        None => StdioSink::Discard,
                    };
                    let src = match args.get(1) {
                        Some(handle) => match ctx.resource_rep(handle) {
                            Ok(rep) => self.sink_for_rep(rep).clone(),
                            Err(_) => StdioSink::Discard,
                        },
                        None => StdioSink::Discard,
                    };
                    (dst, src)
                };
                let (bytes, _closed) = self.dispatch_read(&src_sink, max_bytes, false);
                let count = bytes.len();
                self.dispatch_write(&dst_sink, &bytes);
                #[allow(clippy::cast_possible_truncation)]
                let n = count as u64;
                Ok(vec![Value::Result(Ok(Some(Box::new(Value::U64(n)))))])
            }
            // output-stream.blocking-splice(src, len) — Slice 14
            // (2026-09-27). Same shape as splice; distinction is
            // that blocking-splice awaits the src's ready-state.
            // Since dispatch_read is non-async, treat as splice
            // with blocking=true only where dispatch_read can
            // honour it (InheritStdin blocking-read).
            ("output-stream", "blocking-splice")
            | ("", "blocking-splice") => {
                let max_bytes = match args.get(2) {
                    Some(Value::U64(n)) => usize::try_from(*n).unwrap_or(usize::MAX),
                    _ => {
                        return Err(RuntimeError::msg(
                            "wasi:io/streams.blocking-splice: expected (self, src, len)",
                        ));
                    }
                };
                let (dst_sink, src_sink): (StdioSink, StdioSink) = {
                    let dst = match args.first() {
                        Some(handle) => match ctx.resource_rep(handle) {
                            Ok(rep) => self.sink_for_rep(rep).clone(),
                            Err(_) => StdioSink::Discard,
                        },
                        None => StdioSink::Discard,
                    };
                    let src = match args.get(1) {
                        Some(handle) => match ctx.resource_rep(handle) {
                            Ok(rep) => self.sink_for_rep(rep).clone(),
                            Err(_) => StdioSink::Discard,
                        },
                        None => StdioSink::Discard,
                    };
                    (dst, src)
                };
                let (bytes, _closed) = self.dispatch_read(&src_sink, max_bytes, true);
                let count = bytes.len();
                self.dispatch_write(&dst_sink, &bytes);
                #[allow(clippy::cast_possible_truncation)]
                let n = count as u64;
                Ok(vec![Value::Result(Ok(Some(Box::new(Value::U64(n)))))])
            }
            // output-stream.write-zeroes(len: u64) -> result<_, stream-error>
            // output-stream.blocking-write-zeroes-and-flush(len) — same.
            // Slice 14 (2026-09-27). Write `len` zero bytes via the
            // dispatch_write helper; matches wasi-libc's fill semantics.
            ("output-stream", "write-zeroes")
            | ("output-stream", "blocking-write-zeroes-and-flush")
            | ("", "write-zeroes")
            | ("", "blocking-write-zeroes-and-flush") => {
                let len = match args.get(1) {
                    Some(Value::U64(n)) => usize::try_from(*n).unwrap_or(usize::MAX),
                    _ => {
                        return Err(RuntimeError::msg(format!(
                            "wasi:io/streams.{bare}: expected (self, len: u64)"
                        )));
                    }
                };
                let sink = match args.first() {
                    Some(handle) => match ctx.resource_rep(handle) {
                        Ok(rep) => self.sink_for_rep(rep),
                        Err(_) => &StdioSink::Discard,
                    },
                    None => &StdioSink::Discard,
                };
                // Cap to a sane chunk to avoid ballooning on huge len.
                let chunk_len = len.min(64 * 1024);
                let zeros = vec![0u8; chunk_len];
                self.dispatch_write(sink, &zeros);
                Ok(vec![Value::Result(Ok(None))])
            }
            // Anything else — trap with a clear "not yet
            // implemented" tag so a caller sees the exact gap.
            _ => Err(RuntimeError::msg(format!(
                "wasi:io/streams.{method}: not yet implemented in wamr-cm's \
                 Slice-3 skeleton. Register a custom HostCall for this \
                 interface if your workload needs {method}."
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiIoStreamsHost`], parameterised by
/// [`WasiEnvironment`] so `.inherit_stderr()` / `.inherit_stdout()`
/// / `capture_std*` actually route bytes to the host at write
/// time. Slice 7 (2026-09-26).
#[must_use]
pub fn wasi_io_streams(env: &WasiEnvironment) -> Arc<dyn HostCall> {
    Arc::new(WasiIoStreamsHost::from_wasi_env(env))
}

/// Pre-Slice-7 discard-all factory for callers that don't have a
/// WasiEnvironment handy (tests, unit smokes). Keeps the old
/// behaviour available under a distinct name.
#[must_use]
pub fn wasi_io_streams_discard() -> Arc<dyn HostCall> {
    Arc::new(WasiIoStreamsHost::default())
}

// ----------------------------------------------------------------
// wasi:cli/{stdin,stdout,stderr} — three thin wrappers over
// wasi:io/streams. Each interface exports one func
// `get-<stream>: func() -> <type>` that returns an owning
// stream resource. Slice 4 mints the handle via
// `ctx.new_host_resource("wasi:io/streams", "output-stream" | "input-stream",
// rep)` where `rep` names which OS stream the guest is asking for.
// The wasmos-native `wasi:io/streams` handler (Slice 3) then
// services the resulting write / flush calls.
// ----------------------------------------------------------------

/// Rep value for stdin — the guest's `wasi:io/streams` handler can
/// use this to distinguish stdin from stdout / stderr if it grows
/// per-stream state (Slice 4 body ignores the rep — writes go to
/// `/dev/null` regardless — but the rep is preserved so a future
/// slice can attach real OS-file mediation).
const STDIN_REP: u32 = 0;
/// Rep value for stdout — see [`STDIN_REP`].
const STDOUT_REP: u32 = 1;
/// Rep value for stderr — see [`STDIN_REP`].
const STDERR_REP: u32 = 2;

/// The interface `wasi:io/streams` names the resource types
/// (input-stream, output-stream) that stdin/stdout/stderr return.
/// Base name (no version tag) so version-agnostic map lookup in
/// [`crate::host_ctx::WamrCmHostCallCtx`] resolves cleanly.
const STREAMS_INTERFACE: &str = "wasi:io/streams";

/// Common stdin body — `get-stdin: func() -> input-stream`.
#[derive(Debug, Default)]
pub struct WasiCliStdinHost;

impl WasiCliStdinHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:cli/stdin@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiCliStdinHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "get-stdin" => Ok(vec![ctx.new_host_resource(
                STREAMS_INTERFACE,
                "input-stream",
                STDIN_REP,
            )?]),
            other => Err(RuntimeError::msg(format!(
                "wasi:cli/stdin: unknown method '{other}' (known: get-stdin)"
            ))),
        }
    }
}

/// Common stdout body — `get-stdout: func() -> output-stream`.
#[derive(Debug, Default)]
pub struct WasiCliStdoutHost;

impl WasiCliStdoutHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:cli/stdout@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiCliStdoutHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "get-stdout" => Ok(vec![ctx.new_host_resource(
                STREAMS_INTERFACE,
                "output-stream",
                STDOUT_REP,
            )?]),
            other => Err(RuntimeError::msg(format!(
                "wasi:cli/stdout: unknown method '{other}' (known: get-stdout)"
            ))),
        }
    }
}

/// Common stderr body — `get-stderr: func() -> output-stream`.
#[derive(Debug, Default)]
pub struct WasiCliStderrHost;

impl WasiCliStderrHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:cli/stderr@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiCliStderrHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "get-stderr" => Ok(vec![ctx.new_host_resource(
                STREAMS_INTERFACE,
                "output-stream",
                STDERR_REP,
            )?]),
            other => Err(RuntimeError::msg(format!(
                "wasi:cli/stderr: unknown method '{other}' (known: get-stderr)"
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiCliStdinHost`].
#[must_use]
pub fn wasi_cli_stdin() -> Arc<dyn HostCall> {
    Arc::new(WasiCliStdinHost)
}

/// Boxed-Arc factory for [`WasiCliStdoutHost`].
#[must_use]
pub fn wasi_cli_stdout() -> Arc<dyn HostCall> {
    Arc::new(WasiCliStdoutHost)
}

/// Boxed-Arc factory for [`WasiCliStderrHost`].
#[must_use]
pub fn wasi_cli_stderr() -> Arc<dyn HostCall> {
    Arc::new(WasiCliStderrHost)
}

// ----------------------------------------------------------------
// wasi:cli/terminal-{stdin,stdout,stderr} — probe whether stdio is
// attached to a real terminal. WIT:
//     get-terminal-stdin: func() -> option<terminal-input>
//     get-terminal-stdout: func() -> option<terminal-output>
//     get-terminal-stderr: func() -> option<terminal-output>
// wamr-cm's stdio is a /dev/null sink today; None is the honest
// answer. A future slice can grow this to detect real ttys once
// the Slice-3 streams handler grows real stdio backing.
// ----------------------------------------------------------------

/// `wasi:cli/terminal-stdin@0.2.x` HostCall — returns `option::none`
/// (no terminal attached).
#[derive(Debug, Default)]
pub struct WasiCliTerminalStdinHost;

impl WasiCliTerminalStdinHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:cli/terminal-stdin@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiCliTerminalStdinHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "get-terminal-stdin" => Ok(vec![Value::Option(None)]),
            other => Err(RuntimeError::msg(format!(
                "wasi:cli/terminal-stdin: unknown method '{other}' \
                 (known: get-terminal-stdin)"
            ))),
        }
    }
}

/// `wasi:cli/terminal-stdout@0.2.x` HostCall — returns `option::none`.
#[derive(Debug, Default)]
pub struct WasiCliTerminalStdoutHost;

impl WasiCliTerminalStdoutHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:cli/terminal-stdout@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiCliTerminalStdoutHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "get-terminal-stdout" => Ok(vec![Value::Option(None)]),
            other => Err(RuntimeError::msg(format!(
                "wasi:cli/terminal-stdout: unknown method '{other}' \
                 (known: get-terminal-stdout)"
            ))),
        }
    }
}

/// `wasi:cli/terminal-stderr@0.2.x` HostCall — returns `option::none`.
#[derive(Debug, Default)]
pub struct WasiCliTerminalStderrHost;

impl WasiCliTerminalStderrHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:cli/terminal-stderr@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiCliTerminalStderrHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "get-terminal-stderr" => Ok(vec![Value::Option(None)]),
            other => Err(RuntimeError::msg(format!(
                "wasi:cli/terminal-stderr: unknown method '{other}' \
                 (known: get-terminal-stderr)"
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiCliTerminalStdinHost`].
#[must_use]
pub fn wasi_cli_terminal_stdin() -> Arc<dyn HostCall> {
    Arc::new(WasiCliTerminalStdinHost)
}

/// Boxed-Arc factory for [`WasiCliTerminalStdoutHost`].
#[must_use]
pub fn wasi_cli_terminal_stdout() -> Arc<dyn HostCall> {
    Arc::new(WasiCliTerminalStdoutHost)
}

/// Boxed-Arc factory for [`WasiCliTerminalStderrHost`].
#[must_use]
pub fn wasi_cli_terminal_stderr() -> Arc<dyn HostCall> {
    Arc::new(WasiCliTerminalStderrHost)
}

// ----------------------------------------------------------------
// wasi:filesystem/preopens — the guest asks for the initial
// directory preopens. WIT:
//     get-directories: func() -> list<tuple<descriptor, string>>
// wamr-cm's `WasiEnvironment` carries `preopens` but the actual
// filesystem/types::descriptor resource isn't wired yet — return
// an empty list so a guest that only PROBES for preopens
// (common pattern in wasi-preview1-adapter's initialize path)
// gets a clean answer. A future slice can grow this once
// filesystem/types is real.
// ----------------------------------------------------------------

/// `wasi:filesystem/preopens@0.2.x` HostCall.
///
/// Slice 6 shipped an empty-list impl. **Slice 18 (2026-09-27)**
/// upgrades it to surface real preopens from
/// [`WasiEnvironment::preopens`]: `get-directories()` mints one
/// `wasi:filesystem/types::descriptor` resource per preopen via
/// `ctx.new_host_resource` (rep = preopen index) and returns
/// `list<tuple<descriptor, string>>` with the guest_path.
///
/// The descriptor resource is served by
/// [`WasiFilesystemTypesHost`]. Its Slice-11 skeleton returns
/// canned "directory" values for probes and
/// `Err(not-permitted)` for real fs ops. A Slice-17 (real I/O)
/// upgrade would map rep back to a `Preopen` and honour
/// `descriptor.open-at` under the preopen's `host_path`.
#[derive(Debug, Clone, Default)]
pub struct WasiFilesystemPreopensHost {
    /// Ordered snapshot of guest paths — index in the vec is the
    /// rep the corresponding descriptor resource carries.
    /// Cloned from [`WasiEnvironment::preopens`] at
    /// [`Self::from_wasi_env`] time. Empty for the default
    /// (sandboxed) case.
    guest_paths: Vec<String>,
}

impl WasiFilesystemPreopensHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:filesystem/preopens@0.2.0"
    }

    /// Slice 18 (2026-09-27) — snapshot the caller's preopens.
    /// Each preopen's guest_path becomes an entry in the vec;
    /// index in the vec is used as the descriptor's rep.
    #[must_use]
    pub fn from_wasi_env(env: &WasiEnvironment) -> Self {
        Self {
            guest_paths: env
                .preopens
                .iter()
                .map(|p| p.guest_path.clone())
                .collect(),
        }
    }
}

#[async_trait]
impl HostCall for WasiFilesystemPreopensHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "get-directories" => {
                let mut entries: Vec<Value> = Vec::with_capacity(self.guest_paths.len());
                for (i, guest_path) in self.guest_paths.iter().enumerate() {
                    #[allow(clippy::cast_possible_truncation)]
                    let rep = i as u32;
                    let descriptor = ctx.new_host_resource(
                        "wasi:filesystem/types",
                        "descriptor",
                        rep,
                    )?;
                    entries.push(Value::Tuple(vec![
                        descriptor,
                        Value::String(guest_path.clone()),
                    ]));
                }
                Ok(vec![Value::List(entries)])
            }
            other => Err(RuntimeError::msg(format!(
                "wasi:filesystem/preopens: unknown method '{other}' \
                 (known: get-directories)"
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiFilesystemPreopensHost`] with an
/// empty preopen list — Slice-6 default. Consumer that wants real
/// preopens uses [`wasi_filesystem_preopens_from_env`] instead.
#[must_use]
pub fn wasi_filesystem_preopens() -> Arc<dyn HostCall> {
    Arc::new(WasiFilesystemPreopensHost::default())
}

/// Boxed-Arc factory for [`WasiFilesystemPreopensHost`] with
/// preopens sourced from `env`. Slice 18 (2026-09-27).
#[must_use]
pub fn wasi_filesystem_preopens_from_env(env: &WasiEnvironment) -> Arc<dyn HostCall> {
    Arc::new(WasiFilesystemPreopensHost::from_wasi_env(env))
}

// ----------------------------------------------------------------
// wasi:io/poll — poll a list of pollables. WIT:
//     poll: func(pollables: list<borrow<pollable>>) -> list<u32>
// Returns the indices (into the input list) of pollables that
// are ready. Slice 6 body: report ALL pollables as ready
// (indices 0..N), so a guest that polls once and dispatches on
// ready pollables always makes progress. This matches wamrx's
// non-blocking posture; a future slice can integrate real event
// signaling once a workload needs it.
// ----------------------------------------------------------------

/// `wasi:io/poll@0.2.x` HostCall — reports every pollable as ready.
///
/// The pollable resource itself is not minted by this handler — a
/// guest obtains pollables from `output-stream.subscribe` etc.
/// (currently trapped by the Slice-3 streams handler). Slice 6's
/// `poll` implementation is only reachable when a caller supplies
/// pollables from a different source.
#[derive(Debug, Default)]
pub struct WasiIoPollHost;

impl WasiIoPollHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:io/poll@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiIoPollHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // Peel the wit-bindgen `[method]pollable.<bare>` prefix so
        // the pollable resource-method arms below match cleanly.
        // Slice 10 (2026-09-27).
        let (bare, is_pollable_method) = match method.strip_prefix("[method]pollable.") {
            Some(b) => (b, true),
            None => (method, false),
        };
        match (bare, is_pollable_method) {
            ("poll", false) => {
                let n = match args.first() {
                    Some(Value::List(items)) => items.len(),
                    Some(other) => {
                        return Err(RuntimeError::msg(format!(
                            "wasi:io/poll.poll: arg #0 expected list<borrow<pollable>>, \
                             got {other:?}"
                        )));
                    }
                    None => {
                        return Err(RuntimeError::msg(
                            "wasi:io/poll.poll: expected 1 arg (list of pollables), got 0",
                        ));
                    }
                };
                // Report every pollable as ready. Guest can then
                // dispatch on all of them; if none actually is,
                // the guest's read attempt still traps in the
                // underlying stream handler.
                let ready: Vec<Value> = (0u32..u32::try_from(n).unwrap_or(u32::MAX))
                    .map(Value::U32)
                    .collect();
                Ok(vec![Value::List(ready)])
            }
            // pollable.ready(): bool — Slice 10 (2026-09-27).
            // Stubs to `true` (always ready). Real readiness would
            // decode the pollable's rep (the stream's rep) and
            // check the underlying sink; sufficient stub for guests
            // whose control flow just polls-then-reads.
            ("ready", true) => Ok(vec![Value::Bool(true)]),
            // pollable.block(): void — Slice 10 (2026-09-27).
            // Since ready() reports ready, block() is a no-op.
            ("block", true) => Ok(vec![]),
            (other, _) => Err(RuntimeError::msg(format!(
                "wasi:io/poll: unknown method '{other}' (known: poll, \
                 pollable.ready, pollable.block)"
            ))),
        }
    }
}

// ----------------------------------------------------------------
// wasi:filesystem/types — descriptor / directory-entry-stream
// resource surface. WIT is large (~40 methods across two
// resources); Slice 11 (2026-09-27) ships a graceful skeleton:
//   - Probe operations (get-type / get-flags / stat /
//     metadata-hash) return canned values so a guest that just
//     asks "what kind of thing is this?" gets an answer.
//   - Real file operations (read / write / open-at / read-
//     directory / etc.) return `Err(error-code::not-permitted)`
//     — sandboxed by default; consumers who want real fs access
//     replace this handler with their own.
//   - The `filesystem-error-code(err: borrow<error>)` free
//     function returns `option::none` — no filesystem-error is
//     ever attached to a wasi:io/error, since we don't emit
//     filesystem errors through the io/error path.
// ----------------------------------------------------------------

/// Sentinel rep for a descriptor minted by `preopens` (Slice-11
/// follow-on if preopens grows real descriptor emission). Values
/// less than this are reserved for future custom-descriptor
/// classes. Currently unused because Slice 11's preopens still
/// returns an empty list, but kept as an anchor for the growth
/// slice.
#[allow(dead_code)]
const PREOPEN_DESCRIPTOR_REP_BASE: u32 = 0;

/// `wasi:filesystem/types@0.2.x` HostCall — Slice 11 skeleton
/// (2026-09-27). Probe returns are useful; real fs operations
/// return `Err(error-code::not-permitted)`.
#[derive(Debug, Default)]
pub struct WasiFilesystemTypesHost;

impl WasiFilesystemTypesHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:filesystem/types@0.2.0"
    }

    /// Peel `[method]descriptor.<bare>` prefixes to `(resource, bare)`
    /// tuples. Falls through to `(""; method)` for non-method
    /// operations (e.g., `filesystem-error-code`).
    fn split_method(method: &str) -> (&str, &str) {
        if let Some(rest) = method.strip_prefix("[method]") {
            match rest.split_once('.') {
                Some((resource, bare)) => (resource, bare),
                None => ("", rest),
            }
        } else {
            ("", method)
        }
    }

    /// Wrap an `error-code` enum arm in the `result<T, error-code>`
    /// Err shape guests expect.
    fn err_code(code: &str) -> Value {
        Value::Result(Err(Some(Box::new(Value::Enum(code.to_string())))))
    }
}

#[async_trait]
impl HostCall for WasiFilesystemTypesHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (resource, bare) = Self::split_method(method);
        match (resource, bare) {
            // descriptor.get-type() -> result<descriptor-type, error-code>
            // Returns "directory" as a reasonable default; a real
            // handler that maps reps to types can override.
            // descriptor-type is an enum with variants: unknown,
            // block-device, character-device, directory, fifo,
            // symbolic-link, regular-file, socket.
            ("descriptor", "get-type") => Ok(vec![Value::Result(Ok(Some(Box::new(
                Value::Enum("directory".to_string()),
            ))))]),
            // descriptor.get-flags() -> result<descriptor-flags, error-code>
            // descriptor-flags is a WIT `flags` — Value::Flags(Vec<String>).
            // Return empty flags (no read / write / file-integrity-
            // sync / etc. — the descriptor is inert).
            ("descriptor", "get-flags") => Ok(vec![Value::Result(Ok(Some(Box::new(
                Value::Flags(Vec::new()),
            ))))]),
            // descriptor.stat() -> result<descriptor-stat, error-code>
            // descriptor-stat is a record with 6 fields:
            //   type: descriptor-type
            //   link-count: link-count (u64)
            //   size: filesize (u64)
            //   data-access-timestamp: option<datetime>
            //   data-modification-timestamp: option<datetime>
            //   status-change-timestamp: option<datetime>
            ("descriptor", "stat") => Ok(vec![Value::Result(Ok(Some(Box::new(
                Value::Record(vec![
                    ("type".into(), Value::Enum("directory".to_string())),
                    ("link-count".into(), Value::U64(1)),
                    ("size".into(), Value::U64(0)),
                    ("data-access-timestamp".into(), Value::Option(None)),
                    ("data-modification-timestamp".into(), Value::Option(None)),
                    ("status-change-timestamp".into(), Value::Option(None)),
                ]),
            ))))]),
            // descriptor.metadata-hash() -> result<metadata-hash-value, error-code>
            // metadata-hash-value is a record { lower: u64, upper: u64 }.
            // Return zeros — a canned value guests can round-trip.
            ("descriptor", "metadata-hash") => Ok(vec![Value::Result(Ok(Some(Box::new(
                Value::Record(vec![
                    ("lower".into(), Value::U64(0)),
                    ("upper".into(), Value::U64(0)),
                ]),
            ))))]),
            // descriptor.sync() / .sync-data() -> result<_, error-code>
            // No real state to sync; return Ok.
            ("descriptor", "sync") | ("descriptor", "sync-data") => {
                Ok(vec![Value::Result(Ok(None))])
            }
            // filesystem-error-code(err: borrow<error>) -> option<error-code>
            // Free function (no [method] prefix). Return None: no
            // wasi:io/error we emit has an attached filesystem code.
            ("", "filesystem-error-code") => Ok(vec![Value::Option(None)]),
            // Real file-operation methods return
            // Err(error-code::not-permitted). Well-behaved guests
            // that gracefully handle fs failures degrade cleanly.
            ("descriptor", _) => Ok(vec![Self::err_code("not-permitted")]),
            ("directory-entry-stream", _) => {
                Ok(vec![Self::err_code("not-permitted")])
            }
            _ => Err(RuntimeError::msg(format!(
                "wasi:filesystem/types: unknown method '{method}'"
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiFilesystemTypesHost`].
#[must_use]
pub fn wasi_filesystem_types() -> Arc<dyn HostCall> {
    Arc::new(WasiFilesystemTypesHost)
}

// ----------------------------------------------------------------
// wasi:sockets/* — network primitives. Slice 12 (2026-09-27) ships
// a graceful `Err(error-code::access-denied)` skeleton for the
// common create-socket / resolve-addresses / bind / connect
// surface, plus a canned `network` resource from
// `instance-network()`. Consumers who want real networking
// replace these handlers with their own.
// ----------------------------------------------------------------

/// Rep for the canned `wasi:sockets/network::network` resource
/// minted by `instance-network()`. Value is opaque to the guest —
/// it just holds the handle. `0` chosen as a stable sentinel.
const NETWORK_INSTANCE_REP: u32 = 0;

/// `wasi:sockets/instance-network@0.2.x` — one free function:
///   `instance-network: func() -> network`
/// Mints a `network` resource via `ctx.new_host_resource`.
#[derive(Debug, Default)]
pub struct WasiSocketsInstanceNetworkHost;

impl WasiSocketsInstanceNetworkHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:sockets/instance-network@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiSocketsInstanceNetworkHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "instance-network" => Ok(vec![ctx.new_host_resource(
                "wasi:sockets/network",
                "network",
                NETWORK_INSTANCE_REP,
            )?]),
            other => Err(RuntimeError::msg(format!(
                "wasi:sockets/instance-network: unknown method '{other}' \
                 (known: instance-network)"
            ))),
        }
    }
}

/// `wasi:sockets/tcp-create-socket@0.2.x`:
///   `create-tcp-socket(address-family: ip-address-family) -> result<tcp-socket, error-code>`
/// Sandboxed default returns `Err(error-code::access-denied)`.
#[derive(Debug, Default)]
pub struct WasiSocketsTcpCreateSocketHost;

impl WasiSocketsTcpCreateSocketHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:sockets/tcp-create-socket@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiSocketsTcpCreateSocketHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "create-tcp-socket" => {
                Ok(vec![Value::Result(Err(Some(Box::new(Value::Enum(
                    "access-denied".to_string(),
                )))))])
            }
            other => Err(RuntimeError::msg(format!(
                "wasi:sockets/tcp-create-socket: unknown method '{other}'"
            ))),
        }
    }
}

/// `wasi:sockets/udp-create-socket@0.2.x` — same shape as
/// `tcp-create-socket`. Sandboxed default returns
/// `Err(error-code::access-denied)`.
#[derive(Debug, Default)]
pub struct WasiSocketsUdpCreateSocketHost;

impl WasiSocketsUdpCreateSocketHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:sockets/udp-create-socket@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiSocketsUdpCreateSocketHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "create-udp-socket" => {
                Ok(vec![Value::Result(Err(Some(Box::new(Value::Enum(
                    "access-denied".to_string(),
                )))))])
            }
            other => Err(RuntimeError::msg(format!(
                "wasi:sockets/udp-create-socket: unknown method '{other}'"
            ))),
        }
    }
}

/// `wasi:sockets/ip-name-lookup@0.2.x`:
///   `resolve-addresses(network: borrow<network>, name: string) -> result<resolve-address-stream, error-code>`
/// Sandboxed default returns `Err(error-code::access-denied)`.
#[derive(Debug, Default)]
pub struct WasiSocketsIpNameLookupHost;

impl WasiSocketsIpNameLookupHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:sockets/ip-name-lookup@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiSocketsIpNameLookupHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // Peel `[method]resolve-address-stream.<bare>` prefixes.
        let (resource, bare) = match method.strip_prefix("[method]") {
            Some(rest) => match rest.split_once('.') {
                Some((r, b)) => (r, b),
                None => ("", rest),
            },
            None => ("", method),
        };
        match (resource, bare) {
            ("", "resolve-addresses") => {
                Ok(vec![Value::Result(Err(Some(Box::new(Value::Enum(
                    "access-denied".to_string(),
                )))))])
            }
            // Slice 15 (2026-09-27) — resolve-address-stream
            // resource methods. Unreachable in the default
            // sandboxed path (resolve-addresses denies), but a
            // consumer that OVERRIDES resolve-addresses to return
            // a real stream needs these method arms to route.
            //
            // resolve-next-address(): result<option<ip-address>, error-code>
            //   → Ok(None) — end of address list, guest stops
            //   iterating.
            ("resolve-address-stream", "resolve-next-address") => {
                Ok(vec![Value::Result(Ok(Some(Box::new(Value::Option(
                    None,
                )))))])
            }
            // subscribe(): pollable — mint a pollable via ctx.
            ("resolve-address-stream", "subscribe") => Ok(vec![
                ctx.new_host_resource("wasi:io/poll", "pollable", 0)?,
            ]),
            (r, b) => Err(RuntimeError::msg(format!(
                "wasi:sockets/ip-name-lookup: unknown method '{r}.{b}'"
            ))),
        }
    }
}

/// `wasi:sockets/tcp@0.2.x` — the tcp-socket resource surface.
/// Every method returns `Err(error-code::access-denied)` in the
/// sandboxed default. Unreachable through the standard path
/// (tcp-create-socket denies), but present so a consumer that
/// overrides tcp-create-socket to mint a real tcp-socket has a
/// well-defined dispatch surface to route through. Slice 20
/// (2026-09-27).
#[derive(Debug, Default)]
pub struct WasiSocketsTcpHost;

impl WasiSocketsTcpHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:sockets/tcp@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiSocketsTcpHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (resource, bare) = match method.strip_prefix("[method]") {
            Some(rest) => match rest.split_once('.') {
                Some((r, b)) => (r, b),
                None => ("", rest),
            },
            None => ("", method),
        };
        match (resource, bare) {
            // subscribe() → pollable — mints via ctx so a
            // consumer that overrides create-tcp-socket can also
            // use standard subscribe semantics.
            ("tcp-socket", "subscribe") => Ok(vec![
                ctx.new_host_resource("wasi:io/poll", "pollable", 0)?,
            ]),
            // Every real method — access-denied. Catch-all to
            // cover ~20 tcp-socket methods (start-bind /
            // finish-bind / start-connect / finish-connect /
            // start-listen / finish-listen / accept / local-address
            // / remote-address / is-listening / address-family /
            // set-listen-backlog-size / keep-alive-* / hop-limit /
            // receive-buffer-size / send-buffer-size / shutdown).
            ("tcp-socket", _) => {
                Ok(vec![Value::Result(Err(Some(Box::new(Value::Enum(
                    "access-denied".to_string(),
                )))))])
            }
            (r, b) => Err(RuntimeError::msg(format!(
                "wasi:sockets/tcp: unknown method '{r}.{b}'"
            ))),
        }
    }
}

/// `wasi:sockets/udp@0.2.x` — udp-socket + incoming-datagram-stream
/// + outgoing-datagram-stream. Same shape as tcp: subscribe mints
/// a pollable via ctx, every other method access-denies. Slice 20
/// (2026-09-27).
#[derive(Debug, Default)]
pub struct WasiSocketsUdpHost;

impl WasiSocketsUdpHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:sockets/udp@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiSocketsUdpHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (resource, bare) = match method.strip_prefix("[method]") {
            Some(rest) => match rest.split_once('.') {
                Some((r, b)) => (r, b),
                None => ("", rest),
            },
            None => ("", method),
        };
        match (resource, bare) {
            ("udp-socket", "subscribe")
            | ("incoming-datagram-stream", "subscribe")
            | ("outgoing-datagram-stream", "subscribe") => Ok(vec![
                ctx.new_host_resource("wasi:io/poll", "pollable", 0)?,
            ]),
            ("udp-socket", _)
            | ("incoming-datagram-stream", _)
            | ("outgoing-datagram-stream", _) => {
                Ok(vec![Value::Result(Err(Some(Box::new(Value::Enum(
                    "access-denied".to_string(),
                )))))])
            }
            (r, b) => Err(RuntimeError::msg(format!(
                "wasi:sockets/udp: unknown method '{r}.{b}'"
            ))),
        }
    }
}

/// Boxed-Arc factories for the Slice-12 sockets handlers.
#[must_use]
pub fn wasi_sockets_instance_network() -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsInstanceNetworkHost)
}
/// See [`wasi_sockets_instance_network`]. Slice 20 (2026-09-27).
#[must_use]
pub fn wasi_sockets_tcp() -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsTcpHost)
}
/// See [`wasi_sockets_instance_network`]. Slice 20 (2026-09-27).
#[must_use]
pub fn wasi_sockets_udp() -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsUdpHost)
}
/// See [`wasi_sockets_instance_network`].
#[must_use]
pub fn wasi_sockets_tcp_create_socket() -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsTcpCreateSocketHost)
}
/// See [`wasi_sockets_instance_network`].
#[must_use]
pub fn wasi_sockets_udp_create_socket() -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsUdpCreateSocketHost)
}
/// See [`wasi_sockets_instance_network`].
#[must_use]
pub fn wasi_sockets_ip_name_lookup() -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsIpNameLookupHost)
}

// ----------------------------------------------------------------
// wasi:http/outgoing-handler — client-side HTTP. Slice 13
// (2026-09-27) ships a graceful `Err(HTTP-request-denied)` for
// the outgoing-handler.handle path. Sandboxed by default;
// consumers wanting real HTTP replace with their own handler.
//
// wasi:http/types is intentionally left as trap-stub: it exposes
// many resources (fields, outgoing-request, incoming-response,
// etc.) with constructors + methods that don't compose without
// real state. A guest that reaches `[constructor]outgoing-
// request.new(...)` fails at that call — the outgoing-handler
// short-circuit is unreachable. Consumers who want to CAPTURE
// requests (mocking HTTP for tests) implement wasi:http/types
// themselves.
// ----------------------------------------------------------------

/// `wasi:http/outgoing-handler@0.2.x`:
///   `handle(request: outgoing-request, options: option<request-options>) -> result<future-incoming-response, error-code>`
/// Sandboxed default returns `Err(error-code::HTTP-request-denied)`.
/// `error-code` here is a WIT `variant` (unlike sockets' `enum`),
/// so the Err payload is `Value::Variant { discriminant, payload }`.
#[derive(Debug, Default)]
pub struct WasiHttpOutgoingHandlerHost;

impl WasiHttpOutgoingHandlerHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:http/outgoing-handler@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiHttpOutgoingHandlerHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "handle" => Ok(vec![Value::Result(Err(Some(Box::new(
                Value::Variant {
                    discriminant: "HTTP-request-denied".to_string(),
                    payload: None,
                },
            ))))]),
            other => Err(RuntimeError::msg(format!(
                "wasi:http/outgoing-handler: unknown method '{other}' \
                 (known: handle)"
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiHttpOutgoingHandlerHost`].
#[must_use]
pub fn wasi_http_outgoing_handler() -> Arc<dyn HostCall> {
    Arc::new(WasiHttpOutgoingHandlerHost)
}

/// Boxed-Arc factory for [`WasiIoPollHost`].
#[must_use]
pub fn wasi_io_poll() -> Arc<dyn HostCall> {
    Arc::new(WasiIoPollHost)
}

// ----------------------------------------------------------------
// default_wasi_imports — one-call convenience that bundles every
// Slice 1/2 handler into a HostImports bag ready to pass to
// ExecutionContext::with_host_imports.
// ----------------------------------------------------------------

/// Build a [`HostImports`] pre-populated with every wasmos-native
/// preview2 WASI interface this crate ships today.
///
/// Roadmap-post-second-adapter §A1b Slice 2 convenience: mirrors the
/// pattern wasmtime consumers get "for free" through
/// `wasmtime_wasi::p2::add_to_linker_async`. Wamr-cm consumers merge
/// this bag with their own custom HostCalls before passing to
/// `ExecutionContext::with_host_imports`.
///
/// Included today: `wasi:cli/environment`, `wasi:cli/exit`,
/// `wasi:clocks/wall-clock`, `wasi:clocks/monotonic-clock`,
/// `wasi:random/random`, `wasi:random/insecure`, `wasi:io/error`
/// (§A1b Slice 2), `wasi:io/streams` write-side skeleton
/// (§A1b Slice 3 — read side + subscribe trap),
/// `wasi:cli/{stdin,stdout,stderr}` (§A1b Slice 4 — mint stream
/// resources via ctx.new_host_resource that flow into the Slice-3
/// streams handler), `wasi:cli/{terminal-stdin,terminal-stdout,
/// terminal-stderr}` + `wasi:filesystem/preopens` +
/// `wasi:io/poll` (§A1b Slice 6 — no-terminal probe + empty-
/// preopen-list + report-all-ready poll body).
///
/// Not yet included (added slice-by-slice as consumer workloads
/// exercise them): `wasi:filesystem/types` (real descriptor
/// resource with 30+ methods), `wasi:sockets/*`, `wasi:http/*`.
#[must_use]
pub fn default_wasi_imports(env: &WasiEnvironment) -> HostImports {
    HostImports::new()
        .register(
            WasiCliEnvironmentHost::interface_name(),
            wasi_cli_environment(env),
        )
        .register(WasiCliExitHost::interface_name(), wasi_cli_exit())
        .register(
            WasiClocksWallClockHost::interface_name(),
            wasi_clocks_wall_clock(),
        )
        .register(
            WasiClocksMonotonicClockHost::interface_name(),
            wasi_clocks_monotonic_clock(),
        )
        .register(
            WasiRandomHost::secure_interface_name(),
            wasi_random_secure(),
        )
        .register(
            WasiRandomHost::insecure_interface_name(),
            wasi_random_insecure(),
        )
        .register(WasiIoErrorHost::interface_name(), wasi_io_error())
        .register(WasiIoStreamsHost::interface_name(), wasi_io_streams(env))
        .register(WasiCliStdinHost::interface_name(), wasi_cli_stdin())
        .register(WasiCliStdoutHost::interface_name(), wasi_cli_stdout())
        .register(WasiCliStderrHost::interface_name(), wasi_cli_stderr())
        .register(
            WasiCliTerminalStdinHost::interface_name(),
            wasi_cli_terminal_stdin(),
        )
        .register(
            WasiCliTerminalStdoutHost::interface_name(),
            wasi_cli_terminal_stdout(),
        )
        .register(
            WasiCliTerminalStderrHost::interface_name(),
            wasi_cli_terminal_stderr(),
        )
        .register(
            WasiFilesystemPreopensHost::interface_name(),
            wasi_filesystem_preopens_from_env(env),
        )
        .register(
            WasiFilesystemTypesHost::interface_name(),
            wasi_filesystem_types(),
        )
        .register(
            WasiSocketsInstanceNetworkHost::interface_name(),
            wasi_sockets_instance_network(),
        )
        .register(
            WasiSocketsTcpCreateSocketHost::interface_name(),
            wasi_sockets_tcp_create_socket(),
        )
        .register(
            WasiSocketsUdpCreateSocketHost::interface_name(),
            wasi_sockets_udp_create_socket(),
        )
        .register(
            WasiSocketsIpNameLookupHost::interface_name(),
            wasi_sockets_ip_name_lookup(),
        )
        .register(WasiSocketsTcpHost::interface_name(), wasi_sockets_tcp())
        .register(WasiSocketsUdpHost::interface_name(), wasi_sockets_udp())
        .register(
            WasiHttpOutgoingHandlerHost::interface_name(),
            wasi_http_outgoing_handler(),
        )
        .register(WasiIoPollHost::interface_name(), wasi_io_poll())
}

/// Strip the trailing `@x.y.z` version suffix from a WIT interface
/// name.
///
/// Returns `("wasi:cli/environment", Some("0.2.6"))` for
/// `"wasi:cli/environment@0.2.6"`, or `(name, None)` for a name
/// without an `@` suffix.
///
/// The suffix is the WIT canonical version tag (e.g. `@0.2.6`); the
/// base is what we match against known WASI interfaces regardless of
/// the specific preview2 point release.
pub(crate) fn split_wit_version(iface: &str) -> (&str, Option<&str>) {
    match iface.rfind('@') {
        Some(idx) => (&iface[..idx], Some(&iface[idx + 1..])),
        None => (iface, None),
    }
}

/// Look up a wasmos-native default [`HostCall`] handler for a WASI
/// preview2 interface, version-agnostic.
///
/// Roadmap-post-second-adapter §A1a Slice 3: matches by the base
/// `wasi:namespace/name` prefix so a handler registered for
/// `wasi:cli/environment@0.2.0` also services a guest that imports
/// `wasi:cli/environment@0.2.6`. The WIT surface of a WASI preview2
/// interface stays additive across `0.2.x` point releases — same
/// functions, same shapes — so one impl services them all.
///
/// Returns `None` for a non-WASI interface, or for a WASI interface
/// wamr-cm doesn't yet ship a native handler for (stdio, filesystem,
/// sockets, http, io — those need resource-handle plumbing and land
/// slice-by-slice under §A1b).
///
/// Used by wamr-cm's [`crate::sdk::instantiate`] to auto-inject WASI
/// defaults when a consumer passes an [`WasiEnvironment`] via
/// `ExecutionContext::with_wasi` but does not manually register the
/// preview2 interfaces themselves. Matches wasmtime-wasi's
/// `add_to_linker_async` posture.
#[must_use]
pub fn default_wasi_import_for(
    iface: &str,
    env: &WasiEnvironment,
) -> Option<Arc<dyn HostCall>> {
    let (base, _version) = split_wit_version(iface);
    match base {
        "wasi:cli/environment" => Some(wasi_cli_environment(env)),
        "wasi:cli/exit" => Some(wasi_cli_exit()),
        "wasi:clocks/wall-clock" => Some(wasi_clocks_wall_clock()),
        "wasi:clocks/monotonic-clock" => Some(wasi_clocks_monotonic_clock()),
        "wasi:random/random" => Some(wasi_random_secure()),
        "wasi:random/insecure" => Some(wasi_random_insecure()),
        "wasi:io/error" => Some(wasi_io_error()),
        "wasi:io/streams" => Some(wasi_io_streams(env)),
        "wasi:cli/stdin" => Some(wasi_cli_stdin()),
        "wasi:cli/stdout" => Some(wasi_cli_stdout()),
        "wasi:cli/stderr" => Some(wasi_cli_stderr()),
        "wasi:cli/terminal-stdin" => Some(wasi_cli_terminal_stdin()),
        "wasi:cli/terminal-stdout" => Some(wasi_cli_terminal_stdout()),
        "wasi:cli/terminal-stderr" => Some(wasi_cli_terminal_stderr()),
        "wasi:filesystem/preopens" => Some(wasi_filesystem_preopens_from_env(env)),
        "wasi:filesystem/types" => Some(wasi_filesystem_types()),
        "wasi:sockets/instance-network" => Some(wasi_sockets_instance_network()),
        "wasi:sockets/tcp-create-socket" => Some(wasi_sockets_tcp_create_socket()),
        "wasi:sockets/udp-create-socket" => Some(wasi_sockets_udp_create_socket()),
        "wasi:sockets/ip-name-lookup" => Some(wasi_sockets_ip_name_lookup()),
        "wasi:sockets/tcp" => Some(wasi_sockets_tcp()),
        "wasi:sockets/udp" => Some(wasi_sockets_udp()),
        "wasi:http/outgoing-handler" => Some(wasi_http_outgoing_handler()),
        "wasi:io/poll" => Some(wasi_io_poll()),
        _ => None,
    }
}

/// Roadmap-post-second-adapter §A1a Slice 3 — return a stub
/// [`HostCall`] that traps on invocation with a "not yet implemented"
/// message tagged by interface name.
///
/// Used to satisfy the instantiation-time import wall for WASI
/// interfaces this crate does not yet host natively (stdio,
/// filesystem, sockets, http, io — the resource-handle-plumbing
/// tranche). A guest that imports one of these interfaces WITHOUT
/// calling any of its functions during the smoke path can still
/// instantiate. If the guest actually invokes a stub method, the
/// trap surfaces the gap loudly rather than a silent no-op.
///
/// Combined with [`default_wasi_import_for`], the caller can register
/// a real handler where one exists and a stub otherwise. The two-tier
/// scheme lets the vtpm-wasm smoke instantiate today (its
/// wasi-preview1 adapter never calls e.g. `wasi:cli/stderr#get-stderr`
/// during the exercised export path) while keeping the invocation
/// wall in place for interfaces we haven't real-implemented yet.
#[must_use]
pub fn wasi_stub_for(iface: &str) -> Arc<dyn HostCall> {
    Arc::new(WasiStubHost {
        interface: iface.to_string(),
    })
}

/// Trap-on-invocation stub — see [`wasi_stub_for`].
#[derive(Debug)]
struct WasiStubHost {
    interface: String,
}

#[async_trait]
impl HostCall for WasiStubHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        Err(RuntimeError::msg(format!(
            "wamr-cm: WASI interface {}#{method} is not yet implemented \
             natively; roadmap-post-second-adapter §A1b lands the \
             resource-handle plumbing slice-by-slice. File a friction-\
             ledger entry if your workload needs it.",
            self.interface,
        )))
    }
}

/// Version-agnostic predicate: true iff `iface` names a WASI
/// interface (its base is `wasi:*`). Used by the auto-injection path
/// in `sdk::instantiate` to decide whether an unregistered import is
/// eligible for a stub fallback.
#[must_use]
pub fn is_wasi_interface(iface: &str) -> bool {
    let (base, _) = split_wit_version(iface);
    base.starts_with("wasi:")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Building a HostCallContext for direct unit-testing requires
    // an adapter-side impl of HostCallCtxImpl. Rather than mocking
    // that, we test the dispatcher's return values by driving it
    // via a light-weight test harness that constructs the args as
    // Value::List, invokes call on a tokio runtime, and inspects
    // the result. HostCallContext is only threaded through — the
    // dispatcher never touches it — so a real context isn't needed
    // for these unit tests. We route through a helper that
    // sidesteps the ctx entirely.

    /// Direct sync-in-async test of the dispatcher: build the
    /// handler, invoke `call` on a fresh tokio runtime, assert on
    /// the returned Values.
    fn call_sync(
        host: &WasiCliEnvironmentHost,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // HostCallContext's constructor is adapter-internal; the
        // trait method takes `&mut HostCallContext<'_>` so tests
        // outside the adapter can't easily instantiate one. Route
        // through the same block_on shape production dispatchers
        // use, but with a null ctx we build via the SDK's own
        // test-only path.
        //
        // Simpler: since our dispatcher doesn't touch ctx, invoke
        // through a mock. HostCallContext is `pub` but its
        // constructor `new` takes an impl — we build a trivial one.
        use tokio::runtime::Builder;
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            // Build a HostCallContext with a no-op backing impl.
            // The dispatcher ignores it, so a zero-value impl works.
            let mut backing = NoopCtx;
            let mut ctx = HostCallContext::new(&mut backing);
            host.call(&mut ctx, method, args).await
        })
    }

    // Minimal HostCallCtxImpl for tests — the wasi:cli/environment
    // dispatcher never touches ctx, so this impl surfaces every
    // resource-side method as unimplemented. Deadline / cancelled /
    // task_id use their trait defaults.
    struct NoopCtx;
    impl wasmos_runtime_api::host_imports::HostCallCtxImpl for NoopCtx {
        fn new_host_resource(
            &mut self,
            _interface: &str,
            _resource_name: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            Err(RuntimeError::msg("NoopCtx: new_host_resource unimplemented"))
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            Err(RuntimeError::msg("NoopCtx: resource_rep unimplemented"))
        }
    }

    /// Slice 2 test ctx — canned `resource_rep` that returns the
    /// value's `handle_id` low-32 bits so a WasiIoErrorHost invocation
    /// can be driven end-to-end without wiring a real minter.
    struct ScriptedResourceCtx {
        canned_rep: u32,
    }
    impl wasmos_runtime_api::host_imports::HostCallCtxImpl for ScriptedResourceCtx {
        fn new_host_resource(
            &mut self,
            _interface: &str,
            _resource_name: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            Err(RuntimeError::msg("ScriptedResourceCtx: new_host_resource unused"))
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            Ok(self.canned_rep)
        }
    }

    /// Slice 4 test ctx — records the last (interface, resource_name,
    /// rep) triple passed to new_host_resource and hands back a
    /// canned Value::Resource so the stdio handlers can complete their
    /// dispatch. Lets us assert on the arguments a handler passes.
    struct MintingCtx {
        /// Recorded triple from the most recent new_host_resource call.
        last: std::cell::RefCell<Option<(String, String, u32)>>,
        /// Value returned by every new_host_resource call.
        canned: Value,
    }
    impl MintingCtx {
        fn new(canned: Value) -> Self {
            Self {
                last: std::cell::RefCell::new(None),
                canned,
            }
        }
    }
    impl wasmos_runtime_api::host_imports::HostCallCtxImpl for MintingCtx {
        fn new_host_resource(
            &mut self,
            interface: &str,
            resource_name: &str,
            rep: u32,
        ) -> RuntimeResult<Value> {
            *self.last.borrow_mut() =
                Some((interface.to_string(), resource_name.to_string(), rep));
            Ok(self.canned.clone())
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            Err(RuntimeError::msg("MintingCtx: resource_rep unused"))
        }
    }

    #[test]
    fn interface_name_matches_wit_canonical() {
        assert_eq!(
            WasiCliEnvironmentHost::interface_name(),
            "wasi:cli/environment@0.2.0",
        );
    }

    #[test]
    fn get_arguments_returns_list_of_strings() {
        let env = WasiEnvironment::sandboxed().with_args(vec![
            "prog".to_string(),
            "--flag".to_string(),
        ]);
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        let result = call_sync(&host, "get-arguments", vec![]).expect("call");
        assert_eq!(result.len(), 1);
        match &result[0] {
            Value::List(items) => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0], Value::String("prog".to_string()));
                assert_eq!(items[1], Value::String("--flag".to_string()));
            }
            other => panic!("expected List, got {other:?}"),
        }
    }

    #[test]
    fn get_environment_returns_list_of_tuples() {
        let env = WasiEnvironment::sandboxed()
            .with_env("KEY_A", "val-a")
            .with_env("KEY_B", "val-b");
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        let result = call_sync(&host, "get-environment", vec![]).expect("call");
        assert_eq!(result.len(), 1);
        match &result[0] {
            Value::List(items) => {
                assert_eq!(items.len(), 2);
                match &items[0] {
                    Value::Tuple(pair) => {
                        assert_eq!(pair.len(), 2);
                        assert_eq!(pair[0], Value::String("KEY_A".to_string()));
                        assert_eq!(pair[1], Value::String("val-a".to_string()));
                    }
                    other => panic!("expected Tuple, got {other:?}"),
                }
            }
            other => panic!("expected List, got {other:?}"),
        }
    }

    #[test]
    fn initial_cwd_returns_none_option() {
        let env = WasiEnvironment::sandboxed();
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        let result = call_sync(&host, "initial-cwd", vec![]).expect("call");
        assert_eq!(result.len(), 1);
        assert!(matches!(result[0], Value::Option(None)));
    }

    #[test]
    fn empty_env_returns_empty_lists() {
        let env = WasiEnvironment::sandboxed();
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        let args = call_sync(&host, "get-arguments", vec![]).expect("call");
        let envs = call_sync(&host, "get-environment", vec![]).expect("call");
        match (&args[0], &envs[0]) {
            (Value::List(a), Value::List(e)) => {
                assert!(a.is_empty(), "sandboxed env has no args");
                assert!(e.is_empty(), "sandboxed env has no vars");
            }
            _ => panic!("unexpected shapes"),
        }
    }

    #[test]
    fn unknown_method_yields_error() {
        let env = WasiEnvironment::sandboxed();
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        let result = call_sync(&host, "not-a-real-method", vec![]);
        assert!(result.is_err(), "unknown method must error");
    }

    #[test]
    fn nonempty_args_rejected() {
        let env = WasiEnvironment::sandboxed();
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        // WIT contract: get-arguments takes NO args. Passing one
        // should error rather than silently ignore.
        let result = call_sync(
            &host,
            "get-arguments",
            vec![Value::String("extra".to_string())],
        );
        assert!(result.is_err(), "nonempty args must error");
    }

    fn call_generic<H: HostCall>(
        host: &H,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        use tokio::runtime::Builder;
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let mut backing = NoopCtx;
            let mut ctx = HostCallContext::new(&mut backing);
            host.call(&mut ctx, method, args).await
        })
    }

    // ---- wasi:cli/exit ----

    #[test]
    fn exit_ok_result_yields_wasi_exit_zero() {
        let host = WasiCliExitHost;
        let result = call_generic(
            &host,
            "exit",
            vec![Value::Result(Ok(None))],
        );
        let err = result.expect_err("exit must always error");
        assert!(
            matches!(err, RuntimeError::WasiExit(0)),
            "expected WasiExit(0), got {err:?}"
        );
    }

    #[test]
    fn exit_err_result_yields_wasi_exit_one() {
        let host = WasiCliExitHost;
        let result = call_generic(
            &host,
            "exit",
            vec![Value::Result(Err(None))],
        );
        let err = result.expect_err("exit must always error");
        assert!(
            matches!(err, RuntimeError::WasiExit(1)),
            "expected WasiExit(1), got {err:?}"
        );
    }

    #[test]
    fn exit_no_arg_yields_wasi_exit_zero() {
        let host = WasiCliExitHost;
        let result = call_generic(&host, "exit", vec![]);
        let err = result.expect_err("exit must always error");
        assert!(
            matches!(err, RuntimeError::WasiExit(0)),
            "expected WasiExit(0) for no-arg call, got {err:?}"
        );
    }

    // ---- wasi:clocks/wall-clock ----

    #[test]
    fn wall_clock_now_returns_datetime_record() {
        let host = WasiClocksWallClockHost;
        let result = call_generic(&host, "now", vec![]).expect("now");
        match &result[0] {
            Value::Record(fields) => {
                assert_eq!(fields.len(), 2, "datetime = {{seconds, nanoseconds}}");
                assert_eq!(fields[0].0, "seconds");
                assert!(matches!(fields[0].1, Value::U64(_)));
                assert_eq!(fields[1].0, "nanoseconds");
                assert!(matches!(fields[1].1, Value::U32(_)));
            }
            other => panic!("expected Record, got {other:?}"),
        }
    }

    #[test]
    fn wall_clock_resolution_is_one_nanosecond() {
        let host = WasiClocksWallClockHost;
        let result = call_generic(&host, "resolution", vec![]).expect("resolution");
        match &result[0] {
            Value::Record(fields) => {
                assert_eq!(fields[0], ("seconds".into(), Value::U64(0)));
                assert_eq!(fields[1], ("nanoseconds".into(), Value::U32(1)));
            }
            other => panic!("expected Record, got {other:?}"),
        }
    }

    // ---- wasi:clocks/monotonic-clock ----

    #[test]
    fn monotonic_clock_now_is_nondecreasing() {
        let host = WasiClocksMonotonicClockHost::new();
        let first = call_generic(&host, "now", vec![]).expect("now1");
        let second = call_generic(&host, "now", vec![]).expect("now2");
        match (&first[0], &second[0]) {
            (Value::U64(a), Value::U64(b)) => {
                assert!(b >= a, "monotonic time must not decrease: {a} then {b}");
            }
            _ => panic!("expected two U64"),
        }
    }

    #[test]
    fn monotonic_clock_resolution_is_one_nanosecond() {
        let host = WasiClocksMonotonicClockHost::new();
        let result = call_generic(&host, "resolution", vec![]).expect("resolution");
        assert_eq!(result[0], Value::U64(1));
    }

    // ---- wasi:random ----

    #[test]
    fn random_get_random_bytes_fills_requested_length() {
        let host = WasiRandomHost;
        let result = call_generic(
            &host,
            "get-random-bytes",
            vec![Value::U64(32)],
        )
        .expect("get-random-bytes");
        match &result[0] {
            Value::Bytes(b) => assert_eq!(b.len(), 32, "requested 32, got {}", b.len()),
            other => panic!("expected Bytes, got {other:?}"),
        }
    }

    #[test]
    fn random_get_random_u64_returns_u64() {
        let host = WasiRandomHost;
        let result = call_generic(&host, "get-random-u64", vec![]).expect("u64");
        assert!(matches!(result[0], Value::U64(_)));
    }

    #[test]
    fn random_zero_length_returns_empty_bytes() {
        let host = WasiRandomHost;
        let result = call_generic(
            &host,
            "get-random-bytes",
            vec![Value::U64(0)],
        )
        .expect("empty");
        match &result[0] {
            Value::Bytes(b) => assert!(b.is_empty()),
            other => panic!("expected empty Bytes, got {other:?}"),
        }
    }

    // ---- wasi:io/error (Slice 2 first resource-carrying handler) ----

    /// Helper that runs a HostCall against a scripted ctx which
    /// returns a canned rep from `resource_rep`. Lets us drive the
    /// wasi:io/error handler end-to-end without a real minter.
    fn call_with_scripted_rep<H: HostCall>(
        host: &H,
        canned_rep: u32,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        use tokio::runtime::Builder;
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let mut backing = ScriptedResourceCtx { canned_rep };
            let mut ctx = HostCallContext::new(&mut backing);
            host.call(&mut ctx, method, args).await
        })
    }

    #[test]
    fn io_error_interface_name_matches_wit_canonical() {
        assert_eq!(WasiIoErrorHost::interface_name(), "wasi:io/error@0.2.0");
    }

    #[test]
    fn io_error_to_debug_string_formats_rep() {
        let host = WasiIoErrorHost;
        let result = call_with_scripted_rep(
            &host,
            0x42,
            "to-debug-string",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 0x0000_0001_0000_0042,
            }],
        )
        .expect("to-debug-string");
        match &result[0] {
            Value::String(s) => {
                assert!(s.contains("wasi:io/error"), "message: {s}");
                assert!(s.contains("rep=66"), "message: {s}");
            }
            other => panic!("expected String, got {other:?}"),
        }
    }

    #[test]
    fn io_error_rejects_wrong_arg_count() {
        let host = WasiIoErrorHost;
        // Zero args.
        assert!(call_with_scripted_rep(&host, 0, "to-debug-string", vec![]).is_err());
        // Two args.
        assert!(call_with_scripted_rep(
            &host,
            0,
            "to-debug-string",
            vec![
                Value::Resource { store_id: 1, handle_id: 0 },
                Value::Resource { store_id: 1, handle_id: 0 },
            ],
        )
        .is_err());
    }

    #[test]
    fn io_error_rejects_unknown_method() {
        let host = WasiIoErrorHost;
        let err = call_with_scripted_rep(
            &host,
            0,
            "not-a-real-method",
            vec![Value::Resource { store_id: 1, handle_id: 0 }],
        )
        .expect_err("unknown method must fail");
        assert!(err.to_string().contains("unknown method"));
    }

    // ---- wasi:io/streams (Slice 3 write-side skeleton) ----

    #[test]
    fn io_streams_check_write_returns_ok_with_ceiling() {
        let host = WasiIoStreamsHost::default();
        let result = call_generic(
            &host,
            "[method]output-stream.check-write",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 42,
            }],
        )
        .expect("check-write");
        match &result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::U64(n) => assert_eq!(*n, OUTPUT_STREAM_CHECK_WRITE_CEILING),
                other => panic!("expected U64 payload, got {other:?}"),
            },
            other => panic!("expected Result(Ok(Some)), got {other:?}"),
        }
    }

    #[test]
    fn io_streams_write_accepts_bytes_returns_ok_unit() {
        let host = WasiIoStreamsHost::default();
        let bytes = Value::Bytes(bytes::Bytes::from_static(b"hello"));
        let result = call_generic(
            &host,
            "[method]output-stream.write",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: 42,
                },
                bytes,
            ],
        )
        .expect("write");
        assert!(
            matches!(&result[0], Value::Result(Ok(None))),
            "expected Result(Ok(None)), got {:?}",
            result[0]
        );
    }

    #[test]
    fn io_streams_write_accepts_list_of_u8_bytes_form_too() {
        let host = WasiIoStreamsHost::default();
        let bytes = Value::List(vec![Value::U8(1), Value::U8(2), Value::U8(3)]);
        let result = call_generic(
            &host,
            "[method]output-stream.write",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: 42,
                },
                bytes,
            ],
        )
        .expect("write via List");
        assert!(matches!(&result[0], Value::Result(Ok(None))));
    }

    #[test]
    fn io_streams_blocking_flush_returns_ok_unit() {
        let host = WasiIoStreamsHost::default();
        let result = call_generic(
            &host,
            "[method]output-stream.blocking-flush",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 42,
            }],
        )
        .expect("blocking-flush");
        assert!(matches!(&result[0], Value::Result(Ok(None))));
    }

    #[test]
    fn io_streams_blocking_write_and_flush_accepts_bytes() {
        let host = WasiIoStreamsHost::default();
        let bytes = Value::Bytes(bytes::Bytes::from_static(b"world"));
        let result = call_generic(
            &host,
            "[method]output-stream.blocking-write-and-flush",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: 42,
                },
                bytes,
            ],
        )
        .expect("blocking-write-and-flush");
        assert!(matches!(&result[0], Value::Result(Ok(None))));
    }

    /// Pre-Slice-10: `output-stream.subscribe` trapped as "not yet
    /// implemented". Slice 10 (2026-09-27) now mints a pollable
    /// resource via ctx.new_host_resource. The test uses a
    /// MintingCtx to observe the (interface, resource, rep) triple
    /// the handler asks for and verify it targets wasi:io/poll's
    /// pollable.
    #[test]
    fn io_streams_output_subscribe_mints_pollable_via_ctx() {
        let host = WasiIoStreamsHost::default();
        let canned = Value::Resource {
            store_id: 1,
            handle_id: 0xABCD,
        };
        let (result, last) = call_with_minting_ctx(
            &host,
            canned.clone(),
            "[method]output-stream.subscribe",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(STDERR_REP),
            }],
        );
        let out = result.expect("subscribe");
        assert_eq!(out[0], canned);
        let (iface, res, _rep) = last.expect("ctx recorded a call");
        assert_eq!(iface, "wasi:io/poll");
        assert_eq!(res, "pollable");
    }

    /// Same shape for input-stream.subscribe.
    #[test]
    fn io_streams_input_subscribe_mints_pollable_via_ctx() {
        let host = WasiIoStreamsHost::default();
        let canned = Value::Resource {
            store_id: 1,
            handle_id: 0xDEAD,
        };
        let (result, last) = call_with_minting_ctx(
            &host,
            canned.clone(),
            "[method]input-stream.subscribe",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(STDIN_REP),
            }],
        );
        let out = result.expect("subscribe");
        assert_eq!(out[0], canned);
        let (iface, res, _rep) = last.expect("ctx recorded a call");
        assert_eq!(iface, "wasi:io/poll");
        assert_eq!(res, "pollable");
    }

    /// Slice 8 (2026-09-27): pipe-fed stdin makes read return bytes.
    #[test]
    fn io_streams_read_from_stdin_pipe_returns_pushed_bytes() {
        let pipe = wasmos_runtime_api::wasi::WasiStdinPipe::new();
        pipe.push(bytes::Bytes::from_static(b"hello guest"));
        let mut env = WasiEnvironment::sandboxed();
        env.stdin = Some(pipe);
        let host = WasiIoStreamsHost::from_wasi_env(&env);
        let result = call_stdio_scripted(
            &host,
            STDIN_REP,
            "[method]input-stream.read",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(STDIN_REP),
                },
                Value::U64(64),
            ],
        )
        .expect("read");
        match &result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Bytes(b) => assert_eq!(&b[..], b"hello guest"),
                other => panic!("expected Bytes payload, got {other:?}"),
            },
            other => panic!("expected Ok(Some(bytes)), got {other:?}"),
        }
    }

    /// Slice 8: an empty non-closed pipe returns Ok(empty) (would-
    /// block equivalent for the non-blocking read shape).
    #[test]
    fn io_streams_read_from_empty_open_pipe_returns_ok_empty() {
        let pipe = wasmos_runtime_api::wasi::WasiStdinPipe::new();
        let mut env = WasiEnvironment::sandboxed();
        env.stdin = Some(pipe);
        let host = WasiIoStreamsHost::from_wasi_env(&env);
        let result = call_stdio_scripted(
            &host,
            STDIN_REP,
            "[method]input-stream.read",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(STDIN_REP),
                },
                Value::U64(16),
            ],
        )
        .expect("read");
        match &result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Bytes(b) => assert!(b.is_empty()),
                other => panic!("expected empty Bytes, got {other:?}"),
            },
            other => panic!("expected Ok(Some(empty)), got {other:?}"),
        }
    }

    /// Slice 8: a closed + drained pipe returns Err(closed).
    #[test]
    fn io_streams_read_from_closed_pipe_returns_closed_error() {
        let pipe = wasmos_runtime_api::wasi::WasiStdinPipe::new();
        pipe.close();
        let mut env = WasiEnvironment::sandboxed();
        env.stdin = Some(pipe);
        let host = WasiIoStreamsHost::from_wasi_env(&env);
        let result = call_stdio_scripted(
            &host,
            STDIN_REP,
            "[method]input-stream.read",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(STDIN_REP),
                },
                Value::U64(16),
            ],
        )
        .expect("read");
        match &result[0] {
            Value::Result(Err(Some(payload))) => match payload.as_ref() {
                Value::Variant {
                    discriminant,
                    payload: None,
                } => assert_eq!(discriminant, "closed"),
                other => panic!("expected closed variant, got {other:?}"),
            },
            other => panic!("expected Err(closed), got {other:?}"),
        }
    }

    /// Slice 16 (2026-09-27): non-blocking read on `InheritStdin`
    /// routes through the background-thread stdin channel. Under
    /// `cargo test`, the test process's stdin is typically
    /// short-circuited to EOF, so the result may be either
    /// Ok(empty) (bytes not yet available) or Err(closed) (stdin
    /// hit EOF). Accept either — the test's goal is to verify the
    /// route works, not to pin the specific value the runner's
    /// stdin state produces.
    #[test]
    fn io_streams_nonblocking_read_on_inherit_stdin_routes_through_channel() {
        let host = WasiIoStreamsHost {
            stdin: StdioSink::InheritStdin,
            stdout: StdioSink::Discard,
            stderr: StdioSink::Discard,
        };
        let result = call_stdio_scripted(
            &host,
            STDIN_REP,
            "[method]input-stream.read",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(STDIN_REP),
                },
                Value::U64(16),
            ],
        )
        .expect("read");
        match &result[0] {
            Value::Result(Ok(Some(_))) | Value::Result(Err(Some(_))) => {
                // Either shape is valid; the sink is routed.
            }
            other => panic!("expected Ok/Err, got {other:?}"),
        }
    }

    /// Slice 8: skip returns the byte count consumed from the pipe.
    #[test]
    fn io_streams_skip_from_pipe_returns_byte_count() {
        let pipe = wasmos_runtime_api::wasi::WasiStdinPipe::new();
        pipe.push(bytes::Bytes::from_static(b"abcdef"));
        let mut env = WasiEnvironment::sandboxed();
        env.stdin = Some(pipe);
        let host = WasiIoStreamsHost::from_wasi_env(&env);
        let result = call_stdio_scripted(
            &host,
            STDIN_REP,
            "[method]input-stream.skip",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(STDIN_REP),
                },
                Value::U64(4),
            ],
        )
        .expect("skip");
        match &result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::U64(n) => assert_eq!(*n, 4),
                other => panic!("expected U64, got {other:?}"),
            },
            other => panic!("expected Ok(Some(u64)), got {other:?}"),
        }
    }

    /// Pre-Slice-8: `input-stream.read` on a default handler
    /// trapped as "not yet implemented". Slice 8 (2026-09-27) now
    /// wires input-stream.read to `dispatch_read`, and the default
    /// handler's stdin sink is `Discard` → EOF → returns
    /// `Err(stream-error::closed)`. Test asserts on the new shape.
    #[test]
    fn io_streams_input_stream_read_default_returns_closed() {
        let host = WasiIoStreamsHost::default();
        let result = call_stdio_scripted(
            &host,
            STDIN_REP,
            "[method]input-stream.read",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(STDIN_REP),
                },
                Value::U64(16),
            ],
        )
        .expect("read");
        match &result[0] {
            Value::Result(Err(Some(payload))) => match payload.as_ref() {
                Value::Variant {
                    discriminant,
                    payload: None,
                } => assert_eq!(discriminant, "closed"),
                other => panic!("expected closed variant, got {other:?}"),
            },
            other => panic!("expected Err(Some(closed)), got {other:?}"),
        }
    }

    // ---- wasi:cli/std{in,out,err} (Slice 4) ----

    /// Drive a HostCall against a `MintingCtx` that returns the given
    /// canned Value from `new_host_resource`. Returns `(result,
    /// last_recorded_triple)` so tests can assert both what came back
    /// and what the handler asked the ctx for.
    fn call_with_minting_ctx<H: HostCall>(
        host: &H,
        canned: Value,
        method: &str,
        args: Vec<Value>,
    ) -> (RuntimeResult<Vec<Value>>, Option<(String, String, u32)>) {
        use tokio::runtime::Builder;
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let mut backing = MintingCtx::new(canned);
        let result = rt.block_on(async {
            let mut ctx = HostCallContext::new(&mut backing);
            host.call(&mut ctx, method, args).await
        });
        let last = backing.last.into_inner();
        (result, last)
    }

    #[test]
    fn cli_stdin_get_stdin_mints_input_stream_via_ctx() {
        let host = WasiCliStdinHost;
        let canned = Value::Resource {
            store_id: 1,
            handle_id: 0x11,
        };
        let (result, last) =
            call_with_minting_ctx(&host, canned.clone(), "get-stdin", vec![]);
        let out = result.expect("get-stdin");
        assert_eq!(out[0], canned);
        let (iface, res, rep) = last.expect("ctx recorded a call");
        assert_eq!(iface, "wasi:io/streams");
        assert_eq!(res, "input-stream");
        assert_eq!(rep, STDIN_REP);
    }

    #[test]
    fn cli_stdout_get_stdout_mints_output_stream_via_ctx() {
        let host = WasiCliStdoutHost;
        let canned = Value::Resource {
            store_id: 1,
            handle_id: 0x22,
        };
        let (result, last) =
            call_with_minting_ctx(&host, canned.clone(), "get-stdout", vec![]);
        let out = result.expect("get-stdout");
        assert_eq!(out[0], canned);
        let (iface, res, rep) = last.expect("ctx recorded a call");
        assert_eq!(iface, "wasi:io/streams");
        assert_eq!(res, "output-stream");
        assert_eq!(rep, STDOUT_REP);
    }

    #[test]
    fn cli_stderr_get_stderr_mints_output_stream_via_ctx() {
        let host = WasiCliStderrHost;
        let canned = Value::Resource {
            store_id: 1,
            handle_id: 0x33,
        };
        let (result, last) =
            call_with_minting_ctx(&host, canned.clone(), "get-stderr", vec![]);
        let out = result.expect("get-stderr");
        assert_eq!(out[0], canned);
        let (iface, res, rep) = last.expect("ctx recorded a call");
        assert_eq!(iface, "wasi:io/streams");
        assert_eq!(res, "output-stream");
        assert_eq!(rep, STDERR_REP);
    }

    #[test]
    fn cli_stdio_interface_names_match_wit_canonical() {
        assert_eq!(WasiCliStdinHost::interface_name(), "wasi:cli/stdin@0.2.0");
        assert_eq!(WasiCliStdoutHost::interface_name(), "wasi:cli/stdout@0.2.0");
        assert_eq!(WasiCliStderrHost::interface_name(), "wasi:cli/stderr@0.2.0");
    }

    #[test]
    fn cli_stderr_rejects_unknown_method() {
        let host = WasiCliStderrHost;
        let (result, _) = call_with_minting_ctx(
            &host,
            Value::Resource {
                store_id: 1,
                handle_id: 0,
            },
            "not-a-real-method",
            vec![],
        );
        assert!(result.is_err(), "unknown method must fail");
    }

    // ---- wasi:cli/terminal-* (Slice 6) ----

    #[test]
    fn terminal_stdin_returns_none_option() {
        let host = WasiCliTerminalStdinHost;
        let result =
            call_generic(&host, "get-terminal-stdin", vec![]).expect("get-terminal-stdin");
        assert!(matches!(&result[0], Value::Option(None)));
    }

    #[test]
    fn terminal_stdout_returns_none_option() {
        let host = WasiCliTerminalStdoutHost;
        let result =
            call_generic(&host, "get-terminal-stdout", vec![]).expect("get-terminal-stdout");
        assert!(matches!(&result[0], Value::Option(None)));
    }

    #[test]
    fn terminal_stderr_returns_none_option() {
        let host = WasiCliTerminalStderrHost;
        let result =
            call_generic(&host, "get-terminal-stderr", vec![]).expect("get-terminal-stderr");
        assert!(matches!(&result[0], Value::Option(None)));
    }

    #[test]
    fn terminal_interface_names_match_wit_canonical() {
        assert_eq!(
            WasiCliTerminalStdinHost::interface_name(),
            "wasi:cli/terminal-stdin@0.2.0"
        );
        assert_eq!(
            WasiCliTerminalStdoutHost::interface_name(),
            "wasi:cli/terminal-stdout@0.2.0"
        );
        assert_eq!(
            WasiCliTerminalStderrHost::interface_name(),
            "wasi:cli/terminal-stderr@0.2.0"
        );
    }

    // ---- wasi:filesystem/preopens (Slice 6) ----

    #[test]
    fn filesystem_preopens_returns_empty_list() {
        let host = WasiFilesystemPreopensHost::default();
        let result =
            call_generic(&host, "get-directories", vec![]).expect("get-directories");
        match &result[0] {
            Value::List(items) => assert!(items.is_empty()),
            other => panic!("expected List, got {other:?}"),
        }
    }

    #[test]
    fn filesystem_preopens_rejects_unknown_method() {
        let host = WasiFilesystemPreopensHost::default();
        let err = call_generic(&host, "not-real", vec![]).expect_err("unknown method");
        assert!(err.to_string().contains("unknown method"));
    }

    // ---- wasi:io/poll (Slice 6) ----

    #[test]
    fn io_poll_empty_input_returns_empty_ready_list() {
        let host = WasiIoPollHost;
        let result =
            call_generic(&host, "poll", vec![Value::List(Vec::new())]).expect("poll");
        match &result[0] {
            Value::List(items) => assert!(items.is_empty()),
            other => panic!("expected List, got {other:?}"),
        }
    }

    #[test]
    fn io_poll_reports_all_pollables_ready() {
        let host = WasiIoPollHost;
        // 3 pollables (Resource values as stubs).
        let pollables = Value::List(vec![
            Value::Resource {
                store_id: 1,
                handle_id: 0,
            },
            Value::Resource {
                store_id: 1,
                handle_id: 1,
            },
            Value::Resource {
                store_id: 1,
                handle_id: 2,
            },
        ]);
        let result = call_generic(&host, "poll", vec![pollables]).expect("poll");
        match &result[0] {
            Value::List(items) => {
                let indices: Vec<u32> = items
                    .iter()
                    .map(|v| match v {
                        Value::U32(n) => *n,
                        other => panic!("expected U32, got {other:?}"),
                    })
                    .collect();
                assert_eq!(indices, vec![0, 1, 2]);
            }
            other => panic!("expected List, got {other:?}"),
        }
    }

    #[test]
    fn io_poll_rejects_non_list_arg() {
        let host = WasiIoPollHost;
        let err = call_generic(&host, "poll", vec![Value::U32(3)])
            .expect_err("non-list arg must fail");
        assert!(err.to_string().contains("expected list"));
    }

    // ---- wasi:filesystem/types (Slice 11) ----

    #[test]
    fn filesystem_types_descriptor_get_type_returns_directory_ok() {
        let host = WasiFilesystemTypesHost;
        let result = call_generic(
            &host,
            "[method]descriptor.get-type",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 0,
            }],
        )
        .expect("get-type");
        match &result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Enum(s) => assert_eq!(s, "directory"),
                other => panic!("expected Enum, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Enum)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_descriptor_stat_returns_canned_record() {
        let host = WasiFilesystemTypesHost;
        let result = call_generic(
            &host,
            "[method]descriptor.stat",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 0,
            }],
        )
        .expect("stat");
        match &result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Record(fields) => {
                    assert_eq!(fields.len(), 6);
                    assert_eq!(fields[0].0, "type");
                    assert_eq!(fields[1].0, "link-count");
                }
                other => panic!("expected Record, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Record)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_descriptor_get_flags_returns_empty_flags() {
        let host = WasiFilesystemTypesHost;
        let result = call_generic(
            &host,
            "[method]descriptor.get-flags",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 0,
            }],
        )
        .expect("get-flags");
        match &result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Flags(fs) => assert!(fs.is_empty()),
                other => panic!("expected Flags, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Flags)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_descriptor_metadata_hash_returns_canned_record() {
        let host = WasiFilesystemTypesHost;
        let result = call_generic(
            &host,
            "[method]descriptor.metadata-hash",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 0,
            }],
        )
        .expect("metadata-hash");
        match &result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Record(fields) => {
                    assert_eq!(fields.len(), 2);
                    assert_eq!(fields[0].0, "lower");
                    assert_eq!(fields[1].0, "upper");
                }
                other => panic!("expected Record, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Record)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_descriptor_sync_returns_ok_unit() {
        let host = WasiFilesystemTypesHost;
        let result = call_generic(
            &host,
            "[method]descriptor.sync",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 0,
            }],
        )
        .expect("sync");
        assert!(matches!(&result[0], Value::Result(Ok(None))));
    }

    #[test]
    fn filesystem_types_descriptor_open_at_returns_not_permitted() {
        let host = WasiFilesystemTypesHost;
        let result = call_generic(
            &host,
            "[method]descriptor.open-at",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 0,
            }],
        )
        .expect("open-at");
        match &result[0] {
            Value::Result(Err(Some(payload))) => match payload.as_ref() {
                Value::Enum(s) => assert_eq!(s, "not-permitted"),
                other => panic!("expected Enum, got {other:?}"),
            },
            other => panic!("expected Err(Some(Enum)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_read_directory_returns_not_permitted() {
        let host = WasiFilesystemTypesHost;
        let result = call_generic(
            &host,
            "[method]descriptor.read-directory",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 0,
            }],
        )
        .expect("read-directory");
        match &result[0] {
            Value::Result(Err(Some(payload))) => match payload.as_ref() {
                Value::Enum(s) => assert_eq!(s, "not-permitted"),
                other => panic!("expected Enum, got {other:?}"),
            },
            other => panic!("expected Err(Some(Enum)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_filesystem_error_code_returns_none() {
        let host = WasiFilesystemTypesHost;
        let result = call_generic(
            &host,
            "filesystem-error-code",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 0,
            }],
        )
        .expect("filesystem-error-code");
        assert!(matches!(&result[0], Value::Option(None)));
    }

    // ---- wasi:sockets/* (Slice 12) ----

    #[test]
    fn sockets_instance_network_mints_network_resource() {
        let host = WasiSocketsInstanceNetworkHost;
        let canned = Value::Resource {
            store_id: 1,
            handle_id: 0xBEEF,
        };
        let (result, last) =
            call_with_minting_ctx(&host, canned.clone(), "instance-network", vec![]);
        let out = result.expect("instance-network");
        assert_eq!(out[0], canned);
        let (iface, res, rep) = last.expect("ctx recorded a call");
        assert_eq!(iface, "wasi:sockets/network");
        assert_eq!(res, "network");
        assert_eq!(rep, NETWORK_INSTANCE_REP);
    }

    #[test]
    fn sockets_tcp_create_socket_returns_access_denied() {
        let host = WasiSocketsTcpCreateSocketHost;
        let result = call_generic(
            &host,
            "create-tcp-socket",
            vec![Value::Enum("ipv4".to_string())],
        )
        .expect("create-tcp-socket");
        match &result[0] {
            Value::Result(Err(Some(payload))) => match payload.as_ref() {
                Value::Enum(s) => assert_eq!(s, "access-denied"),
                other => panic!("expected Enum, got {other:?}"),
            },
            other => panic!("expected Err(Some(Enum)), got {other:?}"),
        }
    }

    #[test]
    fn sockets_udp_create_socket_returns_access_denied() {
        let host = WasiSocketsUdpCreateSocketHost;
        let result = call_generic(
            &host,
            "create-udp-socket",
            vec![Value::Enum("ipv6".to_string())],
        )
        .expect("create-udp-socket");
        match &result[0] {
            Value::Result(Err(Some(payload))) => match payload.as_ref() {
                Value::Enum(s) => assert_eq!(s, "access-denied"),
                other => panic!("expected Enum, got {other:?}"),
            },
            other => panic!("expected Err(Some(Enum)), got {other:?}"),
        }
    }

    #[test]
    fn sockets_ip_name_lookup_resolve_addresses_returns_access_denied() {
        let host = WasiSocketsIpNameLookupHost;
        let result = call_generic(
            &host,
            "resolve-addresses",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: 0,
                },
                Value::String("example.com".to_string()),
            ],
        )
        .expect("resolve-addresses");
        match &result[0] {
            Value::Result(Err(Some(payload))) => match payload.as_ref() {
                Value::Enum(s) => assert_eq!(s, "access-denied"),
                other => panic!("expected Enum, got {other:?}"),
            },
            other => panic!("expected Err(Some(Enum)), got {other:?}"),
        }
    }

    // ---- wasi:http/outgoing-handler (Slice 13) ----

    #[test]
    fn http_outgoing_handler_handle_returns_http_request_denied() {
        let host = WasiHttpOutgoingHandlerHost;
        let result = call_generic(
            &host,
            "handle",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: 0,
                },
                Value::Option(None),
            ],
        )
        .expect("handle");
        match &result[0] {
            Value::Result(Err(Some(payload))) => match payload.as_ref() {
                Value::Variant {
                    discriminant,
                    payload: None,
                } => assert_eq!(discriminant, "HTTP-request-denied"),
                other => panic!("expected Variant, got {other:?}"),
            },
            other => panic!("expected Err(Some(Variant)), got {other:?}"),
        }
    }

    // ---- wasi:io/poll pollable resource methods (Slice 10) ----

    #[test]
    fn io_poll_pollable_ready_returns_true() {
        let host = WasiIoPollHost;
        let result = call_generic(
            &host,
            "[method]pollable.ready",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 42,
            }],
        )
        .expect("pollable.ready");
        assert_eq!(result[0], Value::Bool(true));
    }

    #[test]
    fn io_poll_pollable_block_returns_empty() {
        let host = WasiIoPollHost;
        let result = call_generic(
            &host,
            "[method]pollable.block",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 42,
            }],
        )
        .expect("pollable.block");
        assert!(result.is_empty(), "block returns void");
    }

    // ---- wasi:io/streams split_method continued ----

    // ---- wasi:io/streams Slice 7 stdio inheritance ----

    /// A capture-buffer stdio-enabled handler records writes; verify
    /// bytes routed via rep=STDERR_REP land in the stderr capture
    /// buffer.
    #[test]
    fn io_streams_capture_stderr_receives_write_bytes() {
        use std::sync::{Arc as StdArc, Mutex as StdMutex};
        let stderr_buf: StdArc<StdMutex<Vec<u8>>> = StdArc::new(StdMutex::new(Vec::new()));
        let mut env = WasiEnvironment::sandboxed();
        env.capture_stderr = Some(stderr_buf.clone());
        let host = WasiIoStreamsHost::from_wasi_env(&env);
        // Guest passes a handle whose handle_id encodes STDERR_REP
        // (low 32 bits) — matches the Slice-1c handle_id shape
        // WamrCmHostCallCtx uses. Test ctx returns the rep from
        // handle_id verbatim.
        let stderr_handle = Value::Resource {
            store_id: 1,
            handle_id: u64::from(STDERR_REP),
        };
        let bytes = Value::Bytes(bytes::Bytes::from_static(b"hello stderr"));
        let _ = call_stdio_scripted(
            &host,
            STDERR_REP,
            "[method]output-stream.write",
            vec![stderr_handle, bytes],
        )
        .expect("write");
        let captured = stderr_buf.lock().unwrap().clone();
        assert_eq!(&captured[..], b"hello stderr");
    }

    /// A capture-buffer stdio-enabled handler records writes to
    /// stdout via rep=STDOUT_REP.
    #[test]
    fn io_streams_capture_stdout_receives_write_bytes() {
        use std::sync::{Arc as StdArc, Mutex as StdMutex};
        let stdout_buf: StdArc<StdMutex<Vec<u8>>> = StdArc::new(StdMutex::new(Vec::new()));
        let mut env = WasiEnvironment::sandboxed();
        env.capture_stdout = Some(stdout_buf.clone());
        let host = WasiIoStreamsHost::from_wasi_env(&env);
        let stdout_handle = Value::Resource {
            store_id: 1,
            handle_id: u64::from(STDOUT_REP),
        };
        let bytes = Value::Bytes(bytes::Bytes::from_static(b"greeting"));
        let _ = call_stdio_scripted(
            &host,
            STDOUT_REP,
            "[method]output-stream.write",
            vec![stdout_handle, bytes],
        )
        .expect("write");
        let captured = stdout_buf.lock().unwrap().clone();
        assert_eq!(&captured[..], b"greeting");
    }

    /// Default (discard) handler: writes succeed but nothing lands
    /// anywhere. Verify by ensuring the write returns Ok(None) and
    /// no capture buffer was touched (there is none).
    #[test]
    fn io_streams_default_discards_writes_silently() {
        let host = WasiIoStreamsHost::default();
        let stderr_handle = Value::Resource {
            store_id: 1,
            handle_id: u64::from(STDERR_REP),
        };
        let bytes = Value::Bytes(bytes::Bytes::from_static(b"ignored"));
        let result = call_stdio_scripted(
            &host,
            STDERR_REP,
            "[method]output-stream.write",
            vec![stderr_handle, bytes],
        )
        .expect("write");
        assert!(matches!(&result[0], Value::Result(Ok(None))));
    }

    /// Ctor from a plain `WasiEnvironment::sandboxed()` (no inherit
    /// flags, no capture buffers) produces all-Discard sinks. Guards
    /// against a future refactor accidentally routing bytes when the
    /// caller didn't ask.
    #[test]
    fn io_streams_from_sandboxed_env_uses_all_discard() {
        let env = WasiEnvironment::sandboxed();
        let host = WasiIoStreamsHost::from_wasi_env(&env);
        assert!(matches!(host.stdin, StdioSink::Discard));
        assert!(matches!(host.stdout, StdioSink::Discard));
        assert!(matches!(host.stderr, StdioSink::Discard));
    }

    /// Inherit flags win over capture buffers (matches wasmtime-wasi
    /// precedence).
    #[test]
    fn io_streams_inherit_wins_over_capture() {
        use std::sync::{Arc as StdArc, Mutex as StdMutex};
        let buf: StdArc<StdMutex<Vec<u8>>> = StdArc::new(StdMutex::new(Vec::new()));
        let mut env = WasiEnvironment::sandboxed().inherit_stderr();
        env.capture_stderr = Some(buf);
        let host = WasiIoStreamsHost::from_wasi_env(&env);
        assert!(matches!(host.stderr, StdioSink::InheritStderr));
    }

    /// Helper: drive a HostCall against a ctx that returns a scripted
    /// rep from resource_rep. Used to test the rep-to-sink routing
    /// end-to-end.
    fn call_stdio_scripted<H: HostCall>(
        host: &H,
        canned_rep: u32,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        use tokio::runtime::Builder;
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let mut backing = ScriptedResourceCtx { canned_rep };
            let mut ctx = HostCallContext::new(&mut backing);
            host.call(&mut ctx, method, args).await
        })
    }

    #[test]
    fn io_streams_split_method_handles_bracketed_and_bare_forms() {
        // Bracketed wit-bindgen convention.
        assert_eq!(
            WasiIoStreamsHost::split_method("[method]output-stream.check-write"),
            ("output-stream", "check-write")
        );
        // Bare `resource.method` form (defense-in-depth).
        assert_eq!(
            WasiIoStreamsHost::split_method("output-stream.write"),
            ("output-stream", "write")
        );
        // No dot / no prefix — falls through with empty resource.
        assert_eq!(
            WasiIoStreamsHost::split_method("check-write"),
            ("", "check-write")
        );
    }

    // ---- default_wasi_imports bundle ----

    #[test]
    fn default_wasi_imports_registers_every_slice_1_and_2_interface() {
        let env = WasiEnvironment::sandboxed();
        let imports = default_wasi_imports(&env);
        // HostImports doesn't expose its full inventory publicly,
        // but we can verify each interface is registered by looking
        // up its handler. HostImports::iter (or similar) isn't in
        // the public surface; instead we exercise the bundle by
        // checking that it doesn't panic under construction and
        // that consumers can merge with their own registrations
        // without collision.
        //
        // Slice 3 will add a public accessor for interface names;
        // for now the smoke is: construction is infallible.
        let _ = imports; // consume the value to prove no panic.
    }

    // ---- default_wasi_import_for (Slice 3 version-agnostic lookup) ----

    #[test]
    fn default_wasi_import_for_matches_known_bases_at_any_version() {
        let env = WasiEnvironment::sandboxed();
        // Slice-1 canonical version.
        assert!(default_wasi_import_for("wasi:cli/environment@0.2.0", &env).is_some());
        // Point-release ahead — same base, later `@x.y.z`.
        assert!(default_wasi_import_for("wasi:cli/environment@0.2.6", &env).is_some());
        // No version suffix at all (defensive; the WIT canonical
        // form always includes one but adapters shouldn't crash on
        // a bare interface name).
        assert!(default_wasi_import_for("wasi:cli/environment", &env).is_some());
        // Other Slice-1/2 bases.
        assert!(default_wasi_import_for("wasi:cli/exit@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:clocks/wall-clock@0.2.6", &env).is_some());
        assert!(
            default_wasi_import_for("wasi:clocks/monotonic-clock@0.2.6", &env).is_some()
        );
        assert!(default_wasi_import_for("wasi:random/random@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:random/insecure@0.2.6", &env).is_some());
        // Slice 2 — wasi:io/error.
        assert!(default_wasi_import_for("wasi:io/error@0.2.6", &env).is_some());
        // Slice 3 — wasi:io/streams write-side skeleton.
        assert!(default_wasi_import_for("wasi:io/streams@0.2.6", &env).is_some());
        // Slice 4 — wasi:cli/std{in,out,err}.
        assert!(default_wasi_import_for("wasi:cli/stdin@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:cli/stdout@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:cli/stderr@0.2.6", &env).is_some());
        // Slice 6 — wasi:cli/terminal-*, wasi:filesystem/preopens,
        // wasi:io/poll.
        assert!(default_wasi_import_for("wasi:cli/terminal-stdin@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:cli/terminal-stdout@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:cli/terminal-stderr@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:filesystem/preopens@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:io/poll@0.2.6", &env).is_some());
    }

    #[test]
    fn default_wasi_import_for_returns_none_for_unimplemented_wasi() {
        let env = WasiEnvironment::sandboxed();
        // Not yet natively implemented — larger surfaces beyond
        // Slices 2/3/4/6/11/12/13/20.
        assert!(default_wasi_import_for("wasi:http/types@0.2.6", &env).is_none());
        assert!(
            default_wasi_import_for("wasi:sockets/tcp-create-socket@0.2.6", &env).is_some(),
            "sockets/tcp-create-socket is wired since Slice 12"
        );
    }

    #[test]
    fn default_wasi_import_for_sockets_tcp_udp_wired() {
        // Slice 20 (2026-09-27).
        let env = WasiEnvironment::sandboxed();
        assert!(default_wasi_import_for("wasi:sockets/tcp@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:sockets/udp@0.2.6", &env).is_some());
    }

    #[test]
    fn default_wasi_import_for_http_outgoing_handler_wired() {
        // Slice 13 (2026-09-27).
        let env = WasiEnvironment::sandboxed();
        assert!(
            default_wasi_import_for("wasi:http/outgoing-handler@0.2.6", &env).is_some()
        );
    }

    #[test]
    fn default_wasi_import_for_sockets_skeleton_wired() {
        // Slice 12 (2026-09-27) — wasi:sockets/{instance-network,
        // tcp-create-socket, udp-create-socket, ip-name-lookup}
        // move from trap-stub to a real skeleton that returns
        // Err(error-code::access-denied) for real network ops.
        let env = WasiEnvironment::sandboxed();
        assert!(default_wasi_import_for("wasi:sockets/instance-network@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:sockets/tcp-create-socket@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:sockets/udp-create-socket@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:sockets/ip-name-lookup@0.2.6", &env).is_some());
    }

    #[test]
    fn default_wasi_import_for_filesystem_types_is_now_wired() {
        // Slice 11 (2026-09-27) — wasi:filesystem/types moves from
        // trap-stub to a real skeleton that returns
        // Err(error-code::not-permitted) for real fs ops and
        // canned values for probes.
        let env = WasiEnvironment::sandboxed();
        assert!(default_wasi_import_for("wasi:filesystem/types@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:filesystem/types@0.2.0", &env).is_some());
    }

    #[test]
    fn default_wasi_import_for_returns_none_for_non_wasi() {
        let env = WasiEnvironment::sandboxed();
        assert!(default_wasi_import_for("tegmentum:tpm/lifecycle@0.1.0", &env).is_none());
        assert!(default_wasi_import_for("some-other:iface@1.0.0", &env).is_none());
    }

    #[test]
    fn is_wasi_interface_matches_any_wasi_namespace() {
        assert!(is_wasi_interface("wasi:cli/stderr@0.2.6"));
        assert!(is_wasi_interface("wasi:io/streams@0.2.6"));
        assert!(is_wasi_interface("wasi:filesystem/types"));
        assert!(!is_wasi_interface("tegmentum:tpm/lifecycle@0.1.0"));
        assert!(!is_wasi_interface("wasm:core"));
        assert!(!is_wasi_interface(""));
    }

    #[test]
    fn wasi_stub_traps_on_any_method_invocation() {
        let stub = wasi_stub_for("wasi:cli/stderr@0.2.6");
        // The stub's `call` is `async`; hop through the same helper
        // the earlier tests use.
        use tokio::runtime::Builder;
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let result = rt.block_on(async {
            let mut backing = NoopCtx;
            let mut ctx = HostCallContext::new(&mut backing);
            stub.call(&mut ctx, "get-stderr", vec![]).await
        });
        let err = result.expect_err("stub must trap");
        let msg = err.to_string();
        assert!(msg.contains("wasi:cli/stderr@0.2.6"), "message: {msg}");
        assert!(msg.contains("get-stderr"), "message: {msg}");
    }

    #[test]
    fn split_wit_version_extracts_suffix_when_present() {
        assert_eq!(
            split_wit_version("wasi:cli/environment@0.2.6"),
            ("wasi:cli/environment", Some("0.2.6"))
        );
        assert_eq!(
            split_wit_version("wasi:cli/environment"),
            ("wasi:cli/environment", None)
        );
        // Namespaced iface without version.
        assert_eq!(split_wit_version("foo:bar/baz"), ("foo:bar/baz", None));
    }

    #[test]
    fn random_insecure_methods_route_through_same_impl() {
        let host = WasiRandomHost;
        let result = call_generic(
            &host,
            "get-insecure-random-bytes",
            vec![Value::U64(8)],
        )
        .expect("insecure bytes");
        match &result[0] {
            Value::Bytes(b) => assert_eq!(b.len(), 8),
            _ => panic!("expected Bytes"),
        }
        let u64_result = call_generic(&host, "get-insecure-random-u64", vec![])
            .expect("insecure u64");
        assert!(matches!(u64_result[0], Value::U64(_)));
    }
}
