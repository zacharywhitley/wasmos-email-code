//! Tests for [`PtyStdin`], [`PtyStdout`], and [`PtyStderr`] — the
//! three newtype wrappers around wasmtime-wasi 45's async stdio
//! adapters that override `IsTerminal::is_terminal()` to `true`.
//!
//! The load-bearing property: **`is_terminal()` MUST return `true`**.
//! Every other pty-migration failure mode chains off this one — if
//! the guest's `wasi:cli/terminal-stdin.get-terminal-stdin` returns
//! `None`, tty-checking cli-tools (DuckDB shell, mysql client, and
//! friends) silently drop their interactive banner and behave as if
//! piped.  Our `EmbeddedBackend` cannot ship that regression.
//!
//! We also validate that the delegation to the inner
//! `AsyncStdinStream` / `AsyncStdoutStream` compiles cleanly through
//! `WasiCtxBuilder::stdin/stdout/stderr` — the
//! `pty_streams_can_be_installed_on_wasi_ctx_builder` test is the
//! load-bearing compile-time check that execd's Stage 3
//! `EmbeddedBackend` wire-up will typecheck.

use tokio::io::duplex;
use wasmtime_wasi::WasiCtxBuilder;
use wasmtime_wasi::cli::IsTerminal;

use webmachine_runtime::{PtyStderr, PtyStdin, PtyStdout};

#[tokio::test]
async fn pty_stdin_reports_is_terminal_true() {
    // AsyncStdinStream wraps an AsyncRead.  We use a duplex pair
    // instead of an actual pty because openpty is annoying to set up
    // in unit tests and the point of this test is `is_terminal`, not
    // pty semantics.
    let (_writer, reader) = duplex(64);
    let stdin = PtyStdin::from_async_read(reader);
    assert!(
        stdin.is_terminal(),
        "PtyStdin::is_terminal MUST be true — this is the load-bearing property"
    );
}

#[tokio::test]
async fn pty_stdout_reports_is_terminal_true() {
    let (writer, _reader) = duplex(64);
    let stdout = PtyStdout::from_async_write(4 * 1024, writer);
    assert!(
        stdout.is_terminal(),
        "PtyStdout::is_terminal MUST be true"
    );
}

#[tokio::test]
async fn pty_stderr_reports_is_terminal_true() {
    let (writer, _reader) = duplex(64);
    let stderr = PtyStderr::from_async_write(4 * 1024, writer);
    assert!(
        stderr.is_terminal(),
        "PtyStderr::is_terminal MUST be true"
    );
}

/// Sanity check: the wasmtime-wasi built-in `AsyncStdoutStream`
/// (which our newtype wraps) reports `false`.  If wasmtime-wasi
/// upstream ever changes this, our workaround becomes redundant and
/// we can revisit — this test catches that day.
#[tokio::test]
async fn built_in_async_stdout_reports_is_terminal_false() {
    use wasmtime_wasi::cli::AsyncStdoutStream;
    let (writer, _reader) = duplex(64);
    let inner = AsyncStdoutStream::new(4 * 1024, writer);
    assert!(
        !inner.is_terminal(),
        "wasmtime-wasi's AsyncStdoutStream is expected to hard-code is_terminal=false; \
         if this test fails, the PtyStdout newtype is no longer necessary — consider retiring it"
    );
}

/// PtyStdin/PtyStdout/PtyStderr all satisfy the
/// `WasiCtxBuilder::stdin/stdout/stderr` trait bounds (StdinStream +
/// 'static / StdoutStream + 'static).  If this compiles, the wire-up
/// in execd's Stage 3 `EmbeddedBackend` will typecheck too.
#[tokio::test]
async fn pty_streams_can_be_installed_on_wasi_ctx_builder() {
    let (_w0, r0) = duplex(64);
    let (w1, _r1) = duplex(64);
    let (w2, _r2) = duplex(64);
    let stdin = PtyStdin::from_async_read(r0);
    let stdout = PtyStdout::from_async_write(4 * 1024, w1);
    let stderr = PtyStderr::from_async_write(4 * 1024, w2);

    let mut builder = WasiCtxBuilder::new();
    builder.stdin(stdin).stdout(stdout).stderr(stderr);
    let _ctx = builder.build();
}
