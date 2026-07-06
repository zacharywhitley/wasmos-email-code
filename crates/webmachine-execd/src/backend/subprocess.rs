//! [`SubprocessBackend`] — today's `wasmtime run` / `ducklink
//! run-tool` spawn path, wrapped in the [`CellBackend`] trait.
//!
//! This is a lift-and-shift of the pre-Phase-3 `CellManager::start` /
//! `poll_exit` / `read_output` / `write_input` / `stop` logic.  Every
//! error string, every drain_pipe pattern, every pty setup is
//! preserved byte-for-byte — the whole point of Stage 2 is that
//! flipping `execution.mode = "subprocess"` (the default) is a
//! behavior-identical no-op.
//!
//! # State ownership
//!
//! The backend owns:
//!
//! * `child: Option<tokio::process::Child>` — set at `start`, taken
//!   at `poll_exit`/`stop`.
//! * `output: Arc<Mutex<Vec<u8>>>` — shared with the drain-pipe /
//!   pty-master tasks the backend spawned at `start`.
//! * `stdin: Option<Arc<Mutex<std::fs::File>>>` — pty master, for
//!   interactive cells only.  `None` on batch cells.
//! * `exit_code: Option<i32>` — memoized once `poll_exit` observes
//!   termination.
//!
//! # Interactive vs batch
//!
//! Decided at construction time from [`crate::config::ExecConfig::interactive`].
//! Interactive → pty allocation + master-reader std::thread.  Batch →
//! `Stdio::piped()` + two `tokio::spawn(drain_pipe(..))` tasks.  Both
//! feed the same `output` buffer so `read_output` is impl-agnostic.

use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use tokio::process::Child;

use webmachine_types::execution::{ExecutionRequest, StopReason};

use crate::config::ExecConfig;

use super::{BackendHandle, CellBackend};

/// The parity path.  Behavior-identical to pre-Phase-3 cell.rs.
pub struct SubprocessBackend {
    /// Snapshot of the launch parameters — runtime program, path,
    /// component_path, extensions_dir, interactive flag.  Cloned at
    /// construction so a later config change doesn't retroactively
    /// affect a running cell.
    config: ExecConfig,
    /// Whether this cell was launched interactively — mirrored on
    /// [`Self::is_interactive`].  Snapshot at construction from
    /// `config.interactive`.
    interactive: bool,
    /// Shared output buffer.  Fed by the pty-master reader (interactive)
    /// or the two `drain_pipe` tasks (batch).  Served verbatim by
    /// `read_output`.
    output: Arc<Mutex<Vec<u8>>>,
    /// The spawned child.  `Some` between `start` and terminal
    /// `poll_exit` / `stop`.
    child: Option<Child>,
    /// Pty master, opened for writing.  `Some` only for interactive
    /// cells — batch cells return the "no stdin channel" error.
    stdin: Option<Arc<Mutex<std::fs::File>>>,
    /// Memoized exit code once `poll_exit` observes termination.
    exit_code: Option<i32>,
    /// Structured stop reason.  Populated at first terminal transition.
    stop_reason: Option<StopReason>,
    /// Tracing span that scopes every log line emitted by this cell's
    /// lifecycle.  Entered around every drain_pipe spawn + kill().  A
    /// dedicated span (not just a `#[instrument]`) lets the pty-reader
    /// std::thread carry the same fields via [`tracing::Span::enter`]
    /// on the blocking side too.  Constructed at `start` from
    /// `(cell_id, pid)`, so the runtime_id-suffix of every subsequent
    /// log line is stable across the cell's whole lifetime.
    span: Option<tracing::Span>,
}

impl SubprocessBackend {
    /// Construct.  Snapshots `interactive` from the config so `start`
    /// / `is_interactive` observe the same value even if the operator
    /// mutates the config after this backend is built.
    pub fn new(config: ExecConfig) -> Self {
        let interactive = config.interactive;
        Self {
            config,
            interactive,
            output: Arc::new(Mutex::new(Vec::new())),
            child: None,
            stdin: None,
            exit_code: None,
            stop_reason: None,
            span: None,
        }
    }
}

#[async_trait]
impl CellBackend for SubprocessBackend {
    async fn prepare(&mut self, _req: &ExecutionRequest) -> Result<(), String> {
        // Subprocess needs nothing before spawn — file materialization
        // is already CellManager's job via ArtifactCache.  Idempotent
        // no-op.
        Ok(())
    }

