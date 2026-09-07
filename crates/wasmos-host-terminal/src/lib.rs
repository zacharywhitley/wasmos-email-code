//! Abstraction-side satisfier for `wasmos:host/terminal@0.1.0`.
//!
//! A guest that imports the WIT interface at
//! `wit/deps/wasmos-host/terminal.wit` calls
//! `open(spawn-options) -> result<pty, terminal-error>` to hand
//! the host a subprocess spec, then uses the returned `pty`
//! resource to write keystrokes, read output bytes, and resize
//! the tty. This crate wires that interface to a native
//! `HostTerminalBackend` — `portable-pty` by default,
//! caller-supplied for tests or narrower deployments.
//!
//! ## Wire shape
//!
//! Mirrors `wasmos-artifact-service-host`:
//!
//!   * WIT-record + WIT-variant Rust mirrors ([`SpawnOptions`],
//!     [`TerminalError`]) at the crate root, `derive(WitRecord)` /
//!     `derive(WitVariant)` letting the `#[host_iface(sync)]`
//!     classifier lift them from `Value` and back.
//!   * A trait ([`HostTerminalBackend`] + [`PtySession`]) so
//!     embedders can substitute the pty machinery.
//!   * A handler ([`abstraction::HostTerminalService`]) that
//!     owns a backend, mints `pty` resources per successful
//!     `open`, and dispatches `[method]pty.*` /
//!     `[resource-drop]pty` against the side table.
//!
//! ## Resource lifecycle
//!
//! Each successful `open()` allocates a fresh 32-bit `rep`,
//! stashes the spawned [`PtySession`] in a per-instance side
//! table keyed by `rep`, and hands the guest a
//! [`Resource<PtyResource>`]. `pty.write` / `pty.read` /
//! `pty.resize` / `pty.close` look the session back up by
//! `rep`; `[resource-drop]pty` removes it. A `close` call
//! transitions the session to closed but leaves the side-table
//! entry in place (subsequent reads return `closed`, matching
//! the WIT contract) until the guest drops the handle.
//!
//! ## Blocking discipline
//!
//! `PtySession::read` blocks until the pty has data or the
//! subprocess exits. The `#[host_iface(sync)]` dispatcher runs
//! sync handlers on blocking threads (matching
//! `wasmos-artifact-service-host`'s I/O), so a blocked reader
//! costs one thread per open pty — reasonable for the
//! terminal-server use case where the guest is inherently
//! bounded by user-visible sessions.

#![deny(missing_docs)]

pub mod abstraction;
pub mod portable_pty_backend;

pub use abstraction::{install_matching, HostTerminalService, TerminalServiceInstallation};
pub use portable_pty_backend::PortablePtyBackend;

use wasmos_runtime_api::{WitRecord, WitVariant};

/// Mirror of the WIT `wasmos:host/terminal.terminal-error`
/// variant. Four arms per the WIT — `unauthorized` (grant
/// missing), `spawn-failed(string)` (OS refused the spawn),
/// `io(string)` (post-spawn pty I/O failure), `closed` (the
/// subprocess exited or `close` was called).
#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum TerminalError {
    /// Invocation lacks a matching grant for
    /// `terminal.open(argv0-pattern)`. Caller SHOULD NOT retry
    /// without re-obtaining a grant.
    Unauthorized,
    /// The host tried to spawn the subprocess and the OS
    /// refused. String is a diagnostic; callers SHOULD NOT
    /// branch on its content.
    SpawnFailed(String),
    /// A post-spawn pty I/O operation failed. Recoverable at
    /// the caller's discretion.
    Io(String),
    /// The pty was closed — the subprocess exited or `close`
    /// was called. In-flight reads resolve here.
    Closed,
}

/// Mirror of the WIT `wasmos:host/terminal.spawn-options`
/// record. Field names are the Rust-idiomatic snake_case forms;
/// `#[derive(WitRecord)]` auto-kebabs them at wire time.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct SpawnOptions {
    /// Argument vector. `argv[0]` is the executable path or
    /// a `PATH`-resolved name. Empty argv is
    /// `TerminalError::SpawnFailed`.
    pub argv: Vec<String>,
    /// Working directory for the spawned process; `None`
    /// inherits the host's cwd.
    pub cwd: Option<String>,
    /// Environment (key, value). Replaces the host's env
    /// entirely — caller merges upstream if they want a
    /// combined view.
    pub env: Vec<(String, String)>,
    /// Starting terminal width in character cells. Zero is
    /// `TerminalError::SpawnFailed`.
    pub cols: u16,
    /// Starting terminal height in character cells. Zero is
    /// `TerminalError::SpawnFailed`.
    pub rows: u16,
}

/// A backend that satisfies `wasmos:host/terminal`. The default
/// shipped backend is [`PortablePtyBackend`]; embedders that
/// need a mock (tests) or a stripped-down shell (sandboxed
/// deployments) implement this trait themselves and hand it to
/// [`HostTerminalService::new`].
///
/// The handler ([`abstraction::HostTerminalService`]) wraps the
/// backend and exposes it through a `SyncHostCall` dispatcher.
pub trait HostTerminalBackend: Send + Sync {
    /// Spawn a subprocess in a pty per `opts`, returning a
    /// session handle. `argv[0]` empty, or `cols`/`rows` zero,
    /// surfaces as [`TerminalError::SpawnFailed`] — the backend
    /// SHOULD short-circuit these before touching the OS.
    fn spawn(&self, opts: SpawnOptions) -> Result<Box<dyn PtySession>, TerminalError>;
}

/// A live pty session. Methods correspond one-for-one to the
/// WIT `pty` resource methods. Implementations MUST be
/// `Send + 'static` — the abstraction handler stores sessions
/// in a `Mutex<Box<dyn PtySession>>` inside a `HashMap` and
/// moves the box across handler invocations that may land on
/// different threads.
///
/// After [`Self::close`], subsequent [`Self::read`] /
/// [`Self::write`] / [`Self::resize`] calls MUST return
/// [`TerminalError::Closed`].
pub trait PtySession: Send + 'static {
    /// Send `data` to the subprocess as if typed at the tty.
    /// Buffering is implementation-defined; callers MUST NOT
    /// assume the write is atomic across arbitrarily-sized
    /// `data`.
    fn write(&mut self, data: &[u8]) -> Result<(), TerminalError>;

    /// Receive the next chunk of bytes emitted by the
    /// subprocess. Blocks until data is available or the
    /// subprocess exits. Chunk boundaries are implementation-
    /// defined.
    fn read(&mut self) -> Result<Vec<u8>, TerminalError>;

    /// Resize the tty to `cols` x `rows` cells. The subprocess
    /// SHOULD receive `SIGWINCH` (or Windows equivalent).
    fn resize(&mut self, cols: u16, rows: u16) -> Result<(), TerminalError>;

    /// Close the pty. Sends `SIGHUP` (or Windows equivalent)
    /// to the subprocess; escalates to `SIGKILL` if the
    /// process doesn't exit within an implementation-defined
    /// grace period. Idempotent; a second close is a no-op.
    /// In-flight reads on the same session resolve with
    /// [`TerminalError::Closed`].
    fn close(&mut self);

    /// Block until the subprocess exits, return its numeric
    /// exit code. Idempotent — subsequent calls return the
    /// cached code without re-blocking. On platforms where
    /// the OS surfaces a signal instead of a numeric code,
    /// implementations MAY return a negative sentinel; callers
    /// MUST NOT branch on the specific negative value.
    fn wait(&mut self) -> Result<i32, TerminalError>;
}
