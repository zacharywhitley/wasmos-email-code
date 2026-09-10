//! Default backend for [`crate::HostTerminalBackend`], backed by
//! the `portable-pty` crate. Spawns a real subprocess inside a
//! native pty (openpty on unix, ConPTY on Windows) and forwards
//! reads / writes / resizes to it.
//!
//! ## Blocking discipline
//!
//! `portable-pty`'s reader is a blocking `std::io::Read` — the
//! obvious impl would call `reader.read(&mut buf)` inside
//! [`crate::PtySession::read`] and let the wasmtime sync-bridge
//! run the whole thing on a blocking thread. That works but
//! interacts badly with `close`: the close call has to unblock a
//! reader currently sitting in `read(2)`, which needs a signal
//! from a different thread.
//!
//! Solution: on spawn, start a dedicated read thread that
//! `read`s from the pty and forwards chunks onto a
//! [`std::sync::mpsc`] channel. [`Session::read`] blocks on
//! `recv`; [`Session::close`] drops the master (which sends
//! `SIGHUP` on posix), which makes the OS-level `read` return
//! EOF, which lets the read thread exit and drop the sender,
//! which surfaces at the `recv` side as
//! [`crate::TerminalError::Closed`]. One extra thread per open
//! pty; matches `wdp-terminal`'s host backend exactly.
//!
//! ## Environment inheritance
//!
//! `portable-pty::CommandBuilder` starts from an empty
//! environment. This backend copies the host process's
//! environment in first, then overlays the caller's
//! `SpawnOptions::env`, then defaults `TERM` to
//! `xterm-256color` if the caller did not set it. A
//! capability-scoped variant that starts from a clean env is
//! follow-up work — a `PortablePtyBackend::with_clean_env`
//! builder is the natural shape, deferred until a security-
//! sensitive consumer needs it. The `wdp-terminal` backend uses
//! the same inheritance policy for the same reason.

use std::io::{Read, Write};
use std::sync::mpsc;

use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};

use crate::{HostTerminalBackend, PtySession, SpawnOptions, TerminalError};

const READ_BUF_SIZE: usize = 4096;
/// Bounded channel between the read thread and the guest-facing
/// `read()`. `sync_channel(N)` blocks the reader when the guest
/// falls behind, applying flow control at the pty rather than
/// letting output pile up in unbounded memory.
const READ_CHANNEL_DEPTH: usize = 64;

/// Default backend. Spawns subprocesses via `portable-pty` on
/// the local OS. Construct with [`Self::new`] and hand to
/// [`crate::HostTerminalService::new`].
///
/// Stateless — one instance can serve any number of concurrent
/// sessions.
#[derive(Debug, Default)]
pub struct PortablePtyBackend {
    _priv: (),
}

impl PortablePtyBackend {
    /// Construct a fresh backend. Cheap.
    pub fn new() -> Self {
        Self { _priv: () }
    }
}

