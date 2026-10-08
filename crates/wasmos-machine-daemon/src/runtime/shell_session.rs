//! `ShellSessionProvider` — session provider (slices 7 + 8).
//!
//! Attaches a human to a running realization by spawning
//! `/bin/bash` as a daemon child. Two shapes supported:
//!
//! - **Non-interactive (slice 7)**: when the client's
//!   `AttachSessionRequest.terminal` is `None`, bash's stdin/
//!   stdout are piped and the daemon bridges raw bytes between
//!   the per-session UDS and those pipes. No prompt, no job
//!   control; useful for `echo hello`-shape tests.
//!
//! - **Interactive PTY (slice 8)**: when `terminal` is `Some`,
//!   the daemon allocates a pseudo-terminal pair via
//!   `nix::pty::openpty`, dups the slave into bash's stdin/
//!   stdout/stderr, calls `setsid` + `TIOCSCTTY` in `pre_exec`
//!   so bash gets a controlling terminal, and bridges the
//!   master fd through the UDS. Window size can be updated at
//!   runtime via `SessionInner::resize` (the HTTP resize
//!   endpoint is the first session-level control message).
//!
//! Env the shell sees (unchanged across both shapes). The
//! "machine user" portion (HOME, USER, LOGNAME, XDG_*) is
//! supplied by `super::machine_user::apply_env`; this file sets
//! only PATH, SHELL, TERM, PWD, and WASMMACHINE_*:
//!   HOME            = <durable>/home                (from machine_user)
//!   USER / LOGNAME  = machine                        (from machine_user)
//!   XDG_*_HOME      = <durable>/home/.config, etc.   (from machine_user)
//!   PATH            = <provisioned bin dirs>:<host PATH>
//!   SHELL           = /bin/bash
//!   TERM            = (from TerminalRequest, or `dumb` when non-PTY)
//!   PWD             = $HOME
//!   WASMMACHINE_URN / NAME / INSTANCE_ID / SESSION_ID
//!
//! Working directory is `$HOME`, not `<durable>`. The substrate's
//! layout (that `$HOME` lives under `<durable>/`) is an
//! implementation detail users should not see.

use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use nix::pty::{openpty, Winsize};
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncReadExt, AsyncWriteExt, Interest};
use tokio::net::UnixListener;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, Notify};

use super::machine_user;
use super::{Session, SessionError, SessionInner, SessionProvider};
use crate::wire::{RuntimeState, TerminalRequest};

// ioctl macro for TIOCSWINSZ. On both macOS and Linux this is
// write-only (host → kernel).
nix::ioctl_write_ptr_bad!(
    tiocswinsz,
    nix::libc::TIOCSWINSZ,
    Winsize
);
// TIOCSCTTY to establish controlling terminal.
nix::ioctl_none_bad!(tiocsctty, nix::libc::TIOCSCTTY);

pub struct ShellSessionProvider;

