//! File-mailbox client for the in-guest posix-helper (wire v2,
//! split-spawn).
//!
//! Per [`~/git/v86/docs/posix-spawn-impl.md`] the protocol is:
//!
//! 1. Host allocates a monotonic `seq`.
//! 2. Host writes `req-<seq>.txt` then renames to `req-<seq>.txt.ready`.
//! 3. Helper forks the child in the background, writes `resp-<seq>-pid.txt`,
//!    writes `resp-<seq>-started.txt.ready` (carries the guest pid, or
//!    `SPAWN-FAILED` if the request was rejected pre-fork).
//! 4. Host reads `resp-<seq>-started.txt.ready`, returns the Process to
//!    the caller. *Spawn is now non-blocking from the caller's POV.*
//! 5. When the child terminates, helper writes
//!    `resp-<seq>-exit.txt.ready` (`OUTCOME exited <code>` or
//!    `OUTCOME signaled <signum>`).
//! 6. Host's `wait` / `try_wait` poll for the exit response and clean
//!    up the seq's files.
//!
//! Signal dispatch is a sibling marker file:
//! `signal-<seq>-<signum>.txt.ready` — host writes, helper consumes.

use std::time::{Duration, Instant};

use v86_posix_wire::{
    pid_path, request_path, request_ready_path, response_exit_path,
    response_exit_ready_path, response_started_path, response_started_ready_path,
    signal_path, signal_ready_path, SignalRequest, SpawnExitedResponse, ExitOutcome,
    SpawnRequest, SpawnStartedResponse,
};

use crate::v86_posix_host::wasi::filesystem::{preopens, types as fs};
use crate::v86_posix_host::exports::v86::posix::process::{InputStream, OutputStream};

const DEFAULT_MAILBOX: &str = "/workspace/posix-mailbox";

/// Helper-response timeout for the *started* response. Phase 3a spawns
/// are non-blocking from the caller's POV: this just covers the helper's
/// poll-and-fork latency, which is sub-second in practice.
const DEFAULT_STARTED_TIMEOUT: Duration = Duration::from_secs(5);

/// `wait` deadline. Long enough to accommodate slow children — `make`,
/// shell scripts, … — but bounded so a wedged helper doesn't hang the
/// caller forever. Override per-deployment via `V86_POSIX_WAIT_TIMEOUT_MS`.
const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(60 * 60);

const INITIAL_POLL_INTERVAL: Duration = Duration::from_millis(10);
const MAX_POLL_INTERVAL: Duration = Duration::from_millis(200);

pub struct Mailbox {
    dir: std::path::PathBuf,
    started_timeout: Duration,
    wait_timeout: Duration,
}

#[derive(Debug)]
pub enum MailboxError {
    HelperUnresponsive,
    Io(String),
    Decode(String),
}

impl Mailbox {
    pub fn default_for_component() -> Result<Self, MailboxError> {
        let dir = std::env::var("V86_POSIX_MAILBOX_DIR")
            .unwrap_or_else(|_| DEFAULT_MAILBOX.into());
        let started_timeout = env_duration("V86_POSIX_HELPER_TIMEOUT_MS")
            .unwrap_or(DEFAULT_STARTED_TIMEOUT);
        let wait_timeout = env_duration("V86_POSIX_WAIT_TIMEOUT_MS")
            .unwrap_or(DEFAULT_WAIT_TIMEOUT);
        let path = std::path::PathBuf::from(dir);
        if !path.exists() {
            return Err(MailboxError::Io(format!(
                "mailbox dir {} missing — is virtiofs mounted?",
                path.display()
            )));
        }
        Ok(Mailbox { dir: path, started_timeout, wait_timeout })
    }

