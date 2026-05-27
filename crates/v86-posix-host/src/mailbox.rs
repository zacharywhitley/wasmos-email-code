//! File-mailbox client for the in-guest posix-helper.
//!
//! Per [`~/git/v86/docs/posix-spawn-impl.md`] the protocol is:
//!
//! 1. Host allocates a monotonic `seq`.
//! 2. Host writes `req-<seq>.bin` (bincode), fsyncs, renames to
//!    `req-<seq>.bin.ready`.
//! 3. Helper enumerates `req-*.bin.ready`, processes each, writes
//!    `resp-<seq>.bin`, fsyncs, renames to `resp-<seq>.bin.ready`.
//! 4. Host polls `resp-<seq>.bin.ready`, parses, removes both files.
//!
//! In Phase 1 the helper waits for the child to exit before writing the
//! response, so the host's `send_and_wait` is a single round-trip. Phase 2
//! splits this into spawn-ack + exit-status frames.

use std::time::{Duration, Instant};

use v86_posix_wire::{
    request_path, request_ready_path, response_path, response_ready_path,
    SpawnRequest, SpawnResponse,
};

use crate::v86_posix_host::wasi::filesystem::{preopens, types as fs};
use crate::v86_posix_host::exports::v86::posix::process::InputStream;

/// Path the host sees the mailbox at (a preopen of the same dir the v86
/// guest sees as `/workspace/posix-mailbox` via virtiofs). Configurable via
/// `V86_POSIX_MAILBOX_DIR` for tests / non-default mounts.
const DEFAULT_MAILBOX: &str = "/workspace/posix-mailbox";

/// Helper-response timeout. If `resp-<seq>.bin.ready` doesn't appear in
/// this much wall-clock time we give up on the helper. Generous default
/// to cover slow processes (`make`, etc.) running in the guest; spawn
/// callers can override via `V86_POSIX_HELPER_TIMEOUT_MS`.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Initial poll interval; doubles up to `MAX_POLL_INTERVAL` for slow
/// processes (so we're not burning CPU when the helper is busy).
const INITIAL_POLL_INTERVAL: Duration = Duration::from_millis(10);
const MAX_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Mailbox client. Cheap to construct; mostly just remembers the dir path.
pub struct Mailbox {
    dir: std::path::PathBuf,
    timeout: Duration,
}

#[derive(Debug)]
pub enum MailboxError {
    /// `resp-<seq>.bin.ready` never appeared within the timeout. Most
    /// likely cause: the in-guest helper isn't running, or has wedged.
    HelperUnresponsive,
    /// Any filesystem error reading/writing the mailbox.
    Io(String),
    /// Helper wrote a response file but its contents don't decode.
    Decode(String),
}

impl Mailbox {
    /// Construct using the default mailbox path (honoring env-var overrides).
    /// Fails if the mailbox dir isn't a preopen we can resolve.
    pub fn default_for_component() -> Result<Self, MailboxError> {
        let dir = std::env::var("V86_POSIX_MAILBOX_DIR")
            .unwrap_or_else(|_| DEFAULT_MAILBOX.into());
        let timeout = std::env::var("V86_POSIX_HELPER_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_TIMEOUT);
        let path = std::path::PathBuf::from(dir);
        if !path.exists() {
            return Err(MailboxError::Io(format!(
                "mailbox dir {} missing — is virtiofs mounted?",
                path.display()
            )));
        }
        Ok(Mailbox { dir: path, timeout })
    }

    /// Allocate the next monotonic seq for this mailbox. Reads the
    /// `next-seq` hint file, increments, writes back. Best-effort: if
    /// reading fails we start from the wall-clock nanoseconds so two
    /// callers racing don't collide trivially.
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
        // Atomic-ish replace: write to .tmp, rename. A racing reader
        // sees either the old or the new value, never a torn write.
        let tmp_path = self.dir.join("next-seq.tmp");
        std::fs::write(&tmp_path, next.to_string())?;
        std::fs::rename(&tmp_path, &seq_path)?;
        Ok(current)
    }

    /// Write the request, poll for the response. One round-trip; in
    /// Phase 1 the helper writes the response only after the child has
    /// exited, so the returned `SpawnResponse.outcome` is terminal.
    pub fn send_and_wait(
        &self,
        req: SpawnRequest,
    ) -> Result<SpawnResponse, MailboxError> {
        let seq = req.seq;
        let text = req.encode();

        let inflight = self.dir.join(request_path(seq));
        let ready = self.dir.join(request_ready_path(seq));
        std::fs::write(&inflight, text.as_bytes())
            .map_err(|e| MailboxError::Io(format!("write req: {e}")))?;
        // wasi:filesystem doesn't expose fsync; the rename below is the
        // sync point a virtiofs server fences against.
        std::fs::rename(&inflight, &ready)
            .map_err(|e| MailboxError::Io(format!("rename req: {e}")))?;

        let resp = self.poll_response(seq)?;

        // Clean up our request + the response files. Best-effort; a
        // failure here doesn't invalidate the response we already
        // decoded, and the helper might clean up too, so ignore.
        let _ = std::fs::remove_file(self.dir.join(request_ready_path(seq)));
        let _ = std::fs::remove_file(self.dir.join(response_ready_path(seq)));
        let _ = std::fs::remove_file(self.dir.join(response_path(seq)));

        Ok(resp)
    }