    async fn start(&mut self) -> Result<BackendHandle, String> {
        // Runtime selection (config.runtime).  Byte-identical to the
        // pre-Phase-3 branch in cell.rs.  The duckdb cli-tool runs
        // under "ducklink" so a `LOAD <name>` inside the real DuckDB
        // shell dispatches shell -> ducklink runtime -> resident
        // componentized extension wasm.  Everything else runs under
        // plain `wasmtime run`.
        let mut cmd = if self.config.runtime == "ducklink" {
            let bin = self.config.runtime_path.clone()
                .or_else(|| std::env::var("DUCKLINK_PATH").ok())
                .unwrap_or_else(|| "ducklink".into());
            let mut c = tokio::process::Command::new(bin);
            c.arg("run-tool").arg(&self.config.component_path);
            if let Some(dir) = &self.config.extensions_dir {
                c.arg("--extensions-dir").arg(dir);
            }
            c
        } else {
            let mut c = tokio::process::Command::new(
                self.config.runtime_path.clone()
                    .or_else(|| std::env::var("WASMTIME_PATH").ok())
                    .unwrap_or_else(|| "wasmtime".into())
            );
            c.arg("run")
                // Enable the standardized wasm exception-handling
                // proposal.  cli-tool components built from C/C++ with
                // -fwasm-exceptions (e.g. the real DuckDB shell,
                // examples/tools/duckdb.tool.json) use try_table/throw_ref
                // and otherwise fail to even parse ("exception refs not
                // supported without the exception handling feature").
                // Permissive: modules that don't use exceptions are
                // unaffected.
                .arg("-W").arg("exceptions=y")
                .arg("-S").arg("http")
                .arg("-S").arg("inherit-network")
                .arg("--dir").arg(".::/")
                .arg("--env").arg("V86_MODE=linux")
                .arg(&self.config.component_path);
            c
        };
        let interactive = self.interactive;
        let output = self.output.clone();

        let (child, stdin_handle) = if interactive {
            // Interactive: allocate a pty, hand the slave to the child
            // as stdin/stdout/stderr (its line discipline does
            // cooked-mode echo + backspace), keep the master to bridge
            // the cell stream protocol.
            let pty = crate::pty::openpty().map_err(|e| format!("openpty: {}", e))?;
            crate::pty::set_winsize(
                std::os::fd::AsRawFd::as_raw_fd(&pty.slave),
                24,
                120,
            );
            // The child needs three independent fds for stdio.
            let s_raw = std::os::fd::AsRawFd::as_raw_fd(&pty.slave);
            let cin = crate::pty::dup(s_raw).map_err(|e| format!("dup slave: {}", e))?;
            let cout = crate::pty::dup(s_raw).map_err(|e| format!("dup slave: {}", e))?;
            let cerr = crate::pty::dup(s_raw).map_err(|e| format!("dup slave: {}", e))?;
            cmd.stdin(std::process::Stdio::from(cin))
                .stdout(std::process::Stdio::from(cout))
                .stderr(std::process::Stdio::from(cerr));

            let child = cmd.spawn().map_err(|e| format!("spawn: {}", e))?;
            // Drop our copy of the slave so EOF propagates once the
            // child exits.
            drop(pty.slave);

            // Master → output buffer (a blocking reader thread; the
            // master is a single fd so we dup it: one copy reads, one
            // copy writes stdin).
            let m_raw = std::os::fd::AsRawFd::as_raw_fd(&pty.master);
            let read_fd = crate::pty::dup(m_raw).map_err(|e| format!("dup master: {}", e))?;
            let reader_file: std::fs::File = read_fd.into();
            let out_for_reader = output.clone();
            std::thread::spawn(move || {
                use std::io::Read;
                let mut file = reader_file;
                let mut buf = [0u8; 8192];
                loop {
                    match file.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            // parking_lot::Mutex::lock never returns
                            // Result — no poisoning to check.
                            out_for_reader.lock().extend_from_slice(&buf[..n]);
                        }
                        // EIO is how a pty master reports the slave
                        // closed.
                        Err(_) => break,
                    }
                }
            });

