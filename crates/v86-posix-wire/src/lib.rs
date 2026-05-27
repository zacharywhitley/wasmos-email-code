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
//!     req-<seq>.txt                  ← host writes (spawn request)
//!     req-<seq>.txt.ready            ← rename target signalling completeness
//!     resp-<seq>-started.txt         ← helper writes (post-fork or spawn-fail)
//!     resp-<seq>-started.txt.ready
//!     resp-<seq>-exit.txt            ← helper writes (post-child-exit)
//!     resp-<seq>-exit.txt.ready
//!     <seq>-pid.txt                  ← helper writes, retains for signal dispatch
//!     <seq>-stdout.dat               ← child stdout capture (if stdout=Piped)
//!     <seq>-stderr.dat               ← child stderr capture (if stderr=Piped)
//!     signal-<seq>-<signum>.txt      ← host writes (signal delivery marker)
//!     signal-<seq>-<signum>.txt.ready
//! ```
//!
//! Both sides write the payload file then `rename` to the `.ready`
//! sibling. Polling readers `glob` for `*.ready` only, so they never
//! see a partial frame. The reader removes both files after consuming.
//!
//! ## Wire format (v2 — plaintext)
//!
//! ### Request
//!
//! ```text
//! V 2
//! SEQ 42
//! PROG /bin/echo
//! ARGC 3
//! ARG /bin/echo
//! ARG hi
//! ARG there
//! CWD /tmp                      (optional; omit line if inheriting)
//! ENVC 1
//! ENV PATH=/bin
//! STDIN inherit                 (inherit | null — piped reserved for Phase 3b)
//! STDOUT null
//! STDERR inherit
//! ```
//!
//! ### Started response (written post-fork or post-spawn-fail)
//!
//! ```text
//! V 2
//! SEQ 42
//! STARTED 1234                  (PID inside the guest, > 0)
//! ```
//!
//! or:
//!
//! ```text
//! V 2
//! SEQ 42
//! SPAWN-FAILED program-not-found The message
//! ```
//!
//! ### Exit response (written post-child-exit; never written if the spawn
//! itself failed — in that case only `started` carries `SPAWN-FAILED`)
//!
//! ```text
//! V 2
//! SEQ 42
//! OUTCOME exited 0
//! ```
//!
//! or:
//!
//! ```text
//! V 2
//! SEQ 42
//! OUTCOME signaled 9
//! ```
//!
//! ### Signal marker (host → helper, encoded entirely in the filename)
//!
//! `signal-<seq>-<signum>.txt.ready` — helper reads the seq + signum
//! from the filename, looks up `<seq>-pid.txt`, sends the signal via
//! `kill`, removes the marker. File contents are unused but a body of
//! "V 2\nSEQ <seq>\nSIGNUM <signum>\n" is written for diagnostics +
//! future format extensibility.

// ---------------------------------------------------------------------------
// Types — mirror v86:posix/process WIT 1:1 plus a wire version.
// ---------------------------------------------------------------------------

/// Wire-format version this build emits and accepts. Bump on a breaking
/// change to any of the frame shapes.
pub const WIRE_VERSION: u16 = 2;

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
    /// **Reserved for Phase 3b.** Helper currently rejects stdin=Piped
    /// (needs FIFO-backed stdin streaming + lifetime management). stdout
    /// and stderr Piped work (Phase 2: capture-only).
    Piped,
    Null,
}

/// Carries the post-fork (or post-spawn-fail) report from the helper.
/// Written to `resp-<seq>-started.txt.ready`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnStartedResponse {
    pub version: u16,
    pub seq: u64,
    pub outcome: SpawnStartOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnStartOutcome {
    /// Child forked and is running (or has run + finished, but exists
    /// in the kernel's process table long enough for `wait` to retrieve
    /// status). Helper writes a corresponding exit response when the
    /// child terminates.
    Started { pid: u32 },
    /// The helper rejected the request *before* fork — no child was
    /// created. No exit response will follow.
    SpawnFailed { kind: SpawnFailKind, message: String },
}

