//! XDG path resolution for the daemon.

use std::path::PathBuf;

/// Default location of the daemon's HMAC secret file. Follows the XDG
/// Base Directory Specification's state-home convention: honors
/// `$XDG_STATE_HOME`, falls back to `$HOME/.local/state`, then `.`
/// as a last resort. The file is created 0600 by
/// `token::read_or_create_secret`.
pub fn default_secret_path() -> PathBuf {
    state_home().join("tegmentum").join("daemon.key")
}

/// Default location of the token-revocation denylist. One hex-encoded
/// 16-byte jti per line. Missing file = empty denylist. Same state-home
/// convention as `default_secret_path`.
pub fn default_revocation_path() -> PathBuf {
    state_home().join("tegmentum").join("revoked.jti")
}

/// Default socket path. `$XDG_RUNTIME_DIR/tegmentum.sock` on freedesktop
/// systems (auto-cleaned on logout); `$TMPDIR/tegmentum-<uid>.sock`
/// otherwise. The daemon removes any stale socket on startup.
pub fn default_socket_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir).join("tegmentum.sock");
    }
    let uid = libc_getuid();
    std::env::temp_dir().join(format!("tegmentum-{uid}.sock"))
}

/// G3 — path to the bootstrap-admin token file written by `serve`
/// after minting the daemon's own admin grant. Also read by
/// `wasmos-daemon issue-token` / `revoke-token` when the `--token`
/// flag / `WASMOS_TOKEN` env var are unset, so an operator can run
/// the CLI against a fresh daemon without any prior `export`.
///
/// Precedence at read/write time mirrors `default_socket_path` —
/// `$XDG_RUNTIME_DIR/wasmos-daemon.bootstrap-token` on freedesktop
/// systems (auto-cleaned on logout so no stale-secret risk survives
/// a reboot), `$TMPDIR/wasmos-daemon-<uid>.bootstrap-token`
/// otherwise. Same 0600 chmod the socket gets.
pub fn default_bootstrap_token_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir).join("wasmos-daemon.bootstrap-token");
    }
    let uid = libc_getuid();
    std::env::temp_dir().join(format!("wasmos-daemon-{uid}.bootstrap-token"))
}

pub(crate) fn state_home() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_STATE_HOME") {
        return PathBuf::from(dir);
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".local").join("state");
    }
    PathBuf::from(".")
}

/// Best-effort uid probe. We only use the value to name a per-user
/// socket path when `$XDG_RUNTIME_DIR` is unset; if the syscall isn't
/// available, hash the username instead.
#[cfg(unix)]
fn libc_getuid() -> u32 {
    // Avoid pulling libc as a dep just for this; issue the syscall
    // directly. On every Unix `getuid()` is a plain syscall.
    extern "C" {
        fn getuid() -> u32;
    }
    unsafe { getuid() }
}

#[cfg(not(unix))]
fn libc_getuid() -> u32 {
    0
}