impl ShellSessionProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ShellSessionProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SessionProvider for ShellSessionProvider {
    fn name(&self) -> &'static str {
        "shell-bash"
    }

    async fn attach(
        &self,
        machine_urn: &str,
        machine_name: &str,
        instance_id: &str,
        machine_durable_dir: &Path,
        realization_state_dir: &Path,
        provisioned_capability_bin_dirs: &[PathBuf],
        terminal: Option<TerminalRequest>,
    ) -> Result<Session, SessionError> {
        tokio::fs::create_dir_all(realization_state_dir).await?;
        let home_dir = machine_user::home_dir(machine_durable_dir);
        tokio::fs::create_dir_all(&home_dir).await?;

        let session_id = format!(
            "s{:08x}",
            (now_nonce() as u64) & 0xFFFF_FFFF
        );
        let sessions_dir = realization_state_dir.join("sessions");
        tokio::fs::create_dir_all(&sessions_dir).await?;
        let io_socket_path = sessions_dir.join(format!("{session_id}.sock"));
        let _ = tokio::fs::remove_file(&io_socket_path).await;

        let log_path = realization_state_dir.join(format!("{session_id}.log"));
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| {
                SessionError::Other(format!("open {}: {e}", log_path.display()))
            })?;

        // Env — minimal and explicit; unchanged across pty/non-pty.
        let host_path = std::env::var("PATH").unwrap_or_default();
        let mut path_entries: Vec<String> = provisioned_capability_bin_dirs
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        if !host_path.is_empty() {
            path_entries.push(host_path);
        }
        let path_env = path_entries.join(":");
        let term_env = terminal
            .as_ref()
            .map(|t| t.term.clone())
            .unwrap_or_else(|| "dumb".to_string());

        let mut cmd = Command::new("/bin/bash");
        cmd.env_clear();
        machine_user::apply_env(&mut cmd, &home_dir);
        cmd.env("PATH", &path_env)
            .env("SHELL", "/bin/bash")
            .env("TERM", &term_env)
            .env("PWD", &home_dir)
            .env("WASMMACHINE_URN", machine_urn)
            .env("WASMMACHINE_NAME", machine_name)
            .env("WASMMACHINE_INSTANCE_ID", instance_id)
            .env("WASMMACHINE_SESSION_ID", &session_id)
            .current_dir(&home_dir)
            .kill_on_drop(false);
        // When interactive, add -i so bash enables job control
        // and emits prompts.
        if terminal.is_some() {
            cmd.arg("-i");
        }

        // Branch on PTY vs pipe. PTY mode returns an Arc<AsyncFd>
        // for the master so SessionInner can issue TIOCSWINSZ.
        let (bash_io_role, master_for_resize) = if let Some(tr) = terminal.as_ref() {
            spawn_pty_bash(&mut cmd, tr, log, &log_path)?
        } else {
            spawn_piped_bash(&mut cmd, log)?
        };

        let child = bash_io_role.child;
        let pid = child.id().map(|p| p as i32);

        let liveness =
            std::sync::Arc::new(Mutex::new(ShellLiveness { exited: false }));
        let kill_signal = std::sync::Arc::new(Notify::new());

        let bridge_state = BridgeHandle {
            child,
            io: bash_io_role.io,
            liveness: liveness.clone(),
            kill_signal: kill_signal.clone(),
        };

        let listener = UnixListener::bind(&io_socket_path).map_err(|e| {
            SessionError::Other(format!(
                "bind session UDS {}: {e}",
                io_socket_path.display()
            ))
        })?;

        let socket_path_for_task = io_socket_path.clone();
        tokio::spawn(async move {
            let _ = run_bridge(listener, bridge_state).await;
            let _ = tokio::fs::remove_file(&socket_path_for_task).await;
        });

        let mut notes = vec![
            format!(
                "provider=shell-bash  mode={}",
                if master_for_resize.is_some() { "pty" } else { "pipe" }
            ),
            format!("io-socket: {}", io_socket_path.display()),
            format!("session-log: {}", log_path.display()),
            format!("cwd: {} (= $HOME)", home_dir.display()),
            format!("home: {}", home_dir.display()),
            format!("machine-user: {}", machine_user::MACHINE_USER),
        ];
        if let Some(tr) = &terminal {
            notes.push(format!(
                "terminal: {}x{} TERM={}",
                tr.cols, tr.rows, tr.term
            ));
        }

        Ok(Session {
            session_id,
            pid,
            provider: "shell-bash",
            io_socket_path,
            notes,
            inner: Box::new(ShellSessionInner {
                liveness,
                kill_signal,
                master: master_for_resize,
            }),
        })
    }
}

// ------------------------------------------------------------------
// bash spawn — pipe path (slice 7).
// ------------------------------------------------------------------

/// What the bridge task owns for talking to bash. Pipe mode holds
/// `ChildStdin` + `ChildStdout`; PTY mode holds a shared master
/// `AsyncFd` that both read and write go through.
enum BashIo {
    Pipe {
        stdin: Option<ChildStdin>,
        stdout: Option<ChildStdout>,
    },
    Pty {
        master: std::sync::Arc<AsyncFd<std::os::fd::OwnedFd>>,
    },
}

struct BashIoRole {
    child: Child,
    io: BashIo,
}

fn spawn_piped_bash(
    cmd: &mut Command,
    log: std::fs::File,
) -> Result<(BashIoRole, Option<std::sync::Arc<AsyncFd<OwnedFd>>>), SessionError> {
    let log_err = log.try_clone().map_err(|e| {
        SessionError::Other(format!("clone log fd: {e}"))
    })?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log_err));
    // Slice 7: setsid so bash leads its own process group — this
    // is what makes `killpg(bash_pid, SIGKILL)` reap `sleep 30`
    // and friends.
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            nix::unistd::setsid().ok();
            Ok(())
        });
    }
    // Keep the primary log fd alive by passing it as a dup'd file
    // handle; otherwise the daemon drops it and bash's write fails.
    drop(log);

    let mut child = cmd.spawn().map_err(|e| {
        SessionError::Io(std::io::Error::new(
            e.kind(),
            format!("spawn /bin/bash (piped): {e}"),
        ))
    })?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    Ok((
        BashIoRole {
            child,
            io: BashIo::Pipe { stdin, stdout },
        },
        None, // not a PTY — no resize fd
    ))
}

// ------------------------------------------------------------------
// bash spawn — PTY path (slice 8).
// ------------------------------------------------------------------