/// Carries the post-child-exit report from the helper. Written to
/// `resp-<seq>-exit.txt.ready` only after a successful `Started`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnExitedResponse {
    pub version: u16,
    pub seq: u64,
    pub outcome: ExitOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitOutcome {
    Exited { code: i32 },
    Signaled { signum: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnFailKind {
    ProgramNotFound,
    ExecFailed,
    InvalidArgument,
    Other,
}

/// Host → helper signal-delivery marker. Encoded entirely in the
/// filename plus a small diagnostic body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalRequest {
    pub version: u16,
    pub seq: u64,
    pub signum: u32,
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
                "ARGC" => {}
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
                _ => {}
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

impl SpawnStartedResponse {
    pub fn encode(&self) -> String {
        let mut out = format!("V {}\nSEQ {}\n", self.version, self.seq);
        match &self.outcome {
            SpawnStartOutcome::Started { pid } => {
                out.push_str(&format!("STARTED {pid}\n"));
            }
            SpawnStartOutcome::SpawnFailed { kind, message } => {
                let k = fail_kind_name(*kind);
                out.push_str(&format!("SPAWN-FAILED {k} {message}\n"));
            }
        }
        out
    }

    pub fn decode(text: &str) -> Result<Self, DecodeError> {
        let mut version: Option<u16> = None;
        let mut seq: Option<u64> = None;
        let mut outcome: Option<SpawnStartOutcome> = None;
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let (key, rest) = split_kv(line);
            match key {
                "V" => version = Some(rest.parse().map_err(|_| DecodeError::BadField("V"))?),
                "SEQ" => seq = Some(rest.parse().map_err(|_| DecodeError::BadField("SEQ"))?),
                "STARTED" => {
                    let pid: u32 = rest.parse().map_err(|_| DecodeError::BadField("STARTED"))?;
                    outcome = Some(SpawnStartOutcome::Started { pid });
                }
                "SPAWN-FAILED" => outcome = Some(parse_spawn_failed(rest)?),
                _ => {}
            }
        }
        let version = version.ok_or(DecodeError::MissingField("V"))?;
        if version != WIRE_VERSION {
            return Err(DecodeError::WrongVersion { got: version, expected: WIRE_VERSION });
        }
        Ok(SpawnStartedResponse {
            version,
            seq: seq.ok_or(DecodeError::MissingField("SEQ"))?,
            outcome: outcome.ok_or(DecodeError::MissingField("STARTED|SPAWN-FAILED"))?,
        })
    }
}

impl SpawnExitedResponse {
    pub fn encode(&self) -> String {
        let mut out = format!("V {}\nSEQ {}\n", self.version, self.seq);
        match &self.outcome {
            ExitOutcome::Exited { code } => {
                out.push_str(&format!("OUTCOME exited {code}\n"));
            }
            ExitOutcome::Signaled { signum } => {
                out.push_str(&format!("OUTCOME signaled {signum}\n"));
            }
        }
        out
    }

    pub fn decode(text: &str) -> Result<Self, DecodeError> {
        let mut version: Option<u16> = None;
        let mut seq: Option<u64> = None;
        let mut outcome: Option<ExitOutcome> = None;
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let (key, rest) = split_kv(line);
            match key {
                "V" => version = Some(rest.parse().map_err(|_| DecodeError::BadField("V"))?),
                "SEQ" => seq = Some(rest.parse().map_err(|_| DecodeError::BadField("SEQ"))?),
                "OUTCOME" => outcome = Some(parse_exit_outcome(rest)?),
                _ => {}
            }
        }
        let version = version.ok_or(DecodeError::MissingField("V"))?;
        if version != WIRE_VERSION {
            return Err(DecodeError::WrongVersion { got: version, expected: WIRE_VERSION });
        }
        Ok(SpawnExitedResponse {
            version,
            seq: seq.ok_or(DecodeError::MissingField("SEQ"))?,
            outcome: outcome.ok_or(DecodeError::MissingField("OUTCOME"))?,
        })
    }
}

impl SignalRequest {
    /// Render the diagnostic body of a signal marker file. Optional for
    /// the helper to parse — the canonical seq+signum are in the
    /// filename.
    pub fn encode_body(&self) -> String {
        format!("V {}\nSEQ {}\nSIGNUM {}\n", self.version, self.seq, self.signum)
    }
}

