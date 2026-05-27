//! Wire types for the `v86:posix/process` mailbox protocol.
//!
//! Two crates depend on this:
//!
//! * [`v86-posix-host`](../../v86-posix-host) — the wasm component that
//!   exports the WIT and writes requests / reads responses via wasi:filesystem.
//! * `posix-helper` — the in-guest binary that reads requests, calls
//!   `fork`/`execve`, and writes responses. (Phase 1: this is a busybox
//!   shell script using the line-based wire format below; it migrates to
//!   bincode once a native i686-musl helper exists.)
//!
//! See `~/git/v86/docs/posix-spawn-impl.md` for the full design.
//!
//! ## Files in the mailbox dir
//!
//! ```text
//! <mailbox>/
//!     req-<seq>.bin           ← host writes (bincode)
//!     req-<seq>.bin.ready     ← rename target signalling completeness
//!     resp-<seq>.bin          ← helper writes
//!     resp-<seq>.bin.ready    ← rename target ditto
//! ```
//!
//! Both sides write the payload file, fsync, then `rename` to the `.ready`
//! sibling. Polling readers `glob` for `*.ready` only, so they never see
//! a partial frame. Once consumed, the reader removes both files.

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Request
// ---------------------------------------------------------------------------

/// One spawn request, host → guest.
///
/// Schema-versioned with a leading `version: u16` field so the helper can
/// reject frames it doesn't recognise instead of silently misinterpreting
/// them. v1 = the shape below.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnRequest {
    /// Always `WIRE_VERSION` for this build.
    pub version: u16,
    /// Monotonic request id assigned by the host. The helper echoes it in
    /// the response so the host can correlate without trusting filenames.
    pub seq: u64,
    /// Absolute path to the executable inside the guest.
    pub program: String,
    /// argv. By POSIX convention `args[0]` repeats the program name; the
    /// host fills that in if the caller didn't.
    pub args: Vec<String>,
    /// `(name, value)` pairs. Empty list = inherit the helper's env
    /// verbatim. Non-empty list = the child sees exactly these vars.
    pub env: Vec<(String, String)>,
    /// Optional cwd inside the guest. `None` = inherit.
    pub cwd: Option<String>,
    pub stdin: StdioSpec,
    pub stdout: StdioSpec,
    pub stderr: StdioSpec,
}

/// How a child's standard fd is wired. Mirrors `v86:posix/process.stdio-spec`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StdioSpec {
    /// Inherit the helper's fd (= the guest console for the helper's parent
    /// chain — usually /dev/null or the boot tty depending on init).
    Inherit,
    /// Open a pipe; expose the parent end via per-fd auxiliary files in the
    /// mailbox dir. **Phase 2 only.** Phase 1 helpers reject this with
    /// `SpawnOutcome::SpawnFailed { kind: InvalidArgument, ... }`.
    Piped,
    /// Redirect to /dev/null in the child.
    Null,
}

// ---------------------------------------------------------------------------
// Response
// ---------------------------------------------------------------------------

/// One spawn response, guest → host. Written after the child has exited (in
/// Phase 1; Phase 2 will split into a "spawn-ok" header + a final exit-status
/// frame so the host can return a `Process` handle the caller can `wait` on).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnResponse {
    pub version: u16,
    pub seq: u64,
    pub outcome: SpawnOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SpawnOutcome {
    /// Child returned cleanly from `main` / called `exit(code)`.
    Exited { code: i32 },
    /// Child was terminated by signal `signum`.
    Signaled { signum: u32 },
    /// The helper failed to *start* the child — `execve` itself errored,
    /// or the request was malformed. `kind` is a coarse category; `message`
    /// is human-readable, e.g. the errno string.
    SpawnFailed {
        kind: SpawnFailKind,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpawnFailKind {
    /// `execve` returned `ENOENT` — executable doesn't exist.
    ProgramNotFound,
    /// `execve` returned `EACCES` / `ENOEXEC` / etc.
    ExecFailed,
    /// Request was rejected before exec (unknown wire version, bad cwd,
    /// stdio kind not supported in this phase, …).
    InvalidArgument,
    /// Anything else worth surfacing.
    Other,
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

/// Wire-format version this build emits and accepts. Bump on a breaking
/// change to any of the structs above; helper + host pinned to the same
/// version through this crate's semver.
pub const WIRE_VERSION: u16 = 1;

/// Bincode configuration the protocol uses end-to-end. Standard config is
/// fine — the payloads are tiny (kilobytes at most) and we don't care
/// about cross-platform integer endianness because the helper and host
/// are on the same machine.
pub fn bincode_config() -> bincode::config::Configuration {
    bincode::config::standard()
}

impl SpawnRequest {
    /// Encode `self` into a fresh `Vec<u8>` using the standard config.
    pub fn encode(&self) -> Result<Vec<u8>, bincode::error::EncodeError> {
        bincode::serde::encode_to_vec(self, bincode_config())
    }

    /// Decode a request frame. Rejects frames whose `version` is anything
    /// other than [`WIRE_VERSION`].
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let (req, _used): (Self, usize) =
            bincode::serde::decode_from_slice(bytes, bincode_config())
                .map_err(DecodeError::Bincode)?;
        if req.version != WIRE_VERSION {
            return Err(DecodeError::WrongVersion {
                got: req.version,
                expected: WIRE_VERSION,
            });
        }
        Ok(req)
    }
}

impl SpawnResponse {
    pub fn encode(&self) -> Result<Vec<u8>, bincode::error::EncodeError> {
        bincode::serde::encode_to_vec(self, bincode_config())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let (resp, _used): (Self, usize) =
            bincode::serde::decode_from_slice(bytes, bincode_config())
                .map_err(DecodeError::Bincode)?;
        if resp.version != WIRE_VERSION {
            return Err(DecodeError::WrongVersion {
                got: resp.version,
                expected: WIRE_VERSION,
            });
        }
        Ok(resp)
    }
}

/// Why a frame failed to decode.
#[derive(Debug)]
pub enum DecodeError {
    /// Bincode itself rejected the bytes (truncated, garbage, wrong types).
    Bincode(bincode::error::DecodeError),
    /// Frame decoded but its `version` didn't match this build's
    /// [`WIRE_VERSION`].
    WrongVersion { got: u16, expected: u16 },
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Bincode(e) => write!(f, "bincode: {e}"),
            DecodeError::WrongVersion { got, expected } => write!(
                f,
                "wire version mismatch (got v{got}, this build is v{expected})"
            ),
        }
    }
}