    fn poll_response(&self, seq: u64) -> Result<SpawnResponse, MailboxError> {
        let ready = self.dir.join(response_ready_path(seq));
        let deadline = Instant::now() + self.timeout;
        let mut interval = INITIAL_POLL_INTERVAL;

        loop {
            if ready.exists() {
                let text = std::fs::read_to_string(&ready)
                    .map_err(|e| MailboxError::Io(format!("read resp: {e}")))?;
                let resp = SpawnResponse::decode(&text)
                    .map_err(|e| MailboxError::Decode(e.to_string()))?;
                if resp.seq != seq {
                    return Err(MailboxError::Decode(format!(
                        "seq mismatch: requested {seq}, helper returned {}",
                        resp.seq
                    )));
                }
                return Ok(resp);
            }
            if Instant::now() >= deadline {
                return Err(MailboxError::HelperUnresponsive);
            }
            std::thread::sleep(interval);
            interval = (interval * 2).min(MAX_POLL_INTERVAL);
        }
    }
}

// ---------------------------------------------------------------------------
// Phase 2: open a captured-stdio file as a wasi:io/streams input-stream so
// the consumer can read it as if it were a pipe.
//
// The helper writes child-process stdout to `<seq>-stdout.dat` and stderr to
// `<seq>-stderr.dat` in the mailbox dir (when StdioSpec::Piped was set on
// that fd). After the spawn response arrives the file is fully written, so
// we just open it via wasi:filesystem and convert to a stream — same shape
// stdlib `subprocess.run(..., capture_output=True)` expects from .stdout /
// .stderr accessors via .communicate().
//
// Streaming-during-execution is a Phase 3 concern; that needs the
// spawn-start / wait split because the consumer wants to call read() while
// the child is still running.
// ---------------------------------------------------------------------------

/// Open `<seq>-<which>.dat` (e.g. `<seq>-stdout.dat`) in the mailbox dir
/// and return its wasi:io/streams input-stream. Returns
/// `MailboxError::Io` if the file is missing (likely: helper didn't write
/// it — earlier protocol failure) or unreadable.
pub fn open_capture_stream(seq: u64, which: &str) -> Result<InputStream, MailboxError> {
    let mailbox_path = std::env::var("V86_POSIX_MAILBOX_DIR")
        .unwrap_or_else(|_| "/workspace/posix-mailbox".to_string());
    let filename = format!("{seq}-{which}.dat");

    // wasi:filesystem requires us to start from a preopened directory and
    // open relative paths from there. Find the preopen whose absolute
    // path is a prefix of the mailbox dir.
    let (dir_desc, rel_path) = resolve_preopen(&mailbox_path, &filename)?;

    let file_desc = dir_desc
        .open_at(
            fs::PathFlags::SYMLINK_FOLLOW,
            &rel_path,
            fs::OpenFlags::empty(),
            fs::DescriptorFlags::READ,
        )
        .map_err(|e| MailboxError::Io(format!("open {rel_path}: {e:?}")))?;

    // read-via-stream takes self by-borrow and returns own<input-stream>;
    // the underlying file stays open for the stream's lifetime regardless
    // of the descriptor being dropped after this call returns.
    let stream = file_desc
        .read_via_stream(0)
        .map_err(|e| MailboxError::Io(format!("read-via-stream {rel_path}: {e:?}")))?;
    Ok(stream)
}

/// Walk the component's wasi:filesystem preopens, find the one whose
/// path is a prefix of `mailbox_abs`, return `(descriptor, relative)`
/// where `relative` is the path under that preopen.
fn resolve_preopen(
    mailbox_abs: &str,
    leaf: &str,
) -> Result<(fs::Descriptor, String), MailboxError> {
    let want = format!("{mailbox_abs}/{leaf}");
    let mut best: Option<(fs::Descriptor, String, usize)> = None;
    for (desc, prefix) in preopens::get_directories() {
        // Both the preopen's prefix and the path we want are component-
        // model strings — exact prefix match with a trailing '/' boundary
        // to avoid e.g. /workspace matching /workspace2.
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