fn spawn_pty_bash(
    cmd: &mut Command,
    tr: &TerminalRequest,
    log: std::fs::File,
    _log_path: &Path,
) -> Result<(BashIoRole, Option<std::sync::Arc<AsyncFd<OwnedFd>>>), SessionError> {
    let winsize = Winsize {
        ws_row: tr.rows,
        ws_col: tr.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let pty = openpty(Some(&winsize), None).map_err(|e| {
        SessionError::Other(format!("openpty: {e}"))
    })?;
    // nix 0.29 returns master+slave as `OwnedFd`. We dup the slave
    // three times (one per stdio) and keep the master in the daemon.
    let master = pty.master;
    let slave = pty.slave;

    let slave_stdin = slave.try_clone().map_err(|e| {
        SessionError::Other(format!("dup slave for stdin: {e}"))
    })?;
    let slave_stdout = slave.try_clone().map_err(|e| {
        SessionError::Other(format!("dup slave for stdout: {e}"))
    })?;
    let slave_stderr = slave;

    cmd.stdin(Stdio::from(slave_stdin))
        .stdout(Stdio::from(slave_stdout))
        .stderr(Stdio::from(slave_stderr));

    // pre_exec: setsid + TIOCSCTTY so this process (bash) owns the
    // slave as its controlling terminal. Must happen after fork
    // and before exec. The slave fd 0 is used as the ctty.
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            // New session + process group.
            nix::unistd::setsid().ok();
            // Make fd 0 (the slave) the controlling terminal.
            // tiocsctty takes no data — just the fd.
            tiocsctty(0).ok();
            Ok(())
        });
    }

    // Keep the daemon's copy of the daemon-log fd alive by leaking
    // it into stderr capture if needed; in PTY mode bash's stderr
    // goes to the slave, not to our log file, so the log is only
    // for pre-exec diagnostics.
    drop(log);

    let child = cmd.spawn().map_err(|e| {
        SessionError::Io(std::io::Error::new(
            e.kind(),
            format!("spawn /bin/bash (PTY): {e}"),
        ))
    })?;

    // Make the master non-blocking for tokio AsyncFd.
    set_nonblocking(master.as_raw_fd())?;
    let master_fd = AsyncFd::with_interest(
        master,
        Interest::READABLE | Interest::WRITABLE,
    )
    .map_err(|e| SessionError::Other(format!("AsyncFd for master: {e}")))?;
    let master_arc = std::sync::Arc::new(master_fd);

    Ok((
        BashIoRole {
            child,
            io: BashIo::Pty {
                master: master_arc.clone(),
            },
        },
        Some(master_arc),
    ))
}

fn set_nonblocking(fd: i32) -> Result<(), SessionError> {
    use nix::fcntl::{fcntl, FcntlArg, OFlag};
    let flags = fcntl(fd, FcntlArg::F_GETFL).map_err(|e| {
        SessionError::Other(format!("F_GETFL: {e}"))
    })?;
    let new_flags = OFlag::from_bits_truncate(flags) | OFlag::O_NONBLOCK;
    fcntl(fd, FcntlArg::F_SETFL(new_flags)).map_err(|e| {
        SessionError::Other(format!("F_SETFL O_NONBLOCK: {e}"))
    })?;
    Ok(())
}

// ------------------------------------------------------------------
// Bridge task.
// ------------------------------------------------------------------

struct BridgeHandle {
    child: Child,
    io: BashIo,
    liveness: std::sync::Arc<Mutex<ShellLiveness>>,
    kill_signal: std::sync::Arc<Notify>,
}

struct ShellLiveness {
    exited: bool,
}

async fn run_bridge(
    listener: UnixListener,
    state: BridgeHandle,
) -> std::io::Result<()> {
    let BridgeHandle {
        mut child,
        io,
        liveness,
        kill_signal,
    } = state;

    let sock = tokio::select! {
        res = listener.accept() => match res {
            Ok((s, _)) => s,
            Err(_) => {
                kill_bash_session(&mut child).await;
                liveness.lock().await.exited = true;
                return Ok(());
            }
        },
        _ = kill_signal.notified() => {
            kill_bash_session(&mut child).await;
            liveness.lock().await.exited = true;
            return Ok(());
        }
    };

    let (sock_read, sock_write) = sock.into_split();

    match io {
        BashIo::Pipe { stdin, stdout } => {
            run_pipe_bridge(sock_read, sock_write, stdin, stdout, &mut child, &kill_signal).await;
        }
        BashIo::Pty { master } => {
            run_pty_bridge(sock_read, sock_write, master, &mut child, &kill_signal).await;
        }
    }

    liveness.lock().await.exited = true;
    Ok(())
}