impl HostTerminalBackend for PortablePtyBackend {
    fn spawn(&self, opts: SpawnOptions) -> Result<Box<dyn PtySession>, TerminalError> {
        let pty_system = native_pty_system();
        let pty_pair = pty_system
            .openpty(PtySize {
                rows: opts.rows,
                cols: opts.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| TerminalError::SpawnFailed(format!("openpty: {e}")))?;

        let program = opts.argv[0].clone();
        let mut cmd = CommandBuilder::new(&program);
        for arg in &opts.argv[1..] {
            cmd.arg(arg);
        }
        if let Some(cwd) = &opts.cwd {
            cmd.cwd(cwd);
        }
        // Inherit the host process's env, then overlay opts.env,
        // then default TERM.
        let mut term_set = false;
        for (k, v) in std::env::vars() {
            if k == "TERM" {
                term_set = true;
            }
            cmd.env(k, v);
        }
        for (k, v) in &opts.env {
            if k == "TERM" {
                term_set = true;
            }
            cmd.env(k, v);
        }
        if !term_set {
            cmd.env("TERM", "xterm-256color");
        }

        let child = pty_pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| TerminalError::SpawnFailed(format!("spawn {program}: {e}")))?;

        let reader = pty_pair
            .master
            .try_clone_reader()
            .map_err(|e| TerminalError::SpawnFailed(format!("clone reader: {e}")))?;
        let writer = pty_pair
            .master
            .take_writer()
            .map_err(|e| TerminalError::SpawnFailed(format!("take writer: {e}")))?;

        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(READ_CHANNEL_DEPTH);
        let reader_handle = {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut buf = vec![0u8; READ_BUF_SIZE];
                let mut r = reader;
                loop {
                    match r.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if tx.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        drop(tx);

        Ok(Box::new(Session {
            master: Some(pty_pair.master),
            writer: Some(writer),
            child: Some(child),
            reader_rx: Some(rx),
            reader_handle: Some(reader_handle),
            closed: false,
            exit_code: None,
        }))
    }
}

/// A live pty session backed by a `portable-pty` MasterPty +
/// child. Owned exclusively by one map entry inside
/// [`crate::abstraction::HostTerminalService`]; not `Sync` (a
/// `Mutex` around it inside the map provides the ordering).
struct Session {
    master: Option<Box<dyn MasterPty + Send>>,
    writer: Option<Box<dyn Write + Send>>,
    child: Option<Box<dyn portable_pty::Child + Send + Sync>>,
    reader_rx: Option<mpsc::Receiver<Vec<u8>>>,
    reader_handle: Option<std::thread::JoinHandle<()>>,
    closed: bool,
    /// Cached exit code from a prior `wait` call. `wait` is
    /// idempotent; storing the code here lets a second call
    /// return without touching the (already-reaped) child.
    exit_code: Option<i32>,
}

impl PtySession for Session {
    fn write(&mut self, data: &[u8]) -> Result<(), TerminalError> {
        if self.closed {
            return Err(TerminalError::Closed);
        }
        let writer = self.writer.as_mut().ok_or(TerminalError::Closed)?;
        writer
            .write_all(data)
            .map_err(|e| TerminalError::Io(format!("write: {e}")))?;
        writer
            .flush()
            .map_err(|e| TerminalError::Io(format!("flush: {e}")))?;
        Ok(())
    }

    fn read(&mut self) -> Result<Vec<u8>, TerminalError> {
        if self.closed {
            return Err(TerminalError::Closed);
        }
        let rx = self.reader_rx.as_ref().ok_or(TerminalError::Closed)?;
        match rx.recv() {
            Ok(bytes) => Ok(bytes),
            Err(_) => {
                // Read thread exited — subprocess done or master
                // dropped. Surface as Closed.
                self.closed = true;
                Err(TerminalError::Closed)
            }
        }
    }

    fn resize(&mut self, cols: u16, rows: u16) -> Result<(), TerminalError> {
        if self.closed {
            return Err(TerminalError::Closed);
        }
        let master = self.master.as_ref().ok_or(TerminalError::Closed)?;
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| TerminalError::Io(format!("resize: {e}")))?;
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        // Dropping writer + master closes the pty from our side;
        // the child receives SIGHUP on posix. Kill the child
        // explicitly so a hung subprocess doesn't linger. Cache
        // the exit code here so a later `wait` call still has
        // one to return (the child handle is gone once we take
        // it out).
        drop(self.writer.take());
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let code = child.wait().map(|s| s.exit_code() as i32).unwrap_or(-1);
            if self.exit_code.is_none() {
                self.exit_code = Some(code);
            }
        }
        drop(self.master.take());
        // Drop the receiver so the reader thread's next `send`
        // errors and it exits; then join to bound the shutdown
        // path.
        drop(self.reader_rx.take());
        if let Some(handle) = self.reader_handle.take() {
            let _ = handle.join();
        }
    }