impl std::error::Error for DecodeError {}

// ---------------------------------------------------------------------------
// Filenames
// ---------------------------------------------------------------------------

/// Filename for a request frame in-flight (host has written, hasn't yet
/// renamed to `.ready`).
pub fn request_path(seq: u64) -> String {
    format!("req-{seq}.bin")
}

/// Filename a request frame appears under once the host has fsynced +
/// renamed. Helpers should only enumerate paths matching this shape.
pub fn request_ready_path(seq: u64) -> String {
    format!("req-{seq}.bin.ready")
}

pub fn response_path(seq: u64) -> String {
    format!("resp-{seq}.bin")
}

pub fn response_ready_path(seq: u64) -> String {
    format!("resp-{seq}.bin.ready")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrips() {
        let req = SpawnRequest {
            version: WIRE_VERSION,
            seq: 42,
            program: "/bin/echo".into(),
            args: vec!["/bin/echo".into(), "hi".into(), "there".into()],
            env: vec![("PATH".into(), "/bin".into())],
            cwd: Some("/tmp".into()),
            stdin: StdioSpec::Inherit,
            stdout: StdioSpec::Null,
            stderr: StdioSpec::Inherit,
        };
        let bytes = req.encode().unwrap();
        let decoded = SpawnRequest::decode(&bytes).unwrap();
        assert_eq!(decoded.seq, 42);
        assert_eq!(decoded.program, "/bin/echo");
        assert_eq!(decoded.args.len(), 3);
        assert!(matches!(decoded.stdout, StdioSpec::Null));
    }

    #[test]
    fn response_roundtrips() {
        for outcome in [
            SpawnOutcome::Exited { code: 0 },
            SpawnOutcome::Exited { code: 137 },
            SpawnOutcome::Signaled { signum: 9 },
            SpawnOutcome::SpawnFailed {
                kind: SpawnFailKind::ProgramNotFound,
                message: "execve(/bogus): ENOENT".into(),
            },
        ] {
            let resp = SpawnResponse {
                version: WIRE_VERSION,
                seq: 7,
                outcome: outcome.clone(),
            };
            let bytes = resp.encode().unwrap();
            let decoded = SpawnResponse::decode(&bytes).unwrap();
            assert_eq!(decoded.seq, 7);
            match (&outcome, &decoded.outcome) {
                (SpawnOutcome::Exited { code: a },
                 SpawnOutcome::Exited { code: b }) => assert_eq!(a, b),
                (SpawnOutcome::Signaled { signum: a },
                 SpawnOutcome::Signaled { signum: b }) => assert_eq!(a, b),
                (SpawnOutcome::SpawnFailed { kind: a, .. },
                 SpawnOutcome::SpawnFailed { kind: b, .. }) => assert_eq!(a, b),
                _ => panic!("variant mismatch"),
            }
        }
    }

    #[test]
    fn wrong_version_rejected() {
        let mut req = SpawnRequest {
            version: WIRE_VERSION + 99,
            seq: 1,
            program: "/x".into(),
            args: vec![],
            env: vec![],
            cwd: None,
            stdin: StdioSpec::Null,
            stdout: StdioSpec::Null,
            stderr: StdioSpec::Null,
        };
        // Encode + decode the inflated-version frame; decode must reject.
        let bytes = bincode::serde::encode_to_vec(&req, bincode_config()).unwrap();
        let err = SpawnRequest::decode(&bytes).unwrap_err();
        assert!(matches!(err, DecodeError::WrongVersion { .. }));
        // And the happy path still round-trips after we fix it.
        req.version = WIRE_VERSION;
        let bytes = req.encode().unwrap();
        SpawnRequest::decode(&bytes).unwrap();
    }

    #[test]
    fn filenames_pair_up() {
        assert_eq!(request_ready_path(42), "req-42.bin.ready");
        assert_eq!(response_ready_path(42), "resp-42.bin.ready");
        assert!(request_path(42).len() + 6 == request_ready_path(42).len());
    }
}
