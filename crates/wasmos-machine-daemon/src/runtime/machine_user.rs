//! Machine user — the single "who" a WasmMachine presents to
//! processes running inside it.
//!
//! Campaign II M1 Slice 9 formalizes what was previously an
//! accidental consequence of slice-4 durable storage: a
//! WasmMachine owns a durable `$HOME` and the identity that
//! lives in it. Applications treat it as an ordinary Unix user
//! environment and persist their own config/credentials there
//! by the usual dotfile convention. WasmMachine does not know
//! what any particular application writes under `$HOME`; it
//! only guarantees that `$HOME` resolves to machine-durable
//! storage.
//!
//! There is exactly one default machine user per machine. The
//! user belongs to the durable machine, not to any particular
//! realization. Across kill/restart of the runtime, the user
//! identity (and therefore every app's state keyed off `$HOME`)
//! is unchanged.
//!
//! What this module intentionally does NOT provide:
//!
//! - Host-identity isolation. On the macOS development provider,
//!   the guest process holds the host uid and can reach host
//!   services keyed off the host user (e.g. the login Keychain).
//!   That is finding M1-37; its structural fix lives in a real
//!   containment realization (Firecracker), not here.
//! - Multi-user support. One machine, one machine user.
//! - A credential-provisioning concept. Applications own their
//!   credentials under `$HOME`.

use std::path::{Path, PathBuf};

use tokio::process::Command;

/// The machine-local username. Fixed across machines because
/// there is only one machine user per machine; the machine name
/// is a separate identifier (see `WASMMACHINE_NAME`).
pub const MACHINE_USER: &str = "machine";

/// Where the machine user's `$HOME` lives beneath the machine's
/// durable storage root.
pub fn home_dir(machine_durable_dir: &Path) -> PathBuf {
    machine_durable_dir.join("home")
}

/// Apply the machine-user environment to a Command: HOME, USER,
/// LOGNAME, XDG_*. Does NOT set PATH, TERM, PWD, or cwd — those
/// are callsite-specific concerns (bash under PTY vs. a native
/// capability binary differ there). Callers should chdir to
/// `$HOME` separately.
pub fn apply_env(cmd: &mut Command, home_dir: &Path) {
    cmd.env("HOME", home_dir)
        .env("USER", MACHINE_USER)
        .env("LOGNAME", MACHINE_USER)
        .env("XDG_CONFIG_HOME", home_dir.join(".config"))
        .env("XDG_CACHE_HOME", home_dir.join(".cache"))
        .env("XDG_DATA_HOME", home_dir.join(".local").join("share"))
        .env("XDG_STATE_HOME", home_dir.join(".local").join("state"));
}