    fn wait(&mut self) -> Result<i32, TerminalError> {
        // Fast path: previously-cached code from an earlier
        // `wait` or from `close`.
        if let Some(code) = self.exit_code {
            return Ok(code);
        }
        // Slow path: the child is still owned by this session
        // — block on it. `wait()` returns the OS exit status;
        // the child handle is consumed by the take() so a
        // second call finds `child = None` and falls through
        // to the cached code we just stored.
        let Some(mut child) = self.child.take() else {
            // Neither cache nor child — should only happen if
            // `close` ran without capturing an exit code (its
            // wait() errored). Surface as Closed so callers
            // treat it as "process gone, no code available".
            return Err(TerminalError::Closed);
        };
        let code = child.wait().map(|s| s.exit_code() as i32).unwrap_or(-1);
        self.exit_code = Some(code);
        Ok(code)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Belt-and-braces: if the guest dropped the resource
        // handle without an explicit close (which would go
        // through `[resource-drop]pty` → `close`), tear down
        // here.
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spawn `/bin/echo hello` in a pty, read one chunk, verify
    /// it contains "hello". Guarded on Unix — `echo` isn't a
    /// portable-pty test on Windows.
    #[cfg(unix)]
    #[test]
    fn spawns_and_reads_echo() {
        let backend = PortablePtyBackend::new();
        let mut session = backend
            .spawn(SpawnOptions {
                argv: vec!["/bin/echo".to_string(), "hello".to_string()],
                cwd: None,
                env: Vec::new(),
                cols: 80,
                rows: 24,
            })
            .expect("spawn /bin/echo");
        let bytes = session.read().expect("first read");
        let s = String::from_utf8_lossy(&bytes);
        assert!(
            s.contains("hello"),
            "expected 'hello' in pty output; got {s:?}"
        );
        // Drain until Closed so the test doesn't leak a live
        // subprocess.
        loop {
            match session.read() {
                Ok(_) => continue,
                Err(TerminalError::Closed) => break,
                Err(e) => panic!("unexpected read error {e:?}"),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn wait_returns_zero_for_normal_exit() {
        let backend = PortablePtyBackend::new();
        let mut session = backend
            .spawn(SpawnOptions {
                argv: vec!["/bin/echo".to_string(), "hi".to_string()],
                cwd: None,
                env: Vec::new(),
                cols: 80,
                rows: 24,
            })
            .expect("spawn");
        // Drain so the child exits cleanly on its own.
        loop {
            match session.read() {
                Ok(_) => continue,
                Err(TerminalError::Closed) => break,
                Err(e) => panic!("read: {e:?}"),
            }
        }
        let code = session.wait().expect("wait");
        assert_eq!(code, 0, "/bin/echo hi exits 0; got {code}");
        // Idempotent — second call returns the same code.
        assert_eq!(session.wait().unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn wait_after_close_still_returns_code() {
        let backend = PortablePtyBackend::new();
        let mut session = backend
            .spawn(SpawnOptions {
                argv: vec![
                    "/bin/sh".to_string(),
                    "-c".to_string(),
                    "exit 7".to_string(),
                ],
                cwd: None,
                env: Vec::new(),
                cols: 80,
                rows: 24,
            })
            .expect("spawn");
        // Drain to EOF, then close, then wait.
        loop {
            match session.read() {
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        session.close();
        let code = session.wait().expect("wait after close");
        assert_eq!(code, 7, "sh -c 'exit 7' exit code; got {code}");
    }

    #[cfg(unix)]
    #[test]
    fn empty_argv_is_a_backend_layer_call_but_service_layer_rejects_first() {
        // The abstraction handler short-circuits empty argv
        // before calling `spawn`, but the backend impl itself is
        // still allowed to be called with any input. This test
        // documents that the backend's spawn on an obviously
        // invalid argv[0] surfaces SpawnFailed rather than
        // panicking.
        let backend = PortablePtyBackend::new();
        let r = backend.spawn(SpawnOptions {
            argv: vec!["/nonexistent/binary/hopefully".to_string()],
            cwd: None,
            env: Vec::new(),
            cols: 80,
            rows: 24,
        });
        match r {
            Err(TerminalError::SpawnFailed(_)) => (),
            Err(other) => panic!("expected SpawnFailed, got {other:?}"),
            Ok(_) => panic!("expected error, spawned a nonexistent binary"),
        }
    }
}
