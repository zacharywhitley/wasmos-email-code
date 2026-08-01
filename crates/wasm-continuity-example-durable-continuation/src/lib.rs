//! Durable-continuation demonstration — §17 of the design brief.
//!
//! §17 sketches a workload that "runs locally → about to suspend → freezes
//! → hands off to a server → continues remotely", and later comes back. The
//! network hop already has a substrate — the HTTP transport. The angle
//! this crate exercises is the *durability* one: freezing a workload's
//! envelope to disk lets the workload be restored later, potentially
//! after the substrate itself has been torn down and reconstructed.
//!
//! `JsonlAuditSink` (from `wasm_continuity_driver`) already
//! writes the lifecycle audit trail to disk. This crate adds the missing
//! companion piece — [`EnvelopeSink`] — which writes the sealed
//! [`ContinuityEnvelope`] itself to
//! disk atomically and reads it back with the same integrity check the
//! wire path performs. Paired, the two enable complete offline recovery:
//! the envelope reconstructs the workload, the audit trail explains the
//! sequence of events that produced it.
//!
//! ## The primitive
//!
//! [`EnvelopeSink`] is deliberately small. It knows one path, and it
//! knows how to write, read, and clear the envelope stored at that
//! path. Atomicity for `write` rests on the standard write-to-temp-in-
//! same-directory + rename pattern — a partially written file never
//! becomes visible under the sink's path because rename on POSIX and
//! [`std::fs::rename`] on modern platforms are atomic within a
//! filesystem.
//!
//! ## The demonstration
//!
//! Integration tests in `tests/persist_and_recover.rs` exercise the
//! full story:
//!
//! * `envelope_survives_disk_roundtrip` — freeze a counter, write the
//!   envelope to disk, drop everything, reconstruct a fresh substrate
//!   from scratch, read the envelope back, restore, rehydrate. The
//!   destination counter's value matches the source.
//! * `full_durable_migration_cycle` — the showcase: envelope AND audit
//!   trail both persisted, everything torn down, everything reconstructed.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use thiserror::Error;
use wasm_continuity::{ContinuityEnvelope, EnvelopeError};

/// Write a sealed [`ContinuityEnvelope`] to a caller-supplied path
/// atomically, and read it back with the same integrity check the wire
/// path performs.
///
/// The sink is a companion to `JsonlAuditSink` (from
/// `wasm_continuity_driver`):
/// `JsonlAuditSink` captures the audit trail, `EnvelopeSink` captures
/// the envelope itself. Together they let a workload be restored later
/// even if the source substrate has been torn down and reconstructed.
///
/// Atomicity story: [`write`](Self::write) serialises the envelope,
/// writes it into a temp file in the same directory as `path`, calls
/// [`fs::File::sync_all`], and then [`fs::rename`]s the temp file onto
/// the destination. `rename` on POSIX and modern Windows is atomic
/// within a filesystem, so a reader either sees the previous envelope
/// or the new one — never a half-written intermediate.
#[derive(Debug, Clone)]
pub struct EnvelopeSink {
    path: PathBuf,
}

impl EnvelopeSink {
    /// Create a sink that will write envelopes to `path`. Does not
    /// create the file yet — that happens on [`write`](Self::write).
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Path this sink writes to.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Serialise `envelope` to canonical-shaped JSON and write it
    /// atomically to [`path`](Self::path).
    ///
    /// Uses write-to-temp + rename in the same directory so a reader
    /// never observes a partial write and any prior envelope at the
    /// path is replaced in one step.
    ///
    /// Fails if the path's parent directory does not exist, if the
    /// envelope cannot be serialised, or on any underlying I/O error.
    pub fn write(&self, envelope: &ContinuityEnvelope) -> Result<(), EnvelopeSinkError> {
        let bytes = serde_json::to_vec(envelope)?;

        let parent = self.path.parent().ok_or_else(|| {
            EnvelopeSinkError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "envelope path has no parent directory",
            ))
        })?;

        // A unique-per-write temp name in the same directory — so
        // rename is guaranteed to be a same-filesystem operation and
        // therefore atomic.
        let file_name = self.path.file_name().ok_or_else(|| {
            EnvelopeSinkError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "envelope path has no file name",
            ))
        })?;
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let mut tmp = parent.to_path_buf();
        tmp.push(format!(
            "{}.tmp-{pid}-{nanos}",
            file_name.to_string_lossy()
        ));

        // Write the bytes to the temp file, sync, and rename onto the
        // destination. If any step fails after the temp file has been
        // created we do a best-effort remove — leaving the target
        // path untouched is the important invariant.
        let write_result = (|| -> io::Result<()> {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, &self.path)
        })();

        if let Err(e) = write_result {
            let _ = fs::remove_file(&tmp);
            return Err(EnvelopeSinkError::Io(e));
        }
        Ok(())
    }

    /// Read the envelope back from [`path`](Self::path) and verify its
    /// integrity digest.
    ///
    /// Fails if the file does not exist, if its bytes do not
    /// deserialise as a [`ContinuityEnvelope`], or if the envelope's
    /// integrity check fails after deserialisation (with
    /// [`EnvelopeSinkError::IntegrityFailure`]).
    pub fn read(&self) -> Result<ContinuityEnvelope, EnvelopeSinkError> {
        let bytes = fs::read(&self.path)?;
        let envelope: ContinuityEnvelope = serde_json::from_slice(&bytes)?;
        envelope
            .verify_integrity()
            .map_err(|_| EnvelopeSinkError::IntegrityFailure)?;
        Ok(envelope)
    }

    /// Delete the envelope from disk. Idempotent: succeeds if the
    /// file does not exist.
    pub fn clear(&self) -> Result<(), EnvelopeSinkError> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(EnvelopeSinkError::Io(e)),
        }
    }
}

/// Failures the [`EnvelopeSink`] can surface during write, read, or clear.
#[derive(Debug, Error)]
pub enum EnvelopeSinkError {
    /// The underlying filesystem operation failed.
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
    /// The envelope could not be serialised to or deserialised from JSON.
    #[error("envelope serialization: {0}")]
    Serialization(#[from] serde_json::Error),
    /// The envelope's stored digest did not match its body after read.
    #[error("envelope integrity check failed after read")]
    IntegrityFailure,
    /// An envelope-level validation error surfaced during read.
    #[error("envelope error: {0}")]
    Envelope(#[from] EnvelopeError),
}
