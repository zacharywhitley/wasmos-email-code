//! `v86:posix-host/v86-posix-host` — wasm component exporting
//! `v86:posix/process@0.1.0`, backed by a file mailbox at
//! `/workspace/posix-mailbox/` that an in-guest helper drains via
//! fork/execve.
//!
//! Drop-in replacement for `v86-posix-stub`: same export world, different
//! content digest. Swap `V86_POSIX_COMPONENT_WASM` at compose time to
//! switch from stub to this artifact.
//!
//! See [`~/git/v86/docs/posix-spawn-impl.md`] for the full design,
//! including the phased plan and the wire format.
//!
//! ## Status: Phase 3a — split-spawn + signals
//!
//! * Phase 1: spawn + wait, INHERIT / NULL stdio ✅
//! * Phase 2: capture-only stdout / stderr piping ✅
//! * Phase 3a: split-spawn responses, real pids, signal delivery ✅
//! * Phase 3b: stdin piping via FIFOs ⏸ (returns InvalidArgument today)
//!
//! `spawn()` polls only the `started` response, so it returns as soon
//! as the helper has forked the child — multiple in-flight spawns are
//! naturally supported. `wait` / `try_wait` poll the `exit` response.
//! `signal` writes a `signal-<seq>-<signum>.txt.ready` marker the
//! helper consumes in its main loop.

#[allow(dead_code, async_fn_in_trait, unused_imports, clippy::all)]
mod v86_posix_host;

mod mailbox;

use v86_posix_host::exports::v86::posix::process::{
    ExitStatus, Guest, GuestProcess, InputStream, OutputStream, Process, SignalError,
    SpawnError, SpawnOptions, StdioSpec,
};

use mailbox::Mailbox;
use v86_posix_wire::{
    ExitOutcome, SignalRequest, SpawnFailKind, SpawnRequest, SpawnStartOutcome,
    WIRE_VERSION,
};

struct Component;

/// A process spawned through the helper. Phase 3a: pid is set from the
/// started response, returned to the caller right away; exit status
/// arrives later via the exit response (polled by `wait` / `try_wait`).
pub struct PosixProcess {
    seq: u64,
    /// Real guest PID returned by the helper in `STARTED <pid>`.
    pid: u32,
    /// Cached exit status, populated lazily by `wait` / `try_wait`.
    cached_status: std::cell::Cell<Option<ExitStatus>>,
    /// Phase 3b: was stdin=Piped? `take_stdin` opens the helper-created
    /// FIFO for writing on first call; subsequent calls return None.
    stdin_pending: std::cell::Cell<bool>,
    stdout_pending: std::cell::Cell<bool>,
    stderr_pending: std::cell::Cell<bool>,
}

impl PosixProcess {
    /// Fetch the cached status or block on the exit response, populating
    /// the cache. Returns `None` on poll-timeout when `blocking == false`.
    fn fetch_status(&self, blocking: bool) -> Option<ExitStatus> {
        if let Some(s) = self.cached_status.get() {
            return Some(s);
        }
        let mailbox = match Mailbox::default_for_component() {
            Ok(m) => m,
            Err(_) => return None,
        };
        let outcome = if blocking {
            Some(mailbox.wait_for_exit(self.seq).ok()?)
        } else {
            mailbox.try_read_exit(self.seq).ok()?
        };
        let status = match outcome? {
            ExitOutcome::Exited { code } => ExitStatus::Exited(code),
            ExitOutcome::Signaled { signum } => ExitStatus::Signaled(signum),
        };
        self.cached_status.set(Some(status));
        Some(status)
    }
}

impl GuestProcess for PosixProcess {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn take_stdin(&self) -> Option<OutputStream> {
        if !self.stdin_pending.replace(false) {
            return None;
        }
        // Helper mkfifo'd this path before fork; the child's read-side
        // open is blocked waiting for us to attach as writer. Opening
        // here unblocks the child's stdin read loop. Closing the
        // returned stream signals EOF to the child.
        mailbox::open_stdin_fifo(self.seq).ok()
    }

    fn take_stdout(&self) -> Option<InputStream> {
        if !self.stdout_pending.replace(false) {
            return None;
        }
        // Phase 2 capture: child has exited by the time the caller
        // reaches take_stdout via Popen.stdout → communicate(), since
        // communicate calls wait() after the reads complete. The
        // capture file is fully written.
        let _ = self.fetch_status(true);
        mailbox::open_capture_stream(self.seq, "stdout").ok()
    }

    fn take_stderr(&self) -> Option<InputStream> {
        if !self.stderr_pending.replace(false) {
            return None;
        }
        let _ = self.fetch_status(true);
        mailbox::open_capture_stream(self.seq, "stderr").ok()
    }

    fn signal(&self, signum: u32) -> Result<(), SignalError> {
        // If we've already cached an exit status, the child is gone.
        if self.cached_status.get().is_some() {
            return Err(SignalError::NoSuchProcess);
        }
        // The marker file is a synchronous dispatch — the helper's main
        // loop polls every POSIX_HELPER_POLL_INTERVAL (~50ms by default),
        // so signal latency is bounded by that, not by helper compute.
        let mailbox =
            Mailbox::default_for_component().map_err(|_| SignalError::NoSuchProcess)?;
        let req = SignalRequest {
            version: WIRE_VERSION,
            seq: self.seq,
            signum,
        };
        mailbox
            .send_signal(&req)
            .map_err(|_| SignalError::NoSuchProcess)
    }

