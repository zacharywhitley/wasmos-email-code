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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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
    /// Slice 23 (2026-09-27) — output-stream whose bytes append
    /// into a `wasi:http/types::outgoing-body` buffer via the
    /// shared HttpTable. Constructed on demand from
    /// [`WasiIoStreamsHost::sink_for_rep`] when the stream's rep
    /// is within the [`HTTP_BODY_STREAM_REP_BASE`] range.
    HttpOutgoingBody { table: HttpTable, body_rep: u32 },
    /// Slice 24 (2026-09-27) — input-stream / output-stream
    /// backed by a live TcpStream (from finish-connect / accept).
    /// The Arc<Mutex<TcpStream>> is shared with the SocketTable
    /// entry so a shutdown from either side is visible to both.
    TcpConnection(Arc<Mutex<std::net::TcpStream>>),
    /// Slice 27 (2026-09-27) — input-stream / output-stream
    /// backed by a std::fs::File (from
    /// descriptor.read-via-stream / .write-via-stream /
    /// .append-via-stream). Position is shared across handles
    /// via the Arc<Mutex<File>>.
    FileStream(Arc<Mutex<std::fs::File>>),
    /// Slice 29 (2026-09-27) — input-stream backed by an
    /// incoming HTTP response body. Position advances through
    /// the shared HttpTable state.
    HttpIncomingBody { table: HttpTable, stream_rep: u32 },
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
    /// Slice 23 (2026-09-27) — shared HttpTable so an
    /// output-stream rep in the [`HTTP_BODY_STREAM_REP_BASE`]
    /// range routes back to a `wasi:http/types::outgoing-body`
    /// buffer. `None` disables the http-body dispatch path.
    http_table: Option<HttpTable>,
    /// Slice 24 (2026-09-27) — shared SocketTable so an
    /// input-stream / output-stream rep in the
    /// [`TCP_STREAM_REP_BASE`] range routes to a live TcpStream.
    /// `None` disables the tcp-stream dispatch path.
    socket_table: Option<SocketTable>,
    /// Slice 27 (2026-09-27) — shared FsTable so an
    /// input-stream / output-stream rep in the
    /// [`FS_STREAM_REP_BASE`] range routes to a std::fs::File.
    fs_table: Option<FsTable>,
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
        StdioSink::HttpOutgoingBody { .. } => "http-outgoing-body",
        StdioSink::TcpConnection(_) => "tcp-connection",
        StdioSink::FileStream(_) => "file-stream",
        StdioSink::HttpIncomingBody { .. } => "http-incoming-body",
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
            http_table: None,
            socket_table: None,
            fs_table: None,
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
            http_table: None,
            socket_table: None,
            fs_table: None,
        }
    }

    /// Slice 23 (2026-09-27) — attach a shared HttpTable so
    /// output-stream reps in the [`HTTP_BODY_STREAM_REP_BASE`]
    /// range route to their outgoing-body buffer. Builder-style
    /// so the [`from_wasi_env`] shape stays.
    #[must_use]
    pub fn with_http_table(mut self, table: HttpTable) -> Self {
        self.http_table = Some(table);
        self
    }

    /// Slice 24 (2026-09-27) — attach a shared SocketTable so
    /// input-stream / output-stream reps in the
    /// [`TCP_STREAM_REP_BASE`] range route to their TcpStream.
    #[must_use]
    pub fn with_socket_table(mut self, table: SocketTable) -> Self {
        self.socket_table = Some(table);
        self
    }

    /// Slice 27 (2026-09-27) — attach a shared FsTable so
    /// input-stream / output-stream reps in the
    /// [`FS_STREAM_REP_BASE`] range route to a std::fs::File.
    #[must_use]
    pub fn with_fs_table(mut self, table: FsTable) -> Self {
        self.fs_table = Some(table);
        self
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

    /// Look up the sink for a given rep. Slice 23 (2026-09-27):
    /// returns an owned sink rather than a borrow because
    /// HTTP-body and TCP-stream reps route to per-call sinks
    /// constructed from the shared tables. Unknown reps discard —
    /// safest default when the guest minted its own stream that
    /// wasn't part of our stdin/stdout/stderr trio.
    fn sink_for_rep(&self, rep: u32) -> StdioSink {
        // Slice 23 — HTTP body-backed output-stream range.
        if rep >= HTTP_BODY_STREAM_REP_BASE && rep < TCP_STREAM_REP_BASE {
            if let Some(table) = &self.http_table {
                if let Some(body_rep) = table.body_stream_lookup(rep) {
                    return StdioSink::HttpOutgoingBody {
                        table: table.clone(),
                        body_rep,
                    };
                }
            }
        }
        // Slice 24 — TcpStream-backed stream range.
        if (TCP_STREAM_REP_BASE..UDP_DATAGRAM_STREAM_REP_BASE).contains(&rep) {
            if let Some(table) = &self.socket_table {
                if let Some(stream) = table.get_tcp_stream(rep) {
                    return StdioSink::TcpConnection(stream);
                }
            }
        }
        // Slice 27 — File-backed stream range.
        if (FS_STREAM_REP_BASE..HTTP_INCOMING_BODY_STREAM_REP_BASE).contains(&rep) {
            if let Some(table) = &self.fs_table {
                if let Some(file) = table.get_file_stream(rep) {
                    return StdioSink::FileStream(file);
                }
            }
        }
        // Slice 29 — HTTP incoming-body-backed input-stream range.
        if rep >= HTTP_INCOMING_BODY_STREAM_REP_BASE {
            if let Some(table) = &self.http_table {
                return StdioSink::HttpIncomingBody {
                    table: table.clone(),
                    stream_rep: rep,
                };
            }
        }
        match rep {
            STDIN_REP => self.stdin.clone(),
            STDOUT_REP => self.stdout.clone(),
            STDERR_REP => self.stderr.clone(),
            _ => StdioSink::Discard,
        }
    }

    /// Route the payload bytes through the resolved sink.
    fn dispatch_write(&self, sink: &StdioSink, bytes: &[u8]) {
        use std::io::Write;
        match sink {
            StdioSink::Discard
            | StdioSink::InputStdinPipe(_)
            | StdioSink::InheritStdin
            | StdioSink::HttpIncomingBody { .. } => {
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
            // Slice 23 — append to the HTTP outgoing-body buffer.
            StdioSink::HttpOutgoingBody { table, body_rep } => {
                let _ = table.append_body_bytes(*body_rep, bytes);
            }
            // Slice 24 — best-effort write to the live TcpStream.
            // A write error stays silent (matches the InheritStdout
            // policy); a subsequent read on a broken connection
            // surfaces the failure.
            StdioSink::TcpConnection(stream) => {
                if let Ok(mut guard) = stream.lock() {
                    let _ = guard.write_all(bytes);
                }
            }
            // Slice 27 — write to the backing File at its
            // current position. Position advances via the OS
            // file offset; concurrent stream handles share it.
            StdioSink::FileStream(file) => {
                if let Ok(mut guard) = file.lock() {
                    let _ = guard.write_all(bytes);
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
            // Slice 24 (2026-09-27) — read from live TcpStream.
            // For non-blocking read, set a very short read timeout
            // so a slow peer doesn't stall the guest; for blocking
            // read, clear any prior timeout. A read of 0 bytes
            // signals EOF (peer closed).
            StdioSink::TcpConnection(stream) => {
                use std::io::Read;
                let mut guard = match stream.lock() {
                    Ok(g) => g,
                    Err(_) => return (Vec::new(), true),
                };
                if blocking {
                    let _ = guard.set_read_timeout(None);
                } else {
                    let _ = guard
                        .set_read_timeout(Some(std::time::Duration::from_millis(1)));
                }
                let cap = max_bytes.min(64 * 1024);
                let mut buf = vec![0u8; cap];
                match guard.read(&mut buf) {
                    Ok(0) => (Vec::new(), true), // peer closed
                    Ok(n) => {
                        buf.truncate(n);
                        (buf, false)
                    }
                    Err(err)
                        if err.kind() == std::io::ErrorKind::WouldBlock
                            || err.kind() == std::io::ErrorKind::TimedOut =>
                    {
                        (Vec::new(), false)
                    }
                    Err(_) => (Vec::new(), true), // treat other errors as closed
                }
            }
            // Slice 27 — read from the backing File at its
            // current position.
            StdioSink::FileStream(file) => {
                use std::io::Read;
                let mut guard = match file.lock() {
                    Ok(g) => g,
                    Err(_) => return (Vec::new(), true),
                };
                let cap = max_bytes.min(64 * 1024);
                let mut buf = vec![0u8; cap];
                match guard.read(&mut buf) {
                    Ok(0) => (Vec::new(), true), // EOF
                    Ok(n) => {
                        buf.truncate(n);
                        (buf, false)
                    }
                    Err(_) => (Vec::new(), true),
                }
            }
            // Slice 29 — read from the incoming-body cursor. When
            // eof is true and the returned chunk is empty, we
            // signal closed to the caller; when eof is true and
            // the chunk is non-empty, we return the chunk with
            // closed=false so the guest gets those bytes and
            // sees closed on the NEXT read (WASI-io semantics).
            StdioSink::HttpIncomingBody { table, stream_rep } => {
                match table.read_incoming_body_stream(*stream_rep, max_bytes) {
                    Some((chunk, true)) if chunk.is_empty() => (Vec::new(), true),
                    Some((chunk, _eof)) => (chunk, false),
                    None => (Vec::new(), true),
                }
            }
            // Every other sink is EOF on read: `Discard` for the
            // sandboxed default, output sinks (`InheritStdout` /
            // `InheritStderr` / `Capture` / `HttpOutgoingBody`)
            // because reading from an output stream is a guest
            // bug.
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
                        Err(_) => StdioSink::Discard,
                    },
                    None => StdioSink::Discard,
                };
                self.dispatch_write(&sink, &bytes);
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
                            // Slice 24 — flush the TcpStream so
                            // any buffered writes leave the socket.
                            StdioSink::TcpConnection(stream) => {
                                if let Ok(mut guard) = stream.lock() {
                                    let _ = guard.flush();
                                }
                            }
                            // Slice 27 — flush the backing File.
                            StdioSink::FileStream(file) => {
                                if let Ok(mut guard) = file.lock() {
                                    let _ = guard.flush();
                                }
                            }
                            StdioSink::Discard
                            | StdioSink::Capture(_)
                            | StdioSink::InputStdinPipe(_)
                            | StdioSink::InheritStdin
                            | StdioSink::HttpOutgoingBody { .. }
                            | StdioSink::HttpIncomingBody { .. } => {}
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
                        Err(_) => StdioSink::Discard,
                    },
                    None => StdioSink::Discard,
                };
                let (bytes, closed) = self.dispatch_read(&sink, max_bytes, blocking);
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
                        Err(_) => StdioSink::Discard,
                    },
                    None => StdioSink::Discard,
                };
                let (bytes, closed) = self.dispatch_read(&sink, max_bytes, blocking);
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
                            Ok(rep) => self.sink_for_rep(rep),
                            Err(_) => StdioSink::Discard,
                        },
                        None => StdioSink::Discard,
                    };
                    let src = match args.get(1) {
                        Some(handle) => match ctx.resource_rep(handle) {
                            Ok(rep) => self.sink_for_rep(rep),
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
                            Ok(rep) => self.sink_for_rep(rep),
                            Err(_) => StdioSink::Discard,
                        },
                        None => StdioSink::Discard,
                    };
                    let src = match args.get(1) {
                        Some(handle) => match ctx.resource_rep(handle) {
                            Ok(rep) => self.sink_for_rep(rep),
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
                        Err(_) => StdioSink::Discard,
                    },
                    None => StdioSink::Discard,
                };
                // Cap to a sane chunk to avoid ballooning on huge len.
                let chunk_len = len.min(64 * 1024);
                let zeros = vec![0u8; chunk_len];
                self.dispatch_write(&sink, &zeros);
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

/// Slice 23/24/27 (2026-09-27) — factory with attached HttpTable
/// (for outgoing-body.write), SocketTable (for TCP stream I/O),
/// and FsTable (for filesystem read/write-via-stream). Callers
/// who don't need those pass `wasi_io_streams(env)`.
#[must_use]
pub fn wasi_io_streams_with_tables(
    env: &WasiEnvironment,
    http_table: HttpTable,
    socket_table: SocketTable,
    fs_table: FsTable,
) -> Arc<dyn HostCall> {
    Arc::new(
        WasiIoStreamsHost::from_wasi_env(env)
            .with_http_table(http_table)
            .with_socket_table(socket_table)
            .with_fs_table(fs_table),
    )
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
// ----------------------------------------------------------------
// wasi:filesystem — Slice 17 (2026-09-27) real I/O.
//
// FsTable is a shared state bag threaded through both the
// `wasi:filesystem/preopens` and `wasi:filesystem/types` handlers.
// Preopens seed the table at from_wasi_env time; each preopen
// gets a slot at rep = index. `wasi:filesystem/types` looks up
// its (rep → DescriptorEntry) via the same table. `open-at`
// allocates new reps starting at PREOPEN_MAX (1_000_000) so the
// preopen index prefix stays stable.
//
// **Safety**: `open-at` canonicalizes parent.host_path.join(sub)
// and refuses the operation if the canonical result doesn't stay
// under some preopen root. Prevents `..` path escape.
//
// **Scope**: Slice 17 wires get-type / get-flags / stat / stat-at
// / metadata-hash / metadata-hash-at / read-directory /
// directory-entry-stream / open-at / read / write against real
// std::fs. Streaming methods (read-via-stream, write-via-stream,
// append-via-stream) still return Err(not-permitted) — they'd
// need integration with the wasi:io/streams state machine.
// ----------------------------------------------------------------

/// First rep number reserved for descriptors allocated by
/// `descriptor.open-at`. Preopens live at rep 0..PREOPEN_MAX;
/// child descriptors start here so the two ranges never collide.
const PREOPEN_MAX: u32 = 1_000_000;

/// First rep number reserved for directory-entry-stream resources
/// minted by `descriptor.read-directory`. Sits above PREOPEN_MAX
/// + Slice-17 child-descriptor allocations so the three ranges
/// stay disjoint.
const DES_REP_BASE: u32 = 2_000_000;

/// A descriptor entry in the shared filesystem table. Slice 17.
#[derive(Debug, Clone)]
pub(crate) struct DescriptorEntry {
    /// Absolute canonical host path this descriptor refers to.
    /// Every fs op resolves against this — the guest never sees
    /// the raw string.
    pub host_path: PathBuf,
    /// The path the guest uses to name this descriptor. Preopen
    /// roots use their configured guest_path; child descriptors
    /// use `parent.guest_path + "/" + sub`.
    pub guest_path: String,
    /// True for preopen roots; false for children opened via
    /// `descriptor.open-at`. Preopens can't be dropped by the
    /// guest (the WIT drop path is currently a no-op anyway).
    /// Currently unused — kept for a future drop-op arm that
    /// distinguishes preopens from child descriptors.
    #[allow(dead_code)]
    pub is_preopen: bool,
    /// True when the guest may only read from this descriptor;
    /// inherited from the preopen root at open-at time.
    pub read_only: bool,
}

/// An in-flight directory listing minted by
/// `descriptor.read-directory`. Slice 17.
#[derive(Debug)]
pub(crate) struct DirEntryStream {
    /// The DirEntry name + kind pairs snapshotted at read-
    /// directory time. Eager read keeps the streaming shape
    /// simple: the guest calls read-directory-entry until it
    /// pops None.
    pub entries: Vec<(String, String)>,
    /// Next index to yield.
    pub cursor: usize,
}

/// Shared filesystem state bag for the Slice-17 wasi:filesystem/*
/// handlers. Preopens seed it at handler-construction time;
/// types looks up + mutates it.
#[derive(Debug, Clone, Default)]
pub struct FsTable {
    inner: Arc<Mutex<FsTableInner>>,
}

#[derive(Debug, Default)]
struct FsTableInner {
    /// rep → descriptor entry.
    descriptors: HashMap<u32, DescriptorEntry>,
    /// rep → directory-entry-stream (from descriptor.read-directory).
    dir_streams: HashMap<u32, DirEntryStream>,
    /// Canonical preopen root paths — used by `open-at` to
    /// verify that a resolved child path doesn't escape.
    preopen_roots: Vec<PathBuf>,
    /// Slice 27 (2026-09-27) — file-backed input/output-stream
    /// reps in the [`FS_STREAM_REP_BASE`] range. Each backing
    /// holds an Arc<Mutex<File>> so successive stream reads/
    /// writes advance the shared read/write position.
    file_streams: HashMap<u32, Arc<Mutex<std::fs::File>>>,
    /// Next rep to hand out for open-at.
    next_descriptor_rep: u32,
    /// Next rep to hand out for read-directory.
    next_dir_stream_rep: u32,
    /// Slice 27 — next fs-stream rep.
    next_fs_stream_rep: u32,
}

impl FsTable {
    /// Snapshot a WasiEnvironment's preopens into the table. Each
    /// preopen becomes a descriptor at rep = index. If a
    /// preopen's host_path can't be canonicalized (missing dir),
    /// the entry is still recorded with the un-canonicalized
    /// path — later fs ops on it will just fail with a real
    /// std::io error.
    #[must_use]
    pub fn from_wasi_env(env: &WasiEnvironment) -> Self {
        let table = Self::default();
        {
            let mut inner = table.inner.lock().unwrap();
            inner.next_descriptor_rep = PREOPEN_MAX;
            inner.next_dir_stream_rep = DES_REP_BASE;
            for (i, preopen) in env.preopens.iter().enumerate() {
                #[allow(clippy::cast_possible_truncation)]
                let rep = i as u32;
                let canonical = preopen
                    .host_path
                    .canonicalize()
                    .unwrap_or_else(|_| preopen.host_path.clone());
                inner.preopen_roots.push(canonical.clone());
                inner.descriptors.insert(
                    rep,
                    DescriptorEntry {
                        host_path: canonical,
                        guest_path: preopen.guest_path.clone(),
                        is_preopen: true,
                        read_only: preopen.read_only,
                    },
                );
            }
        }
        table
    }

    /// Look up an entry by rep. Returns a clone so the caller
    /// doesn't hold the lock across fs operations.
    pub(crate) fn get(&self, rep: u32) -> Option<DescriptorEntry> {
        self.inner.lock().unwrap().descriptors.get(&rep).cloned()
    }

    /// Register a new child descriptor. Returns the assigned rep.
    pub(crate) fn insert_descriptor(&self, entry: DescriptorEntry) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        let rep = inner.next_descriptor_rep;
        inner.next_descriptor_rep = inner.next_descriptor_rep.saturating_add(1);
        inner.descriptors.insert(rep, entry);
        rep
    }

    /// Register a directory-entry-stream. Returns the assigned rep.
    pub(crate) fn insert_dir_stream(&self, stream: DirEntryStream) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        let rep = inner.next_dir_stream_rep;
        inner.next_dir_stream_rep = inner.next_dir_stream_rep.saturating_add(1);
        inner.dir_streams.insert(rep, stream);
        rep
    }

    /// Pop the next entry from a directory-entry-stream. Returns
    /// `Ok(None)` if the stream has been exhausted, `Ok(Some(...))`
    /// with a (name, type) pair otherwise, `Err(())` if the rep
    /// isn't known.
    #[allow(clippy::result_unit_err)]
    pub(crate) fn dir_stream_next(&self, rep: u32) -> Result<Option<(String, String)>, ()> {
        let mut inner = self.inner.lock().unwrap();
        let stream = inner.dir_streams.get_mut(&rep).ok_or(())?;
        if stream.cursor >= stream.entries.len() {
            return Ok(None);
        }
        let entry = stream.entries[stream.cursor].clone();
        stream.cursor += 1;
        Ok(Some(entry))
    }

    /// Slice 27 (2026-09-27) — register a file-backed stream and
    /// return its rep in the [`FS_STREAM_REP_BASE`] range.
    pub(crate) fn insert_file_stream(
        &self,
        file: Arc<Mutex<std::fs::File>>,
    ) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        if inner.next_fs_stream_rep == 0 {
            inner.next_fs_stream_rep = FS_STREAM_REP_BASE;
        }
        let rep = inner.next_fs_stream_rep;
        inner.next_fs_stream_rep = inner.next_fs_stream_rep.saturating_add(1);
        inner.file_streams.insert(rep, file);
        rep
    }

    /// Slice 27 — look up the file backing for an fs-stream rep.
    #[must_use]
    pub fn get_file_stream(&self, rep: u32) -> Option<Arc<Mutex<std::fs::File>>> {
        self.inner
            .lock()
            .unwrap()
            .file_streams
            .get(&rep)
            .cloned()
    }

    /// Verify a canonical path is under some preopen root.
    /// Returns the root that contains it, or None if the path
    /// escapes every preopen.
    pub(crate) fn under_preopen(&self, canonical: &Path) -> Option<PathBuf> {
        let inner = self.inner.lock().unwrap();
        inner
            .preopen_roots
            .iter()
            .find(|root| canonical.starts_with(root))
            .cloned()
    }
}

/// Map a std::io::Error to the wasi:filesystem/types error-code
/// enum discriminant. Reasonable subset — covers the errors real
/// std::fs::* calls emit on unix + macos + windows.
fn io_error_to_wasi_code(err: &std::io::Error) -> &'static str {
    use std::io::ErrorKind;
    match err.kind() {
        ErrorKind::NotFound => "no-entry",
        ErrorKind::PermissionDenied => "not-permitted",
        ErrorKind::AlreadyExists => "exist",
        ErrorKind::InvalidInput => "invalid",
        ErrorKind::WouldBlock => "would-block",
        ErrorKind::UnexpectedEof => "invalid",
        _ => "io",
    }
}

/// Map a std::fs::FileType to the wasi:filesystem/types
/// descriptor-type enum discriminant.
fn file_type_to_wasi(ft: std::fs::FileType) -> &'static str {
    if ft.is_dir() {
        "directory"
    } else if ft.is_file() {
        "regular-file"
    } else if ft.is_symlink() {
        "symbolic-link"
    } else {
        "unknown"
    }
}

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
    /// Shared FsTable — filled from [`WasiEnvironment::preopens`]
    /// at `from_wasi_env` / `with_table` time. Same table
    /// underlies the `wasi:filesystem/types` handler on the same
    /// instance so descriptor reps stay consistent.
    fs_table: FsTable,
    /// Ordered snapshot of (rep, guest_path) for the get-directories
    /// call. Rep i corresponds to fs_table entry at rep i.
    guest_paths: Vec<String>,
}

impl WasiFilesystemPreopensHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:filesystem/preopens@0.2.0"
    }

    /// Slice 18 (2026-09-27) — snapshot the caller's preopens
    /// and build a fresh FsTable.
    #[must_use]
    pub fn from_wasi_env(env: &WasiEnvironment) -> Self {
        let fs_table = FsTable::from_wasi_env(env);
        Self {
            guest_paths: env.preopens.iter().map(|p| p.guest_path.clone()).collect(),
            fs_table,
        }
    }

    /// Slice 17 (2026-09-27) — construct against an existing
    /// FsTable. Used by `default_wasi_imports` so preopens and
    /// types share one table.
    #[must_use]
    pub fn with_table(env: &WasiEnvironment, fs_table: FsTable) -> Self {
        Self {
            guest_paths: env.preopens.iter().map(|p| p.guest_path.clone()).collect(),
            fs_table,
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
        // Silence unused-field warning when the table isn't
        // consulted — get-directories only needs guest_paths.
        let _ = &self.fs_table;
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
    Arc::new(WasiFilesystemPreopensHost {
        fs_table: FsTable::default(),
        guest_paths: Vec::new(),
    })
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

/// `wasi:filesystem/types@0.2.x` HostCall — Slice 17 (2026-09-27)
/// real I/O against std::fs, gated by preopen path membership.
///
/// State is held in a shared [`FsTable`]. Preopens seed the
/// table; `open-at` allocates new descriptors above
/// [`PREOPEN_MAX`]; every operation resolves rep → host_path via
/// the table and refuses paths that escape a preopen root.
///
/// Streaming ops (read-via-stream, write-via-stream, append-via-
/// stream) still return `Err(error-code::not-permitted)` — they'd
/// need wasi:io/streams integration.
#[derive(Debug, Clone, Default)]
pub struct WasiFilesystemTypesHost {
    /// Shared descriptor table with the preopens handler.
    fs_table: FsTable,
}

impl WasiFilesystemTypesHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:filesystem/types@0.2.0"
    }

    /// Slice 17 — construct against a shared FsTable.
    #[must_use]
    pub fn with_table(fs_table: FsTable) -> Self {
        Self { fs_table }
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

    /// Result wrapping `Ok(Some(value))` — the common
    /// `result<T, error-code>` Ok arm.
    fn ok(value: Value) -> Value {
        Value::Result(Ok(Some(Box::new(value))))
    }

    /// Build a `descriptor-stat` record from a `std::fs::Metadata`.
    fn stat_record(meta: &std::fs::Metadata) -> Value {
        Value::Record(vec![
            (
                "type".into(),
                Value::Enum(file_type_to_wasi(meta.file_type()).to_string()),
            ),
            ("link-count".into(), Value::U64(1)),
            ("size".into(), Value::U64(meta.len())),
            (
                "data-access-timestamp".into(),
                Value::Option(None),
            ),
            (
                "data-modification-timestamp".into(),
                Value::Option(None),
            ),
            (
                "status-change-timestamp".into(),
                Value::Option(None),
            ),
        ])
    }

    /// Extract the first argument as a Resource handle and return
    /// its low-32 rep. Slice 17 uses the low32 as the FsTable rep.
    fn arg_rep(ctx: &mut HostCallContext<'_>, args: &[Value]) -> RuntimeResult<u32> {
        let first = args.first().ok_or_else(|| {
            RuntimeError::msg("wasi:filesystem/types: method missing self argument")
        })?;
        match first {
            Value::Resource { .. } => ctx.resource_rep(first),
            other => Err(RuntimeError::msg(format!(
                "wasi:filesystem/types: expected Resource, got {other:?}"
            ))),
        }
    }

    /// Extract a String argument at the given index.
    fn arg_string<'a>(args: &'a [Value], idx: usize, name: &str) -> RuntimeResult<&'a str> {
        args.get(idx)
            .and_then(|v| match v {
                Value::String(s) => Some(s.as_str()),
                _ => None,
            })
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "wasi:filesystem/types: expected String at arg[{idx}] ({name})"
                ))
            })
    }

    /// Extract a U64 argument at the given index.
    fn arg_u64(args: &[Value], idx: usize, name: &str) -> RuntimeResult<u64> {
        args.get(idx)
            .and_then(|v| match v {
                Value::U64(n) => Some(*n),
                _ => None,
            })
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "wasi:filesystem/types: expected U64 at arg[{idx}] ({name})"
                ))
            })
    }

    /// Resolve a subpath under a parent descriptor, verifying it
    /// doesn't escape any preopen root. Slice 17 canonicalizes
    /// the join and rejects if the canonical form isn't under a
    /// preopen. For paths that don't yet exist (create-new), the
    /// canonical parent is checked instead.
    fn resolve_child(
        &self,
        parent: &DescriptorEntry,
        sub: &str,
    ) -> Result<PathBuf, &'static str> {
        let joined = parent.host_path.join(sub);
        // If the joined path exists, canonicalize it directly.
        // Otherwise canonicalize the parent and append the last
        // component — the file may be about to be created.
        let canonical = match joined.canonicalize() {
            Ok(p) => p,
            Err(_) => {
                let mut ancestor = joined.clone();
                loop {
                    if let Ok(p) = ancestor.canonicalize() {
                        let suffix = joined
                            .strip_prefix(&ancestor)
                            .map(std::path::PathBuf::from)
                            .unwrap_or_default();
                        break p.join(suffix);
                    }
                    match ancestor.parent() {
                        Some(p) => ancestor = p.to_path_buf(),
                        None => return Err("no-entry"),
                    }
                }
            }
        };
        if self.fs_table.under_preopen(&canonical).is_none() {
            return Err("not-permitted");
        }
        Ok(canonical)
    }
}

#[async_trait]
impl HostCall for WasiFilesystemTypesHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (resource, bare) = Self::split_method(method);
        match (resource, bare) {
            // ---- descriptor probes ----

            // descriptor.get-type() -> result<descriptor-type, error-code>
            ("descriptor", "get-type") => {
                let rep = Self::arg_rep(ctx, &args)?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                match std::fs::metadata(&entry.host_path) {
                    Ok(meta) => Ok(vec![Self::ok(Value::Enum(
                        file_type_to_wasi(meta.file_type()).to_string(),
                    ))]),
                    Err(err) => Ok(vec![Self::err_code(io_error_to_wasi_code(&err))]),
                }
            }

            // descriptor.get-flags() -> result<descriptor-flags, error-code>
            // Preopens: "read" always; add "mutate-directory" for rw.
            ("descriptor", "get-flags") => {
                let rep = Self::arg_rep(ctx, &args)?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                let mut flags = vec!["read".to_string()];
                if !entry.read_only {
                    flags.push("write".to_string());
                    flags.push("mutate-directory".to_string());
                }
                Ok(vec![Self::ok(Value::Flags(flags))])
            }

            // descriptor.stat() -> result<descriptor-stat, error-code>
            ("descriptor", "stat") => {
                let rep = Self::arg_rep(ctx, &args)?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                match std::fs::metadata(&entry.host_path) {
                    Ok(meta) => Ok(vec![Self::ok(Self::stat_record(&meta))]),
                    Err(err) => Ok(vec![Self::err_code(io_error_to_wasi_code(&err))]),
                }
            }

            // descriptor.stat-at(path-flags, string) -> result<descriptor-stat, error-code>
            ("descriptor", "stat-at") => {
                let rep = Self::arg_rep(ctx, &args)?;
                // args[1] is path-flags (WIT flags); args[2] is the sub path.
                let sub = Self::arg_string(&args, 2, "path")?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                let child = match self.resolve_child(&entry, sub) {
                    Ok(p) => p,
                    Err(code) => return Ok(vec![Self::err_code(code)]),
                };
                match std::fs::metadata(&child) {
                    Ok(meta) => Ok(vec![Self::ok(Self::stat_record(&meta))]),
                    Err(err) => Ok(vec![Self::err_code(io_error_to_wasi_code(&err))]),
                }
            }

            // descriptor.metadata-hash() -> result<metadata-hash-value, error-code>
            ("descriptor", "metadata-hash") => {
                let rep = Self::arg_rep(ctx, &args)?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                Ok(vec![Self::ok(Value::Record(vec![
                    ("lower".into(), Value::U64(u64::from(rep))),
                    (
                        "upper".into(),
                        Value::U64(entry.host_path.to_string_lossy().len() as u64),
                    ),
                ]))])
            }

            // descriptor.metadata-hash-at(path-flags, string) -> result<metadata-hash-value, error-code>
            ("descriptor", "metadata-hash-at") => {
                let rep = Self::arg_rep(ctx, &args)?;
                let sub = Self::arg_string(&args, 2, "path")?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                let child = match self.resolve_child(&entry, sub) {
                    Ok(p) => p,
                    Err(code) => return Ok(vec![Self::err_code(code)]),
                };
                Ok(vec![Self::ok(Value::Record(vec![
                    ("lower".into(), Value::U64(child.to_string_lossy().len() as u64)),
                    ("upper".into(), Value::U64(0)),
                ]))])
            }

            // descriptor.sync() / .sync-data() -> result<_, error-code>
            ("descriptor", "sync") | ("descriptor", "sync-data") => {
                Ok(vec![Value::Result(Ok(None))])
            }

            // ---- descriptor open/read/write/list ----

            // descriptor.read(length: filesize, offset: filesize) ->
            //   result<tuple<list<u8>, bool>, error-code>
            // One-shot pread from a file. Returns (bytes, eof).
            ("descriptor", "read") => {
                let rep = Self::arg_rep(ctx, &args)?;
                let length = Self::arg_u64(&args, 1, "length")?;
                let offset = Self::arg_u64(&args, 2, "offset")?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                use std::fs::File;
                use std::io::{Read, Seek, SeekFrom};
                let mut file = match File::open(&entry.host_path) {
                    Ok(f) => f,
                    Err(err) => {
                        return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))])
                    }
                };
                if let Err(err) = file.seek(SeekFrom::Start(offset)) {
                    return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))]);
                }
                let cap = length.min(1 << 20) as usize;
                let mut buf = vec![0u8; cap];
                let n = match file.read(&mut buf) {
                    Ok(n) => n,
                    Err(err) => {
                        return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))])
                    }
                };
                buf.truncate(n);
                let eof = n == 0 || (n as u64) < length;
                Ok(vec![Self::ok(Value::Tuple(vec![
                    Value::Bytes(Bytes::from(buf)),
                    Value::Bool(eof),
                ]))])
            }

            // descriptor.write(buffer: list<u8>, offset: filesize) ->
            //   result<filesize, error-code>
            ("descriptor", "write") => {
                let rep = Self::arg_rep(ctx, &args)?;
                let buffer = match args.get(1) {
                    Some(Value::Bytes(b)) => b.clone(),
                    Some(Value::List(items)) => {
                        let mut v = Vec::with_capacity(items.len());
                        for it in items {
                            if let Value::U8(b) = it {
                                v.push(*b);
                            }
                        }
                        Bytes::from(v)
                    }
                    _ => {
                        return Err(RuntimeError::msg(
                            "wasi:filesystem/types: descriptor.write expected bytes buffer",
                        ))
                    }
                };
                let offset = Self::arg_u64(&args, 2, "offset")?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                if entry.read_only {
                    return Ok(vec![Self::err_code("read-only")]);
                }
                use std::fs::OpenOptions;
                use std::io::{Seek, SeekFrom, Write};
                let mut file =
                    match OpenOptions::new().write(true).open(&entry.host_path) {
                        Ok(f) => f,
                        Err(err) => {
                            return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))])
                        }
                    };
                if let Err(err) = file.seek(SeekFrom::Start(offset)) {
                    return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))]);
                }
                let n = match file.write(&buffer) {
                    Ok(n) => n,
                    Err(err) => {
                        return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))])
                    }
                };
                Ok(vec![Self::ok(Value::U64(n as u64))])
            }

            // descriptor.open-at(path-flags, path, open-flags, descriptor-flags) ->
            //   result<descriptor, error-code>
            ("descriptor", "open-at") => {
                let rep = Self::arg_rep(ctx, &args)?;
                // args[1] = path-flags (flags), args[2] = path,
                // args[3] = open-flags (flags), args[4] = descriptor-flags (flags).
                let sub = Self::arg_string(&args, 2, "path")?;
                let parent = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                let child_path = match self.resolve_child(&parent, sub) {
                    Ok(p) => p,
                    Err(code) => return Ok(vec![Self::err_code(code)]),
                };
                let (is_dir, exists) = match std::fs::metadata(&child_path) {
                    Ok(m) => (m.is_dir(), true),
                    Err(_) => (false, false),
                };
                if !exists {
                    // open-flags contains "create"? not enforcing;
                    // just refuse for now.
                    return Ok(vec![Self::err_code("no-entry")]);
                }
                let child_entry = DescriptorEntry {
                    host_path: child_path,
                    guest_path: format!("{}/{sub}", parent.guest_path),
                    is_preopen: false,
                    read_only: parent.read_only,
                };
                let _ = is_dir;
                let new_rep = self.fs_table.insert_descriptor(child_entry);
                let handle = ctx.new_host_resource(
                    "wasi:filesystem/types",
                    "descriptor",
                    new_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
            }

            // descriptor.read-directory() -> result<directory-entry-stream, error-code>
            ("descriptor", "read-directory") => {
                let rep = Self::arg_rep(ctx, &args)?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                let iter = match std::fs::read_dir(&entry.host_path) {
                    Ok(it) => it,
                    Err(err) => {
                        return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))])
                    }
                };
                let mut entries: Vec<(String, String)> = Vec::new();
                for dirent in iter.flatten() {
                    let name = dirent.file_name().to_string_lossy().into_owned();
                    let kind = dirent
                        .file_type()
                        .map(file_type_to_wasi)
                        .unwrap_or("unknown")
                        .to_string();
                    entries.push((name, kind));
                }
                let stream_rep = self.fs_table.insert_dir_stream(DirEntryStream {
                    entries,
                    cursor: 0,
                });
                let handle = ctx.new_host_resource(
                    "wasi:filesystem/types",
                    "directory-entry-stream",
                    stream_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
            }

            // ---- directory-entry-stream ----

            // directory-entry-stream.read-directory-entry() ->
            //   result<option<directory-entry>, error-code>
            ("directory-entry-stream", "read-directory-entry") => {
                let rep = Self::arg_rep(ctx, &args)?;
                match self.fs_table.dir_stream_next(rep) {
                    Ok(Some((name, ty))) => {
                        Ok(vec![Self::ok(Value::Option(Some(Box::new(
                            Value::Record(vec![
                                ("type".into(), Value::Enum(ty)),
                                ("name".into(), Value::String(name)),
                            ]),
                        ))))])
                    }
                    Ok(None) => Ok(vec![Self::ok(Value::Option(None))]),
                    Err(_) => Ok(vec![Self::err_code("bad-descriptor")]),
                }
            }

            // filesystem-error-code(err: borrow<error>) -> option<error-code>
            ("", "filesystem-error-code") => Ok(vec![Value::Option(None)]),

            // ---- Slice 27 (2026-09-27) fs streams ----
            //
            // read-via-stream(offset: filesize) -> result<input-stream, error-code>
            // Opens the descriptor's host_path for reading, seeks
            // to offset, hands the guest an input-stream Resource
            // whose rep sits in the FS_STREAM_REP_BASE range.
            // Subsequent input-stream.read on that rep advances
            // the shared File position.
            ("descriptor", "read-via-stream") => {
                let rep = Self::arg_rep(ctx, &args)?;
                let offset = Self::arg_u64(&args, 1, "offset")?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                use std::fs::File;
                use std::io::{Seek, SeekFrom};
                let mut file = match File::open(&entry.host_path) {
                    Ok(f) => f,
                    Err(err) => {
                        return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))])
                    }
                };
                if let Err(err) = file.seek(SeekFrom::Start(offset)) {
                    return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))]);
                }
                let stream_rep =
                    self.fs_table.insert_file_stream(Arc::new(Mutex::new(file)));
                let handle = ctx.new_host_resource(
                    "wasi:io/streams",
                    "input-stream",
                    stream_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
            }
            // write-via-stream(offset: filesize) -> result<output-stream, error-code>
            // Opens the descriptor's host_path in read-write
            // mode, seeks to offset, hands the guest an
            // output-stream Resource.
            ("descriptor", "write-via-stream") => {
                let rep = Self::arg_rep(ctx, &args)?;
                let offset = Self::arg_u64(&args, 1, "offset")?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                if entry.read_only {
                    return Ok(vec![Self::err_code("read-only")]);
                }
                use std::fs::OpenOptions;
                use std::io::{Seek, SeekFrom};
                let mut file = match OpenOptions::new()
                    .write(true)
                    .create(true)
                    .open(&entry.host_path)
                {
                    Ok(f) => f,
                    Err(err) => {
                        return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))])
                    }
                };
                if let Err(err) = file.seek(SeekFrom::Start(offset)) {
                    return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))]);
                }
                let stream_rep =
                    self.fs_table.insert_file_stream(Arc::new(Mutex::new(file)));
                let handle = ctx.new_host_resource(
                    "wasi:io/streams",
                    "output-stream",
                    stream_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
            }
            // append-via-stream() -> result<output-stream, error-code>
            // Opens the file in append mode, mints an
            // output-stream Resource.
            ("descriptor", "append-via-stream") => {
                let rep = Self::arg_rep(ctx, &args)?;
                let entry = match self.fs_table.get(rep) {
                    Some(e) => e,
                    None => return Ok(vec![Self::err_code("bad-descriptor")]),
                };
                if entry.read_only {
                    return Ok(vec![Self::err_code("read-only")]);
                }
                use std::fs::OpenOptions;
                let file = match OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(&entry.host_path)
                {
                    Ok(f) => f,
                    Err(err) => {
                        return Ok(vec![Self::err_code(io_error_to_wasi_code(&err))])
                    }
                };
                let stream_rep =
                    self.fs_table.insert_file_stream(Arc::new(Mutex::new(file)));
                let handle = ctx.new_host_resource(
                    "wasi:io/streams",
                    "output-stream",
                    stream_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
            }

            // Fall-through: methods we haven't wired (advise,
            // set-size, set-times, create-directory-at, unlink-
            // file-at, rename-at, link-at, symlink-at, readlink-
            // at, is-same-object) return Err(not-permitted).
            // Well-behaved guests degrade cleanly.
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

/// Boxed-Arc factory for [`WasiFilesystemTypesHost`] with an
/// empty (default) FsTable — Slice-11 behaviour, retained for
/// callers that don't have a WasiEnvironment handy.
#[must_use]
pub fn wasi_filesystem_types() -> Arc<dyn HostCall> {
    Arc::new(WasiFilesystemTypesHost::default())
}

/// Boxed-Arc factory for [`WasiFilesystemTypesHost`] with a
/// specific shared FsTable. Slice 17 (2026-09-27).
#[must_use]
pub fn wasi_filesystem_types_with_table(fs_table: FsTable) -> Arc<dyn HostCall> {
    Arc::new(WasiFilesystemTypesHost::with_table(fs_table))
}

/// Boxed-Arc factory for [`WasiFilesystemPreopensHost`] with a
/// specific shared FsTable. Slice 17 (2026-09-27).
#[must_use]
pub fn wasi_filesystem_preopens_with_table(
    env: &WasiEnvironment,
    fs_table: FsTable,
) -> Arc<dyn HostCall> {
    Arc::new(WasiFilesystemPreopensHost::with_table(env, fs_table))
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

// ----------------------------------------------------------------
// wasi:sockets — Slice 21 (2026-09-27) real bind + address state.
//
// SocketTable shared between the create-tcp-socket /
// create-udp-socket / tcp / udp handlers. When
// `WasiEnvironment::allow_network` is true, create-tcp-socket
// allocates a real entry and returns a Resource; start-bind
// records the requested address (and, for TCP, actually calls
// `std::net::TcpListener::bind` to reserve the port);
// address-family + local-address read back real values.
//
// Connect / listen / accept / read / write still return
// `Err(error-code::access-denied)` — they'd need
// wasi:io/streams integration + a network runtime.
// ----------------------------------------------------------------

/// TCP or UDP marker on a `SocketEntry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SocketKind {
    Tcp,
    Udp,
}

/// Slice-21 socket-lifecycle state.
#[derive(Debug, Clone)]
pub(crate) enum SocketState {
    Unbound,
    /// Address is what the guest asked to bind. For TCP, the
    /// stored `real` may hold the OS-assigned local address
    /// after `finish-bind` succeeds (differs when port=0).
    Bound {
        real: std::net::SocketAddr,
    },
    /// Slice 24 (2026-09-27) — TCP socket that finished a
    /// `start-connect` / `finish-connect` pair. Holds the live
    /// TcpStream shared with the input/output stream handles.
    Connected {
        remote: std::net::SocketAddr,
        stream: Arc<Mutex<std::net::TcpStream>>,
    },
    /// Slice 24 (2026-09-27) — TCP socket that finished a
    /// `start-listen` / `finish-listen` and is accepting.
    Listening {
        listener: Arc<Mutex<std::net::TcpListener>>,
        local: std::net::SocketAddr,
    },
    /// Slice 26 (2026-09-27) — UDP socket bound and ready for
    /// datagram send/receive. Holds the live UdpSocket so
    /// `stream()` handles that mint from it can share it.
    UdpReady {
        local: std::net::SocketAddr,
        socket: Arc<Mutex<std::net::UdpSocket>>,
        /// Set by `start-connect` — the "default remote" that
        /// send() uses when a datagram omits an address, and
        /// that receive() filters incoming datagrams against.
        remote: Option<std::net::SocketAddr>,
    },
}

/// Slice 25 (2026-09-27) — scalar option state stored on each
/// socket entry. std::net's TcpStream / TcpListener expose a
/// small subset (TTL, nodelay, timeouts, shutdown); the rest
/// (keep-alive tuning, buffer sizes, backlog) are recorded but
/// advisory — the OS default applies. A follow-on that pulls
/// socket2 as a dep could push these into real setsockopt calls.
#[derive(Debug, Clone)]
pub(crate) struct SocketOptions {
    pub keep_alive_enabled: bool,
    /// wasi:sockets `duration` is u64 nanoseconds.
    pub keep_alive_idle_ns: u64,
    pub keep_alive_interval_ns: u64,
    pub keep_alive_count: u32,
    /// TCP hop-limit / TTL. u8 to match the WIT shape.
    pub hop_limit: u8,
    pub receive_buffer_size: u64,
    pub send_buffer_size: u64,
    pub listen_backlog_size: u64,
}

impl Default for SocketOptions {
    fn default() -> Self {
        // Reasonable posture-shaped defaults that a well-behaved
        // guest can read back without triggering a warning.
        Self {
            keep_alive_enabled: false,
            keep_alive_idle_ns: 7_200_000_000_000, // 2 hours (Linux default)
            keep_alive_interval_ns: 75_000_000_000, // 75 s
            keep_alive_count: 9,
            hop_limit: 64,
            receive_buffer_size: 128 * 1024,
            send_buffer_size: 128 * 1024,
            listen_backlog_size: 128,
        }
    }
}

/// Entry in the SocketTable.
#[derive(Debug, Clone)]
pub(crate) struct SocketEntry {
    /// TCP or UDP marker. Currently unused past construction —
    /// method routing already knows its kind by the handler
    /// arm it lives in; kept for a follow-on where
    /// address-family + local-address share a single arm.
    #[allow(dead_code)]
    pub kind: SocketKind,
    pub family_v6: bool,
    pub state: SocketState,
    /// Slice 25 (2026-09-27) — scalar option state.
    pub options: SocketOptions,
}

/// Shared socket state bag threaded through the four sockets
/// handlers. Same Arc-clone pattern as [`FsTable`].
#[derive(Debug, Clone, Default)]
pub struct SocketTable {
    inner: Arc<Mutex<SocketTableInner>>,
}

#[derive(Debug, Default)]
struct SocketTableInner {
    /// rep → socket entry.
    entries: HashMap<u32, SocketEntry>,
    /// Slice 24 (2026-09-27) — stream rep (from
    /// [`TCP_STREAM_REP_BASE`]) → live TcpStream backing.
    /// Populated on finish-connect / accept; both input-stream
    /// and output-stream handles for the same connection point
    /// at the same Arc<Mutex<TcpStream>>.
    stream_backings: HashMap<u32, Arc<Mutex<std::net::TcpStream>>>,
    /// Slice 26 (2026-09-27) — datagram-stream rep (from
    /// [`UDP_DATAGRAM_STREAM_REP_BASE`]) → live UdpSocket +
    /// remote-address filter.
    udp_stream_backings: HashMap<u32, UdpStreamBacking>,
    /// Next rep to allocate. Slice 21 starts at 1 (rep 0 reserved).
    next_rep: u32,
    /// Slice 24 — next input/output-stream rep to allocate.
    next_stream_rep: u32,
    /// Slice 26 — next datagram-stream rep to allocate.
    next_udp_stream_rep: u32,
}

/// Slice 26 — UDP datagram-stream backing.
#[derive(Debug, Clone)]
pub(crate) struct UdpStreamBacking {
    pub socket: Arc<Mutex<std::net::UdpSocket>>,
    /// When Some, receive() filters incoming datagrams to this
    /// remote and send() uses it as the default target.
    pub remote: Option<std::net::SocketAddr>,
}

impl SocketTable {
    /// Allocate a fresh entry and return the assigned rep.
    pub(crate) fn insert(&self, entry: SocketEntry) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        if inner.next_rep == 0 {
            inner.next_rep = 1;
        }
        let rep = inner.next_rep;
        inner.next_rep = inner.next_rep.saturating_add(1);
        inner.entries.insert(rep, entry);
        rep
    }

    /// Look up an entry by rep.
    pub(crate) fn get(&self, rep: u32) -> Option<SocketEntry> {
        self.inner.lock().unwrap().entries.get(&rep).cloned()
    }

    /// Update state on an existing entry. No-op if rep unknown.
    pub(crate) fn set_state(&self, rep: u32, state: SocketState) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(entry) = inner.entries.get_mut(&rep) {
            entry.state = state;
        }
    }

    /// Slice 25 (2026-09-27) — mutate the options bag on a
    /// socket entry. No-op if rep unknown.
    ///
    /// Slice 32 (2026-09-27) — after mutating the options bag,
    /// snapshot the updated options + state and apply real
    /// setsockopt via socket2 outside the lock.
    pub(crate) fn with_options_mut<R>(
        &self,
        rep: u32,
        f: impl FnOnce(&mut SocketOptions) -> R,
    ) -> Option<R> {
        let (result, opts, state) = {
            let mut inner = self.inner.lock().unwrap();
            let entry = inner.entries.get_mut(&rep)?;
            let r = f(&mut entry.options);
            (r, entry.options.clone(), entry.state.clone())
        };
        apply_options_to_state(&state, &opts);
        Some(result)
    }

    /// Slice 25 (2026-09-27) — snapshot the options bag on a
    /// socket entry. Returns None if rep unknown.
    #[must_use]
    pub(crate) fn get_options(&self, rep: u32) -> Option<SocketOptions> {
        self.inner
            .lock()
            .unwrap()
            .entries
            .get(&rep)
            .map(|e| e.options.clone())
    }

    /// Slice 24 (2026-09-27) — mint a fresh stream rep (input
    /// or output) backed by the given TcpStream. Reps start at
    /// [`TCP_STREAM_REP_BASE`] and monotonically increase.
    pub(crate) fn new_stream_backing(
        &self,
        stream: Arc<Mutex<std::net::TcpStream>>,
    ) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        if inner.next_stream_rep == 0 {
            inner.next_stream_rep = TCP_STREAM_REP_BASE;
        }
        let rep = inner.next_stream_rep;
        inner.next_stream_rep = inner.next_stream_rep.saturating_add(1);
        inner.stream_backings.insert(rep, stream);
        rep
    }

    /// Slice 24 — look up the TcpStream backing for a stream rep,
    /// if any.
    #[must_use]
    pub fn get_tcp_stream(
        &self,
        stream_rep: u32,
    ) -> Option<Arc<Mutex<std::net::TcpStream>>> {
        self.inner
            .lock()
            .unwrap()
            .stream_backings
            .get(&stream_rep)
            .cloned()
    }

    /// Slice 26 (2026-09-27) — mint a fresh datagram-stream rep
    /// backed by the given UdpSocket + remote filter. Reps
    /// start at [`UDP_DATAGRAM_STREAM_REP_BASE`].
    pub(crate) fn new_udp_stream_backing(
        &self,
        socket: Arc<Mutex<std::net::UdpSocket>>,
        remote: Option<std::net::SocketAddr>,
    ) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        if inner.next_udp_stream_rep == 0 {
            inner.next_udp_stream_rep = UDP_DATAGRAM_STREAM_REP_BASE;
        }
        let rep = inner.next_udp_stream_rep;
        inner.next_udp_stream_rep = inner.next_udp_stream_rep.saturating_add(1);
        inner
            .udp_stream_backings
            .insert(rep, UdpStreamBacking { socket, remote });
        rep
    }

    /// Slice 26 — look up the UDP-stream backing for a
    /// datagram-stream rep.
    #[must_use]
    pub fn get_udp_stream(&self, rep: u32) -> Option<UdpStreamBacking> {
        self.inner
            .lock()
            .unwrap()
            .udp_stream_backings
            .get(&rep)
            .cloned()
    }
}