            let writer_file: std::fs::File = pty.master.into();
            (child, Some(Arc::new(Mutex::new(writer_file))))
        } else {
            // Batch: unchanged piped capture path.  We additionally
            // drain the pipes into the output buffer so the stream
            // protocol can serve the tool's stdout/stderr and exit
            // code (previously the pipes were never consumed).
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            let mut child = cmd.spawn().map_err(|e| format!("spawn: {}", e))?;
            if let Some(out) = child.stdout.take() {
                let buf = output.clone();
                tokio::spawn(drain_pipe(out, buf));
            }
            if let Some(err) = child.stderr.take() {
                let buf = output.clone();
                tokio::spawn(drain_pipe(err, buf));
            }
            (child, None)
        };

        let pid = child.id().unwrap_or(0);
        let runtime_id = format!("pid-{}", pid);
        // Structured cell span — every log line from this cell's
        // lifetime (drain_pipe warns, stop() info, panic reports)
        // carries `cell.runtime_id` and `cell.pid` as fields.  The
        // cell.rs layer adds `cell_id` + `machine_id` fields at its
        // wrapping span.  Log at info at start so operators see the
        // pid attached to the runtime_id in one line.
        let span = tracing::info_span!(
            "cell.subprocess",
            runtime_id = %runtime_id,
            pid = pid,
            interactive = interactive,
        );
        span.in_scope(|| {
            tracing::info!("subprocess cell spawned");
        });
        self.child = Some(child);
        self.stdin = stdin_handle;
        self.exit_code = None;
        self.stop_reason = None;
        self.span = Some(span);

        Ok(BackendHandle { runtime_id })
    }

    fn poll_exit(&mut self) -> Option<i32> {
        if let Some(code) = self.exit_code {
            return Some(code);
        }
        if let Some(child) = self.child.as_mut() {
            if let Ok(Some(status)) = child.try_wait() {
                // Signal-death carries an exit code of None on Unix —
                // Command::Status::code returns None and we synthesize
                // a HostError with the signal number so operators can
                // distinguish "exited(0)" from "SIGKILL".  For the
                // normal-exit path we record ExitCode(code).
                let code = status.code().unwrap_or(-1);
                self.exit_code = Some(code);
                if self.stop_reason.is_none() {
                    self.stop_reason = Some(match status.code() {
                        Some(c) => StopReason::ExitCode(c),
                        None => {
                            #[cfg(unix)]
                            {
                                use std::os::unix::process::ExitStatusExt;
                                match status.signal() {
                                    Some(sig) => StopReason::HostError(
                                        format!("child killed by signal {}", sig),
                                    ),
                                    None => StopReason::HostError(
                                        "child exited without status".into(),
                                    ),
                                }
                            }
                            #[cfg(not(unix))]
                            {
                                StopReason::HostError("child exited without status".into())
                            }
                        }
                    });
                }
                if let Some(span) = self.span.as_ref() {
                    span.in_scope(|| {
                        tracing::info!(exit_code = code, "subprocess cell exited");
                    });
                }
                self.child = None;
                self.stdin = None;
                return Some(code);
            }
        }
        None
    }

    fn read_output(&self, from: usize) -> Result<(Vec<u8>, usize), String> {
        let out = self.output.lock();
        let total = out.len();
        let start = from.min(total);
        Ok((out[start..].to_vec(), total))
    }

    fn write_input(&self, data: &[u8]) -> Result<usize, String> {
        let handle = self.stdin.as_ref()
            .ok_or("cell is not interactive (no stdin channel)")?;
        use std::io::Write;
        let mut file = handle.lock();
        file.write_all(data).map_err(|e| format!("write stdin: {}", e))?;
        file.flush().map_err(|e| format!("flush stdin: {}", e))?;
        Ok(data.len())
    }

    async fn stop(&mut self) -> Result<(), String> {
        if let Some(ref mut child) = self.child {
            let _ = child.kill().await;
        }
        // Only stamp Interrupt if we don't already have a terminal
        // reason (poll_exit may have raced ahead of us).
        if self.stop_reason.is_none() {
            self.stop_reason = Some(StopReason::Interrupt);
        }
        if let Some(span) = self.span.as_ref() {
            span.in_scope(|| {
                tracing::info!("subprocess cell stopped by host");
            });
        }
        self.child = None;
        self.stdin = None;
        Ok(())
    }

    fn is_interactive(&self) -> bool {
        self.interactive
    }

    fn stop_reason(&self) -> Option<StopReason> {
        self.stop_reason.clone()
    }

    fn debug_info(&self, _backtrace: bool) -> serde_json::Value {
        let pid = self.child.as_ref().and_then(|c| c.id()).unwrap_or(0);
        serde_json::json!({
            "backend": "subprocess",
            "runtime": self.config.runtime,
            "pid": pid,
            "interactive": self.interactive,
            "exit_code": self.exit_code,
            "stop_reason": self.stop_reason,
        })
    }
}

/// Copy a piped child stream (batch mode) into the shared output
/// buffer.  Byte-identical to the pre-Phase-3 `cell.rs::drain_pipe`.
async fn drain_pipe<R>(mut reader: R, output: Arc<Mutex<Vec<u8>>>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                // parking_lot::Mutex never poisons.
                output.lock().extend_from_slice(&buf[..n]);
            }
            Err(_) => break,
        }
    }
}
