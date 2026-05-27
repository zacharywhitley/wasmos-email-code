//! Wire types + plaintext codec for the `v86:posix/process` mailbox
//! protocol.
//!
//! Two crates depend on this:
//!
//! * [`v86-posix-host`](../../v86-posix-host) — the wasm component that
//!   exports the WIT and writes requests / reads responses via
//!   wasi:filesystem.
//! * `workspace/posix-helper.sh` — the in-guest busybox shell script that
//!   reads requests, calls `fork`/`exec`, and writes responses. The
//!   plaintext format below is shaped so the helper can parse it with
//!   `while read`.
//!
//! See `~/git/v86/docs/posix-spawn-impl.md` for the full design.
//!
//! ## Files in the mailbox dir
//!
//! ```text
//! <mailbox>/
//!     req-<seq>.txt           ← host writes
//!     req-<seq>.txt.ready     ← rename target signalling completeness
//!     resp-<seq>.txt          ← helper writes
//!     resp-<seq>.txt.ready    ← rename target ditto
//! ```
//!
//! Both sides write the payload file then `rename` to the `.ready`
//! sibling. Polling readers `glob` for `*.ready` only, so they never
//! see a partial frame. Once consumed, the reader removes the files.
//!
//! ## Wire format (Phase 1 — line-oriented plaintext, v1)
//!
//! ### Request
//!
//! ```text
//! V 1
//! SEQ 42
//! PROG /bin/echo
//! ARGC 3
//! ARG /bin/echo
//! ARG hi
//! ARG there
//! CWD /tmp                      (optional; omit line if inheriting)
//! ENVC 1
//! ENV PATH=/bin
//! STDIN inherit                 (inherit | null — piped rejected in Phase 1)
//! STDOUT null
//! STDERR inherit
//! ```
//!
//! ### Response
//!
//! ```text
//! V 1
//! SEQ 42
//! OUTCOME exited 0              (or:  signaled 9
//!                                 or:  spawn-failed program-not-found The message…)
//! ```
//!
//! Newlines are `\n`. Field values that could contain newlines (PROG, ARG,
//! ENV value, …) must NOT be encoded with embedded newlines in v1 —
//! callers that need them should fall back to Phase-2 bincode wire (TBD).
//! Strings are otherwise raw bytes; busybox `read` handles spaces in
//! values as long as the key is single-token and value runs to end-of-line.

// ---------------------------------------------------------------------------
// Types — mirror v86:posix/process WIT 1:1 plus a wire version.
// ---------------------------------------------------------------------------