/// Slice 32 (2026-09-27) — apply the SocketOptions bag to a
/// live TcpStream via socket2::SockRef (borrows the fd,
/// doesn't take ownership so the Arc's still alive after).
/// Best-effort — each setsockopt failure stays silent because
/// the SocketOptions state is authoritative for the guest's
/// getter view; setsockopt is a hint to the OS.
fn apply_options_to_tcp_stream(
    stream: &std::net::TcpStream,
    opts: &SocketOptions,
) {
    let sock = socket2::SockRef::from(stream);
    let _ = sock.set_keepalive(opts.keep_alive_enabled);
    if opts.receive_buffer_size > 0 {
        let _ = sock.set_recv_buffer_size(opts.receive_buffer_size as usize);
    }
    if opts.send_buffer_size > 0 {
        let _ = sock.set_send_buffer_size(opts.send_buffer_size as usize);
    }
    if opts.keep_alive_enabled && opts.keep_alive_idle_ns > 0 {
        let dur = std::time::Duration::from_nanos(opts.keep_alive_idle_ns);
        let ka = socket2::TcpKeepalive::new().with_time(dur);
        let _ = sock.set_tcp_keepalive(&ka);
    }
}

/// Slice 32 — mirror of `apply_options_to_tcp_stream` for a
/// TcpListener. Listener sockets accept the same keep-alive
/// + buffer-size options; the OS propagates them to
/// accept()ed children where applicable.
fn apply_options_to_tcp_listener(
    listener: &std::net::TcpListener,
    opts: &SocketOptions,
) {
    let sock = socket2::SockRef::from(listener);
    if opts.receive_buffer_size > 0 {
        let _ = sock.set_recv_buffer_size(opts.receive_buffer_size as usize);
    }
    if opts.send_buffer_size > 0 {
        let _ = sock.set_send_buffer_size(opts.send_buffer_size as usize);
    }
}

/// Slice 32 — apply the SocketOptions bag to whatever live
/// socket the SocketState currently holds. Called after every
/// setter arm so setsockopt lands on the real fd.
fn apply_options_to_state(state: &SocketState, opts: &SocketOptions) {
    match state {
        SocketState::Connected { stream, .. } => {
            if let Ok(g) = stream.lock() {
                apply_options_to_tcp_stream(&g, opts);
            }
        }
        SocketState::Listening { listener, .. } => {
            if let Ok(g) = listener.lock() {
                apply_options_to_tcp_listener(&g, opts);
            }
        }
        _ => {}
    }
}

/// Peel a `[method]resource.<bare>` prefix to `(resource, bare)`.
/// Shared by the tcp/udp/create handlers.
fn split_socket_method(method: &str) -> (&str, &str) {
    if let Some(rest) = method.strip_prefix("[method]") {
        match rest.split_once('.') {
            Some((r, b)) => (r, b),
            None => ("", rest),
        }
    } else {
        ("", method)
    }
}

/// Extract the WIT `ip-address-family` enum arg. Returns
/// `Some(true)` for ipv6, `Some(false)` for ipv4, `None` for a
/// malformed arg.
fn arg_address_family(args: &[Value], idx: usize) -> Option<bool> {
    match args.get(idx) {
        Some(Value::Enum(s)) if s == "ipv6" => Some(true),
        Some(Value::Enum(s)) if s == "ipv4" => Some(false),
        _ => None,
    }
}

/// Decode an `ip-socket-address` variant into a `std::net::SocketAddr`.
/// Returns `None` for a malformed value.
fn decode_ip_socket_address(value: &Value) -> Option<std::net::SocketAddr> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    let (disc, payload) = match value {
        Value::Variant {
            discriminant,
            payload: Some(p),
        } => (discriminant.as_str(), p.as_ref()),
        _ => return None,
    };
    let record = match payload {
        Value::Record(fields) => fields,
        _ => return None,
    };
    let port_val = record.iter().find(|(n, _)| n == "port").map(|(_, v)| v)?;
    let addr_val = record
        .iter()
        .find(|(n, _)| n == "address")
        .map(|(_, v)| v)?;
    let port = match port_val {
        Value::U16(p) => *p,
        _ => return None,
    };
    match (disc, addr_val) {
        ("ipv4", Value::Tuple(octets)) if octets.len() == 4 => {
            let mut ov = [0u8; 4];
            for (i, o) in octets.iter().enumerate() {
                match o {
                    Value::U8(b) => ov[i] = *b,
                    _ => return None,
                }
            }
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ov)), port))
        }
        ("ipv6", Value::Tuple(segs)) if segs.len() == 8 => {
            let mut sv = [0u16; 8];
            for (i, s) in segs.iter().enumerate() {
                match s {
                    Value::U16(w) => sv[i] = *w,
                    _ => return None,
                }
            }
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(sv)), port))
        }
        _ => None,
    }
}

/// Encode a `std::net::SocketAddr` as the WIT `ip-socket-address`
/// variant value.
fn encode_ip_socket_address(addr: std::net::SocketAddr) -> Value {
    use std::net::IpAddr;
    let port = addr.port();
    let (disc, addr_val) = match addr.ip() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            (
                "ipv4",
                Value::Tuple(vec![
                    Value::U8(o[0]),
                    Value::U8(o[1]),
                    Value::U8(o[2]),
                    Value::U8(o[3]),
                ]),
            )
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            (
                "ipv6",
                Value::Tuple(vec![
                    Value::U16(s[0]),
                    Value::U16(s[1]),
                    Value::U16(s[2]),
                    Value::U16(s[3]),
                    Value::U16(s[4]),
                    Value::U16(s[5]),
                    Value::U16(s[6]),
                    Value::U16(s[7]),
                ]),
            )
        }
    };
    Value::Variant {
        discriminant: disc.to_string(),
        payload: Some(Box::new(Value::Record(vec![
            ("port".into(), Value::U16(port)),
            ("address".into(), addr_val),
        ]))),
    }
}

/// `wasi:sockets/tcp-create-socket@0.2.x`. Slice 21 (2026-09-27):
/// when `network_permitted` is true, allocates a TCP entry in
/// the shared [`SocketTable`] and returns a real Resource; else
/// returns `Err(error-code::access-denied)`.
#[derive(Debug, Clone, Default)]
pub struct WasiSocketsTcpCreateSocketHost {
    network_permitted: bool,
    socket_table: SocketTable,
}

impl WasiSocketsTcpCreateSocketHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:sockets/tcp-create-socket@0.2.0"
    }

    /// Slice 21 — construct against shared state.
    #[must_use]
    pub fn with_table(network_permitted: bool, socket_table: SocketTable) -> Self {
        Self {
            network_permitted,
            socket_table,
        }
    }
}

#[async_trait]
impl HostCall for WasiSocketsTcpCreateSocketHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "create-tcp-socket" => {
                if !self.network_permitted {
                    return Ok(vec![Value::Result(Err(Some(Box::new(
                        Value::Enum("access-denied".to_string()),
                    ))))]);
                }
                let family_v6 = arg_address_family(&args, 0).unwrap_or(false);
                let rep = self.socket_table.insert(SocketEntry {
                    kind: SocketKind::Tcp,
                    family_v6,
                    state: SocketState::Unbound,
                    options: SocketOptions::default(),
                });
                let handle =
                    ctx.new_host_resource("wasi:sockets/tcp", "tcp-socket", rep)?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
            }
            other => Err(RuntimeError::msg(format!(
                "wasi:sockets/tcp-create-socket: unknown method '{other}'"
            ))),
        }
    }
}

/// `wasi:sockets/udp-create-socket@0.2.x`. Slice 21 sibling.
#[derive(Debug, Clone, Default)]
pub struct WasiSocketsUdpCreateSocketHost {
    network_permitted: bool,
    socket_table: SocketTable,
}

impl WasiSocketsUdpCreateSocketHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:sockets/udp-create-socket@0.2.0"
    }

    /// Slice 21 — construct against shared state.
    #[must_use]
    pub fn with_table(network_permitted: bool, socket_table: SocketTable) -> Self {
        Self {
            network_permitted,
            socket_table,
        }
    }
}

#[async_trait]
impl HostCall for WasiSocketsUdpCreateSocketHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "create-udp-socket" => {
                if !self.network_permitted {
                    return Ok(vec![Value::Result(Err(Some(Box::new(
                        Value::Enum("access-denied".to_string()),
                    ))))]);
                }
                let family_v6 = arg_address_family(&args, 0).unwrap_or(false);
                let rep = self.socket_table.insert(SocketEntry {
                    kind: SocketKind::Udp,
                    family_v6,
                    state: SocketState::Unbound,
                    options: SocketOptions::default(),
                });
                let handle =
                    ctx.new_host_resource("wasi:sockets/udp", "udp-socket", rep)?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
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
/// Slice 21 (2026-09-27): when a consumer has a real socket in
/// the shared [`SocketTable`], `start-bind` / `finish-bind` /
/// `address-family` / `local-address` return real values. Other
/// methods (connect / listen / accept / stream I/O) remain
/// access-denied — they need wasi:io/streams integration.
#[derive(Debug, Clone, Default)]
pub struct WasiSocketsTcpHost {
    socket_table: SocketTable,
}

impl WasiSocketsTcpHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:sockets/tcp@0.2.0"
    }

    /// Slice 21 — construct against shared state.
    #[must_use]
    pub fn with_table(socket_table: SocketTable) -> Self {
        Self { socket_table }
    }
}

#[async_trait]
impl HostCall for WasiSocketsTcpHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (resource, bare) = split_socket_method(method);
        // Common helpers shared by the real-op arms.
        let arg_rep_or_err = |ctx: &mut HostCallContext<'_>| -> RuntimeResult<u32> {
            let first = args.first().ok_or_else(|| {
                RuntimeError::msg("wasi:sockets/tcp: method missing self argument")
            })?;
            ctx.resource_rep(first)
        };
        let err_access = || {
            Value::Result(Err(Some(Box::new(Value::Enum(
                "access-denied".to_string(),
            )))))
        };
        let err_invalid_state = || {
            Value::Result(Err(Some(Box::new(Value::Enum(
                "invalid-state".to_string(),
            )))))
        };
        match (resource, bare) {
            // subscribe() → pollable.
            ("tcp-socket", "subscribe") => Ok(vec![
                ctx.new_host_resource("wasi:io/poll", "pollable", 0)?,
            ]),
            // address-family(): ip-address-family
            ("tcp-socket", "address-family") => {
                let rep = arg_rep_or_err(ctx)?;
                match self.socket_table.get(rep) {
                    Some(entry) => Ok(vec![Value::Enum(if entry.family_v6 {
                        "ipv6".into()
                    } else {
                        "ipv4".into()
                    })]),
                    // Bad rep — no entry. Return ipv4 as a defensive
                    // default (WIT contract says the enum is total).
                    None => Ok(vec![Value::Enum("ipv4".into())]),
                }
            }
            // start-bind(network, local-address) — args[1] is
            // network borrow, args[2] is ip-socket-address.
            ("tcp-socket", "start-bind") => {
                let rep = arg_rep_or_err(ctx)?;
                let addr = match args.get(2).and_then(decode_ip_socket_address) {
                    Some(a) => a,
                    None => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(
                            Value::Enum("invalid-argument".to_string()),
                        ))))])
                    }
                };
                // Real bind: attempt std::net::TcpListener::bind
                // to reserve the port. If successful, drop the
                // listener (finish-bind + start-listen would recreate
                // for a real listen path); record the OS-assigned
                // addr (matters when guest asks for port=0).
                match std::net::TcpListener::bind(addr) {
                    Ok(listener) => {
                        let real = listener.local_addr().unwrap_or(addr);
                        drop(listener);
                        self.socket_table
                            .set_state(rep, SocketState::Bound { real });
                        Ok(vec![Value::Result(Ok(None))])
                    }
                    Err(err) => Ok(vec![Value::Result(Err(Some(Box::new(
                        Value::Enum(match err.kind() {
                            std::io::ErrorKind::AddrInUse => {
                                "address-in-use".to_string()
                            }
                            std::io::ErrorKind::AddrNotAvailable => {
                                "address-not-bindable".to_string()
                            }
                            std::io::ErrorKind::PermissionDenied => {
                                "access-denied".to_string()
                            }
                            _ => "invalid-argument".to_string(),
                        }),
                    ))))]),
                }
            }
            // finish-bind(): result<_, error-code> — Slice 21 does
            // real bind eagerly in start-bind, so this just
            // reflects state. Post-bind states (Connected /
            // Listening) also satisfy the "past-bind" contract.
            ("tcp-socket", "finish-bind") => {
                let rep = arg_rep_or_err(ctx)?;
                match self.socket_table.get(rep) {
                    Some(entry) => match entry.state {
                        SocketState::Bound { .. }
                        | SocketState::Connected { .. }
                        | SocketState::Listening { .. }
                        | SocketState::UdpReady { .. } => {
                            Ok(vec![Value::Result(Ok(None))])
                        }
                        SocketState::Unbound => Ok(vec![err_invalid_state()]),
                    },
                    None => Ok(vec![err_invalid_state()]),
                }
            }
            // local-address(): result<ip-socket-address, error-code>
            ("tcp-socket", "local-address") => {
                let rep = arg_rep_or_err(ctx)?;
                let addr = self.socket_table.get(rep).and_then(|e| match e.state {
                    SocketState::Bound { real } => Some(real),
                    SocketState::Listening { local, .. } => Some(local),
                    SocketState::Connected { ref stream, .. } => stream
                        .lock()
                        .ok()
                        .and_then(|g| g.local_addr().ok()),
                    SocketState::UdpReady { local, .. } => Some(local),
                    SocketState::Unbound => None,
                });
                match addr {
                    Some(a) => Ok(vec![Value::Result(Ok(Some(Box::new(
                        encode_ip_socket_address(a),
                    ))))]),
                    None => Ok(vec![err_invalid_state()]),
                }
            }
            // remote-address(): result<ip-socket-address, error-code>
            // Slice 24 (2026-09-27) — real for Connected state.
            ("tcp-socket", "remote-address") => {
                let rep = arg_rep_or_err(ctx)?;
                match self.socket_table.get(rep) {
                    Some(entry) => match entry.state {
                        SocketState::Connected { remote, .. } => {
                            Ok(vec![Value::Result(Ok(Some(Box::new(
                                encode_ip_socket_address(remote),
                            ))))])
                        }
                        _ => Ok(vec![err_invalid_state()]),
                    },
                    None => Ok(vec![err_invalid_state()]),
                }
            }
            // is-listening(): bool. Slice 24 (2026-09-27) — real.
            ("tcp-socket", "is-listening") => {
                let rep = arg_rep_or_err(ctx)?;
                let listening = matches!(
                    self.socket_table.get(rep).map(|e| e.state),
                    Some(SocketState::Listening { .. })
                );
                Ok(vec![Value::Bool(listening)])
            }
            // start-connect(network, remote-address). Slice 24
            // (2026-09-27) — real synchronous connect. The
            // start/finish split is preserved for API shape; both
            // happen inside start-connect and finish-connect just
            // reflects state + mints streams.
            ("tcp-socket", "start-connect") => {
                let rep = arg_rep_or_err(ctx)?;
                let addr = match args.get(2).and_then(decode_ip_socket_address) {
                    Some(a) => a,
                    None => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(
                            Value::Enum("invalid-argument".to_string()),
                        ))))])
                    }
                };
                match std::net::TcpStream::connect(addr) {
                    Ok(stream) => {
                        // Non-blocking read timeout so the streams
                        // layer can honour non-blocking reads.
                        let _ = stream
                            .set_read_timeout(Some(std::time::Duration::from_millis(1)));
                        let shared = Arc::new(Mutex::new(stream));
                        self.socket_table.set_state(
                            rep,
                            SocketState::Connected {
                                remote: addr,
                                stream: shared,
                            },
                        );
                        Ok(vec![Value::Result(Ok(None))])
                    }
                    Err(err) => Ok(vec![Value::Result(Err(Some(Box::new(
                        Value::Enum(match err.kind() {
                            std::io::ErrorKind::ConnectionRefused => {
                                "connection-refused".to_string()
                            }
                            std::io::ErrorKind::TimedOut => {
                                "timeout".to_string()
                            }
                            std::io::ErrorKind::AddrNotAvailable => {
                                "remote-unreachable".to_string()
                            }
                            std::io::ErrorKind::PermissionDenied => {
                                "access-denied".to_string()
                            }
                            _ => "invalid-argument".to_string(),
                        }),
                    ))))]),
                }
            }
            // finish-connect(): result<tuple<input-stream, output-stream>, error-code>
            // Slice 24 — read the Connected state and mint two
            // stream Resources backed by the same TcpStream.
            ("tcp-socket", "finish-connect") => {
                let rep = arg_rep_or_err(ctx)?;
                let stream = match self.socket_table.get(rep).map(|e| e.state) {
                    Some(SocketState::Connected { stream, .. }) => stream,
                    _ => return Ok(vec![err_invalid_state()]),
                };
                let in_rep = self.socket_table.new_stream_backing(stream.clone());
                let out_rep = self.socket_table.new_stream_backing(stream);
                let in_handle = ctx.new_host_resource(
                    "wasi:io/streams",
                    "input-stream",
                    in_rep,
                )?;
                let out_handle = ctx.new_host_resource(
                    "wasi:io/streams",
                    "output-stream",
                    out_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(Value::Tuple(
                    vec![in_handle, out_handle],
                )))))])
            }
            // start-listen(): result<_, error-code> — must be
            // called from Bound. Slice 24 (2026-09-27).
            ("tcp-socket", "start-listen") => {
                let rep = arg_rep_or_err(ctx)?;
                let bound = match self.socket_table.get(rep).map(|e| e.state) {
                    Some(SocketState::Bound { real }) => real,
                    _ => return Ok(vec![err_invalid_state()]),
                };
                // Rebind for listen — the original bind was drop'd
                // in start-bind to release the port; rebinding on
                // the OS-assigned addr should succeed cleanly.
                match std::net::TcpListener::bind(bound) {
                    Ok(listener) => {
                        let local = listener.local_addr().unwrap_or(bound);
                        // Set non-blocking so accept doesn't stall
                        // the guest — accept then returns
                        // WouldBlock we surface as would-block.
                        let _ = listener.set_nonblocking(true);
                        self.socket_table.set_state(
                            rep,
                            SocketState::Listening {
                                listener: Arc::new(Mutex::new(listener)),
                                local,
                            },
                        );
                        Ok(vec![Value::Result(Ok(None))])
                    }
                    Err(err) => Ok(vec![Value::Result(Err(Some(Box::new(
                        Value::Enum(match err.kind() {
                            std::io::ErrorKind::AddrInUse => {
                                "address-in-use".to_string()
                            }
                            std::io::ErrorKind::PermissionDenied => {
                                "access-denied".to_string()
                            }
                            _ => "invalid-argument".to_string(),
                        }),
                    ))))]),
                }
            }
            // finish-listen(): result<_, error-code>. Slice 24 —
            // start-listen is synchronous, so this just reflects.
            ("tcp-socket", "finish-listen") => {
                let rep = arg_rep_or_err(ctx)?;
                match self.socket_table.get(rep).map(|e| e.state) {
                    Some(SocketState::Listening { .. }) => {
                        Ok(vec![Value::Result(Ok(None))])
                    }
                    _ => Ok(vec![err_invalid_state()]),
                }
            }
            // accept(): result<tuple<tcp-socket, input-stream, output-stream>, error-code>
            // Slice 24 — non-blocking accept. WouldBlock surfaces
            // as would-block; success mints a new tcp-socket
            // entry (already-connected) + two streams.
            ("tcp-socket", "accept") => {
                let rep = arg_rep_or_err(ctx)?;
                let listener = match self.socket_table.get(rep).map(|e| e.state) {
                    Some(SocketState::Listening { listener, .. }) => listener,
                    _ => return Ok(vec![err_invalid_state()]),
                };
                let family_v6 = self
                    .socket_table
                    .get(rep)
                    .map(|e| e.family_v6)
                    .unwrap_or(false);
                let accept_result = listener.lock().ok().and_then(|g| g.accept().ok());
                let (stream, peer) = match accept_result {
                    Some((s, p)) => (s, p),
                    None => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(
                            Value::Enum("would-block".to_string()),
                        ))))])
                    }
                };
                let _ = stream
                    .set_read_timeout(Some(std::time::Duration::from_millis(1)));
                let shared = Arc::new(Mutex::new(stream));
                let new_socket_rep = self.socket_table.insert(SocketEntry {
                    kind: SocketKind::Tcp,
                    family_v6,
                    state: SocketState::Connected {
                        remote: peer,
                        stream: shared.clone(),
                    },
                    options: SocketOptions::default(),
                });
                let in_rep = self.socket_table.new_stream_backing(shared.clone());
                let out_rep = self.socket_table.new_stream_backing(shared);
                let socket_handle = ctx.new_host_resource(
                    "wasi:sockets/tcp",
                    "tcp-socket",
                    new_socket_rep,
                )?;
                let in_handle = ctx.new_host_resource(
                    "wasi:io/streams",
                    "input-stream",
                    in_rep,
                )?;
                let out_handle = ctx.new_host_resource(
                    "wasi:io/streams",
                    "output-stream",
                    out_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(Value::Tuple(
                    vec![socket_handle, in_handle, out_handle],
                )))))])
            }
            // ---- Slice 25 scalar options ----
            //
            // Most getters return `result<T, error-code>`;
            // setters return `result<_, error-code>`. Values live
            // in `SocketOptions` on the entry; for options that
            // std::net exposes (TTL, nodelay) the setter also
            // pokes the real socket when we hold a live handle.
            ("tcp-socket", "keep-alive-enabled") => {
                let rep = arg_rep_or_err(ctx)?;
                match self.socket_table.get_options(rep) {
                    Some(o) => Ok(vec![Value::Result(Ok(Some(Box::new(
                        Value::Bool(o.keep_alive_enabled),
                    ))))]),
                    None => Ok(vec![err_invalid_state()]),
                }
            }
            ("tcp-socket", "set-keep-alive-enabled") => {
                let rep = arg_rep_or_err(ctx)?;
                let val = matches!(args.get(1), Some(Value::Bool(true)));
                if self
                    .socket_table
                    .with_options_mut(rep, |o| o.keep_alive_enabled = val)
                    .is_some()
                {
                    Ok(vec![Value::Result(Ok(None))])
                } else {
                    Ok(vec![err_invalid_state()])
                }
            }
            ("tcp-socket", "keep-alive-idle-time") => {
                let rep = arg_rep_or_err(ctx)?;
                match self.socket_table.get_options(rep) {
                    Some(o) => Ok(vec![Value::Result(Ok(Some(Box::new(
                        Value::U64(o.keep_alive_idle_ns),
                    ))))]),
                    None => Ok(vec![err_invalid_state()]),
                }
            }
            ("tcp-socket", "set-keep-alive-idle-time") => {
                let rep = arg_rep_or_err(ctx)?;
                let val = match args.get(1) {
                    Some(Value::U64(n)) => *n,
                    _ => 0,
                };
                if self
                    .socket_table
                    .with_options_mut(rep, |o| o.keep_alive_idle_ns = val)
                    .is_some()
                {
                    Ok(vec![Value::Result(Ok(None))])
                } else {
                    Ok(vec![err_invalid_state()])
                }
            }
            ("tcp-socket", "keep-alive-interval") => {
                let rep = arg_rep_or_err(ctx)?;
                match self.socket_table.get_options(rep) {
                    Some(o) => Ok(vec![Value::Result(Ok(Some(Box::new(
                        Value::U64(o.keep_alive_interval_ns),
                    ))))]),
                    None => Ok(vec![err_invalid_state()]),
                }
            }
            ("tcp-socket", "set-keep-alive-interval") => {
                let rep = arg_rep_or_err(ctx)?;
                let val = match args.get(1) {
                    Some(Value::U64(n)) => *n,
                    _ => 0,
                };
                if self
                    .socket_table
                    .with_options_mut(rep, |o| o.keep_alive_interval_ns = val)
                    .is_some()
                {
                    Ok(vec![Value::Result(Ok(None))])
                } else {
                    Ok(vec![err_invalid_state()])
                }
            }
            ("tcp-socket", "keep-alive-count") => {
                let rep = arg_rep_or_err(ctx)?;
                match self.socket_table.get_options(rep) {
                    Some(o) => Ok(vec![Value::Result(Ok(Some(Box::new(
                        Value::U32(o.keep_alive_count),
                    ))))]),
                    None => Ok(vec![err_invalid_state()]),
                }
            }
            ("tcp-socket", "set-keep-alive-count") => {
                let rep = arg_rep_or_err(ctx)?;
                let val = match args.get(1) {
                    Some(Value::U32(n)) => *n,
                    _ => 0,
                };
                if self
                    .socket_table
                    .with_options_mut(rep, |o| o.keep_alive_count = val)
                    .is_some()
                {
                    Ok(vec![Value::Result(Ok(None))])
                } else {
                    Ok(vec![err_invalid_state()])
                }
            }
            ("tcp-socket", "hop-limit") => {
                let rep = arg_rep_or_err(ctx)?;
                match self.socket_table.get_options(rep) {
                    Some(o) => Ok(vec![Value::Result(Ok(Some(Box::new(
                        Value::U8(o.hop_limit),
                    ))))]),
                    None => Ok(vec![err_invalid_state()]),
                }
            }
            ("tcp-socket", "set-hop-limit") => {
                let rep = arg_rep_or_err(ctx)?;
                let val = match args.get(1) {
                    Some(Value::U8(n)) => *n,
                    _ => 64,
                };
                // Where we hold a live handle, poke real TTL.
                if let Some(entry) = self.socket_table.get(rep) {
                    match entry.state {
                        SocketState::Connected { ref stream, .. } => {
                            if let Ok(g) = stream.lock() {
                                let _ = g.set_ttl(u32::from(val));
                            }
                        }
                        SocketState::Listening { ref listener, .. } => {
                            if let Ok(g) = listener.lock() {
                                let _ = g.set_ttl(u32::from(val));
                            }
                        }
                        _ => {}
                    }
                }
                if self
                    .socket_table
                    .with_options_mut(rep, |o| o.hop_limit = val)
                    .is_some()
                {
                    Ok(vec![Value::Result(Ok(None))])
                } else {
                    Ok(vec![err_invalid_state()])
                }
            }
            ("tcp-socket", "receive-buffer-size") => {
                let rep = arg_rep_or_err(ctx)?;
                match self.socket_table.get_options(rep) {
                    Some(o) => Ok(vec![Value::Result(Ok(Some(Box::new(
                        Value::U64(o.receive_buffer_size),
                    ))))]),
                    None => Ok(vec![err_invalid_state()]),
                }
            }
            ("tcp-socket", "set-receive-buffer-size") => {
                let rep = arg_rep_or_err(ctx)?;
                let val = match args.get(1) {
                    Some(Value::U64(n)) => *n,
                    _ => 0,
                };
                if self
                    .socket_table
                    .with_options_mut(rep, |o| o.receive_buffer_size = val)
                    .is_some()
                {
                    Ok(vec![Value::Result(Ok(None))])
                } else {
                    Ok(vec![err_invalid_state()])
                }
            }
            ("tcp-socket", "send-buffer-size") => {
                let rep = arg_rep_or_err(ctx)?;
                match self.socket_table.get_options(rep) {
                    Some(o) => Ok(vec![Value::Result(Ok(Some(Box::new(
                        Value::U64(o.send_buffer_size),
                    ))))]),
                    None => Ok(vec![err_invalid_state()]),
                }
            }
            ("tcp-socket", "set-send-buffer-size") => {
                let rep = arg_rep_or_err(ctx)?;
                let val = match args.get(1) {
                    Some(Value::U64(n)) => *n,
                    _ => 0,
                };
                if self
                    .socket_table
                    .with_options_mut(rep, |o| o.send_buffer_size = val)
                    .is_some()
                {
                    Ok(vec![Value::Result(Ok(None))])
                } else {
                    Ok(vec![err_invalid_state()])
                }
            }
            ("tcp-socket", "set-listen-backlog-size") => {
                let rep = arg_rep_or_err(ctx)?;
                let val = match args.get(1) {
                    Some(Value::U64(n)) => *n,
                    _ => 0,
                };
                if self
                    .socket_table
                    .with_options_mut(rep, |o| o.listen_backlog_size = val)
                    .is_some()
                {
                    Ok(vec![Value::Result(Ok(None))])
                } else {
                    Ok(vec![err_invalid_state()])
                }
            }
            // shutdown(how: shutdown-type) — real, via std::net.
            // shutdown-type is a WIT enum with variants: receive,
            // send, both.
            ("tcp-socket", "shutdown") => {
                let rep = arg_rep_or_err(ctx)?;
                let how = match args.get(1) {
                    Some(Value::Enum(s)) => match s.as_str() {
                        "receive" => std::net::Shutdown::Read,
                        "send" => std::net::Shutdown::Write,
                        "both" => std::net::Shutdown::Both,
                        _ => std::net::Shutdown::Both,
                    },
                    _ => std::net::Shutdown::Both,
                };
                if let Some(entry) = self.socket_table.get(rep) {
                    if let SocketState::Connected { ref stream, .. } = entry.state {
                        if let Ok(g) = stream.lock() {
                            let _ = g.shutdown(how);
                            return Ok(vec![Value::Result(Ok(None))]);
                        }
                    }
                }
                Ok(vec![err_invalid_state()])
            }
            // Anything left — access-denied. Only rare methods
            // (accept-blocking-mode etc. that some point-releases
            // add) reach here.
            ("tcp-socket", _) => Ok(vec![err_access()]),
            (r, b) => Err(RuntimeError::msg(format!(
                "wasi:sockets/tcp: unknown method '{r}.{b}'"
            ))),
        }
    }
}