    fn wait(&self) -> ExitStatus {
        self.fetch_status(true).unwrap_or(ExitStatus::Exited(-1))
    }

    fn try_wait(&self) -> Option<ExitStatus> {
        self.fetch_status(false)
    }
}

impl Drop for PosixProcess {
    fn drop(&mut self) {
        // If the caller drops the Process without ever waiting, the helper
        // is left holding an exit response we never read + capture files.
        // Best-effort drain in the background — if the helper hasn't
        // written exit yet (the child is still running), this is a no-op
        // and the helper will write into a now-detached mailbox slot. The
        // alternative is leaking up to ~1 KB per dropped Process, which
        // is acceptable; failing here would be worse.
        let _ = self.fetch_status(false);
        if let Ok(m) = Mailbox::default_for_component() {
            let _ = m.cleanup_for_seq(self.seq);
        }
    }
}

impl Guest for Component {
    type Process = PosixProcess;

    fn spawn(opts: SpawnOptions) -> Result<Process, SpawnError> {
        // Phase 3b stdin=Piped is still rejected. The FIFO-based design
        // explored here doesn't work end-to-end: wasmtime's
        // wasi:filesystem.open_at blocks indefinitely on a write-mode
        // open of a FIFO, even when a reader has the read-side open
        // pending (verified empirically — Popen() never returns).
        // O_RDWR doesn't help either (cap-std mediated; same blocking
        // semantics surface). Full Phase 3b needs a different transport
        // — most likely a pre-spawn `stdin_bytes` field in the wire
        // protocol with corresponding subprocess.py shim restructure to
        // buffer stdin writes until spawn-trigger. See
        // docs/posix-spawn-impl.md.
        if matches!(opts.stdin, StdioSpec::Piped) {
            return Err(SpawnError::InvalidArgument(
                "stdin=PIPE not yet supported — FIFO-via-wasi:filesystem \
                 blocks (Phase 3b WIP); use INHERIT or NULL"
                    .into(),
            ));
        }
        let stdout_piped = matches!(opts.stdout, StdioSpec::Piped);
        let stderr_piped = matches!(opts.stderr, StdioSpec::Piped);
        let stdin_piped = false;

        let mailbox = Mailbox::default_for_component()
            .map_err(|_| SpawnError::GuestNotReady)?;

        let seq = mailbox.next_seq().map_err(|e| {
            SpawnError::ExecFailed(format!("could not allocate seq: {e}"))
        })?;

        let req = SpawnRequest {
            version: WIRE_VERSION,
            seq,
            program: opts.program,
            args: opts.args,
            env: opts.env.into_iter().collect(),
            cwd: opts.cwd,
            stdin: spec_to_wire(&opts.stdin),
            stdout: spec_to_wire(&opts.stdout),
            stderr: spec_to_wire(&opts.stderr),
        };

        let started = mailbox.send_and_await_started(req).map_err(map_mailbox_err)?;
        match started.outcome {
            SpawnStartOutcome::Started { pid } => Ok(Process::new(PosixProcess {
                seq,
                pid,
                cached_status: std::cell::Cell::new(None),
                stdin_pending: std::cell::Cell::new(stdin_piped),
                stdout_pending: std::cell::Cell::new(stdout_piped),
                stderr_pending: std::cell::Cell::new(stderr_piped),
            })),
            SpawnStartOutcome::SpawnFailed { kind, message } => Err(match kind {
                SpawnFailKind::ProgramNotFound => SpawnError::ProgramNotFound(message),
                SpawnFailKind::ExecFailed => SpawnError::ExecFailed(message),
                SpawnFailKind::InvalidArgument => SpawnError::InvalidArgument(message),
                SpawnFailKind::Other => SpawnError::ExecFailed(message),
            }),
        }
    }
}

fn spec_to_wire(spec: &StdioSpec) -> v86_posix_wire::StdioSpec {
    match spec {
        StdioSpec::Inherit => v86_posix_wire::StdioSpec::Inherit,
        StdioSpec::Piped => v86_posix_wire::StdioSpec::Piped,
        StdioSpec::Null => v86_posix_wire::StdioSpec::Null,
    }
}

fn map_mailbox_err(e: mailbox::MailboxError) -> SpawnError {
    match e {
        mailbox::MailboxError::HelperUnresponsive => SpawnError::ExecFailed(
            "in-guest posix-helper unresponsive — is /workspace/posix-helper.sh running?"
                .into(),
        ),
        mailbox::MailboxError::Io(msg) => SpawnError::ExecFailed(format!("mailbox I/O: {msg}")),
        mailbox::MailboxError::Decode(msg) => {
            SpawnError::ExecFailed(format!("helper returned malformed response: {msg}"))
        }
    }
}

v86_posix_host::export!(Component with_types_in v86_posix_host);
