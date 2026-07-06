//! Pty-flavored `StdinStream` / `StdoutStream` newtypes.
//!
//! # Why this exists
//!
//! wasmtime-wasi 45's built-in async stdio adapters
//! ([`wasmtime_wasi::cli::AsyncStdinStream`] /
//! [`wasmtime_wasi::cli::AsyncStdoutStream`]) hard-code
//! [`IsTerminal::is_terminal`] to `false`
//! (`wasmtime-wasi-45.0.3/src/cli/locked_async.rs:73-77, 156-160`).
//! Guests calling `wasi:cli/terminal-stdin.get-terminal-stdin` see
//! `None`, so any cli-tool that gates a feature on "am I attached to a
//! tty?" — most famously the DuckDB shell, which drops its `D ` prompt
//! and switches to line-buffered mode when not attached to a terminal
//! — regresses when we move it from a subprocess (real slave fd
//! inherited as fds 0/1/2) into an embedded wasmtime cell.
//!
//! Owning newtypes around the async stdio adapters lets us override
//! `is_terminal` while delegating everything else to the built-in
//! implementations (which correctly handle the shared
//! `Arc<Mutex<AsyncReadStream>>` / `AsyncWriteStream` state that the
//! wasip2 `stdin.get-stdin` / `stdout.get-stdout` multi-view contract
//! requires).
//!
//! # Load-bearing contract
//!
//! For all three newtypes, `is_terminal()` MUST return `true`.  This
//! is the single property Phase 3's `pty_interactive_repl` canary
//! validates — it asserts on the `D ` prompt appearing, which only
//! happens if the guest's `terminal-stdin` check succeeds.
//!
//! # Usage from execd's `EmbeddedBackend` (Stage 3)
//!
//! `openpty(3)` yields master+slave fds.  execd keeps the master and
//! dups the slave three times.  Each dup becomes a
//! `tokio::fs::File` (via `File::from_std(File::from(fd))`) and is
//! passed to [`PtyStdin::new`] / [`PtyStdout::new`] / [`PtyStderr::new`].
//! The resulting streams go into `WasiCtxBuilder::stdin/stdout/stderr`.

use std::pin::Pin;

use tokio::io::{AsyncRead, AsyncWrite};
use wasmtime_wasi::cli::{AsyncStdinStream, AsyncStdoutStream, IsTerminal, StdinStream, StdoutStream};
// `InputStream` and `OutputStream` are re-exported from `wasmtime_wasi::p2`
// (see wasmtime-wasi-45.0.3/src/p2/mod.rs:256) — we take them from there
// so we don't need a separate `wasmtime-wasi-io` workspace dep.
use wasmtime_wasi::p2::{InputStream, OutputStream};

/// Default write budget for [`PtyStdout`] / [`PtyStderr`]'s inner
/// [`AsyncStdoutStream`].  4 MiB matches the batch-path
/// `MemoryOutputPipe` cap; a chatty tty-mode guest still exits with
/// an obvious "capacity exceeded" trap rather than a silent OOM.
const DEFAULT_PTY_STDOUT_BUDGET: usize = 4 * 1024 * 1024;

/// A `StdinStream` backed by the slave side of an `openpty(3)` pair,
/// wrapped in an [`AsyncStdinStream`] but reporting `is_terminal =
/// true`.
///
/// Construct via [`PtyStdin::new(tokio::fs::File)`].  The `File`
/// wraps a `dup(2)` of the slave fd — execd owns the original.
///
/// # Concurrency
///
/// Delegates `p2_stream` to the inner `AsyncStdinStream`, so multiple
/// guest-side handles ("give me another stdin, please") share the
/// same underlying `Arc<Mutex<AsyncReadStream>>` — the wasip2
/// "get-stdin from many linked components" contract is preserved
/// verbatim.
pub struct PtyStdin {
    inner: AsyncStdinStream,
}

impl PtyStdin {
    /// Wrap a tokio `File` opened on a pty slave fd.  The caller is
    /// responsible for the fd being a valid pty slave — nothing in
    /// this newtype checks or configures termios.
    pub fn new(file: tokio::fs::File) -> Self {
        Self {
            inner: AsyncStdinStream::new(file),
        }
    }

    /// Wrap any `AsyncRead` that logically represents a tty.  Used by
    /// the test suite to feed synthesized bytes through the same
    /// `is_terminal=true` path without needing a real openpty.
    pub fn from_async_read<R>(reader: R) -> Self
    where
        R: AsyncRead + Send + Sync + 'static,
    {
        Self {
            inner: AsyncStdinStream::new(reader),
        }
    }
}