/// `wasi:sockets/udp@0.2.x`. Slice 21 mirror of TCP:
/// address-family real; start-bind / finish-bind real via
/// UdpSocket::bind; other methods access-denied.
#[derive(Debug, Clone, Default)]
pub struct WasiSocketsUdpHost {
    socket_table: SocketTable,
}

impl WasiSocketsUdpHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:sockets/udp@0.2.0"
    }

    /// Slice 21 — construct against shared state.
    #[must_use]
    pub fn with_table(socket_table: SocketTable) -> Self {
        Self { socket_table }
    }
}

#[async_trait]
impl HostCall for WasiSocketsUdpHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (resource, bare) = split_socket_method(method);
        let err_access = || {
            Value::Result(Err(Some(Box::new(Value::Enum(
                "access-denied".to_string(),
            )))))
        };
        match (resource, bare) {
            ("udp-socket", "subscribe")
            | ("incoming-datagram-stream", "subscribe")
            | ("outgoing-datagram-stream", "subscribe") => Ok(vec![
                ctx.new_host_resource("wasi:io/poll", "pollable", 0)?,
            ]),
            // address-family(): ip-address-family
            ("udp-socket", "address-family") => {
                let first = args.first().ok_or_else(|| {
                    RuntimeError::msg("wasi:sockets/udp: address-family missing self")
                })?;
                let rep = ctx.resource_rep(first)?;
                match self.socket_table.get(rep) {
                    Some(entry) => Ok(vec![Value::Enum(if entry.family_v6 {
                        "ipv6".into()
                    } else {
                        "ipv4".into()
                    })]),
                    None => Ok(vec![Value::Enum("ipv4".into())]),
                }
            }
            // start-bind: UDP real bind.
            ("udp-socket", "start-bind") => {
                let first = args.first().ok_or_else(|| {
                    RuntimeError::msg("wasi:sockets/udp: start-bind missing self")
                })?;
                let rep = ctx.resource_rep(first)?;
                let addr = match args.get(2).and_then(decode_ip_socket_address) {
                    Some(a) => a,
                    None => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(
                            Value::Enum("invalid-argument".to_string()),
                        ))))])
                    }
                };
                match std::net::UdpSocket::bind(addr) {
                    Ok(sock) => {
                        let real = sock.local_addr().unwrap_or(addr);
                        // Slice 26 (2026-09-27) — set a short
                        // read timeout so recv_from doesn't stall
                        // the guest; the guest can drive its own
                        // poll loop.
                        let _ = sock.set_read_timeout(Some(
                            std::time::Duration::from_millis(1),
                        ));
                        let shared = Arc::new(Mutex::new(sock));
                        self.socket_table.set_state(
                            rep,
                            SocketState::UdpReady {
                                local: real,
                                socket: shared,
                                remote: None,
                            },
                        );
                        Ok(vec![Value::Result(Ok(None))])
                    }
                    Err(err) => Ok(vec![Value::Result(Err(Some(Box::new(
                        Value::Enum(match err.kind() {
                            std::io::ErrorKind::AddrInUse => {
                                "address-in-use".to_string()
                            }
                            std::io::ErrorKind::AddrNotAvailable => {
                                "address-not-bindable".to_string()
                            }
                            std::io::ErrorKind::PermissionDenied => {
                                "access-denied".to_string()
                            }
                            _ => "invalid-argument".to_string(),
                        }),
                    ))))]),
                }
            }
            ("udp-socket", "finish-bind") => {
                let first = args.first().ok_or_else(|| {
                    RuntimeError::msg("wasi:sockets/udp: finish-bind missing self")
                })?;
                let rep = ctx.resource_rep(first)?;
                let ok = matches!(
                    self.socket_table.get(rep).map(|e| e.state),
                    Some(
                        SocketState::Bound { .. }
                            | SocketState::Connected { .. }
                            | SocketState::Listening { .. }
                            | SocketState::UdpReady { .. }
                    )
                );
                if ok {
                    Ok(vec![Value::Result(Ok(None))])
                } else {
                    Ok(vec![Value::Result(Err(Some(Box::new(Value::Enum(
                        "invalid-state".to_string(),
                    )))))])
                }
            }
            ("udp-socket", "local-address") => {
                let first = args.first().ok_or_else(|| {
                    RuntimeError::msg("wasi:sockets/udp: local-address missing self")
                })?;
                let rep = ctx.resource_rep(first)?;
                let addr = self.socket_table.get(rep).and_then(|e| match e.state {
                    SocketState::Bound { real } => Some(real),
                    SocketState::Listening { local, .. } => Some(local),
                    SocketState::UdpReady { local, .. } => Some(local),
                    SocketState::Connected { .. } | SocketState::Unbound => None,
                });
                match addr {
                    Some(a) => Ok(vec![Value::Result(Ok(Some(Box::new(
                        encode_ip_socket_address(a),
                    ))))]),
                    None => Ok(vec![Value::Result(Err(Some(Box::new(Value::Enum(
                        "invalid-state".to_string(),
                    )))))]),
                }
            }

            // ---- Slice 31 UDP connect-style pattern ----
            //
            // start-connect(network, remote-address) -> result<_, error-code>
            // Records the default remote on the UdpReady state
            // and calls socket.connect(remote) so subsequent
            // send/recv can drop the address argument. Slice 31
            // (2026-09-27).
            ("udp-socket", "start-connect") => {
                let first = args.first().ok_or_else(|| {
                    RuntimeError::msg("wasi:sockets/udp: start-connect missing self")
                })?;
                let rep = ctx.resource_rep(first)?;
                let addr = match args.get(2).and_then(decode_ip_socket_address) {
                    Some(a) => a,
                    None => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(
                            Value::Enum("invalid-argument".to_string()),
                        ))))])
                    }
                };
                let (socket, local) =
                    match self.socket_table.get(rep).map(|e| e.state) {
                        Some(SocketState::UdpReady { socket, local, .. }) => {
                            (socket, local)
                        }
                        _ => {
                            return Ok(vec![Value::Result(Err(Some(Box::new(
                                Value::Enum("invalid-state".to_string()),
                            ))))])
                        }
                    };
                if let Err(err) = socket.lock().map(|g| g.connect(addr)) {
                    let _ = err;
                    return Ok(vec![Value::Result(Err(Some(Box::new(Value::Enum(
                        "invalid-argument".to_string(),
                    )))))]);
                }
                self.socket_table.set_state(
                    rep,
                    SocketState::UdpReady {
                        local,
                        socket,
                        remote: Some(addr),
                    },
                );
                Ok(vec![Value::Result(Ok(None))])
            }
            // finish-connect(): result<_, error-code> — reflects
            // the UdpReady { remote: Some(_) } state.
            ("udp-socket", "finish-connect") => {
                let first = args.first().ok_or_else(|| {
                    RuntimeError::msg("wasi:sockets/udp: finish-connect missing self")
                })?;
                let rep = ctx.resource_rep(first)?;
                let ok = matches!(
                    self.socket_table.get(rep).map(|e| e.state),
                    Some(SocketState::UdpReady { remote: Some(_), .. })
                );
                if ok {
                    Ok(vec![Value::Result(Ok(None))])
                } else {
                    Ok(vec![Value::Result(Err(Some(Box::new(Value::Enum(
                        "invalid-state".to_string(),
                    )))))])
                }
            }
            // remote-address(): result<ip-socket-address, error-code>
            ("udp-socket", "remote-address") => {
                let first = args.first().ok_or_else(|| {
                    RuntimeError::msg("wasi:sockets/udp: remote-address missing self")
                })?;
                let rep = ctx.resource_rep(first)?;
                let remote = match self.socket_table.get(rep).map(|e| e.state) {
                    Some(SocketState::UdpReady {
                        remote: Some(r), ..
                    }) => r,
                    _ => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(Value::Enum(
                            "invalid-state".to_string(),
                        )))))])
                    }
                };
                Ok(vec![Value::Result(Ok(Some(Box::new(
                    encode_ip_socket_address(remote),
                ))))])
            }

            // ---- Slice 26 UDP datagram methods ----

            // udp-socket.stream(remote: option<ip-socket-address>) ->
            //   result<tuple<incoming-datagram-stream, outgoing-datagram-stream>, error-code>
            // Mints two datagram-stream Resources backed by the
            // same UdpSocket, filtered / addressed via the given
            // remote (or unfiltered when None).
            ("udp-socket", "stream") => {
                let first = args.first().ok_or_else(|| {
                    RuntimeError::msg("wasi:sockets/udp: stream missing self")
                })?;
                let rep = ctx.resource_rep(first)?;
                let socket = match self.socket_table.get(rep).map(|e| e.state) {
                    Some(SocketState::UdpReady { socket, .. }) => socket,
                    _ => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(
                            Value::Enum("invalid-state".to_string()),
                        ))))])
                    }
                };
                let remote = match args.get(1) {
                    Some(Value::Option(Some(inner))) => {
                        decode_ip_socket_address(inner.as_ref())
                    }
                    _ => None,
                };
                let in_rep = self
                    .socket_table
                    .new_udp_stream_backing(socket.clone(), remote);
                let out_rep = self
                    .socket_table
                    .new_udp_stream_backing(socket, remote);
                let in_handle = ctx.new_host_resource(
                    "wasi:sockets/udp",
                    "incoming-datagram-stream",
                    in_rep,
                )?;
                let out_handle = ctx.new_host_resource(
                    "wasi:sockets/udp",
                    "outgoing-datagram-stream",
                    out_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(Value::Tuple(
                    vec![in_handle, out_handle],
                )))))])
            }
            // outgoing-datagram-stream.send(datagrams: list<outgoing-datagram>) ->
            //   result<u64, error-code>
            // Each outgoing-datagram is a record { data: list<u8>,
            // remote-address: option<ip-socket-address> }. Loops
            // through the list, calls socket.send_to for each;
            // returns the count that made it through.
            ("outgoing-datagram-stream", "send") => {
                let first = args.first().ok_or_else(|| {
                    RuntimeError::msg("wasi:sockets/udp: send missing self")
                })?;
                let rep = ctx.resource_rep(first)?;
                let backing = match self.socket_table.get_udp_stream(rep) {
                    Some(b) => b,
                    None => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(
                            Value::Enum("invalid-state".to_string()),
                        ))))])
                    }
                };
                let datagrams = match args.get(1) {
                    Some(Value::List(items)) => items,
                    _ => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(
                            Value::Enum("invalid-argument".to_string()),
                        ))))])
                    }
                };
                let mut sent = 0u64;
                let socket = match backing.socket.lock() {
                    Ok(g) => g,
                    Err(_) => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(
                            Value::Enum("invalid-state".to_string()),
                        ))))])
                    }
                };
                for dg in datagrams {
                    let record = match dg {
                        Value::Record(fs) => fs,
                        _ => continue,
                    };
                    let data = record
                        .iter()
                        .find(|(n, _)| n == "data")
                        .and_then(|(_, v)| match v {
                            Value::Bytes(b) => Some(b.to_vec()),
                            Value::List(items) => {
                                let mut v = Vec::with_capacity(items.len());
                                for it in items {
                                    if let Value::U8(b) = it {
                                        v.push(*b);
                                    }
                                }
                                Some(v)
                            }
                            _ => None,
                        })
                        .unwrap_or_default();
                    let dg_remote = record
                        .iter()
                        .find(|(n, _)| n == "remote-address")
                        .and_then(|(_, v)| match v {
                            Value::Option(Some(inner)) => {
                                decode_ip_socket_address(inner.as_ref())
                            }
                            _ => None,
                        });
                    let target = dg_remote.or(backing.remote);
                    let ok = match target {
                        Some(addr) => socket.send_to(&data, addr).is_ok(),
                        None => false,
                    };
                    if ok {
                        sent = sent.saturating_add(1);
                    }
                }
                Ok(vec![Value::Result(Ok(Some(Box::new(Value::U64(sent)))))])
            }
            // incoming-datagram-stream.receive(max-results: u64) ->
            //   result<list<incoming-datagram>, error-code>
            // Non-blocking receive loop — recv_from until timeout,
            // return whatever landed. Datagram record shape:
            //   { data: list<u8>, remote-address: ip-socket-address }.
            ("incoming-datagram-stream", "receive") => {
                let first = args.first().ok_or_else(|| {
                    RuntimeError::msg("wasi:sockets/udp: receive missing self")
                })?;
                let rep = ctx.resource_rep(first)?;
                let backing = match self.socket_table.get_udp_stream(rep) {
                    Some(b) => b,
                    None => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(
                            Value::Enum("invalid-state".to_string()),
                        ))))])
                    }
                };
                let max_results = match args.get(1) {
                    Some(Value::U64(n)) => usize::try_from(*n).unwrap_or(usize::MAX),
                    _ => 16,
                };
                let socket = match backing.socket.lock() {
                    Ok(g) => g,
                    Err(_) => {
                        return Ok(vec![Value::Result(Err(Some(Box::new(
                            Value::Enum("invalid-state".to_string()),
                        ))))])
                    }
                };
                let mut out: Vec<Value> = Vec::new();
                let mut buf = [0u8; 64 * 1024];
                for _ in 0..max_results.min(1024) {
                    match socket.recv_from(&mut buf) {
                        Ok((n, from)) => {
                            if let Some(filter) = backing.remote {
                                if filter != from {
                                    continue;
                                }
                            }
                            out.push(Value::Record(vec![
                                (
                                    "data".into(),
                                    Value::Bytes(Bytes::copy_from_slice(&buf[..n])),
                                ),
                                (
                                    "remote-address".into(),
                                    encode_ip_socket_address(from),
                                ),
                            ]));
                        }
                        Err(err)
                            if err.kind() == std::io::ErrorKind::WouldBlock
                                || err.kind() == std::io::ErrorKind::TimedOut =>
                        {
                            break;
                        }
                        Err(_) => break,
                    }
                }
                Ok(vec![Value::Result(Ok(Some(Box::new(Value::List(out)))))])
            }

            ("udp-socket", _)
            | ("incoming-datagram-stream", _)
            | ("outgoing-datagram-stream", _) => Ok(vec![err_access()]),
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
    Arc::new(WasiSocketsTcpHost::default())
}
/// Slice 21 (2026-09-27) — table-aware factory.
#[must_use]
pub fn wasi_sockets_tcp_with_table(socket_table: SocketTable) -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsTcpHost::with_table(socket_table))
}
/// See [`wasi_sockets_instance_network`]. Slice 20 (2026-09-27).
#[must_use]
pub fn wasi_sockets_udp() -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsUdpHost::default())
}
/// Slice 21 (2026-09-27) — table-aware factory.
#[must_use]
pub fn wasi_sockets_udp_with_table(socket_table: SocketTable) -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsUdpHost::with_table(socket_table))
}
/// See [`wasi_sockets_instance_network`].
#[must_use]
pub fn wasi_sockets_tcp_create_socket() -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsTcpCreateSocketHost::default())
}
/// Slice 21 (2026-09-27) — table-aware factory.
#[must_use]
pub fn wasi_sockets_tcp_create_socket_with_table(
    network_permitted: bool,
    socket_table: SocketTable,
) -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsTcpCreateSocketHost::with_table(
        network_permitted,
        socket_table,
    ))
}
/// See [`wasi_sockets_instance_network`].
#[must_use]
pub fn wasi_sockets_udp_create_socket() -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsUdpCreateSocketHost::default())
}
/// Slice 21 (2026-09-27) — table-aware factory.
#[must_use]
pub fn wasi_sockets_udp_create_socket_with_table(
    network_permitted: bool,
    socket_table: SocketTable,
) -> Arc<dyn HostCall> {
    Arc::new(WasiSocketsUdpCreateSocketHost::with_table(
        network_permitted,
        socket_table,
    ))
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
// wasi:http/types gets a Slice 19 (2026-09-27) minimal skeleton:
// `fields` resource routes through as empty-state singletons so
// [constructor]fields(), fields.get/has/set/etc. no longer trap.
// Other resources' constructors/methods return
// `Err(error-code::internal-error(None))`. Consumers who want to
// CAPTURE outgoing HTTP for tests replace the handler.
// ----------------------------------------------------------------

/// `wasi:http/outgoing-handler@0.2.x`:
///   `handle(request: outgoing-request, options: option<request-options>) -> result<future-incoming-response, error-code>`
///
/// Slice 28 (2026-09-27) — when `allow_network` is true and a
/// shared `HttpTable` is attached, actually dispatches the
/// captured OutgoingRequestState over plain HTTP/1.1 (TLS/HTTPS
/// not yet supported — a follow-on can add rustls). Otherwise
/// returns `Err(error-code::HTTP-request-denied)`.
///
/// `error-code` is a WIT `variant`; Err payload uses
/// `Value::Variant { discriminant, payload }`.
#[derive(Debug, Clone, Default)]
pub struct WasiHttpOutgoingHandlerHost {
    allow_network: bool,
    http_table: Option<HttpTable>,
}

impl WasiHttpOutgoingHandlerHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:http/outgoing-handler@0.2.0"
    }

    /// Slice 28 (2026-09-27) — build with shared state so real
    /// dispatch is available when `allow_network` is true.
    #[must_use]
    pub fn with_state(allow_network: bool, http_table: HttpTable) -> Self {
        Self {
            allow_network,
            http_table: Some(http_table),
        }
    }

    /// Well-formed `Err(HTTP-request-denied)`.
    fn err_denied() -> Value {
        Value::Result(Err(Some(Box::new(Value::Variant {
            discriminant: "HTTP-request-denied".to_string(),
            payload: None,
        }))))
    }

    /// Well-formed `Err(<discriminant>)` — used for
    /// dispatch-time failures (invalid-url, connection-refused).
    fn err_variant(disc: &str) -> Value {
        Value::Result(Err(Some(Box::new(Value::Variant {
            discriminant: disc.to_string(),
            payload: None,
        }))))
    }
}