    /// Monotonic seq. Best-effort: collisions are mitigated by starting
    /// from wall-clock-nanos when the hint file is unreadable.
    pub fn next_seq(&self) -> Result<u64, std::io::Error> {
        let seq_path = self.dir.join("next-seq");
        let current = std::fs::read_to_string(&seq_path)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or_else(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(1)
            });
        let next = current.wrapping_add(1);
        let tmp_path = self.dir.join("next-seq.tmp");
        std::fs::write(&tmp_path, next.to_string())?;
        std::fs::rename(&tmp_path, &seq_path)?;
        Ok(current)
    }

    /// Phase 3a `spawn`: write request, poll for the *started* response.
    /// Returns when the helper has forked the child (or rejected the
    /// request pre-fork).
    pub fn send_and_await_started(
        &self,
        req: SpawnRequest,
    ) -> Result<SpawnStartedResponse, MailboxError> {
        let seq = req.seq;
        let text = req.encode();
        let inflight = self.dir.join(request_path(seq));
        let ready = self.dir.join(request_ready_path(seq));
        std::fs::write(&inflight, text.as_bytes())
            .map_err(|e| MailboxError::Io(format!("write req: {e}")))?;
        std::fs::rename(&inflight, &ready)
            .map_err(|e| MailboxError::Io(format!("rename req: {e}")))?;
        self.poll_started(seq)
    }

    /// Blocking poll for the exit response of a previously-started spawn.
    ///
    /// Important: does NOT clean up the seq's mailbox files. Capture
    /// streams (`take_stdout` / `take_stderr`) are opened *after* wait
    /// completes — cleaning here would race the open. `PosixProcess::drop`
    /// does the cleanup once the consumer is done with the streams.
    pub fn wait_for_exit(&self, seq: u64) -> Result<ExitOutcome, MailboxError> {
        let ready = self.dir.join(response_exit_ready_path(seq));
        let deadline = Instant::now() + self.wait_timeout;
        let mut interval = INITIAL_POLL_INTERVAL;
        loop {
            if let Some(outcome) = self.try_read_exit_at(&ready, seq)? {
                return Ok(outcome);
            }
            if Instant::now() >= deadline {
                return Err(MailboxError::HelperUnresponsive);
            }
            std::thread::sleep(interval);
            interval = (interval * 2).min(MAX_POLL_INTERVAL);
        }
    }

    /// Non-blocking variant of `wait_for_exit`. Returns `Ok(None)` if the
    /// child is still running (no exit response yet). Same no-cleanup
    /// contract as `wait_for_exit`.
    pub fn try_read_exit(&self, seq: u64) -> Result<Option<ExitOutcome>, MailboxError> {
        let ready = self.dir.join(response_exit_ready_path(seq));
        self.try_read_exit_at(&ready, seq)
    }

    fn try_read_exit_at(
        &self,
        ready: &std::path::Path,
        seq: u64,
    ) -> Result<Option<ExitOutcome>, MailboxError> {
        if !ready.exists() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(ready)
            .map_err(|e| MailboxError::Io(format!("read exit: {e}")))?;
        let resp = SpawnExitedResponse::decode(&text)
            .map_err(|e| MailboxError::Decode(e.to_string()))?;
        if resp.seq != seq {
            return Err(MailboxError::Decode(format!(
                "exit seq mismatch: requested {seq}, helper returned {}",
                resp.seq
            )));
        }
        Ok(Some(resp.outcome))
    }

    /// Write a signal marker the helper will pick up in its main loop.
    pub fn send_signal(&self, req: &SignalRequest) -> Result<(), MailboxError> {
        let body = req.encode_body();
        let inflight = self.dir.join(signal_path(req.seq, req.signum));
        let ready = self.dir.join(signal_ready_path(req.seq, req.signum));
        std::fs::write(&inflight, body.as_bytes())
            .map_err(|e| MailboxError::Io(format!("write signal: {e}")))?;
        std::fs::rename(&inflight, &ready)
            .map_err(|e| MailboxError::Io(format!("rename signal: {e}")))?;
        Ok(())
    }

    fn poll_started(&self, seq: u64) -> Result<SpawnStartedResponse, MailboxError> {
        let ready = self.dir.join(response_started_ready_path(seq));
        let deadline = Instant::now() + self.started_timeout;
        let mut interval = INITIAL_POLL_INTERVAL;
        loop {
            if ready.exists() {
                let text = std::fs::read_to_string(&ready)
                    .map_err(|e| MailboxError::Io(format!("read started: {e}")))?;
                let resp = SpawnStartedResponse::decode(&text)
                    .map_err(|e| MailboxError::Decode(e.to_string()))?;
                if resp.seq != seq {
                    return Err(MailboxError::Decode(format!(
                        "started seq mismatch: requested {seq}, helper returned {}",
                        resp.seq
                    )));
                }
                // Started response consumed — remove just it; exit
                // response will arrive separately + clean up the rest.
                let _ = std::fs::remove_file(self.dir.join(response_started_path(seq)));
                let _ = std::fs::remove_file(&ready);
                let _ = std::fs::remove_file(self.dir.join(request_ready_path(seq)));
                return Ok(resp);
            }
            if Instant::now() >= deadline {
                return Err(MailboxError::HelperUnresponsive);
            }
            std::thread::sleep(interval);
            interval = (interval * 2).min(MAX_POLL_INTERVAL);
        }
    }

    /// Best-effort cleanup of every mailbox file for a given seq.
    /// Called from `wait_for_exit` (after reading the exit response)
    /// and from `PosixProcess::drop` (defensive). Failures are silent —
    /// the helper may already have cleaned up too.
    pub fn cleanup_for_seq(&self, seq: u64) -> std::io::Result<()> {
        for name in [
            request_path(seq),
            request_ready_path(seq),
            response_started_path(seq),
            response_started_ready_path(seq),
            response_exit_path(seq),
            response_exit_ready_path(seq),
            pid_path(seq),
            v86_posix_wire::stdin_fifo_path(seq),
            format!("{seq}-stdout.dat"),
            format!("{seq}-stderr.dat"),
        ] {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
        Ok(())
    }
}

