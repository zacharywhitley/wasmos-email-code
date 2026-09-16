//! Minimal POSIX pseudo-terminal allocation for interactive cells.
//!
//! This is the cli-tool stdio layer — NOT the emulated-x86 guest serial
//! console (that lives in `v86-component/src/console.rs`). When a cell is
//! launched interactively, execd allocates a pty, hands the slave to the child
//! as stdin/stdout/stderr, and bridges the master to the cell stream protocol
//! (output buffer + stdin-delivery channel). The slave's line discipline does
//! cooked-mode line editing (echo, backspace) so a REPL like the DuckDB shell
//! is fully interactive.

use std::os::fd::{FromRawFd, OwnedFd, RawFd};

/// A freshly allocated pty pair.
pub struct Pty {
    /// Master side — the host keeps this; reads = child output, writes = child
    /// stdin.
    pub master: OwnedFd,
    /// Slave side — handed to the child as stdin/stdout/stderr.
    pub slave: OwnedFd,
}

/// Allocate a pty pair via `openpty(3)`. Available on Linux and macOS.
pub fn openpty() -> std::io::Result<Pty> {
    let mut master: libc::c_int = 0;
    let mut slave: libc::c_int = 0;
    // SAFETY: openpty writes two valid fds into the out params; null term/winsize
    // request kernel defaults (cooked line discipline, echo on).
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: both fds are freshly owned by us.
    Ok(Pty {
        master: unsafe { OwnedFd::from_raw_fd(master) },
        slave: unsafe { OwnedFd::from_raw_fd(slave) },
    })
}

/// Duplicate an fd, returning an owned copy.
pub fn dup(fd: RawFd) -> std::io::Result<OwnedFd> {
    // SAFETY: dup returns a fresh fd we own, or -1.
    let new = unsafe { libc::dup(fd) };
    if new < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(new) })
}

/// Set the slave window size so curses/duckbox sizing is sane (best-effort).
pub fn set_winsize(fd: RawFd, rows: u16, cols: u16) {
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCSWINSZ takes a *const winsize; best-effort, errors ignored.
    unsafe {
        libc::ioctl(fd, libc::TIOCSWINSZ, &ws);
    }
}