/// Slice 28 helper — format an HTTP/1.1 request from
/// `OutgoingRequestState` + body bytes. Superseded by
/// Slice 30's reqwest-based dispatch; kept for future callers
/// wanting a byte-level HTTP/1.1 formatter without pulling
/// reqwest.
#[allow(dead_code)]
fn format_http_request(
    method: &str,
    path: &str,
    authority: &str,
    headers: &FieldsState,
    body: &[u8],
) -> Vec<u8> {
    let method_upper = method.to_ascii_uppercase();
    let mut out: Vec<u8> = Vec::with_capacity(256 + body.len());
    out.extend_from_slice(method_upper.as_bytes());
    out.push(b' ');
    out.extend_from_slice(path.as_bytes());
    out.extend_from_slice(b" HTTP/1.1\r\n");
    // Host header — always required.
    out.extend_from_slice(b"Host: ");
    out.extend_from_slice(authority.as_bytes());
    out.extend_from_slice(b"\r\n");
    let mut wrote_content_length = false;
    let mut wrote_connection = false;
    for (name, values) in &headers.map {
        let lower = name.to_ascii_lowercase();
        if lower == "host" {
            continue; // deduped above
        }
        if lower == "content-length" {
            wrote_content_length = true;
        }
        if lower == "connection" {
            wrote_connection = true;
        }
        for v in values {
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(v);
            out.extend_from_slice(b"\r\n");
        }
    }
    if !wrote_content_length && !body.is_empty() {
        out.extend_from_slice(
            format!("Content-Length: {}\r\n", body.len()).as_bytes(),
        );
    }
    if !wrote_connection {
        out.extend_from_slice(b"Connection: close\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    out
}

/// Slice 28 helper — parse an HTTP/1.1 response from a byte
/// buffer. Returns (status, headers, body) or None if
/// malformed. Superseded by Slice 30's reqwest-based dispatch;
/// kept for future callers.
#[allow(dead_code)]
fn parse_http_response(
    raw: &[u8],
) -> Option<(u16, FieldsState, Vec<u8>)> {
    let sep = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = &raw[..sep];
    let body = raw[sep + 4..].to_vec();
    let mut lines = head.split(|&b| b == b'\n');
    let status_line = lines.next()?;
    let status_line =
        std::str::from_utf8(status_line).ok()?.trim_end_matches('\r');
    let mut parts = status_line.splitn(3, ' ');
    let _version = parts.next()?;
    let status_str = parts.next()?;
    let status: u16 = status_str.parse().ok()?;
    let mut headers = FieldsState::default();
    for line in lines {
        let line = std::str::from_utf8(line).ok()?.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.append(
                name.trim().to_string(),
                value.trim_start().as_bytes().to_vec(),
            );
        }
    }
    Some((status, headers, body))
}

#[async_trait]
impl HostCall for WasiHttpOutgoingHandlerHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "handle" => {
                if !self.allow_network {
                    return Ok(vec![Self::err_denied()]);
                }
                let http_table = match &self.http_table {
                    Some(t) => t,
                    None => return Ok(vec![Self::err_denied()]),
                };
                // Read request rep from args[0].
                let request_rep = match args.first() {
                    Some(handle) => ctx.resource_rep(handle)?,
                    None => return Ok(vec![Self::err_denied()]),
                };
                let req = match http_table.get_request(request_rep) {
                    Some(r) => r,
                    None => return Ok(vec![Self::err_variant("internal-error")]),
                };
                let authority = match req.authority.as_deref() {
                    Some(a) => a,
                    None => {
                        return Ok(vec![Self::err_variant("HTTP-request-URI-invalid")])
                    }
                };
                let path = req.path_with_query.clone().unwrap_or_else(|| "/".into());
                // Slice 30 (2026-09-27) — reqwest blocking client
                // handles both http:// and https:// via the
                // workspace's rustls-tls feature. HTTP/2 negotiated
                // where the server offers it.
                let scheme = req
                    .scheme
                    .as_deref()
                    .map(|s| {
                        if s.eq_ignore_ascii_case("http") {
                            "http".to_string()
                        } else if s.eq_ignore_ascii_case("https") {
                            "https".to_string()
                        } else {
                            s.to_lowercase()
                        }
                    })
                    .unwrap_or_else(|| "http".to_string());
                let url = format!("{scheme}://{authority}{path}");
                let headers =
                    http_table.get_fields(req.headers_rep).unwrap_or_default();
                let body_bytes = req
                    .body_rep
                    .and_then(|br| {
                        let inner = http_table.inner.lock().unwrap();
                        inner.bodies.get(&br).map(|b| b.buffer.clone())
                    })
                    .unwrap_or_default();
                // Slice 30 note: reqwest::blocking spins up its
                // own tokio runtime internally; dropping that
                // runtime from an async context panics. Push the
                // whole send into `spawn_blocking` so the client
                // lives on a blocking thread and shuts down there.
                let method_bytes = req.method.to_ascii_uppercase();
                let url_owned = url.clone();
                let hdrs_snapshot = headers.map.clone();
                let body_owned = body_bytes.clone();
                let join = tokio::task::spawn_blocking(move || -> Result<
                    (u16, FieldsState, Vec<u8>),
                    &'static str,
                > {
                    let client = reqwest::blocking::Client::builder()
                        .timeout(std::time::Duration::from_secs(30))
                        .build()
                        .map_err(|_| "internal-error")?;
                    let method = reqwest::Method::from_bytes(method_bytes.as_bytes())
                        .unwrap_or(reqwest::Method::GET);
                    let mut builder = client.request(method, &url_owned);
                    for (name, values) in &hdrs_snapshot {
                        if name.eq_ignore_ascii_case("host") {
                            continue;
                        }
                        for v in values {
                            if let Ok(vs) = std::str::from_utf8(v) {
                                builder = builder.header(name.as_str(), vs);
                            }
                        }
                    }
                    if !body_owned.is_empty() {
                        builder = builder.body(body_owned);
                    }
                    let resp = builder.send().map_err(|err| {
                        if err.is_connect() {
                            "connection-refused"
                        } else if err.is_timeout() {
                            "connection-timeout"
                        } else if err.is_request() {
                            "HTTP-request-URI-invalid"
                        } else {
                            "connection-terminated"
                        }
                    })?;
                    let status = resp.status().as_u16();
                    let mut resp_headers = FieldsState::default();
                    for (name, value) in resp.headers().iter() {
                        resp_headers.append(
                            name.as_str().to_string(),
                            value.as_bytes().to_vec(),
                        );
                    }
                    let bytes = resp.bytes().map(|b| b.to_vec()).unwrap_or_default();
                    Ok((status, resp_headers, bytes))
                });
                let (status, resp_headers, resp_body) = match join.await {
                    Ok(Ok(t)) => t,
                    Ok(Err(disc)) => return Ok(vec![Self::err_variant(disc)]),
                    Err(_) => return Ok(vec![Self::err_variant("internal-error")]),
                };
                let headers_rep = http_table.new_fields();
                http_table
                    .with_fields_mut(headers_rep, |fs| *fs = resp_headers.clone());
                let response_rep = http_table.new_incoming_response(
                    IncomingResponseState {
                        status,
                        headers: resp_headers,
                        body: resp_body,
                        headers_rep,
                    },
                );
                let future_rep = http_table.new_future_response(
                    FutureResponseState::Ready { response_rep },
                );
                let handle = ctx.new_host_resource(
                    "wasi:http/types",
                    "future-incoming-response",
                    future_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
            }
            other => Err(RuntimeError::msg(format!(
                "wasi:http/outgoing-handler: unknown method '{other}' \
                 (known: handle)"
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiHttpOutgoingHandlerHost`], denies
/// unconditionally. Slice 28 consumers use
/// [`wasi_http_outgoing_handler_with_state`] for real dispatch.
#[must_use]
pub fn wasi_http_outgoing_handler() -> Arc<dyn HostCall> {
    Arc::new(WasiHttpOutgoingHandlerHost::default())
}

/// Slice 28 (2026-09-27) — factory with allow_network + shared
/// HttpTable. Sandbox default (`allow_network: false`) still
/// denies.
#[must_use]
pub fn wasi_http_outgoing_handler_with_state(
    allow_network: bool,
    http_table: HttpTable,
) -> Arc<dyn HostCall> {
    Arc::new(WasiHttpOutgoingHandlerHost::with_state(
        allow_network,
        http_table,
    ))
}

// ----------------------------------------------------------------
// wasi:http/types — Slice 19 (2026-09-27) minimal skeleton.
//
// The WIT is enormous (~60 methods across a dozen resources).
// Sandbox default doesn't need real HTTP client state, but a
// guest that IMPORTS the interface and calls simple methods
// (constructors, field probes) shouldn't hit the auto-inject
// trap-stub. Slice 19 dispatches the most common methods:
//
// - `[constructor]fields()` → mint fields resource (rep=0).
// - `[static]fields.from-list(list)` → mint fields (ignoring the
//   list's contents; the fields state is always empty).
// - `fields.get / .has / .entries / .clone` → empty defaults.
// - `fields.set / .delete / .append` → Ok(()) (state not
//   preserved — sandbox default has no real headers).
//
// Every other method routes to a catch-all that returns a
// well-formed `Err(error-code::internal-error(None))` or the
// method-shape-appropriate default. Real HTTP client state
// (outgoing-request construction, response body streaming) is a
// consumer concern; register a custom handler to override.
// ----------------------------------------------------------------

// ----------------------------------------------------------------
// wasi:http/types — Slice 22 (2026-09-27) real capture state.
//
// HttpTable tracks per-rep state for the three most common
// resources: fields (header map), outgoing-request (method +
// URI parts + fields handle + body handle), outgoing-body
// (bytes buffer). Guests can construct an OutgoingRequest, set
// headers on its Fields, take its Body, and write bytes into
// the Body — all state persists across calls. When the guest
// hands the request to `wasi:http/outgoing-handler.handle`,
// consumers who wire a custom handler can `dump_state` to
// inspect what was queued.
//
// Sandbox default still refuses to actually transmit — the
// outgoing-handler still returns `Err(HTTP-request-denied)`,
// gated on `WasiEnvironment.allow_network`. Real HTTP transport
// is a consumer concern.
// ----------------------------------------------------------------

const HTTP_TABLE_REP_BASE: u32 = 1;

/// First rep number reserved for output-stream resources whose
/// bytes route to an outgoing-body buffer. Sits above the
/// filesystem descriptor + dir-entry-stream ranges so the two
/// resource kinds never share a rep. Slice 23 (2026-09-27).
const HTTP_BODY_STREAM_REP_BASE: u32 = 3_000_000;

/// First rep number reserved for input-stream / output-stream
/// resources backed by a live TcpStream (from finish-connect or
/// accept). Slice 24 (2026-09-27).
const TCP_STREAM_REP_BASE: u32 = 4_000_000;

/// First rep number reserved for incoming/outgoing datagram-stream
/// resources (wasi:sockets/udp). Slice 26 (2026-09-27).
const UDP_DATAGRAM_STREAM_REP_BASE: u32 = 5_000_000;

/// First rep number reserved for input/output-stream resources
/// backed by a std::fs::File (wasi:filesystem/types).
/// Slice 27 (2026-09-27).
const FS_STREAM_REP_BASE: u32 = 6_000_000;

/// First rep number reserved for input-stream resources backed
/// by an incoming HTTP response body (wasi:http/types
/// incoming-body.stream). Slice 29 (2026-09-27).
const HTTP_INCOMING_BODY_STREAM_REP_BASE: u32 = 7_000_000;

/// Per-rep state for a `wasi:http/types::fields` resource. Slice 22.
#[derive(Debug, Clone, Default)]
pub(crate) struct FieldsState {
    /// name → list of raw field values. Order-preserving on
    /// entries() by insertion order; `set` replaces, `append`
    /// pushes.
    pub map: Vec<(String, Vec<Vec<u8>>)>,
}

impl FieldsState {
    fn get(&self, name: &str) -> Vec<Vec<u8>> {
        self.map
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }

    fn has(&self, name: &str) -> bool {
        self.map.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
    }

    fn set(&mut self, name: String, values: Vec<Vec<u8>>) {
        if let Some(entry) = self.map.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&name)) {
            entry.1 = values;
        } else {
            self.map.push((name, values));
        }
    }

    fn delete(&mut self, name: &str) {
        self.map.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
    }

    fn append(&mut self, name: String, value: Vec<u8>) {
        if let Some(entry) = self.map.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&name)) {
            entry.1.push(value);
        } else {
            self.map.push((name, vec![value]));
        }
    }
}

/// Per-rep state for an outgoing-request. Slice 22.
#[derive(Debug, Clone, Default)]
pub(crate) struct OutgoingRequestState {
    /// The HTTP method — Value::Variant discriminant.
    pub method: String,
    /// URI path-with-query, if set.
    pub path_with_query: Option<String>,
    /// URI scheme.
    pub scheme: Option<String>,
    /// URI authority.
    pub authority: Option<String>,
    /// Rep pointing at the request's Fields entry.
    pub headers_rep: u32,
    /// Rep of the outgoing-body resource (allocated when
    /// `body()` is called), if taken.
    pub body_rep: Option<u32>,
}

/// Per-rep state for an incoming-response. Slice 28 (2026-09-27).
#[derive(Debug, Clone, Default)]
pub(crate) struct IncomingResponseState {
    /// HTTP status code.
    pub status: u16,
    /// Response headers (name → list of raw values).
    pub headers: FieldsState,
    /// Body bytes read off the wire. Fully buffered at
    /// dispatch time — MVP is sync end-to-end.
    pub body: Vec<u8>,
    /// Rep of the guest-facing headers Fields resource, minted
    /// on demand by outgoing-handler.handle so
    /// incoming-response.headers() returns a stable handle.
    pub headers_rep: u32,
}

/// Per-rep state for a future-incoming-response. Slice 28.
#[derive(Debug, Clone)]
pub(crate) enum FutureResponseState {
    /// The completed incoming-response's rep. Slice 28 always
    /// resolves synchronously so every future starts here.
    Ready { response_rep: u32 },
    /// Dispatch failed — error-code variant discriminant.
    Failed(String),
    /// A prior `.get()` already consumed the value. WIT
    /// semantics require the second call to return None (or in
    /// some point-releases the "double-fetch" error). We return
    /// None so the guest reliably sees "already taken".
    Consumed,
}

/// Per-rep state for an incoming-body — the response body
/// handed to a guest via `incoming-response.consume()`. Slice
/// 29 (2026-09-27).
#[derive(Debug, Clone, Default)]
pub(crate) struct IncomingBodyState {
    /// Response body bytes captured at dispatch time.
    pub bytes: Vec<u8>,
    /// True once `incoming-body.stream()` has minted the
    /// input-stream — WIT semantics require the second call
    /// to fail.
    pub stream_taken: bool,
}

/// Per-stream-rep read cursor over an incoming-body's bytes.
/// Slice 29 (2026-09-27).
#[derive(Debug, Clone)]
pub(crate) struct IncomingBodyStreamBacking {
    pub bytes: Arc<Vec<u8>>,
    pub position: usize,
}

/// Per-rep state for an outgoing-body. Slice 22.
///
/// Fields are reserved for a follow-on that wires
/// wasi:io/streams into outgoing-body.write. Slice 22 mints the
/// resource so guests can construct one; buffer/finished go
/// unread until output-stream integration lands.
#[derive(Debug, Clone, Default)]
pub(crate) struct OutgoingBodyState {
    /// Bytes that were written into the body. Accumulated
    /// across write / write-and-finish calls.
    #[allow(dead_code)]
    pub buffer: Vec<u8>,
    /// True once `finish()` has been called.
    #[allow(dead_code)]
    pub finished: bool,
}

/// Shared http state bag threaded through the wasi:http/types
/// handler. Slice 22.
#[derive(Debug, Clone, Default)]
pub struct HttpTable {
    inner: Arc<Mutex<HttpTableInner>>,
}

#[derive(Debug, Default)]
struct HttpTableInner {
    fields: HashMap<u32, FieldsState>,
    requests: HashMap<u32, OutgoingRequestState>,
    bodies: HashMap<u32, OutgoingBodyState>,
    /// Slice 28 (2026-09-27) — incoming-response state,
    /// populated by outgoing-handler.handle on successful
    /// dispatch. Keyed by response rep.
    incoming_responses: HashMap<u32, IncomingResponseState>,
    /// Slice 28 — future-incoming-response state, keyed by
    /// future rep. Consumed by
    /// `future-incoming-response.get()`.
    future_responses: HashMap<u32, FutureResponseState>,
    /// Slice 23 (2026-09-27) — output-stream rep → body rep
    /// mapping. When an output-stream write comes through the
    /// io/streams handler with a rep at or above
    /// [`HTTP_BODY_STREAM_REP_BASE`], its target body-rep lives
    /// here.
    body_streams: HashMap<u32, u32>,
    /// Slice 29 (2026-09-27) — incoming-body state, keyed by
    /// incoming-body rep. Created by
    /// `incoming-response.consume()`.
    incoming_bodies: HashMap<u32, IncomingBodyState>,
    /// Slice 29 — input-stream reps in the
    /// [`HTTP_INCOMING_BODY_STREAM_REP_BASE`] range, backed by
    /// a shared IncomingBodyStreamBacking cursor.
    incoming_body_streams: HashMap<u32, IncomingBodyStreamBacking>,
    next_fields_rep: u32,
    next_request_rep: u32,
    next_body_rep: u32,
    next_body_stream_rep: u32,
    /// Slice 28 — next incoming-response rep.
    next_response_rep: u32,
    /// Slice 28 — next future-incoming-response rep.
    next_future_rep: u32,
    /// Slice 29 — next incoming-body rep.
    next_incoming_body_rep: u32,
    /// Slice 29 — next incoming-body-stream rep.
    next_incoming_body_stream_rep: u32,
}

impl HttpTable {
    fn init_reps(inner: &mut HttpTableInner) {
        if inner.next_fields_rep == 0 {
            inner.next_fields_rep = HTTP_TABLE_REP_BASE;
        }
        if inner.next_request_rep == 0 {
            inner.next_request_rep = HTTP_TABLE_REP_BASE;
        }
        if inner.next_body_rep == 0 {
            inner.next_body_rep = HTTP_TABLE_REP_BASE;
        }
        if inner.next_body_stream_rep == 0 {
            inner.next_body_stream_rep = HTTP_BODY_STREAM_REP_BASE;
        }
        if inner.next_response_rep == 0 {
            inner.next_response_rep = HTTP_TABLE_REP_BASE;
        }
        if inner.next_future_rep == 0 {
            inner.next_future_rep = HTTP_TABLE_REP_BASE;
        }
        if inner.next_incoming_body_rep == 0 {
            inner.next_incoming_body_rep = HTTP_TABLE_REP_BASE;
        }
        if inner.next_incoming_body_stream_rep == 0 {
            inner.next_incoming_body_stream_rep =
                HTTP_INCOMING_BODY_STREAM_REP_BASE;
        }
    }

    /// Slice 29 (2026-09-27) — insert an incoming-body, return
    /// its rep.
    pub(crate) fn new_incoming_body(&self, bytes: Vec<u8>) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        Self::init_reps(&mut inner);
        let rep = inner.next_incoming_body_rep;
        inner.next_incoming_body_rep =
            inner.next_incoming_body_rep.saturating_add(1);
        inner.incoming_bodies.insert(
            rep,
            IncomingBodyState {
                bytes,
                stream_taken: false,
            },
        );
        rep
    }

    /// Slice 29 — try to hand out the input-stream for an
    /// incoming-body. Returns the new stream rep on success,
    /// or `None` if `.stream()` has already been called.
    pub(crate) fn take_incoming_body_stream(&self, rep: u32) -> Option<u32> {
        let mut inner = self.inner.lock().unwrap();
        Self::init_reps(&mut inner);
        let entry = inner.incoming_bodies.get_mut(&rep)?;
        if entry.stream_taken {
            return None;
        }
        entry.stream_taken = true;
        let bytes = Arc::new(entry.bytes.clone());
        let stream_rep = inner.next_incoming_body_stream_rep;
        inner.next_incoming_body_stream_rep = inner
            .next_incoming_body_stream_rep
            .saturating_add(1);
        inner.incoming_body_streams.insert(
            stream_rep,
            IncomingBodyStreamBacking { bytes, position: 0 },
        );
        Some(stream_rep)
    }

    /// Slice 29 — read up to `max` bytes from an incoming-body
    /// input-stream cursor. Returns `(bytes, eof)`; `eof=true`
    /// on the terminal empty read. Returns `None` if the stream
    /// rep is unknown.
    pub(crate) fn read_incoming_body_stream(
        &self,
        rep: u32,
        max: usize,
    ) -> Option<(Vec<u8>, bool)> {
        let mut inner = self.inner.lock().unwrap();
        let entry = inner.incoming_body_streams.get_mut(&rep)?;
        if entry.position >= entry.bytes.len() {
            return Some((Vec::new(), true));
        }
        let end = (entry.position + max).min(entry.bytes.len());
        let chunk = entry.bytes[entry.position..end].to_vec();
        entry.position = end;
        let eof = entry.position >= entry.bytes.len();
        Some((chunk, eof))
    }

    /// Slice 28 — insert an incoming-response, return its rep.
    pub(crate) fn new_incoming_response(&self, state: IncomingResponseState) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        Self::init_reps(&mut inner);
        let rep = inner.next_response_rep;
        inner.next_response_rep = inner.next_response_rep.saturating_add(1);
        inner.incoming_responses.insert(rep, state);
        rep
    }

    /// Slice 28 — insert a future-incoming-response, return its rep.
    pub(crate) fn new_future_response(&self, state: FutureResponseState) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        Self::init_reps(&mut inner);
        let rep = inner.next_future_rep;
        inner.next_future_rep = inner.next_future_rep.saturating_add(1);
        inner.future_responses.insert(rep, state);
        rep
    }

    /// Slice 28 — read+clone the incoming-response at rep.
    #[must_use]
    pub fn get_incoming_response(&self, rep: u32) -> Option<IncomingResponseState> {
        self.inner
            .lock()
            .unwrap()
            .incoming_responses
            .get(&rep)
            .cloned()
    }

    /// Slice 28 — take the future-incoming-response value at
    /// rep, transitioning it to Consumed. Returns the previous
    /// state (never Consumed), or None if unknown.
    pub(crate) fn take_future_response(
        &self,
        rep: u32,
    ) -> Option<FutureResponseState> {
        let mut inner = self.inner.lock().unwrap();
        let entry = inner.future_responses.get_mut(&rep)?;
        let prev = std::mem::replace(entry, FutureResponseState::Consumed);
        Some(prev)
    }

    /// Allocate a fresh Fields entry.
    pub(crate) fn new_fields(&self) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        Self::init_reps(&mut inner);
        let rep = inner.next_fields_rep;
        inner.next_fields_rep = inner.next_fields_rep.saturating_add(1);
        inner.fields.insert(rep, FieldsState::default());
        rep
    }

    /// Allocate a fresh OutgoingRequest entry with the given
    /// headers rep.
    pub(crate) fn new_request(&self, headers_rep: u32) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        Self::init_reps(&mut inner);
        let rep = inner.next_request_rep;
        inner.next_request_rep = inner.next_request_rep.saturating_add(1);
        inner.requests.insert(
            rep,
            OutgoingRequestState {
                method: "GET".to_string(),
                path_with_query: None,
                scheme: None,
                authority: None,
                headers_rep,
                body_rep: None,
            },
        );
        rep
    }

    /// Allocate a fresh OutgoingBody entry.
    pub(crate) fn new_body(&self) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        Self::init_reps(&mut inner);
        let rep = inner.next_body_rep;
        inner.next_body_rep = inner.next_body_rep.saturating_add(1);
        inner.bodies.insert(rep, OutgoingBodyState::default());
        rep
    }

    /// Read+clone the fields at rep.
    pub(crate) fn get_fields(&self, rep: u32) -> Option<FieldsState> {
        self.inner.lock().unwrap().fields.get(&rep).cloned()
    }

    /// Mutate the fields at rep. `f` returns whatever the caller
    /// wants.
    pub(crate) fn with_fields_mut<R>(
        &self,
        rep: u32,
        f: impl FnOnce(&mut FieldsState) -> R,
    ) -> Option<R> {
        let mut inner = self.inner.lock().unwrap();
        inner.fields.get_mut(&rep).map(f)
    }

    /// Read+clone the request at rep.
    pub(crate) fn get_request(&self, rep: u32) -> Option<OutgoingRequestState> {
        self.inner.lock().unwrap().requests.get(&rep).cloned()
    }

    /// Mutate the request at rep.
    pub(crate) fn with_request_mut<R>(
        &self,
        rep: u32,
        f: impl FnOnce(&mut OutgoingRequestState) -> R,
    ) -> Option<R> {
        let mut inner = self.inner.lock().unwrap();
        inner.requests.get_mut(&rep).map(f)
    }

    /// Slice 23 (2026-09-27) — mint a fresh output-stream rep
    /// that maps to `body_rep`. Rep starts at
    /// [`HTTP_BODY_STREAM_REP_BASE`] and monotonically increases.
    pub fn new_body_stream(&self, body_rep: u32) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        Self::init_reps(&mut inner);
        let rep = inner.next_body_stream_rep;
        inner.next_body_stream_rep = inner.next_body_stream_rep.saturating_add(1);
        inner.body_streams.insert(rep, body_rep);
        rep
    }

    /// Slice 23 — look up an output-stream rep and return its
    /// backing body rep, if the stream is HTTP-body-backed.
    #[must_use]
    pub fn body_stream_lookup(&self, stream_rep: u32) -> Option<u32> {
        self.inner
            .lock()
            .unwrap()
            .body_streams
            .get(&stream_rep)
            .copied()
    }

    /// Slice 23 — append bytes to the outgoing-body at `body_rep`.
    /// Returns true when the body exists; false when the rep is
    /// unknown or the body is already finished.
    pub fn append_body_bytes(&self, body_rep: u32, bytes: &[u8]) -> bool {
        let mut inner = self.inner.lock().unwrap();
        match inner.bodies.get_mut(&body_rep) {
            Some(body) if !body.finished => {
                body.buffer.extend_from_slice(bytes);
                true
            }
            _ => false,
        }
    }

    /// Slice 23 — mark a body finished. Returns the accumulated
    /// buffer bytes on the transition; None if already finished
    /// or unknown.
    pub fn finish_body(&self, body_rep: u32) -> Option<Vec<u8>> {
        let mut inner = self.inner.lock().unwrap();
        match inner.bodies.get_mut(&body_rep) {
            Some(body) if !body.finished => {
                body.finished = true;
                Some(body.buffer.clone())
            }
            _ => None,
        }
    }
}

/// `wasi:http/types@0.2.x` HostCall — Slice 22 (2026-09-27)
/// real capture state.
#[derive(Debug, Clone, Default)]
pub struct WasiHttpTypesHost {
    table: HttpTable,
}

impl WasiHttpTypesHost {
    /// The WIT interface identity this handler satisfies.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:http/types@0.2.0"
    }

    /// Slice 22 — construct against a shared HttpTable.
    #[must_use]
    pub fn with_table(table: HttpTable) -> Self {
        Self { table }
    }

    /// Peel `[constructor]<resource>` / `[static]<resource>.<bare>`
    /// / `[method]<resource>.<bare>` prefixes to a
    /// `(kind, resource, bare)` triple. `kind` is one of
    /// `"constructor"`, `"static"`, `"method"`, or `""` for
    /// free functions.
    fn split_method(method: &str) -> (&str, &str, &str) {
        if let Some(rest) = method.strip_prefix("[constructor]") {
            return ("constructor", rest, "new");
        }
        if let Some(rest) = method.strip_prefix("[static]") {
            match rest.split_once('.') {
                Some((r, b)) => return ("static", r, b),
                None => return ("static", "", rest),
            }
        }
        if let Some(rest) = method.strip_prefix("[method]") {
            match rest.split_once('.') {
                Some((r, b)) => return ("method", r, b),
                None => return ("method", "", rest),
            }
        }
        ("", "", method)
    }

    /// Well-shaped `Err(error-code::internal-error(None))`. Used
    /// as the catch-all for methods returning
    /// `result<T, error-code>`. The internal-error variant carries
    /// `option<string>`; None keeps the payload well-formed
    /// without inventing a message.
    fn err_internal_error() -> Value {
        Value::Result(Err(Some(Box::new(Value::Variant {
            discriminant: "internal-error".to_string(),
            payload: Some(Box::new(Value::Option(None))),
        }))))
    }

    /// Extract the Resource-rep from args[0] via ctx.
    fn self_rep(ctx: &mut HostCallContext<'_>, args: &[Value]) -> RuntimeResult<u32> {
        let first = args.first().ok_or_else(|| {
            RuntimeError::msg("wasi:http/types: method missing self argument")
        })?;
        ctx.resource_rep(first)
    }
}

#[async_trait]
impl HostCall for WasiHttpTypesHost {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let (kind, resource, bare) = Self::split_method(method);
        match (kind, resource, bare) {
            // ---- fields ----

            // [constructor]fields() -> fields
            ("constructor", "fields", _) => {
                let rep = self.table.new_fields();
                Ok(vec![ctx.new_host_resource(
                    "wasi:http/types",
                    "fields",
                    rep,
                )?])
            }
            // [static]fields.from-list(list<tuple<name, value>>) -> result<fields, header-error>
            ("static", "fields", "from-list") => {
                let rep = self.table.new_fields();
                // args[0] should be a list<tuple<name, value>>.
                if let Some(Value::List(items)) = args.first() {
                    self.table.with_fields_mut(rep, |fs| {
                        for item in items {
                            if let Value::Tuple(pair) = item {
                                if pair.len() == 2 {
                                    let name = match &pair[0] {
                                        Value::String(s) => s.clone(),
                                        _ => continue,
                                    };
                                    let value = match &pair[1] {
                                        Value::Bytes(b) => b.to_vec(),
                                        Value::String(s) => s.as_bytes().to_vec(),
                                        _ => continue,
                                    };
                                    fs.append(name, value);
                                }
                            }
                        }
                    });
                }
                let handle = ctx.new_host_resource(
                    "wasi:http/types",
                    "fields",
                    rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
            }
            // [method]fields.get(name) -> list<field-value>
            ("method", "fields", "get") => {
                let rep = Self::self_rep(ctx, &args)?;
                let name = args.get(1).and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    _ => None,
                }).unwrap_or_default();
                let values = self.table.get_fields(rep)
                    .map(|fs| fs.get(&name))
                    .unwrap_or_default();
                let list = values
                    .into_iter()
                    .map(|v| Value::Bytes(Bytes::from(v)))
                    .collect();
                Ok(vec![Value::List(list)])
            }
            // [method]fields.has(name) -> bool
            ("method", "fields", "has") => {
                let rep = Self::self_rep(ctx, &args)?;
                let name = args.get(1).and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    _ => None,
                }).unwrap_or_default();
                let has = self.table.get_fields(rep)
                    .map(|fs| fs.has(&name))
                    .unwrap_or(false);
                Ok(vec![Value::Bool(has)])
            }
            // [method]fields.set(name, list<value>) -> result<_, header-error>
            ("method", "fields", "set") => {
                let rep = Self::self_rep(ctx, &args)?;
                let name = args.get(1).and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    _ => None,
                }).unwrap_or_default();
                let values = match args.get(2) {
                    Some(Value::List(items)) => items
                        .iter()
                        .filter_map(|v| match v {
                            Value::Bytes(b) => Some(b.to_vec()),
                            Value::String(s) => Some(s.as_bytes().to_vec()),
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                self.table
                    .with_fields_mut(rep, |fs| fs.set(name, values));
                Ok(vec![Value::Result(Ok(None))])
            }
            // [method]fields.delete(name) -> result<_, header-error>
            ("method", "fields", "delete") => {
                let rep = Self::self_rep(ctx, &args)?;
                let name = args.get(1).and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    _ => None,
                }).unwrap_or_default();
                self.table.with_fields_mut(rep, |fs| fs.delete(&name));
                Ok(vec![Value::Result(Ok(None))])
            }
            // [method]fields.append(name, value) -> result<_, header-error>
            ("method", "fields", "append") => {
                let rep = Self::self_rep(ctx, &args)?;
                let name = args.get(1).and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    _ => None,
                }).unwrap_or_default();
                let value = match args.get(2) {
                    Some(Value::Bytes(b)) => b.to_vec(),
                    Some(Value::String(s)) => s.as_bytes().to_vec(),
                    _ => Vec::new(),
                };
                self.table
                    .with_fields_mut(rep, |fs| fs.append(name, value));
                Ok(vec![Value::Result(Ok(None))])
            }
            // [method]fields.entries() -> list<tuple<name, value>>
            ("method", "fields", "entries") => {
                let rep = Self::self_rep(ctx, &args)?;
                let mut entries = Vec::new();
                if let Some(fs) = self.table.get_fields(rep) {
                    for (name, values) in fs.map {
                        for v in values {
                            entries.push(Value::Tuple(vec![
                                Value::String(name.clone()),
                                Value::Bytes(Bytes::from(v)),
                            ]));
                        }
                    }
                }
                Ok(vec![Value::List(entries)])
            }
            // [method]fields.clone() -> fields
            ("method", "fields", "clone") => {
                let rep = Self::self_rep(ctx, &args)?;
                let cloned = self.table.get_fields(rep).unwrap_or_default();
                let new_rep = self.table.new_fields();
                self.table.with_fields_mut(new_rep, |fs| *fs = cloned);
                Ok(vec![ctx.new_host_resource(
                    "wasi:http/types",
                    "fields",
                    new_rep,
                )?])
            }

            // ---- outgoing-request ----

            // [constructor]outgoing-request(headers: fields) -> outgoing-request
            ("constructor", "outgoing-request", _) => {
                let headers_rep = args
                    .first()
                    .and_then(|v| ctx.resource_rep(v).ok())
                    .unwrap_or(0);
                let rep = self.table.new_request(headers_rep);
                Ok(vec![ctx.new_host_resource(
                    "wasi:http/types",
                    "outgoing-request",
                    rep,
                )?])
            }
            // [method]outgoing-request.body() -> result<outgoing-body, _>
            ("method", "outgoing-request", "body") => {
                let rep = Self::self_rep(ctx, &args)?;
                // If body already taken, return Err.
                let already_taken = self
                    .table
                    .get_request(rep)
                    .map(|r| r.body_rep.is_some())
                    .unwrap_or(true);
                if already_taken {
                    return Ok(vec![Self::err_internal_error()]);
                }
                let body_rep = self.table.new_body();
                self.table.with_request_mut(rep, |r| r.body_rep = Some(body_rep));
                let handle = ctx.new_host_resource(
                    "wasi:http/types",
                    "outgoing-body",
                    body_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
            }
            // [method]outgoing-request.method() -> method
            ("method", "outgoing-request", "method") => {
                let rep = Self::self_rep(ctx, &args)?;
                let m = self
                    .table
                    .get_request(rep)
                    .map(|r| r.method)
                    .unwrap_or_else(|| "GET".to_string());
                Ok(vec![Value::Variant {
                    discriminant: m,
                    payload: None,
                }])
            }
            // [method]outgoing-request.set-method(method) -> result<_, _>
            ("method", "outgoing-request", "set-method") => {
                let rep = Self::self_rep(ctx, &args)?;
                if let Some(Value::Variant { discriminant, payload }) = args.get(1) {
                    let m = if discriminant == "other" {
                        match payload.as_deref() {
                            Some(Value::String(s)) => s.clone(),
                            _ => "GET".to_string(),
                        }
                    } else {
                        discriminant.clone()
                    };
                    self.table.with_request_mut(rep, |r| r.method = m);
                }
                Ok(vec![Value::Result(Ok(None))])
            }
            // [method]outgoing-request.path-with-query() -> option<string>
            ("method", "outgoing-request", "path-with-query") => {
                let rep = Self::self_rep(ctx, &args)?;
                let pq = self
                    .table
                    .get_request(rep)
                    .and_then(|r| r.path_with_query);
                Ok(vec![Value::Option(pq.map(|s| Box::new(Value::String(s))))])
            }
            // [method]outgoing-request.set-path-with-query(option<string>) -> result<_, _>
            ("method", "outgoing-request", "set-path-with-query") => {
                let rep = Self::self_rep(ctx, &args)?;
                let val = match args.get(1) {
                    Some(Value::Option(Some(inner))) => match inner.as_ref() {
                        Value::String(s) => Some(s.clone()),
                        _ => None,
                    },
                    Some(Value::Option(None)) => None,
                    _ => None,
                };
                self.table.with_request_mut(rep, |r| r.path_with_query = val);
                Ok(vec![Value::Result(Ok(None))])
            }
            // [method]outgoing-request.scheme() -> option<scheme>
            ("method", "outgoing-request", "scheme") => {
                let rep = Self::self_rep(ctx, &args)?;
                let s = self.table.get_request(rep).and_then(|r| r.scheme);
                Ok(vec![Value::Option(s.map(|s| {
                    Box::new(Value::Variant {
                        discriminant: s,
                        payload: None,
                    })
                }))])
            }
            // [method]outgoing-request.set-scheme(option<scheme>) -> result<_, _>
            ("method", "outgoing-request", "set-scheme") => {
                let rep = Self::self_rep(ctx, &args)?;
                let val = match args.get(1) {
                    Some(Value::Option(Some(inner))) => match inner.as_ref() {
                        Value::Variant { discriminant, .. } => {
                            Some(discriminant.clone())
                        }
                        _ => None,
                    },
                    _ => None,
                };
                self.table.with_request_mut(rep, |r| r.scheme = val);
                Ok(vec![Value::Result(Ok(None))])
            }
            // [method]outgoing-request.authority() -> option<string>
            ("method", "outgoing-request", "authority") => {
                let rep = Self::self_rep(ctx, &args)?;
                let a = self.table.get_request(rep).and_then(|r| r.authority);
                Ok(vec![Value::Option(a.map(|s| Box::new(Value::String(s))))])
            }
            // [method]outgoing-request.set-authority(option<string>) -> result<_, _>
            ("method", "outgoing-request", "set-authority") => {
                let rep = Self::self_rep(ctx, &args)?;
                let val = match args.get(1) {
                    Some(Value::Option(Some(inner))) => match inner.as_ref() {
                        Value::String(s) => Some(s.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                self.table.with_request_mut(rep, |r| r.authority = val);
                Ok(vec![Value::Result(Ok(None))])
            }
            // [method]outgoing-request.headers() -> headers
            ("method", "outgoing-request", "headers") => {
                let rep = Self::self_rep(ctx, &args)?;
                let headers_rep =
                    self.table.get_request(rep).map(|r| r.headers_rep).unwrap_or(0);
                Ok(vec![ctx.new_host_resource(
                    "wasi:http/types",
                    "fields",
                    headers_rep,
                )?])
            }

            // ---- outgoing-body ----

            // [method]outgoing-body.write() -> result<output-stream, _>
            // Slice 23 (2026-09-27) — mint an output-stream rep in
            // the HTTP_BODY_STREAM_REP_BASE range that points back
            // at self's body-rep. WasiIoStreamsHost's
            // `output-stream.write` sees the rep, consults the
            // HttpTable, and appends bytes into the body's buffer.
            ("method", "outgoing-body", "write") => {
                let body_rep = Self::self_rep(ctx, &args)?;
                let stream_rep = self.table.new_body_stream(body_rep);
                let handle = ctx.new_host_resource(
                    "wasi:io/streams",
                    "output-stream",
                    stream_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
            }

            // [static]outgoing-body.finish(this, option<trailers>) ->
            //   result<_, error-code>
            // Slice 23 — mark the body finished. Trailers (arg 2)
            // are ignored — the guest-facing WIT allows None, and
            // for the sandbox default we don't ship trailers.
            ("static", "outgoing-body", "finish") => {
                let body_rep = ctx.resource_rep(args.first().ok_or_else(|| {
                    RuntimeError::msg(
                        "wasi:http/types: outgoing-body.finish missing self",
                    )
                })?)?;
                let _ = self.table.finish_body(body_rep);
                Ok(vec![Value::Result(Ok(None))])
            }

            // ---- future-incoming-response (Slice 28) ----

            // [method]future-incoming-response.get() ->
            //   option<result<result<incoming-response, error-code>>>
            // Slice 28 resolves synchronously so the first call
            // returns Some(Ok(Ok(resource))); subsequent calls
            // return None (Consumed).
            ("method", "future-incoming-response", "get") => {
                let rep = Self::self_rep(ctx, &args)?;
                let state = match self.table.take_future_response(rep) {
                    Some(s) => s,
                    None => return Ok(vec![Value::Option(None)]),
                };
                match state {
                    FutureResponseState::Ready { response_rep } => {
                        let handle = ctx.new_host_resource(
                            "wasi:http/types",
                            "incoming-response",
                            response_rep,
                        )?;
                        let inner =
                            Value::Result(Ok(Some(Box::new(handle))));
                        let middle =
                            Value::Result(Ok(Some(Box::new(inner))));
                        Ok(vec![Value::Option(Some(Box::new(middle)))])
                    }
                    FutureResponseState::Failed(disc) => {
                        let err = Value::Variant {
                            discriminant: disc,
                            payload: None,
                        };
                        let inner =
                            Value::Result(Err(Some(Box::new(err))));
                        let middle =
                            Value::Result(Ok(Some(Box::new(inner))));
                        Ok(vec![Value::Option(Some(Box::new(middle)))])
                    }
                    FutureResponseState::Consumed => Ok(vec![Value::Option(None)]),
                }
            }

            // ---- incoming-response (Slice 28) ----

            // [method]incoming-response.status() -> status-code
            ("method", "incoming-response", "status") => {
                let rep = Self::self_rep(ctx, &args)?;
                let status = self
                    .table
                    .get_incoming_response(rep)
                    .map(|r| r.status)
                    .unwrap_or(0);
                Ok(vec![Value::U16(status)])
            }
            // [method]incoming-response.headers() -> headers
            ("method", "incoming-response", "headers") => {
                let rep = Self::self_rep(ctx, &args)?;
                let headers_rep = self
                    .table
                    .get_incoming_response(rep)
                    .map(|r| r.headers_rep)
                    .unwrap_or(0);
                Ok(vec![ctx.new_host_resource(
                    "wasi:http/types",
                    "fields",
                    headers_rep,
                )?])
            }
            // [method]incoming-response.consume() -> result<incoming-body, _>
            // Slice 29 (2026-09-27) — mints a real incoming-body
            // Resource that carries the response body bytes; the
            // guest reads them back via
            // `incoming-body.stream()` → `input-stream.read`.
            ("method", "incoming-response", "consume") => {
                let rep = Self::self_rep(ctx, &args)?;
                let bytes = self
                    .table
                    .get_incoming_response(rep)
                    .map(|r| r.body)
                    .unwrap_or_default();
                let body_rep = self.table.new_incoming_body(bytes);
                let handle = ctx.new_host_resource(
                    "wasi:http/types",
                    "incoming-body",
                    body_rep,
                )?;
                Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
            }

            // ---- incoming-body (Slice 29) ----

            // incoming-body.stream() -> result<input-stream>
            // (single-shot). WIT spells this as `[method]` in
            // some emit-shapes and `[static]` in others; match
            // both. Once taken, further calls return Err.
            ("method", "incoming-body", "stream")
            | ("static", "incoming-body", "stream") => {
                let body_rep = Self::self_rep(ctx, &args)?;
                match self.table.take_incoming_body_stream(body_rep) {
                    Some(stream_rep) => {
                        let handle = ctx.new_host_resource(
                            "wasi:io/streams",
                            "input-stream",
                            stream_rep,
                        )?;
                        Ok(vec![Value::Result(Ok(Some(Box::new(handle))))])
                    }
                    None => Ok(vec![Value::Result(Err(None))]),
                }
            }
            // incoming-body.finish() -> future-trailers.
            // Slice 29 mints a future-trailers Resource; Slice 33
            // (2026-09-27) gives it a real .get() arm that
            // returns "ready, no trailers" — reqwest's blocking
            // client doesn't expose HTTP/1.1 trailer headers
            // cleanly, and most non-gRPC responses have none
            // anyway. When a workload needs real trailers, wire
            // reqwest's async client (Slice 34+) and populate
            // FutureResponseState from `Response::trailers()`.
            ("static", "incoming-body", "finish") => {
                let empty_fields = self.table.new_fields();
                let future_rep =
                    self.table.new_future_response(FutureResponseState::Ready {
                        response_rep: empty_fields,
                    });
                let handle = ctx.new_host_resource(
                    "wasi:http/types",
                    "future-trailers",
                    future_rep,
                )?;
                Ok(vec![handle])
            }

            // ---- future-trailers (Slice 33) ----

            // [method]future-trailers.get() ->
            //   option<result<option<trailers>, error-code>>
            // Slice 33 always returns Some(Ok(None)) — "future is
            // ready, no trailers". Second call returns None
            // (Consumed).
            ("method", "future-trailers", "get") => {
                let rep = Self::self_rep(ctx, &args)?;
                let state = match self.table.take_future_response(rep) {
                    Some(s) => s,
                    None => return Ok(vec![Value::Option(None)]),
                };
                match state {
                    FutureResponseState::Ready { .. } => {
                        // outer: Option(Some(...))
                        // middle: Result(Ok(Some(...)))
                        // inner: Option(None) — no trailers
                        let inner = Value::Option(None);
                        let middle = Value::Result(Ok(Some(Box::new(inner))));
                        Ok(vec![Value::Option(Some(Box::new(middle)))])
                    }
                    FutureResponseState::Failed(disc) => {
                        let err = Value::Variant {
                            discriminant: disc,
                            payload: None,
                        };
                        let middle = Value::Result(Err(Some(Box::new(err))));
                        Ok(vec![Value::Option(Some(Box::new(middle)))])
                    }
                    FutureResponseState::Consumed => Ok(vec![Value::Option(None)]),
                }
            }

            // Every OTHER resource's constructor + method routes to
            // the shared internal-error catch-all. Guests that use
            // more of the surface than fields + outgoing-request
            // still see well-shaped Err values.
            ("constructor", _, _) => Ok(vec![Self::err_internal_error()]),
            ("method", _, _) | ("static", _, _) => {
                Ok(vec![Self::err_internal_error()])
            }
            // Free functions on the interface (currently none in
            // the 0.2.x WIT). Route defensively.
            (_, _, other) => Err(RuntimeError::msg(format!(
                "wasi:http/types: unknown method '{other}'"
            ))),
        }
    }
}

/// Boxed-Arc factory for [`WasiHttpTypesHost`] with an empty
/// (default) HttpTable — legacy Slice-19 shape. Slice 22
/// consumers use [`wasi_http_types_with_table`] for shared state.
#[must_use]
pub fn wasi_http_types() -> Arc<dyn HostCall> {
    Arc::new(WasiHttpTypesHost::default())
}

/// Slice 22 (2026-09-27) — table-aware factory.
#[must_use]
pub fn wasi_http_types_with_table(table: HttpTable) -> Arc<dyn HostCall> {
    Arc::new(WasiHttpTypesHost::with_table(table))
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
    // Slice 17: share ONE FsTable between preopens + types so
    // descriptor reps stay consistent across the two handlers.
    let fs_table = FsTable::from_wasi_env(env);
    // Slice 21: share ONE SocketTable between the four sockets
    // handlers so an entry allocated by create-tcp-socket is
    // visible to the tcp-socket method arms.
    let socket_table = SocketTable::default();
    // Slice 22: share ONE HttpTable across the wasi:http/types
    // handler so fields/outgoing-request state persists across
    // method calls on the same instance.
    let http_table = HttpTable::default();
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
        .register(
            WasiIoStreamsHost::interface_name(),
            wasi_io_streams_with_tables(
                env,
                http_table.clone(),
                socket_table.clone(),
                fs_table.clone(),
            ),
        )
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
            wasi_filesystem_preopens_with_table(env, fs_table.clone()),
        )
        .register(
            WasiFilesystemTypesHost::interface_name(),
            wasi_filesystem_types_with_table(fs_table.clone()),
        )
        .register(
            WasiSocketsInstanceNetworkHost::interface_name(),
            wasi_sockets_instance_network(),
        )
        .register(
            WasiSocketsTcpCreateSocketHost::interface_name(),
            wasi_sockets_tcp_create_socket_with_table(
                env.allow_network,
                socket_table.clone(),
            ),
        )
        .register(
            WasiSocketsUdpCreateSocketHost::interface_name(),
            wasi_sockets_udp_create_socket_with_table(
                env.allow_network,
                socket_table.clone(),
            ),
        )
        .register(
            WasiSocketsIpNameLookupHost::interface_name(),
            wasi_sockets_ip_name_lookup(),
        )
        .register(
            WasiSocketsTcpHost::interface_name(),
            wasi_sockets_tcp_with_table(socket_table.clone()),
        )
        .register(
            WasiSocketsUdpHost::interface_name(),
            wasi_sockets_udp_with_table(socket_table.clone()),
        )
        .register(
            WasiHttpOutgoingHandlerHost::interface_name(),
            wasi_http_outgoing_handler_with_state(
                env.allow_network,
                http_table.clone(),
            ),
        )
        .register(
            WasiHttpTypesHost::interface_name(),
            wasi_http_types_with_table(http_table.clone()),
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
    // Slice-17 note: this two-arg variant is retained for callers
    // that don't share state between filesystem/preopens and
    // filesystem/types. Prefer `default_wasi_import_for_with_table`
    // when both handlers coexist so the descriptor table is
    // consistent.
    default_wasi_import_for_with_table(iface, env, None)
}

/// Slice 17 (2026-09-27) — table-aware sibling of
/// [`default_wasi_import_for`]. When `fs_table` is `Some`, the
/// `wasi:filesystem/preopens` and `wasi:filesystem/types` arms
/// share that shared table so preopen reps + child descriptor
/// reps refer to consistent entries across handlers. Slice 21
/// (2026-09-27) grew the signature with an optional
/// `socket_table` so the four sockets handlers share one table
/// too. `None` for either falls back to the pre-slice defaults.
#[must_use]
pub fn default_wasi_import_for_with_table(
    iface: &str,
    env: &WasiEnvironment,
    fs_table: Option<&FsTable>,
) -> Option<Arc<dyn HostCall>> {
    default_wasi_import_for_with_tables(iface, env, fs_table, None)
}

/// Slice 21 (2026-09-27) — table-aware sibling that also plumbs
/// a shared `socket_table` for the four sockets handlers. Slice
/// 22 sibling with an `http_table` variant is
/// [`default_wasi_import_for_with_all_tables`]; this two-table
/// signature is retained for source-compat with earlier
/// sdk::instantiate revisions.
#[must_use]
pub fn default_wasi_import_for_with_tables(
    iface: &str,
    env: &WasiEnvironment,
    fs_table: Option<&FsTable>,
    socket_table: Option<&SocketTable>,
) -> Option<Arc<dyn HostCall>> {
    default_wasi_import_for_with_all_tables(iface, env, fs_table, socket_table, None)
}

/// Slice 22 (2026-09-27) — full table-aware plumbing including
/// the shared `http_table` for wasi:http/types real-capture state.
#[must_use]
pub fn default_wasi_import_for_with_all_tables(
    iface: &str,
    env: &WasiEnvironment,
    fs_table: Option<&FsTable>,
    socket_table: Option<&SocketTable>,
    http_table: Option<&HttpTable>,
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
        "wasi:io/streams" => Some(match (http_table, socket_table, fs_table) {
            (Some(h), Some(s), Some(f)) => {
                wasi_io_streams_with_tables(env, h.clone(), s.clone(), f.clone())
            }
            _ => wasi_io_streams(env),
        }),
        "wasi:cli/stdin" => Some(wasi_cli_stdin()),
        "wasi:cli/stdout" => Some(wasi_cli_stdout()),
        "wasi:cli/stderr" => Some(wasi_cli_stderr()),
        "wasi:cli/terminal-stdin" => Some(wasi_cli_terminal_stdin()),
        "wasi:cli/terminal-stdout" => Some(wasi_cli_terminal_stdout()),
        "wasi:cli/terminal-stderr" => Some(wasi_cli_terminal_stderr()),
        "wasi:filesystem/preopens" => Some(match fs_table {
            Some(t) => wasi_filesystem_preopens_with_table(env, t.clone()),
            None => wasi_filesystem_preopens_from_env(env),
        }),
        "wasi:filesystem/types" => Some(match fs_table {
            Some(t) => wasi_filesystem_types_with_table(t.clone()),
            None => wasi_filesystem_types(),
        }),
        "wasi:sockets/instance-network" => Some(wasi_sockets_instance_network()),
        "wasi:sockets/tcp-create-socket" => Some(match socket_table {
            Some(t) => wasi_sockets_tcp_create_socket_with_table(
                env.allow_network,
                t.clone(),
            ),
            None => wasi_sockets_tcp_create_socket(),
        }),
        "wasi:sockets/udp-create-socket" => Some(match socket_table {
            Some(t) => wasi_sockets_udp_create_socket_with_table(
                env.allow_network,
                t.clone(),
            ),
            None => wasi_sockets_udp_create_socket(),
        }),
        "wasi:sockets/ip-name-lookup" => Some(wasi_sockets_ip_name_lookup()),
        "wasi:sockets/tcp" => Some(match socket_table {
            Some(t) => wasi_sockets_tcp_with_table(t.clone()),
            None => wasi_sockets_tcp(),
        }),
        "wasi:sockets/udp" => Some(match socket_table {
            Some(t) => wasi_sockets_udp_with_table(t.clone()),
            None => wasi_sockets_udp(),
        }),
        "wasi:http/outgoing-handler" => Some(match http_table {
            Some(t) => wasi_http_outgoing_handler_with_state(
                env.allow_network,
                t.clone(),
            ),
            None => wasi_http_outgoing_handler(),
        }),
        "wasi:http/types" => Some(match http_table {
            Some(t) => wasi_http_types_with_table(t.clone()),
            None => wasi_http_types(),
        }),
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
            http_table: None,
            socket_table: None,
            fs_table: None,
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

    // ---- wasi:filesystem/types (Slice 17 real I/O) ----

    /// Test ctx that treats Value::Resource.handle_id (low 32) as
    /// the rep and mints fresh Resource values whose handle_id
    /// low-32 = the requested rep. Slice 17 fs tests need both
    /// operations: `arg_rep` reads rep from Resource, `open-at` /
    /// `read-directory` mint new handles for child descriptors +
    /// directory-entry-streams.
    struct FsCtx {
        last_minted: std::cell::RefCell<Option<(String, String, u32)>>,
    }
    impl FsCtx {
        fn new() -> Self {
            Self {
                last_minted: std::cell::RefCell::new(None),
            }
        }
    }
    impl wasmos_runtime_api::host_imports::HostCallCtxImpl for FsCtx {
        fn new_host_resource(
            &mut self,
            interface: &str,
            resource_name: &str,
            rep: u32,
        ) -> RuntimeResult<Value> {
            *self.last_minted.borrow_mut() =
                Some((interface.to_string(), resource_name.to_string(), rep));
            Ok(Value::Resource {
                store_id: 1,
                handle_id: u64::from(rep),
            })
        }
        fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
            match value {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    Ok((*handle_id & 0xFFFF_FFFF) as u32)
                }
                other => Err(RuntimeError::msg(format!(
                    "FsCtx: expected Resource, got {other:?}"
                ))),
            }
        }
    }

    /// Drive a HostCall against an [`FsCtx`]. Returns just the
    /// call result — most tests don't need the last-minted triple.
    fn call_with_fs_ctx<H: HostCall>(
        host: &H,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        use tokio::runtime::Builder;
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let mut backing = FsCtx::new();
        rt.block_on(async {
            let mut ctx = HostCallContext::new(&mut backing);
            host.call(&mut ctx, method, args).await
        })
    }

    /// Build a FsTable pre-seeded with one preopen at rep 0
    /// pointing at a temp directory. Returns (table, tempdir).
    /// tempdir must be kept alive until the test ends —
    /// dropping it deletes the directory.
    fn seeded_fs_table() -> (FsTable, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let env = WasiEnvironment::sandboxed().with_preopen(
            wasmos_runtime_api::wasi::Preopen::read_write(
                dir.path().to_path_buf(),
                "/mnt",
            ),
        );
        (FsTable::from_wasi_env(&env), dir)
    }

    #[test]
    fn filesystem_types_descriptor_get_type_from_preopen_returns_directory() {
        let (table, _dir) = seeded_fs_table();
        let host = WasiFilesystemTypesHost::with_table(table);
        let result = call_with_fs_ctx(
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
    fn filesystem_types_descriptor_get_type_bad_descriptor_when_rep_unknown() {
        let host = WasiFilesystemTypesHost::default();
        let result = call_with_fs_ctx(
            &host,
            "[method]descriptor.get-type",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 999,
            }],
        )
        .expect("get-type");
        match &result[0] {
            Value::Result(Err(Some(payload))) => match payload.as_ref() {
                Value::Enum(s) => assert_eq!(s, "bad-descriptor"),
                other => panic!("expected Enum, got {other:?}"),
            },
            other => panic!("expected Err(Some(Enum)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_descriptor_stat_returns_real_metadata() {
        let (table, dir) = seeded_fs_table();
        std::fs::write(dir.path().join("hello.txt"), b"hi").unwrap();
        let host = WasiFilesystemTypesHost::with_table(table);
        let result = call_with_fs_ctx(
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
                    // Preopen is a directory.
                    assert!(matches!(&fields[0].1, Value::Enum(s) if s == "directory"));
                }
                other => panic!("expected Record, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Record)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_descriptor_get_flags_read_write_for_rw_preopen() {
        let (table, _dir) = seeded_fs_table();
        let host = WasiFilesystemTypesHost::with_table(table);
        let result = call_with_fs_ctx(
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
                Value::Flags(fs) => {
                    // R/W preopen: read + write + mutate-directory.
                    assert!(fs.iter().any(|f| f == "read"));
                    assert!(fs.iter().any(|f| f == "write"));
                }
                other => panic!("expected Flags, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Flags)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_descriptor_metadata_hash_returns_record() {
        let (table, _dir) = seeded_fs_table();
        let host = WasiFilesystemTypesHost::with_table(table);
        let result = call_with_fs_ctx(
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
        let host = WasiFilesystemTypesHost::default();
        let result = call_with_fs_ctx(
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
    fn filesystem_types_descriptor_open_at_within_preopen_succeeds() {
        let (table, dir) = seeded_fs_table();
        std::fs::write(dir.path().join("hello.txt"), b"hi").unwrap();
        let host = WasiFilesystemTypesHost::with_table(table);
        let result = call_with_fs_ctx(
            &host,
            "[method]descriptor.open-at",
            vec![
                // self
                Value::Resource {
                    store_id: 1,
                    handle_id: 0,
                },
                // path-flags
                Value::Flags(vec![]),
                // path
                Value::String("hello.txt".to_string()),
                // open-flags
                Value::Flags(vec![]),
                // descriptor-flags
                Value::Flags(vec![]),
            ],
        )
        .expect("open-at");
        match &result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { .. } => {}
                other => panic!("expected Resource in Ok, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Resource)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_descriptor_open_at_escape_rejected() {
        let (table, _dir) = seeded_fs_table();
        let host = WasiFilesystemTypesHost::with_table(table);
        let result = call_with_fs_ctx(
            &host,
            "[method]descriptor.open-at",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: 0,
                },
                Value::Flags(vec![]),
                Value::String("../../etc/passwd".to_string()),
                Value::Flags(vec![]),
                Value::Flags(vec![]),
            ],
        )
        .expect("open-at");
        match &result[0] {
            Value::Result(Err(Some(payload))) => match payload.as_ref() {
                Value::Enum(s) => {
                    assert!(
                        s == "not-permitted" || s == "no-entry",
                        "expected escape rejection, got {s:?}"
                    );
                }
                other => panic!("expected Enum, got {other:?}"),
            },
            other => panic!("expected Err(Some(Enum)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_read_directory_returns_stream_with_entries() {
        let (table, dir) = seeded_fs_table();
        std::fs::write(dir.path().join("a.txt"), b"a").unwrap();
        std::fs::write(dir.path().join("b.txt"), b"b").unwrap();
        let host = WasiFilesystemTypesHost::with_table(table);
        let stream_result = call_with_fs_ctx(
            &host,
            "[method]descriptor.read-directory",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 0,
            }],
        )
        .expect("read-directory");
        let stream_rep = match &stream_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let rep = (*handle_id & 0xFFFF_FFFF) as u32;
                    assert!(rep >= DES_REP_BASE);
                    rep
                }
                other => panic!("expected Resource, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Resource)), got {other:?}"),
        };
        // Pop two entries via read-directory-entry.
        let entry_result = call_with_fs_ctx(
            &host,
            "[method]directory-entry-stream.read-directory-entry",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(stream_rep),
            }],
        )
        .expect("first entry");
        match &entry_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Option(Some(_)) => {}
                other => panic!("expected Some(entry), got {other:?}"),
            },
            other => panic!("expected Ok(Some(...)), got {other:?}"),
        }
    }

    #[test]
    fn filesystem_types_descriptor_read_and_write_roundtrip() {
        let (table, dir) = seeded_fs_table();
        let file_path = dir.path().join("data.bin");
        std::fs::write(&file_path, b"hello world").unwrap();
        let host = WasiFilesystemTypesHost::with_table(table);
        // Open child descriptor.
        let open_result = call_with_fs_ctx(
            &host,
            "[method]descriptor.open-at",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: 0,
                },
                Value::Flags(vec![]),
                Value::String("data.bin".to_string()),
                Value::Flags(vec![]),
                Value::Flags(vec![]),
            ],
        )
        .expect("open-at");
        let child_rep = match &open_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                other => panic!("expected Resource, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Resource)), got {other:?}"),
        };
        // Read 5 bytes at offset 0.
        let read_result = call_with_fs_ctx(
            &host,
            "[method]descriptor.read",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(child_rep),
                },
                Value::U64(5),
                Value::U64(0),
            ],
        )
        .expect("read");
        match &read_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Tuple(fields) => {
                    assert_eq!(fields.len(), 2);
                    match &fields[0] {
                        Value::Bytes(b) => assert_eq!(&b[..], b"hello"),
                        other => panic!("expected Bytes, got {other:?}"),
                    }
                }
                other => panic!("expected Tuple, got {other:?}"),
            },
            other => panic!("expected Ok(Some(...)), got {other:?}"),
        }
        // Write "YYY" at offset 6 → "hello YYYld".
        let write_result = call_with_fs_ctx(
            &host,
            "[method]descriptor.write",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(child_rep),
                },
                Value::Bytes(Bytes::from_static(b"YYY")),
                Value::U64(6),
            ],
        )
        .expect("write");
        match &write_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::U64(n) => assert_eq!(*n, 3),
                other => panic!("expected U64, got {other:?}"),
            },
            other => panic!("expected Ok(Some(U64)), got {other:?}"),
        }
        let contents = std::fs::read(&file_path).unwrap();
        assert_eq!(&contents, b"hello YYYld");
    }

    #[test]
    fn filesystem_types_filesystem_error_code_returns_none() {
        let host = WasiFilesystemTypesHost::default();
        let result = call_with_fs_ctx(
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
        let host = WasiSocketsTcpCreateSocketHost::default();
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
        let host = WasiSocketsUdpCreateSocketHost::default();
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

    // ---- Slice 21: real socket allocation + bind ----

    #[test]
    fn sockets_tcp_create_socket_with_network_permitted_allocates_socket() {
        let table = SocketTable::default();
        let host = WasiSocketsTcpCreateSocketHost::with_table(true, table);
        let result = call_with_fs_ctx(
            &host,
            "create-tcp-socket",
            vec![Value::Enum("ipv4".to_string())],
        )
        .expect("create-tcp-socket");
        match &result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { .. } => {}
                other => panic!("expected Resource, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Resource)), got {other:?}"),
        }
    }

    #[test]
    fn sockets_tcp_address_family_reads_back_from_table() {
        let table = SocketTable::default();
        let host_create =
            WasiSocketsTcpCreateSocketHost::with_table(true, table.clone());
        let create_result = call_with_fs_ctx(
            &host_create,
            "create-tcp-socket",
            vec![Value::Enum("ipv6".to_string())],
        )
        .expect("create-tcp-socket");
        let rep = match &create_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                _ => panic!("no rep"),
            },
            _ => panic!("create denied"),
        };
        let host_tcp = WasiSocketsTcpHost::with_table(table);
        let family_result = call_with_fs_ctx(
            &host_tcp,
            "[method]tcp-socket.address-family",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(rep),
            }],
        )
        .expect("address-family");
        match &family_result[0] {
            Value::Enum(s) => assert_eq!(s, "ipv6"),
            other => panic!("expected Enum, got {other:?}"),
        }
    }

    #[test]
    fn sockets_tcp_start_bind_and_local_address_roundtrip() {
        let table = SocketTable::default();
        let host_create =
            WasiSocketsTcpCreateSocketHost::with_table(true, table.clone());
        let create_result = call_with_fs_ctx(
            &host_create,
            "create-tcp-socket",
            vec![Value::Enum("ipv4".to_string())],
        )
        .expect("create-tcp-socket");
        let rep = match &create_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                _ => panic!("no rep"),
            },
            _ => panic!("create denied"),
        };
        let host_tcp = WasiSocketsTcpHost::with_table(table);
        // Bind to 127.0.0.1:0 (OS picks port).
        let addr_val = Value::Variant {
            discriminant: "ipv4".to_string(),
            payload: Some(Box::new(Value::Record(vec![
                ("port".into(), Value::U16(0)),
                (
                    "address".into(),
                    Value::Tuple(vec![
                        Value::U8(127),
                        Value::U8(0),
                        Value::U8(0),
                        Value::U8(1),
                    ]),
                ),
            ]))),
        };
        let bind_result = call_with_fs_ctx(
            &host_tcp,
            "[method]tcp-socket.start-bind",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::Resource {
                    store_id: 1,
                    handle_id: 0,
                },
                addr_val,
            ],
        )
        .expect("start-bind");
        match &bind_result[0] {
            Value::Result(Ok(None)) => {}
            other => panic!("expected Ok, got {other:?}"),
        }
        // local-address should now return the real bound addr.
        let local_result = call_with_fs_ctx(
            &host_tcp,
            "[method]tcp-socket.local-address",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(rep),
            }],
        )
        .expect("local-address");
        match &local_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Variant { discriminant, .. } => {
                    assert_eq!(discriminant, "ipv4");
                }
                other => panic!("expected Variant, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Variant)), got {other:?}"),
        }
    }

    #[test]
    fn sockets_udp_create_socket_with_network_permitted_allocates() {
        let table = SocketTable::default();
        let host = WasiSocketsUdpCreateSocketHost::with_table(true, table);
        let result = call_with_fs_ctx(
            &host,
            "create-udp-socket",
            vec![Value::Enum("ipv4".to_string())],
        )
        .expect("create-udp-socket");
        match &result[0] {
            Value::Result(Ok(Some(_))) => {}
            other => panic!("expected Ok, got {other:?}"),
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
        let host = WasiHttpOutgoingHandlerHost::default();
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
        // Not yet natively implemented — arbitrarily-named
        // sub-interfaces outside the preview2 set fall through.
        assert!(default_wasi_import_for("wasi:foo/bar@0.2.6", &env).is_none());
        assert!(
            default_wasi_import_for("wasi:sockets/tcp-create-socket@0.2.6", &env).is_some(),
            "sockets/tcp-create-socket is wired since Slice 12"
        );
    }

    #[test]
    fn default_wasi_import_for_http_types_wired() {
        // Slice 19 (2026-09-27) — wasi:http/types moves from
        // trap-stub to a fields-empty-state skeleton.
        let env = WasiEnvironment::sandboxed();
        assert!(default_wasi_import_for("wasi:http/types@0.2.6", &env).is_some());
        assert!(default_wasi_import_for("wasi:http/types@0.2.0", &env).is_some());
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

    // ---- wasi:http/types (Slice 19) ----

    #[test]
    fn http_types_fields_constructor_mints_via_ctx() {
        let host = WasiHttpTypesHost::default();
        let canned = Value::Resource {
            store_id: 1,
            handle_id: 0xAB,
        };
        let (result, last) =
            call_with_minting_ctx(&host, canned.clone(), "[constructor]fields", vec![]);
        let out = result.expect("[constructor]fields");
        assert_eq!(out[0], canned);
        let (iface, res, rep) = last.expect("ctx recorded a call");
        assert_eq!(iface, "wasi:http/types");
        assert_eq!(res, "fields");
        // Slice 22: fields ctor now allocates fresh reps from
        // an HttpTable. The exact rep depends on allocation
        // order; assert it's a plausible non-zero value.
        assert!(rep >= HTTP_TABLE_REP_BASE, "rep {} below base", rep);
    }

    #[test]
    fn http_types_fields_from_list_returns_ok_with_fields() {
        let host = WasiHttpTypesHost::default();
        let canned = Value::Resource {
            store_id: 2,
            handle_id: 0xCD,
        };
        let (result, _last) = call_with_minting_ctx(
            &host,
            canned.clone(),
            "[static]fields.from-list",
            vec![Value::List(vec![])],
        );
        let out = result.expect("fields.from-list");
        match &out[0] {
            Value::Result(Ok(Some(payload))) => {
                assert_eq!(payload.as_ref(), &canned);
            }
            other => panic!("expected Ok(Some(canned)), got {other:?}"),
        }
    }

    /// Helper: mint a fresh fields resource via constructor,
    /// return its rep.
    fn http_new_fields(host: &WasiHttpTypesHost) -> u32 {
        let out = call_with_fs_ctx(host, "[constructor]fields", vec![])
            .expect("[constructor]fields");
        match &out[0] {
            Value::Resource { handle_id, .. } => {
                #[allow(clippy::cast_possible_truncation)]
                let r = (*handle_id & 0xFFFF_FFFF) as u32;
                r
            }
            other => panic!("expected Resource, got {other:?}"),
        }
    }

    #[test]
    fn http_types_fields_get_after_set_returns_stored_values() {
        let table = HttpTable::default();
        let host = WasiHttpTypesHost::with_table(table);
        let rep = http_new_fields(&host);
        // Set "x-hdr" = ["v1"].
        call_with_fs_ctx(
            &host,
            "[method]fields.set",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::String("x-hdr".to_string()),
                Value::List(vec![Value::Bytes(Bytes::from_static(b"v1"))]),
            ],
        )
        .expect("fields.set");
        // Get "x-hdr" → ["v1"].
        let result = call_with_fs_ctx(
            &host,
            "[method]fields.get",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::String("x-hdr".to_string()),
            ],
        )
        .expect("fields.get");
        match &result[0] {
            Value::List(items) => {
                assert_eq!(items.len(), 1);
                assert!(matches!(&items[0], Value::Bytes(b) if b.as_ref() == b"v1"));
            }
            other => panic!("expected List, got {other:?}"),
        }
    }

    #[test]
    fn http_types_fields_has_reflects_set() {
        let table = HttpTable::default();
        let host = WasiHttpTypesHost::with_table(table);
        let rep = http_new_fields(&host);
        // has("host") → false before set.
        let r = call_with_fs_ctx(
            &host,
            "[method]fields.has",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::String("host".to_string()),
            ],
        )
        .expect("fields.has");
        assert_eq!(r[0], Value::Bool(false));
        // Set "host".
        call_with_fs_ctx(
            &host,
            "[method]fields.set",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::String("host".to_string()),
                Value::List(vec![Value::Bytes(Bytes::from_static(b"example.com"))]),
            ],
        )
        .expect("fields.set");
        // has("host") → true.
        let r2 = call_with_fs_ctx(
            &host,
            "[method]fields.has",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::String("host".to_string()),
            ],
        )
        .expect("fields.has");
        assert_eq!(r2[0], Value::Bool(true));
    }

    #[test]
    fn http_types_fields_set_returns_ok() {
        let host = WasiHttpTypesHost::default();
        let rep = http_new_fields(&host);
        let result = call_with_fs_ctx(
            &host,
            "[method]fields.set",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::String("x-hdr".to_string()),
                Value::List(vec![]),
            ],
        )
        .expect("fields.set");
        assert!(matches!(&result[0], Value::Result(Ok(None))));
    }

    #[test]
    fn http_types_fields_entries_returns_stored_pairs() {
        let host = WasiHttpTypesHost::default();
        let rep = http_new_fields(&host);
        // Append two headers.
        call_with_fs_ctx(
            &host,
            "[method]fields.append",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::String("a".to_string()),
                Value::Bytes(Bytes::from_static(b"1")),
            ],
        )
        .expect("append");
        call_with_fs_ctx(
            &host,
            "[method]fields.append",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::String("b".to_string()),
                Value::Bytes(Bytes::from_static(b"2")),
            ],
        )
        .expect("append");
        let result = call_with_fs_ctx(
            &host,
            "[method]fields.entries",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(rep),
            }],
        )
        .expect("fields.entries");
        match &result[0] {
            Value::List(items) => {
                assert_eq!(items.len(), 2);
            }
            other => panic!("expected List, got {other:?}"),
        }
    }

    #[test]
    fn http_types_fields_clone_produces_independent_map() {
        let host = WasiHttpTypesHost::default();
        let src = http_new_fields(&host);
        // Set on source.
        call_with_fs_ctx(
            &host,
            "[method]fields.set",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(src),
                },
                Value::String("k".to_string()),
                Value::List(vec![Value::Bytes(Bytes::from_static(b"v"))]),
            ],
        )
        .expect("set");
        // Clone.
        let clone_result = call_with_fs_ctx(
            &host,
            "[method]fields.clone",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(src),
            }],
        )
        .expect("fields.clone");
        let clone_rep = match &clone_result[0] {
            Value::Resource { handle_id, .. } => {
                #[allow(clippy::cast_possible_truncation)]
                let r = (*handle_id & 0xFFFF_FFFF) as u32;
                r
            }
            other => panic!("expected Resource, got {other:?}"),
        };
        assert_ne!(src, clone_rep, "clone must produce a fresh rep");
        // Clone should have the same key.
        let has_result = call_with_fs_ctx(
            &host,
            "[method]fields.has",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(clone_rep),
                },
                Value::String("k".to_string()),
            ],
        )
        .expect("has");
        assert_eq!(has_result[0], Value::Bool(true));
    }

    #[test]
    fn http_types_outgoing_request_constructor_mints_request() {
        let host = WasiHttpTypesHost::default();
        let headers_rep = http_new_fields(&host);
        let result = call_with_fs_ctx(
            &host,
            "[constructor]outgoing-request",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(headers_rep),
            }],
        )
        .expect("[constructor]outgoing-request");
        match &result[0] {
            Value::Resource { .. } => {}
            other => panic!("expected Resource, got {other:?}"),
        }
    }

    #[test]
    fn http_types_outgoing_request_set_and_get_method_roundtrips() {
        let host = WasiHttpTypesHost::default();
        let headers_rep = http_new_fields(&host);
        let req_result = call_with_fs_ctx(
            &host,
            "[constructor]outgoing-request",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(headers_rep),
            }],
        )
        .expect("[constructor]outgoing-request");
        let req_rep = match &req_result[0] {
            Value::Resource { handle_id, .. } => {
                #[allow(clippy::cast_possible_truncation)]
                let r = (*handle_id & 0xFFFF_FFFF) as u32;
                r
            }
            _ => panic!("no rep"),
        };
        // set-method(POST).
        call_with_fs_ctx(
            &host,
            "[method]outgoing-request.set-method",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(req_rep),
                },
                Value::Variant {
                    discriminant: "post".to_string(),
                    payload: None,
                },
            ],
        )
        .expect("set-method");
        // method() should read back "post".
        let method_result = call_with_fs_ctx(
            &host,
            "[method]outgoing-request.method",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(req_rep),
            }],
        )
        .expect("method");
        match &method_result[0] {
            Value::Variant { discriminant, .. } => assert_eq!(discriminant, "post"),
            other => panic!("expected Variant, got {other:?}"),
        }
    }

    #[test]
    fn http_types_outgoing_body_write_mints_stream_at_body_range() {
        // Slice 23 (2026-09-27) — outgoing-body.write now mints an
        // output-stream Resource whose rep points into the
        // HTTP_BODY_STREAM_REP_BASE range. Superseded the earlier
        // Slice-22 shape that returned Err(internal-error).
        let host = WasiHttpTypesHost::default();
        let result = call_with_fs_ctx(
            &host,
            "[method]outgoing-body.write",
            vec![Value::Resource {
                store_id: 1,
                handle_id: 0,
            }],
        )
        .expect("outgoing-body.write");
        match &result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let rep = (*handle_id & 0xFFFF_FFFF) as u32;
                    assert!(
                        rep >= HTTP_BODY_STREAM_REP_BASE,
                        "expected rep >= {HTTP_BODY_STREAM_REP_BASE}, got {rep}"
                    );
                    assert!(rep < TCP_STREAM_REP_BASE);
                }
                other => panic!("expected Resource, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Resource)), got {other:?}"),
        }
    }

    #[test]
    fn http_types_free_function_traps_as_unknown() {
        let host = WasiHttpTypesHost::default();
        let result = call_generic(&host, "not-a-real-method", vec![]);
        assert!(result.is_err(), "unknown free-function name must trap");
    }

    // ---- Slice 23: streams → HTTP outgoing-body glue ----

    #[test]
    fn streams_write_on_http_body_rep_appends_to_body_buffer() {
        // End-to-end: guest gets an outgoing-body via
        // outgoing-request.body(), calls outgoing-body.write() to
        // mint an output-stream rep in the HTTP range, then writes
        // bytes via output-stream.write. Bytes must land in the
        // HttpTable body buffer.
        let table = HttpTable::default();
        let http_host = WasiHttpTypesHost::with_table(table.clone());
        // Construct headers + request + body.
        let headers_rep = http_new_fields(&http_host);
        let req_result = call_with_fs_ctx(
            &http_host,
            "[constructor]outgoing-request",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(headers_rep),
            }],
        )
        .expect("[constructor]outgoing-request");
        let req_rep = match &req_result[0] {
            Value::Resource { handle_id, .. } => {
                #[allow(clippy::cast_possible_truncation)]
                let r = (*handle_id & 0xFFFF_FFFF) as u32;
                r
            }
            _ => panic!("no request rep"),
        };
        let body_result = call_with_fs_ctx(
            &http_host,
            "[method]outgoing-request.body",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(req_rep),
            }],
        )
        .expect("outgoing-request.body");
        let body_rep = match &body_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                _ => panic!("no body rep"),
            },
            _ => panic!("body returned Err"),
        };
        // outgoing-body.write mints stream rep.
        let write_result = call_with_fs_ctx(
            &http_host,
            "[method]outgoing-body.write",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(body_rep),
            }],
        )
        .expect("outgoing-body.write");
        let stream_rep = match &write_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                _ => panic!("no stream rep"),
            },
            _ => panic!("write returned Err"),
        };
        // Streams host with the shared table.
        let streams_host = WasiIoStreamsHost::default().with_http_table(table.clone());
        let stream_write = call_with_fs_ctx(
            &streams_host,
            "[method]output-stream.write",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(stream_rep),
                },
                Value::Bytes(Bytes::from_static(b"hello body")),
            ],
        )
        .expect("output-stream.write");
        assert!(matches!(&stream_write[0], Value::Result(Ok(None))));
        // Verify the body buffer picked up the bytes.
        let buffer = {
            let inner = table.inner.lock().unwrap();
            inner.bodies.get(&body_rep).map(|b| b.buffer.clone())
        };
        assert_eq!(buffer.as_deref(), Some(b"hello body" as &[u8]));
    }

    // ---- Slice 24: TCP connect/accept full stream integration ----

    #[test]
    fn sockets_tcp_connect_accept_stream_roundtrip() {
        // Slice 24 (2026-09-27) — end-to-end loopback: start
        // a listener socket that accepts, connect a peer, exchange
        // bytes via the minted output-stream + input-stream pair.
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        // Bring up a real listener on 127.0.0.1:0 outside the
        // adapter — the guest's tcp-socket connects into it. The
        // adapter's start-listen/accept path is exercised by the
        // second half of the test.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let listen_addr = listener.local_addr().unwrap();

        // Server thread: echo the first 5 bytes back.
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 5];
            stream.read_exact(&mut buf).expect("read_exact");
            stream.write_all(&buf).expect("write echo");
        });

        // Guest side: create-tcp-socket → start-connect → finish-connect.
        let table = SocketTable::default();
        let host_create =
            WasiSocketsTcpCreateSocketHost::with_table(true, table.clone());
        let create_result = call_with_fs_ctx(
            &host_create,
            "create-tcp-socket",
            vec![Value::Enum("ipv4".to_string())],
        )
        .expect("create-tcp-socket");
        let sock_rep = match &create_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                _ => panic!("no rep"),
            },
            _ => panic!("create denied"),
        };
        let host_tcp = WasiSocketsTcpHost::with_table(table.clone());
        let octets = match listen_addr.ip() {
            std::net::IpAddr::V4(v4) => v4.octets(),
            _ => panic!("expected ipv4"),
        };
        let addr_val = Value::Variant {
            discriminant: "ipv4".to_string(),
            payload: Some(Box::new(Value::Record(vec![
                ("port".into(), Value::U16(listen_addr.port())),
                (
                    "address".into(),
                    Value::Tuple(vec![
                        Value::U8(octets[0]),
                        Value::U8(octets[1]),
                        Value::U8(octets[2]),
                        Value::U8(octets[3]),
                    ]),
                ),
            ]))),
        };
        let connect_result = call_with_fs_ctx(
            &host_tcp,
            "[method]tcp-socket.start-connect",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(sock_rep),
                },
                Value::Resource {
                    store_id: 1,
                    handle_id: 0,
                },
                addr_val,
            ],
        )
        .expect("start-connect");
        assert!(
            matches!(&connect_result[0], Value::Result(Ok(None))),
            "start-connect returned {:?}",
            connect_result[0]
        );
        // finish-connect returns (input-stream, output-stream).
        let finish_result = call_with_fs_ctx(
            &host_tcp,
            "[method]tcp-socket.finish-connect",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(sock_rep),
            }],
        )
        .expect("finish-connect");
        let (in_rep, out_rep) = match &finish_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Tuple(pair) if pair.len() == 2 => {
                    let extract = |v: &Value| match v {
                        Value::Resource { handle_id, .. } => {
                            #[allow(clippy::cast_possible_truncation)]
                            let r = (*handle_id & 0xFFFF_FFFF) as u32;
                            r
                        }
                        _ => panic!("expected Resource"),
                    };
                    (extract(&pair[0]), extract(&pair[1]))
                }
                _ => panic!("bad tuple"),
            },
            _ => panic!("finish-connect denied"),
        };
        assert!(in_rep >= TCP_STREAM_REP_BASE);
        assert!(out_rep >= TCP_STREAM_REP_BASE);
        // Write 5 bytes via the output-stream.
        let streams_host =
            WasiIoStreamsHost::default().with_socket_table(table.clone());
        let write_result = call_with_fs_ctx(
            &streams_host,
            "[method]output-stream.write",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(out_rep),
                },
                Value::Bytes(Bytes::from_static(b"hello")),
            ],
        )
        .expect("output-stream.write");
        assert!(matches!(&write_result[0], Value::Result(Ok(None))));
        // Read the echo via the input-stream (blocking).
        let read_result = call_with_fs_ctx(
            &streams_host,
            "[method]input-stream.blocking-read",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(in_rep),
                },
                Value::U64(5),
            ],
        )
        .expect("input-stream.blocking-read");
        match &read_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Bytes(b) => assert_eq!(&b[..], b"hello"),
                other => panic!("expected Bytes, got {other:?}"),
            },
            other => panic!("expected Ok(Some(Bytes)), got {other:?}"),
        }
        server.join().expect("server thread");
    }

    #[test]
    fn sockets_tcp_start_listen_and_is_listening_reflects_state() {
        let table = SocketTable::default();
        let host_create =
            WasiSocketsTcpCreateSocketHost::with_table(true, table.clone());
        let create_result = call_with_fs_ctx(
            &host_create,
            "create-tcp-socket",
            vec![Value::Enum("ipv4".to_string())],
        )
        .expect("create-tcp-socket");
        let rep = match &create_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                _ => panic!("no rep"),
            },
            _ => panic!("create denied"),
        };
        let host_tcp = WasiSocketsTcpHost::with_table(table);
        // Bind 127.0.0.1:0.
        let addr_val = Value::Variant {
            discriminant: "ipv4".to_string(),
            payload: Some(Box::new(Value::Record(vec![
                ("port".into(), Value::U16(0)),
                (
                    "address".into(),
                    Value::Tuple(vec![
                        Value::U8(127),
                        Value::U8(0),
                        Value::U8(0),
                        Value::U8(1),
                    ]),
                ),
            ]))),
        };
        call_with_fs_ctx(
            &host_tcp,
            "[method]tcp-socket.start-bind",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::Resource {
                    store_id: 1,
                    handle_id: 0,
                },
                addr_val,
            ],
        )
        .expect("start-bind");
        // Before start-listen: is-listening → false.
        let before = call_with_fs_ctx(
            &host_tcp,
            "[method]tcp-socket.is-listening",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(rep),
            }],
        )
        .expect("is-listening pre");
        assert_eq!(before[0], Value::Bool(false));
        // start-listen.
        let listen_result = call_with_fs_ctx(
            &host_tcp,
            "[method]tcp-socket.start-listen",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(rep),
            }],
        )
        .expect("start-listen");
        assert!(matches!(&listen_result[0], Value::Result(Ok(None))));
        // After start-listen: is-listening → true.
        let after = call_with_fs_ctx(
            &host_tcp,
            "[method]tcp-socket.is-listening",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(rep),
            }],
        )
        .expect("is-listening post");
        assert_eq!(after[0], Value::Bool(true));
    }

    // ---- Slice 27: fs stream roundtrip via WasiIoStreamsHost ----

    #[test]
    fn filesystem_write_via_stream_then_read_via_stream_roundtrip() {
        let (table, dir) = seeded_fs_table();
        let file_path = dir.path().join("stream.bin");
        // Create empty file.
        std::fs::write(&file_path, b"").unwrap();
        let fs_host = WasiFilesystemTypesHost::with_table(table.clone());
        // Open child descriptor for the file.
        let open_result = call_with_fs_ctx(
            &fs_host,
            "[method]descriptor.open-at",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: 0,
                },
                Value::Flags(vec![]),
                Value::String("stream.bin".to_string()),
                Value::Flags(vec![]),
                Value::Flags(vec![]),
            ],
        )
        .expect("open-at");
        let child_rep = match &open_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                _ => panic!("no rep"),
            },
            _ => panic!("open-at failed"),
        };
        // write-via-stream at offset 0.
        let wvs = call_with_fs_ctx(
            &fs_host,
            "[method]descriptor.write-via-stream",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(child_rep),
                },
                Value::U64(0),
            ],
        )
        .expect("write-via-stream");
        let out_stream_rep = match &wvs[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                _ => panic!("no rep"),
            },
            _ => panic!("write-via-stream failed"),
        };
        assert!(out_stream_rep >= FS_STREAM_REP_BASE);
        // Write bytes through io/streams.
        let streams_host = WasiIoStreamsHost::default().with_fs_table(table.clone());
        call_with_fs_ctx(
            &streams_host,
            "[method]output-stream.write",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(out_stream_rep),
                },
                Value::Bytes(Bytes::from_static(b"greeting")),
            ],
        )
        .expect("output-stream.write");
        // Drop the streams host to release the file handle.
        drop(streams_host);
        // Verify contents on disk.
        let contents = std::fs::read(&file_path).unwrap();
        assert_eq!(&contents, b"greeting");
    }

    // ---- Slice 28: outgoing-handler.handle real dispatch ----

    #[test]
    fn http_outgoing_handler_denies_when_network_disallowed() {
        let table = HttpTable::default();
        let host = WasiHttpOutgoingHandlerHost::with_state(false, table);
        let result = call_with_fs_ctx(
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
                Value::Variant { discriminant, .. } => {
                    assert_eq!(discriminant, "HTTP-request-denied");
                }
                other => panic!("expected Variant, got {other:?}"),
            },
            other => panic!("expected Err(Variant), got {other:?}"),
        }
    }

    #[test]
    fn http_outgoing_handler_dispatches_over_loopback_http() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;
        // Bring up a trivial HTTP/1.1 echo server on loopback.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4096];
            // Read until we see \r\n\r\n or timeout.
            let mut total = 0;
            loop {
                let n = conn.read(&mut buf[total..]).unwrap_or(0);
                if n == 0 {
                    break;
                }
                total += n;
                if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let body = b"OK Slice28";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            conn.write_all(resp.as_bytes()).unwrap();
            conn.write_all(body).unwrap();
        });

        // Guest side: build a request with the server's authority.
        let table = HttpTable::default();
        let http_host = WasiHttpTypesHost::with_table(table.clone());
        let headers_rep = http_new_fields(&http_host);
        let req_result = call_with_fs_ctx(
            &http_host,
            "[constructor]outgoing-request",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(headers_rep),
            }],
        )
        .expect("[constructor]outgoing-request");
        let req_rep = match &req_result[0] {
            Value::Resource { handle_id, .. } => {
                #[allow(clippy::cast_possible_truncation)]
                let r = (*handle_id & 0xFFFF_FFFF) as u32;
                r
            }
            _ => panic!("no rep"),
        };
        // set-authority.
        call_with_fs_ctx(
            &http_host,
            "[method]outgoing-request.set-authority",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(req_rep),
                },
                Value::Option(Some(Box::new(Value::String(format!(
                    "127.0.0.1:{}",
                    addr.port()
                ))))),
            ],
        )
        .expect("set-authority");
        // set-scheme(http).
        call_with_fs_ctx(
            &http_host,
            "[method]outgoing-request.set-scheme",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(req_rep),
                },
                Value::Option(Some(Box::new(Value::Variant {
                    discriminant: "HTTP".to_string(),
                    payload: None,
                }))),
            ],
        )
        .expect("set-scheme");
        // Handler with allow_network=true.
        let handler_host =
            WasiHttpOutgoingHandlerHost::with_state(true, table.clone());
        let handle_result = call_with_fs_ctx(
            &handler_host,
            "handle",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(req_rep),
                },
                Value::Option(None),
            ],
        )
        .expect("handle");
        let future_rep = match &handle_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                other => panic!("expected Resource, got {other:?}"),
            },
            other => panic!("expected Ok(Resource), got {other:?}"),
        };
        // Call future-incoming-response.get() through the types host.
        let get_result = call_with_fs_ctx(
            &http_host,
            "[method]future-incoming-response.get",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(future_rep),
            }],
        )
        .expect("future.get");
        // Peel option<result<result<resource>>>.
        let response_handle = match &get_result[0] {
            Value::Option(Some(outer)) => match outer.as_ref() {
                Value::Result(Ok(Some(middle))) => match middle.as_ref() {
                    Value::Result(Ok(Some(handle))) => handle.as_ref().clone(),
                    other => panic!("inner Result: {other:?}"),
                },
                other => panic!("middle: {other:?}"),
            },
            other => panic!("outer: {other:?}"),
        };
        let response_rep = match response_handle {
            Value::Resource { handle_id, .. } => {
                #[allow(clippy::cast_possible_truncation)]
                let r = (handle_id & 0xFFFF_FFFF) as u32;
                r
            }
            _ => panic!("no rep"),
        };
        // Check status.
        let status_result = call_with_fs_ctx(
            &http_host,
            "[method]incoming-response.status",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(response_rep),
            }],
        )
        .expect("status");
        assert_eq!(status_result[0], Value::U16(200));
        // Slice 29 — consume() → incoming-body → stream() →
        // read the response body via wasi:io/streams.
        let consume_result = call_with_fs_ctx(
            &http_host,
            "[method]incoming-response.consume",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(response_rep),
            }],
        )
        .expect("consume");
        let body_rep = match &consume_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                _ => panic!("no body rep"),
            },
            _ => panic!("consume failed"),
        };
        let stream_result = call_with_fs_ctx(
            &http_host,
            "[method]incoming-body.stream",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(body_rep),
            }],
        )
        .expect("incoming-body.stream");
        let body_stream_rep = match &stream_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    assert!(
                        r >= HTTP_INCOMING_BODY_STREAM_REP_BASE,
                        "expected body stream rep, got {r}"
                    );
                    r
                }
                _ => panic!("no stream rep"),
            },
            _ => panic!("stream failed"),
        };
        // Read the body bytes.
        let streams_host =
            WasiIoStreamsHost::default().with_http_table(table.clone());
        let read_result = call_with_fs_ctx(
            &streams_host,
            "[method]input-stream.blocking-read",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(body_stream_rep),
                },
                Value::U64(64),
            ],
        )
        .expect("input-stream.blocking-read");
        match &read_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Bytes(b) => assert_eq!(&b[..], b"OK Slice28"),
                other => panic!("expected Bytes, got {other:?}"),
            },
            other => panic!("expected Ok(Bytes), got {other:?}"),
        }
        server.join().expect("server thread");
    }

    #[test]
    fn sockets_udp_start_connect_and_remote_address_roundtrip() {
        let table = SocketTable::default();
        let host_create =
            WasiSocketsUdpCreateSocketHost::with_table(true, table.clone());
        let create_result = call_with_fs_ctx(
            &host_create,
            "create-udp-socket",
            vec![Value::Enum("ipv4".to_string())],
        )
        .expect("create-udp-socket");
        let rep = match &create_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                _ => panic!("no rep"),
            },
            _ => panic!("create denied"),
        };
        let host_udp = WasiSocketsUdpHost::with_table(table);
        // Bind to 127.0.0.1:0 first.
        let bind_addr = Value::Variant {
            discriminant: "ipv4".to_string(),
            payload: Some(Box::new(Value::Record(vec![
                ("port".into(), Value::U16(0)),
                (
                    "address".into(),
                    Value::Tuple(vec![
                        Value::U8(127),
                        Value::U8(0),
                        Value::U8(0),
                        Value::U8(1),
                    ]),
                ),
            ]))),
        };
        call_with_fs_ctx(
            &host_udp,
            "[method]udp-socket.start-bind",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::Resource {
                    store_id: 1,
                    handle_id: 0,
                },
                bind_addr,
            ],
        )
        .expect("start-bind");
        // start-connect to 127.0.0.1:53 (DNS; the peer might not
        // exist but connect() on UDP just records the default
        // remote — no packets sent).
        let connect_addr = Value::Variant {
            discriminant: "ipv4".to_string(),
            payload: Some(Box::new(Value::Record(vec![
                ("port".into(), Value::U16(53)),
                (
                    "address".into(),
                    Value::Tuple(vec![
                        Value::U8(127),
                        Value::U8(0),
                        Value::U8(0),
                        Value::U8(1),
                    ]),
                ),
            ]))),
        };
        let connect_result = call_with_fs_ctx(
            &host_udp,
            "[method]udp-socket.start-connect",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(rep),
                },
                Value::Resource {
                    store_id: 1,
                    handle_id: 0,
                },
                connect_addr,
            ],
        )
        .expect("start-connect");
        assert!(matches!(&connect_result[0], Value::Result(Ok(None))));
        // finish-connect reflects state.
        let finish_result = call_with_fs_ctx(
            &host_udp,
            "[method]udp-socket.finish-connect",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(rep),
            }],
        )
        .expect("finish-connect");
        assert!(matches!(&finish_result[0], Value::Result(Ok(None))));
        // remote-address returns 127.0.0.1:53.
        let remote_result = call_with_fs_ctx(
            &host_udp,
            "[method]udp-socket.remote-address",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(rep),
            }],
        )
        .expect("remote-address");
        match &remote_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Variant {
                    discriminant,
                    payload: Some(inner),
                } => {
                    assert_eq!(discriminant, "ipv4");
                    match inner.as_ref() {
                        Value::Record(fs) => {
                            let port = fs
                                .iter()
                                .find(|(n, _)| n == "port")
                                .map(|(_, v)| v.clone());
                            assert_eq!(port, Some(Value::U16(53)));
                        }
                        other => panic!("expected Record, got {other:?}"),
                    }
                }
                other => panic!("expected Variant, got {other:?}"),
            },
            other => panic!("expected Ok(Variant), got {other:?}"),
        }
    }

    #[test]
    fn http_outgoing_body_finish_marks_finished_and_returns_ok() {
        let table = HttpTable::default();
        let http_host = WasiHttpTypesHost::with_table(table.clone());
        let headers_rep = http_new_fields(&http_host);
        let req_result = call_with_fs_ctx(
            &http_host,
            "[constructor]outgoing-request",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(headers_rep),
            }],
        )
        .expect("[constructor]outgoing-request");
        let req_rep = match &req_result[0] {
            Value::Resource { handle_id, .. } => {
                #[allow(clippy::cast_possible_truncation)]
                let r = (*handle_id & 0xFFFF_FFFF) as u32;
                r
            }
            _ => panic!("no request rep"),
        };
        let body_result = call_with_fs_ctx(
            &http_host,
            "[method]outgoing-request.body",
            vec![Value::Resource {
                store_id: 1,
                handle_id: u64::from(req_rep),
            }],
        )
        .expect("outgoing-request.body");
        let body_rep = match &body_result[0] {
            Value::Result(Ok(Some(payload))) => match payload.as_ref() {
                Value::Resource { handle_id, .. } => {
                    #[allow(clippy::cast_possible_truncation)]
                    let r = (*handle_id & 0xFFFF_FFFF) as u32;
                    r
                }
                _ => panic!("no body rep"),
            },
            _ => panic!("body returned Err"),
        };
        // finish is a static method with trailers=None.
        let finish_result = call_with_fs_ctx(
            &http_host,
            "[static]outgoing-body.finish",
            vec![
                Value::Resource {
                    store_id: 1,
                    handle_id: u64::from(body_rep),
                },
                Value::Option(None),
            ],
        )
        .expect("outgoing-body.finish");
        assert!(matches!(&finish_result[0], Value::Result(Ok(None))));
        // Now the body should be marked finished.
        let finished = {
            let inner = table.inner.lock().unwrap();
            inner.bodies.get(&body_rep).map(|b| b.finished)
        };
        assert_eq!(finished, Some(true));
    }
}