fn fail_kind_name(k: SpawnFailKind) -> &'static str {
    match k {
        SpawnFailKind::ProgramNotFound => "program-not-found",
        SpawnFailKind::ExecFailed => "exec-failed",
        SpawnFailKind::InvalidArgument => "invalid-argument",
        SpawnFailKind::Other => "other",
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

fn parse_exit_outcome(s: &str) -> Result<ExitOutcome, DecodeError> {
    let mut parts = s.splitn(2, ' ');
    let tag = parts.next().unwrap_or("");
    let val = parts.next().ok_or(DecodeError::BadField("OUTCOME"))?;
    match tag {
        "exited" => Ok(ExitOutcome::Exited {
            code: val.parse().map_err(|_| DecodeError::BadField("OUTCOME"))?,
        }),
        "signaled" => Ok(ExitOutcome::Signaled {
            signum: val.parse().map_err(|_| DecodeError::BadField("OUTCOME"))?,
        }),
        _ => Err(DecodeError::BadField("OUTCOME")),
    }
}

fn parse_spawn_failed(s: &str) -> Result<SpawnStartOutcome, DecodeError> {
    let mut parts = s.splitn(2, ' ');
    let kind = match parts.next().unwrap_or("") {
        "program-not-found" => SpawnFailKind::ProgramNotFound,
        "exec-failed" => SpawnFailKind::ExecFailed,
        "invalid-argument" => SpawnFailKind::InvalidArgument,
        "other" => SpawnFailKind::Other,
        _ => return Err(DecodeError::BadField("SPAWN-FAILED")),
    };
    let message = parts.next().unwrap_or("").to_string();
    Ok(SpawnStartOutcome::SpawnFailed { kind, message })
}

#[derive(Debug)]
pub enum DecodeError {
    MissingField(&'static str),
    BadField(&'static str),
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

pub fn response_started_path(seq: u64) -> String { format!("resp-{seq}-started.txt") }
pub fn response_started_ready_path(seq: u64) -> String { format!("resp-{seq}-started.txt.ready") }

pub fn response_exit_path(seq: u64) -> String { format!("resp-{seq}-exit.txt") }
pub fn response_exit_ready_path(seq: u64) -> String { format!("resp-{seq}-exit.txt.ready") }

pub fn pid_path(seq: u64) -> String { format!("{seq}-pid.txt") }

/// Phase 3b: the FIFO the helper `mkfifo`s before fork (when
/// stdin=Piped) and that the child opens for reading; the host opens
/// the same path for writing via `wasi:filesystem.write_via_stream(0)`.
pub fn stdin_fifo_path(seq: u64) -> String { format!("{seq}-stdin.fifo") }

pub fn signal_path(seq: u64, signum: u32) -> String {
    format!("signal-{seq}-{signum}.txt")
}
pub fn signal_ready_path(seq: u64, signum: u32) -> String {
    format!("signal-{seq}-{signum}.txt.ready")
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
        let text = req.encode();
        let decoded = SpawnRequest::decode(&text).unwrap();
        assert_eq!(req, decoded);
    }

    #[test]
    fn started_response_roundtrips() {
        for o in [
            SpawnStartOutcome::Started { pid: 1234 },
            SpawnStartOutcome::SpawnFailed {
                kind: SpawnFailKind::ProgramNotFound,
                message: "execve(/bogus): ENOENT".into(),
            },
        ] {
            let r = SpawnStartedResponse {
                version: WIRE_VERSION,
                seq: 7,
                outcome: o.clone(),
            };
            let text = r.encode();
            let decoded = SpawnStartedResponse::decode(&text).unwrap();
            assert_eq!(r, decoded);
        }
    }

    #[test]
    fn exited_response_roundtrips() {
        for o in [
            ExitOutcome::Exited { code: 0 },
            ExitOutcome::Exited { code: 137 },
            ExitOutcome::Signaled { signum: 9 },
        ] {
            let r = SpawnExitedResponse {
                version: WIRE_VERSION,
                seq: 7,
                outcome: o.clone(),
            };
            let text = r.encode();
            let decoded = SpawnExitedResponse::decode(&text).unwrap();
            assert_eq!(r, decoded);
        }
    }

    #[test]
    fn wrong_version_rejected_request() {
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
    fn filenames_use_split_response_suffixes() {
        assert_eq!(request_ready_path(42),         "req-42.txt.ready");
        assert_eq!(response_started_ready_path(42), "resp-42-started.txt.ready");
        assert_eq!(response_exit_ready_path(42),    "resp-42-exit.txt.ready");
        assert_eq!(pid_path(42),                    "42-pid.txt");
        assert_eq!(signal_ready_path(42, 15),       "signal-42-15.txt.ready");
    }

    #[test]
    fn signal_request_body() {
        let s = SignalRequest { version: WIRE_VERSION, seq: 7, signum: 15 };
        assert!(s.encode_body().contains("SEQ 7"));
        assert!(s.encode_body().contains("SIGNUM 15"));
    }
}