async fn run_pipe_bridge(
    mut sock_read: tokio::net::unix::OwnedReadHalf,
    mut sock_write: tokio::net::unix::OwnedWriteHalf,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    child: &mut Child,
    kill_signal: &std::sync::Arc<Notify>,
) {
    let mut stdin = stdin.expect("stdin");
    let mut stdout = stdout.expect("stdout");

    let a = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match sock_read.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if stdin.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = stdin.shutdown().await;
    });

    let b = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match stdout.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if sock_write.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = sock_write.shutdown().await;
    });

    tokio::select! {
        _ = async { let _ = tokio::join!(a, b); } => {
            let waited = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                child.wait(),
            )
            .await;
            if waited.is_err() {
                kill_bash_session(child).await;
            }
        }
        _ = kill_signal.notified() => {
            kill_bash_session(child).await;
        }
    }
}

async fn run_pty_bridge(
    mut sock_read: tokio::net::unix::OwnedReadHalf,
    mut sock_write: tokio::net::unix::OwnedWriteHalf,
    master: std::sync::Arc<AsyncFd<OwnedFd>>,
    child: &mut Child,
    kill_signal: &std::sync::Arc<Notify>,
) {
    let master_read = master.clone();
    let master_write = master.clone();

    // client → PTY master
    let mut a = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match sock_read.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if write_master(&master_write, &buf[..n]).await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    // PTY master → client. When bash exits, read_master returns
    // Err (EIO on macOS, 0 on Linux depending on kernel). Task b
    // breaks the loop and drops sock_write, which closes the
    // client's end of the socket.
    let mut b = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match read_master(&master_read, &mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if sock_write.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = sock_write.shutdown().await;
    });

    // Exit as soon as EITHER direction closes — bash exit
    // (task b sees EOF) or client disconnect (task a sees EOF).
    // Don't wait on both; a long-lived stdin from the client
    // side would otherwise hold the bridge open after bash died.
    tokio::select! {
        _ = &mut a => { b.abort(); }
        _ = &mut b => { a.abort(); }
        _ = kill_signal.notified() => {
            a.abort();
            b.abort();
            kill_bash_session(child).await;
            return;
        }
    }

    // Give bash a brief moment to exit on its own; kill the
    // whole process group if it dawdles.
    let waited = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        child.wait(),
    )
    .await;
    if waited.is_err() {
        kill_bash_session(child).await;
    }
}

async fn read_master(
    master: &std::sync::Arc<AsyncFd<OwnedFd>>,
    buf: &mut [u8],
) -> std::io::Result<usize> {
    loop {
        let mut guard = master.readable().await?;
        let raw = master.get_ref().as_raw_fd();
        match guard.try_io(|_| {
            let n = unsafe {
                nix::libc::read(
                    raw,
                    buf.as_mut_ptr() as *mut _,
                    buf.len(),
                )
            };
            if n < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(n as usize)
            }
        }) {
            Ok(res) => return res,
            Err(_would_block) => continue,
        }
    }
}

async fn write_master(
    master: &std::sync::Arc<AsyncFd<OwnedFd>>,
    buf: &[u8],
) -> std::io::Result<()> {
    let mut pos = 0;
    while pos < buf.len() {
        let mut guard = master.writable().await?;
        let raw = master.get_ref().as_raw_fd();
        match guard.try_io(|_| {
            let n = unsafe {
                nix::libc::write(
                    raw,
                    buf[pos..].as_ptr() as *const _,
                    buf.len() - pos,
                )
            };
            if n < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(n as usize)
            }
        }) {
            Ok(Ok(n)) => pos += n,
            Ok(Err(e)) => return Err(e),
            Err(_would_block) => continue,
        }
    }
    Ok(())
}

/// Kill bash AND every descendant it was managing.
async fn kill_bash_session(child: &mut Child) {
    if let Some(pid) = child.id() {
        #[cfg(unix)]
        {
            use nix::sys::signal::{killpg, Signal};
            use nix::unistd::Pid;
            let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
        }
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

// ------------------------------------------------------------------
// SessionInner.
// ------------------------------------------------------------------

struct ShellSessionInner {
    liveness: std::sync::Arc<Mutex<ShellLiveness>>,
    kill_signal: std::sync::Arc<Notify>,
    /// Shared PTY master. `None` for the slice-7 piped shape.
    /// Holding an `Arc` keeps the fd alive for resize ioctls
    /// even after the bridge task has ended.
    master: Option<std::sync::Arc<AsyncFd<OwnedFd>>>,
}

#[async_trait]
impl SessionInner for ShellSessionInner {
    async fn probe(&mut self) -> RuntimeState {
        let state = self.liveness.lock().await;
        if state.exited {
            RuntimeState::Dead
        } else {
            RuntimeState::Running
        }
    }

    async fn teardown(&mut self) {
        self.kill_signal.notify_waiters();
        self.liveness.lock().await.exited = true;
    }

    async fn resize(&mut self, cols: u16, rows: u16) -> bool {
        let Some(master) = &self.master else {
            return false;
        };
        let fd = master.get_ref().as_raw_fd();
        let winsize = Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe { tiocswinsz(fd, &winsize).is_ok() }
    }
}

fn now_nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}