fn env_duration(var: &str) -> Option<Duration> {
    std::env::var(var)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
}

// ---------------------------------------------------------------------------
// Phase 2: open a captured-stdio file as a wasi:io/streams input-stream.
// Unchanged from Phase 2 — the child has exited (cached_status is set in
// the caller before we get here) so the file is fully written.
// ---------------------------------------------------------------------------

pub fn open_capture_stream(seq: u64, which: &str) -> Result<InputStream, MailboxError> {
    let mailbox_path = std::env::var("V86_POSIX_MAILBOX_DIR")
        .unwrap_or_else(|_| "/workspace/posix-mailbox".to_string());
    let filename = format!("{seq}-{which}.dat");
    let (dir_desc, rel_path) = resolve_preopen(&mailbox_path, &filename)?;
    let file_desc = dir_desc
        .open_at(
            fs::PathFlags::SYMLINK_FOLLOW,
            &rel_path,
            fs::OpenFlags::empty(),
            fs::DescriptorFlags::READ,
        )
        .map_err(|e| MailboxError::Io(format!("open {rel_path}: {e:?}")))?;
    let stream = file_desc
        .read_via_stream(0)
        .map_err(|e| MailboxError::Io(format!("read-via-stream {rel_path}: {e:?}")))?;
    Ok(stream)
}

/// Phase 3b: open `<seq>-stdin.fifo` (created by the helper as a real
/// POSIX FIFO before fork) for writing, return its
/// `wasi:io/streams::output_stream` handle. The child's read-side open
/// of the same FIFO is blocked waiting for a writer — this call
/// unblocks it; from then on writes flow through the kernel pipe.
///
/// Closing the returned stream signals EOF to the child reader (single
/// writer, last writer close → reader's `read()` returns 0). The
/// consumer is `subprocess.communicate(input=...)`, which writes then
/// closes self.stdin to match POSIX semantics.
pub fn open_stdin_fifo(seq: u64) -> Result<OutputStream, MailboxError> {
    let mailbox_path = std::env::var("V86_POSIX_MAILBOX_DIR")
        .unwrap_or_else(|_| "/workspace/posix-mailbox".to_string());
    let filename = format!("{seq}-stdin.fifo");
    let (dir_desc, rel_path) = resolve_preopen(&mailbox_path, &filename)?;
    // Open RDWR (not WRITE-only). Opening a FIFO with O_WRONLY blocks
    // until a reader attaches; opening O_RDONLY blocks until a writer
    // attaches; O_RDWR neither blocks. The child has its read-side open
    // pending in the helper's subshell — without the RDWR trick the
    // host and child deadlock waiting for each other's open to publish.
    // Linux + macOS both allow O_RDWR on a FIFO; the write_via_stream
    // below uses only the write half so it's semantically identical to
    // a write-only open from the consumer's perspective.
    let file_desc = dir_desc
        .open_at(
            fs::PathFlags::SYMLINK_FOLLOW,
            &rel_path,
            fs::OpenFlags::empty(),
            fs::DescriptorFlags::READ | fs::DescriptorFlags::WRITE,
        )
        .map_err(|e| MailboxError::Io(format!("open fifo {rel_path}: {e:?}")))?;
    let stream = file_desc
        .write_via_stream(0)
        .map_err(|e| MailboxError::Io(format!("write-via-stream {rel_path}: {e:?}")))?;
    Ok(stream)
}

fn resolve_preopen(
    mailbox_abs: &str,
    leaf: &str,
) -> Result<(fs::Descriptor, String), MailboxError> {
    let want = format!("{mailbox_abs}/{leaf}");
    let mut best: Option<(fs::Descriptor, String, usize)> = None;
    for (desc, prefix) in preopens::get_directories() {
        let pfx_slash = if prefix.ends_with('/') {
            prefix.clone()
        } else {
            format!("{prefix}/")
        };
        let target_with_slash = if mailbox_abs == prefix {
            want.clone()
        } else if want.starts_with(&pfx_slash) {
            want.clone()
        } else {
            continue;
        };
        let rel = if mailbox_abs == prefix {
            leaf.to_string()
        } else {
            target_with_slash[pfx_slash.len()..].to_string()
        };
        let score = prefix.len();
        match &best {
            Some((_, _, s)) if *s >= score => {}
            _ => best = Some((desc, rel, score)),
        }
    }
    best.map(|(d, r, _)| (d, r))
        .ok_or_else(|| MailboxError::Io(format!("no preopen covers {want}")))
}