impl IsTerminal for PtyStdin {
    fn is_terminal(&self) -> bool {
        // The whole point of this crate module.  A false here would
        // silently drop the DuckDB `D ` prompt (and every other
        // tty-checking cli-tool's interactive banner).
        true
    }
}

impl StdinStream for PtyStdin {
    fn async_stream(&self) -> Box<dyn AsyncRead + Send + Sync> {
        self.inner.async_stream()
    }
    fn p2_stream(&self) -> Box<dyn InputStream> {
        // Delegate to the inner AsyncStdinStream::p2_stream, which
        // preserves the shared-state Arc<Mutex<AsyncReadStream>>
        // semantics — multiple guest-side views on the same underlying
        // stream must synchronize their progress.
        self.inner.p2_stream()
    }
}

/// A `StdoutStream` backed by the slave side of an `openpty(3)` pair,
/// wrapped in an [`AsyncStdoutStream`] but reporting `is_terminal =
/// true`.
///
/// See [`PtyStdin`] for the wider motivation.  Stdout and stderr are
/// two independent streams from wasip2's perspective even though they
/// end up interleaved on the pty master — this newtype just makes
/// each one look like a tty.
pub struct PtyStdout {
    inner: AsyncStdoutStream,
}

impl PtyStdout {
    /// Wrap a tokio `File` opened on a pty slave fd with the default
    /// write budget ([`DEFAULT_PTY_STDOUT_BUDGET`]).
    pub fn new(file: tokio::fs::File) -> Self {
        Self::with_budget(DEFAULT_PTY_STDOUT_BUDGET, file)
    }

    /// Wrap a tokio `File` opened on a pty slave fd with a custom
    /// write budget.  See [`AsyncStdoutStream::new`] for what "budget"
    /// means — it caps the outstanding buffered bytes before write
    /// backpressure kicks in.
    pub fn with_budget(budget: usize, file: tokio::fs::File) -> Self {
        Self {
            inner: AsyncStdoutStream::new(budget, file),
        }
    }

    /// Wrap any `AsyncWrite` that logically represents a tty.  Used
    /// by the test suite to sink writes through the same
    /// `is_terminal=true` path without a real openpty.
    pub fn from_async_write<W>(budget: usize, writer: W) -> Self
    where
        W: AsyncWrite + Send + Sync + 'static,
    {
        Self {
            inner: AsyncStdoutStream::new(budget, writer),
        }
    }
}

impl IsTerminal for PtyStdout {
    fn is_terminal(&self) -> bool {
        true
    }
}

impl StdoutStream for PtyStdout {
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        self.inner.async_stream()
    }
    fn p2_stream(&self) -> Box<dyn OutputStream> {
        self.inner.p2_stream()
    }
}

/// A `StdoutStream` backed by the slave side of an `openpty(3)` pair,
/// wrapped in an [`AsyncStdoutStream`] but reporting `is_terminal =
/// true`.  Semantically identical to [`PtyStdout`] — this is a
/// separate type to preserve the wasip2 assumption that
/// `stdout.get-stdout` and `stderr.get-stderr` yield independent
/// stream views, and to keep type-level provenance clear at
/// `WasiCtxBuilder::stderr` call sites.
pub struct PtyStderr {
    inner: AsyncStdoutStream,
}

impl PtyStderr {
    /// See [`PtyStdout::new`].
    pub fn new(file: tokio::fs::File) -> Self {
        Self::with_budget(DEFAULT_PTY_STDOUT_BUDGET, file)
    }

    /// See [`PtyStdout::with_budget`].
    pub fn with_budget(budget: usize, file: tokio::fs::File) -> Self {
        Self {
            inner: AsyncStdoutStream::new(budget, file),
        }
    }

    /// See [`PtyStdout::from_async_write`].
    pub fn from_async_write<W>(budget: usize, writer: W) -> Self
    where
        W: AsyncWrite + Send + Sync + 'static,
    {
        Self {
            inner: AsyncStdoutStream::new(budget, writer),
        }
    }
}

impl IsTerminal for PtyStderr {
    fn is_terminal(&self) -> bool {
        true
    }
}

impl StdoutStream for PtyStderr {
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        self.inner.async_stream()
    }
    fn p2_stream(&self) -> Box<dyn OutputStream> {
        self.inner.p2_stream()
    }
}

// Silence the "unused import" lint if the `Pin` re-export is ever
// removed — it's only referenced implicitly through the async traits
// today, and the explicit `use` above keeps the compile clean without
// having to depend on the trait-object internals of wasmtime-wasi.
#[allow(dead_code)]
fn _pin_is_used_indirectly<T>(_x: Pin<Box<T>>) {}