/// Wire-format version this build emits and accepts. Bump on a breaking
/// change to either the request or response shape.
pub const WIRE_VERSION: u16 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnRequest {
    pub version: u16,
    pub seq: u64,
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: Option<String>,
    pub stdin: StdioSpec,
    pub stdout: StdioSpec,
    pub stderr: StdioSpec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdioSpec {
    Inherit,
    Piped, // Phase 2 only — Phase 1 rejects with InvalidArgument
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnResponse {
    pub version: u16,
    pub seq: u64,
    pub outcome: SpawnOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnOutcome {
    Exited { code: i32 },
    Signaled { signum: u32 },
    SpawnFailed { kind: SpawnFailKind, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnFailKind {
    ProgramNotFound,
    ExecFailed,
    InvalidArgument,
    Other,
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

impl StdioSpec {
    fn as_wire(self) -> &'static str {
        match self {
            StdioSpec::Inherit => "inherit",
            StdioSpec::Piped => "piped",
            StdioSpec::Null => "null",
        }
    }
}

impl SpawnRequest {
    pub fn encode(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("V {}\n", self.version));
        out.push_str(&format!("SEQ {}\n", self.seq));
        out.push_str(&format!("PROG {}\n", self.program));
        out.push_str(&format!("ARGC {}\n", self.args.len()));
        for a in &self.args {
            out.push_str(&format!("ARG {a}\n"));
        }
        if let Some(c) = &self.cwd {
            out.push_str(&format!("CWD {c}\n"));
        }
        out.push_str(&format!("ENVC {}\n", self.env.len()));
        for (k, v) in &self.env {
            out.push_str(&format!("ENV {k}={v}\n"));
        }
        out.push_str(&format!("STDIN {}\n", self.stdin.as_wire()));
        out.push_str(&format!("STDOUT {}\n", self.stdout.as_wire()));
        out.push_str(&format!("STDERR {}\n", self.stderr.as_wire()));
        out
    }

    pub fn decode(text: &str) -> Result<Self, DecodeError> {
        let mut version: Option<u16> = None;
        let mut seq: Option<u64> = None;
        let mut program: Option<String> = None;
        let mut args: Vec<String> = Vec::new();
        let mut cwd: Option<String> = None;
        let mut env: Vec<(String, String)> = Vec::new();
        let mut stdin: Option<StdioSpec> = None;
        let mut stdout: Option<StdioSpec> = None;
        let mut stderr: Option<StdioSpec> = None;

        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let (key, rest) = split_kv(line);
            match key {
                "V" => version = Some(rest.parse().map_err(|_| DecodeError::BadField("V"))?),
                "SEQ" => seq = Some(rest.parse().map_err(|_| DecodeError::BadField("SEQ"))?),
                "PROG" => program = Some(rest.to_string()),
                "ARGC" => {} // advisory only; we count ARGs as we see them
                "ARG" => args.push(rest.to_string()),
                "CWD" => cwd = Some(rest.to_string()),
                "ENVC" => {}
                "ENV" => {
                    let (k, v) = match rest.split_once('=') {
                        Some(kv) => kv,
                        None => return Err(DecodeError::BadField("ENV")),
                    };
                    env.push((k.to_string(), v.to_string()));
                }
                "STDIN" => stdin = Some(parse_stdio(rest)?),
                "STDOUT" => stdout = Some(parse_stdio(rest)?),
                "STDERR" => stderr = Some(parse_stdio(rest)?),
                _ => {} // forward-compat: ignore unknown keys
            }
        }

        let version = version.ok_or(DecodeError::MissingField("V"))?;
        if version != WIRE_VERSION {
            return Err(DecodeError::WrongVersion { got: version, expected: WIRE_VERSION });
        }
        Ok(SpawnRequest {
            version,
            seq: seq.ok_or(DecodeError::MissingField("SEQ"))?,
            program: program.ok_or(DecodeError::MissingField("PROG"))?,
            args,
            cwd,
            env,
            stdin: stdin.ok_or(DecodeError::MissingField("STDIN"))?,
            stdout: stdout.ok_or(DecodeError::MissingField("STDOUT"))?,
            stderr: stderr.ok_or(DecodeError::MissingField("STDERR"))?,
        })
    }
}

impl SpawnResponse {
    pub fn encode(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("V {}\n", self.version));
        out.push_str(&format!("SEQ {}\n", self.seq));
        match &self.outcome {
            SpawnOutcome::Exited { code } => {
                out.push_str(&format!("OUTCOME exited {code}\n"));
            }
            SpawnOutcome::Signaled { signum } => {
                out.push_str(&format!("OUTCOME signaled {signum}\n"));
            }
            SpawnOutcome::SpawnFailed { kind, message } => {
                let k = match kind {
                    SpawnFailKind::ProgramNotFound => "program-not-found",
                    SpawnFailKind::ExecFailed => "exec-failed",
                    SpawnFailKind::InvalidArgument => "invalid-argument",
                    SpawnFailKind::Other => "other",
                };
                out.push_str(&format!("OUTCOME spawn-failed {k} {message}\n"));
            }
        }
        out
    }

    pub fn decode(text: &str) -> Result<Self, DecodeError> {
        let mut version: Option<u16> = None;
        let mut seq: Option<u64> = None;
        let mut outcome: Option<SpawnOutcome> = None;

        for line in text.lines() {
            if line.is_empty() { continue; }
            let (key, rest) = split_kv(line);
            match key {
                "V" => version = Some(rest.parse().map_err(|_| DecodeError::BadField("V"))?),
                "SEQ" => seq = Some(rest.parse().map_err(|_| DecodeError::BadField("SEQ"))?),
                "OUTCOME" => outcome = Some(parse_outcome(rest)?),
                _ => {}
            }
        }
        let version = version.ok_or(DecodeError::MissingField("V"))?;
        if version != WIRE_VERSION {
            return Err(DecodeError::WrongVersion { got: version, expected: WIRE_VERSION });
        }
        Ok(SpawnResponse {
            version,
            seq: seq.ok_or(DecodeError::MissingField("SEQ"))?,
            outcome: outcome.ok_or(DecodeError::MissingField("OUTCOME"))?,
        })
    }
}

fn split_kv(line: &str) -> (&str, &str) {
    match line.split_once(' ') {
        Some((k, v)) => (k, v),
        None => (line, ""),
    }
}

fn parse_stdio(s: &str) -> Result<StdioSpec, DecodeError> {
    match s {
        "inherit" => Ok(StdioSpec::Inherit),
        "piped" => Ok(StdioSpec::Piped),
        "null" => Ok(StdioSpec::Null),
        _ => Err(DecodeError::BadField("stdio-spec")),
    }
}

fn parse_outcome(s: &str) -> Result<SpawnOutcome, DecodeError> {
    let mut parts = s.splitn(3, ' ');
    let tag = parts.next().unwrap_or("");
    match tag {
        "exited" => {
            let code: i32 = parts.next().ok_or(DecodeError::BadField("OUTCOME"))?
                .parse().map_err(|_| DecodeError::BadField("OUTCOME"))?;
            Ok(SpawnOutcome::Exited { code })
        }
        "signaled" => {
            let signum: u32 = parts.next().ok_or(DecodeError::BadField("OUTCOME"))?
                .parse().map_err(|_| DecodeError::BadField("OUTCOME"))?;
            Ok(SpawnOutcome::Signaled { signum })
        }
        "spawn-failed" => {
            let kind = match parts.next().unwrap_or("") {
                "program-not-found" => SpawnFailKind::ProgramNotFound,
                "exec-failed" => SpawnFailKind::ExecFailed,
                "invalid-argument" => SpawnFailKind::InvalidArgument,
                "other" => SpawnFailKind::Other,
                _ => return Err(DecodeError::BadField("OUTCOME")),
            };
            let message = parts.next().unwrap_or("").to_string();
            Ok(SpawnOutcome::SpawnFailed { kind, message })
        }
        _ => Err(DecodeError::BadField("OUTCOME")),
    }
}

#[derive(Debug)]
pub enum DecodeError {
    /// A required field was missing.
    MissingField(&'static str),
    /// A field was present but unparseable.
    BadField(&'static str),
    /// Frame's `V` line didn't match this build's [`WIRE_VERSION`].
    WrongVersion { got: u16, expected: u16 },
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::MissingField(k) => write!(f, "missing required field: {k}"),
            DecodeError::BadField(k) => write!(f, "unparseable field: {k}"),
            DecodeError::WrongVersion { got, expected } =>
                write!(f, "wire version mismatch (got v{got}, this build is v{expected})"),
        }
    }
}

impl std::error::Error for DecodeError {}

// ---------------------------------------------------------------------------
// Filenames
// ---------------------------------------------------------------------------

pub fn request_path(seq: u64) -> String { format!("req-{seq}.txt") }
pub fn request_ready_path(seq: u64) -> String { format!("req-{seq}.txt.ready") }
pub fn response_path(seq: u64) -> String { format!("resp-{seq}.txt") }
pub fn response_ready_path(seq: u64) -> String { format!("resp-{seq}.txt.ready") }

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
        let text = req.encode();
        let decoded = SpawnRequest::decode(&text).unwrap();
        assert_eq!(req, decoded);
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
            let text = resp.encode();
            let decoded = SpawnResponse::decode(&text).unwrap();
            assert_eq!(resp, decoded);
        }
    }

    #[test]
    fn wrong_version_rejected() {
        let req = SpawnRequest {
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
        let text = req.encode();
        let err = SpawnRequest::decode(&text).unwrap_err();
        assert!(matches!(err, DecodeError::WrongVersion { .. }));
    }

    #[test]
    fn shell_helper_can_grep_outcome() {
        // Shape sanity — a busybox shell helper reads `OUTCOME` with
        // `read tag rest` after grepping for the prefix. Verify the
        // encoded form is single-line per outcome.
        let resp = SpawnResponse {
            version: WIRE_VERSION,
            seq: 1,
            outcome: SpawnOutcome::Exited { code: 0 },
        };
        let text = resp.encode();
        let outcome_lines: Vec<_> = text.lines().filter(|l| l.starts_with("OUTCOME ")).collect();
        assert_eq!(outcome_lines.len(), 1);
    }

    #[test]
    fn filenames_use_txt_suffix() {
        assert_eq!(request_path(42), "req-42.txt");
        assert_eq!(request_ready_path(42), "req-42.txt.ready");
        assert_eq!(response_path(42), "resp-42.txt");
        assert_eq!(response_ready_path(42), "resp-42.txt.ready");
    }
}
