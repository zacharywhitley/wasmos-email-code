//! Filesystem-backed persistent store for `.fcrev` envelopes.
//!
//! Implements the on-disk layout recommended by FC-0024
//! § Cache directory layout:
//!
//! ```text
//! <cache_root>/revocations/
//!     <issuer-fingerprint>/current.fcrev
//!     <issuer-fingerprint>/history/<epoch>.fcrev   # optional retention
//! ```
//!
//! `<issuer-fingerprint>` is the lowercase hex encoding of
//! [`crate::issuer_fingerprint`] applied to the issuer
//! [`Principal`] (SHA-256 of the canonical CBOR encoding).
//!
//! # Envelope layer, not the parsed layer
//!
//! The store persists `.fcrev` **envelope bytes** as received —
//! not parsed [`crate::RevocationSet`] payloads. Preserving the
//! envelope keeps the COSE_Sign signature intact, so a caller
//! that loads on startup can re-verify signatures through
//! `fc-signature::SignatureTable` before trusting a set. This
//! matches the crate's stated boundary: parsing and signature
//! verification are higher-layer concerns.
//!
//! A caller wiring persistence around [`crate::RevocationPoller`]
//! typically:
//!
//! 1. On startup: [`FsRevocationStore::iter_envelopes`] yields
//!    every persisted envelope. Parse + verify each through the
//!    caller's own trust-list logic, then feed accepted sets to
//!    [`crate::RevocationCache::insert`].
//! 2. On each successful poll: after the poller merges a new set
//!    into the cache, [`FsRevocationStore::put_envelope`] the
//!    raw envelope bytes so the next restart can re-warm.
//!
//! # Atomicity
//!
//! Writes go through a temp file in the same directory as the
//! target, then `fs::rename` to `current.fcrev`. On POSIX the
//! rename is atomic within a filesystem, so a torn write can't
//! leave `current.fcrev` in a half-written state — either the
//! old bytes are there, or the new bytes are. The pattern
//! matches what `fc-artifact` uses on the artifact-cache side.
//!
//! Every write `fsync`s the temp file before rename so the new
//! contents are durable on power-loss.
//!
//! # Not implemented
//!
//! - **Signature verification** — caller's job (see above).
//! - **Monotonic-epoch enforcement** —
//!   [`crate::RevocationCache::insert`] already handles that at
//!   the parsed layer. The FS store accepts whatever bytes it's
//!   handed; callers are expected to gate on epoch before
//!   persisting a set.
//! - **File permissions** — this store creates files with the
//!   process's default umask. FC-0024 § Security considerations
//!   recommends OS-level integrity protections on the cache
//!   directory; setting them is a deployment concern outside
//!   this API.
//! - **Concurrent-writer coordination** — a single-writer,
//!   many-reader model is assumed. Two processes hammering the
//!   same `current.fcrev` will race at the rename layer; the
//!   loser's write is discarded cleanly (rename is
//!   last-writer-wins, no corruption), but epoch inversion is
//!   the caller's problem to prevent.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::{Principal, issuer_fingerprint};

const REVOCATIONS_SUBDIR: &str = "revocations";
const CURRENT_FILENAME: &str = "current.fcrev";
const HISTORY_SUBDIR: &str = "history";

/// Filesystem-backed persistent store for `.fcrev` envelopes.
///
/// One instance per configured `cache_root`. Cheap to clone if a
/// caller wants to share the handle across threads; internal
/// state is just the root path.
#[derive(Debug, Clone)]
pub struct FsRevocationStore {
    cache_root: PathBuf,
}

/// One envelope entry yielded by [`FsRevocationStore::iter_envelopes`].
///
/// `fingerprint` is the raw 32-byte SHA-256; callers who need the
/// hex form call `hex::encode(entry.fingerprint)`.
#[derive(Debug, Clone)]
pub struct StoredEnvelope {
    /// Raw SHA-256 fingerprint of the issuer principal (32 bytes).
    /// Matches [`crate::issuer_fingerprint`].
    pub fingerprint: [u8; 32],
    /// The envelope bytes as they were persisted — feed to
    /// [`crate::RevocationEnvelope::parse`] after verifying the
    /// signature.
    pub envelope_bytes: Vec<u8>,
}

/// Errors surfaced by [`FsRevocationStore`].
#[derive(Debug, Error)]
pub enum FsStoreError {
    /// Underlying I/O failure (read, write, rename, directory walk).
    #[error("fs revocation store: I/O at {path}: {source}")]
    Io {
        /// The path being operated on when the error occurred.
        path: PathBuf,
        /// The underlying OS error.
        #[source]
        source: io::Error,
    },
    /// A directory or filename inside `revocations/` didn't match
    /// the expected `<64-hex>` shape (32-byte fingerprint hex-
    /// encoded). Surfaces during listing / iteration to distinguish
    /// a foreign entry from a legitimate cache directory.
    #[error("fs revocation store: unexpected entry {name:?} under {parent:?}")]
    UnexpectedEntry {
        /// Directory that contained the offending entry.
        parent: PathBuf,
        /// The entry's file/dir name.
        name: String,
    },
}

impl FsStoreError {
    fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        FsStoreError::Io {
            path: path.into(),
            source,
        }
    }
}

impl FsRevocationStore {
    /// Open (or lazily create) a store rooted at `cache_root`.
    ///
    /// The root directory is created if it doesn't exist; the
    /// `revocations/` subdirectory is created lazily on the first
    /// [`Self::put_envelope`] call so a read-only caller doesn't
    /// litter empty subdirectories.
    pub fn open(cache_root: impl Into<PathBuf>) -> Result<Self, FsStoreError> {
        let cache_root = cache_root.into();
        fs::create_dir_all(&cache_root)
            .map_err(|e| FsStoreError::io(&cache_root, e))?;
        Ok(Self { cache_root })
    }

    /// The configured `cache_root` — the path passed to
    /// [`Self::open`], normalised only by whatever the caller
    /// handed in.
    pub fn cache_root(&self) -> &Path {
        &self.cache_root
    }

    /// Absolute path of the `revocations/` subdirectory. Not
    /// created eagerly — callers who need to inspect the tree
    /// (e.g. `fc revocation list`) create it themselves if it's
    /// missing.
    pub fn revocations_dir(&self) -> PathBuf {
        self.cache_root.join(REVOCATIONS_SUBDIR)
    }

    /// Per-issuer directory for `issuer`. Convenience — returns
    /// the path regardless of whether it exists on disk.
    pub fn issuer_dir(&self, issuer: &Principal) -> PathBuf {
        self.revocations_dir().join(hex_fingerprint(issuer))
    }

    /// Absolute path of the `current.fcrev` file for `issuer`.
    pub fn current_path(&self, issuer: &Principal) -> PathBuf {
        self.issuer_dir(issuer).join(CURRENT_FILENAME)
    }

    /// Path of the retention file for `(issuer, epoch)`. Not
    /// touched by [`Self::put_envelope`] — only
    /// [`Self::put_envelope_with_history`] writes here.
    pub fn history_path(&self, issuer: &Principal, epoch: u64) -> PathBuf {
        self.issuer_dir(issuer)
            .join(HISTORY_SUBDIR)
            .join(format!("{epoch}.fcrev"))
    }

    /// Store `envelope_bytes` as this issuer's `current.fcrev`.
    /// Atomic: writes go through a temp file + rename, so a
    /// concurrent reader either sees the previous version or the
    /// new one — never a half-written file.
    ///
    /// Creates the enclosing `<cache_root>/revocations/<fp>/`
    /// directory tree if it doesn't exist.
    pub fn put_envelope(
        &self,
        issuer: &Principal,
        envelope_bytes: &[u8],
    ) -> Result<(), FsStoreError> {
        let target = self.current_path(issuer);
        atomic_write(&target, envelope_bytes)
    }

    /// Store `envelope_bytes` as this issuer's `current.fcrev`,
    /// AND additionally retain a copy at
    /// `<issuer-dir>/history/<epoch>.fcrev`. Both writes are
    /// atomic; the current-file write happens last so a reader
    /// racing with put sees either the old current or a matched
    /// (current, history) pair. History retention is optional
    /// per FC-0024 (`SHOULD` not `MUST`); callers that don't want
    /// it stay on [`Self::put_envelope`].
    ///
    /// `epoch` is the caller-supplied identifier — typically
    /// [`crate::RevocationSet::epoch`]. Overwriting an existing
    /// history file at the same epoch is allowed; the store
    /// makes no monotonicity claim about history retention.
    pub fn put_envelope_with_history(
        &self,
        issuer: &Principal,
        envelope_bytes: &[u8],
        epoch: u64,
    ) -> Result<(), FsStoreError> {
        // Write history first — a torn write there is recoverable
        // (the current-file rename hasn't happened yet, so the
        // old current is still the live one).
        atomic_write(&self.history_path(issuer, epoch), envelope_bytes)?;
        atomic_write(&self.current_path(issuer), envelope_bytes)
    }

    /// Read `current.fcrev` for `issuer`. Returns `Ok(None)` when
    /// no entry exists (fresh cache root, or the issuer's slot
    /// was removed).
    pub fn get_envelope(
        &self,
        issuer: &Principal,
    ) -> Result<Option<Vec<u8>>, FsStoreError> {
        let path = self.current_path(issuer);
        match fs::File::open(&path) {
            Ok(mut f) => {
                let mut buf = Vec::new();
                f.read_to_end(&mut buf)
                    .map_err(|e| FsStoreError::io(&path, e))?;
                Ok(Some(buf))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(FsStoreError::io(&path, e)),
        }
    }

    /// Remove this issuer's entire directory (current.fcrev +
    /// history, if any). Returns `Ok(true)` if a directory was
    /// removed, `Ok(false)` if nothing was there.
    pub fn remove_issuer(&self, issuer: &Principal) -> Result<bool, FsStoreError> {
        let dir = self.issuer_dir(issuer);
        match fs::remove_dir_all(&dir) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(FsStoreError::io(&dir, e)),
        }
    }

    /// Return every stored envelope. Order is fingerprint-
    /// bytewise ascending so callers relying on iteration order
    /// (e.g. deterministic warm-start) see the same sequence
    /// across runs.
    ///
    /// Missing `revocations/` returns `Ok(vec![])`, matching a
    /// fresh cache root.
    ///
    /// Unexpected entries (a subdirectory whose name isn't a
    /// 64-char hex string, or a file directly under `revocations/`
    /// rather than nested inside an issuer dir) surface as
    /// [`FsStoreError::UnexpectedEntry`] so operators notice
    /// stray files rather than silently skip them.
    pub fn iter_envelopes(&self) -> Result<Vec<StoredEnvelope>, FsStoreError> {
        let rev_dir = self.revocations_dir();
        let read_dir = match fs::read_dir(&rev_dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(FsStoreError::io(&rev_dir, e)),
        };

        let mut entries: Vec<StoredEnvelope> = Vec::new();
        for dirent in read_dir {
            let dirent = dirent.map_err(|e| FsStoreError::io(&rev_dir, e))?;
            let path = dirent.path();
            let file_name = dirent.file_name();
            let name = file_name.to_string_lossy().to_string();

            let metadata = fs::symlink_metadata(&path)
                .map_err(|e| FsStoreError::io(&path, e))?;
            if !metadata.is_dir() {
                return Err(FsStoreError::UnexpectedEntry {
                    parent: rev_dir.clone(),
                    name,
                });
            }

            let fingerprint = parse_fingerprint_hex(&name).ok_or_else(|| {
                FsStoreError::UnexpectedEntry {
                    parent: rev_dir.clone(),
                    name: name.clone(),
                }
            })?;

            let current = path.join(CURRENT_FILENAME);
            match fs::File::open(&current) {
                Ok(mut f) => {
                    let mut buf = Vec::new();
                    f.read_to_end(&mut buf)
                        .map_err(|e| FsStoreError::io(&current, e))?;
                    entries.push(StoredEnvelope {
                        fingerprint,
                        envelope_bytes: buf,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    // Issuer directory exists but no current.fcrev
                    // — treat as "nothing to load". Could happen
                    // if a caller wrote only a history file, or
                    // the current file was manually deleted.
                    continue;
                }
                Err(e) => return Err(FsStoreError::io(&current, e)),
            }
        }

        entries.sort_by(|a, b| a.fingerprint.cmp(&b.fingerprint));
        Ok(entries)
    }
}

// ─── Helpers ────────────────────────────────────────────────────

fn hex_fingerprint(issuer: &Principal) -> String {
    let raw = issuer_fingerprint(issuer);
    let mut s = String::with_capacity(64);
    for b in raw {
        use std::fmt::Write;
        // Fixed 2-hex-digit format; write! into a String never
        // fails so unwrap is safe.
        write!(s, "{b:02x}").expect("format hex byte into String cannot fail");
    }
    s
}

fn parse_fingerprint_hex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, chunk) in s.as_bytes().chunks(2).enumerate() {
        let hi = hex_digit(chunk[0])?;
        let lo = hex_digit(chunk[1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(10 + b - b'a'),
        // Uppercase hex is rejected to keep on-disk layout
        // canonical — writers always use lowercase per the
        // hex_fingerprint helper above.
        _ => None,
    }
}

/// Atomic write: temp-file + fsync + rename. Creates the
/// enclosing directory tree if missing. On rename failure the
/// temp file is best-effort removed.
fn atomic_write(target: &Path, bytes: &[u8]) -> Result<(), FsStoreError> {
    let dir = target
        .parent()
        .ok_or_else(|| FsStoreError::Io {
            path: target.to_path_buf(),
            source: io::Error::new(io::ErrorKind::InvalidInput, "target has no parent directory"),
        })?;
    fs::create_dir_all(dir).map_err(|e| FsStoreError::io(dir, e))?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| FsStoreError::Io {
            path: target.to_path_buf(),
            source: io::Error::new(io::ErrorKind::InvalidInput, "target has no file name"),
        })?;
    let temp_name = format!(".{}.tmp.{}.{}", file_name, std::process::id(), monotonic_suffix());
    let temp_path = dir.join(&temp_name);

    // Write + fsync the temp file. Wrapping in a block scopes
    // the File so it drops (and closes) before rename.
    let write_and_sync = || -> io::Result<()> {
        let mut f = fs::File::create(&temp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    };
    if let Err(e) = write_and_sync() {
        let _ = fs::remove_file(&temp_path);
        return Err(FsStoreError::io(&temp_path, e));
    }

    if let Err(e) = fs::rename(&temp_path, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(FsStoreError::io(target, e));
    }
    Ok(())
}

fn monotonic_suffix() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

// ─── Tests ─────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Principal, issuer_fingerprint};

    fn issuer(scheme: &str, value: &str) -> Principal {
        Principal {
            scheme: scheme.into(),
            value: value.into(),
        }
    }

    #[test]
    fn hex_fingerprint_roundtrips_through_parse() {
        let p = issuer("did:web", "auth.example.com");
        let hex = hex_fingerprint(&p);
        assert_eq!(hex.len(), 64);
        let parsed = parse_fingerprint_hex(&hex).expect("well-formed hex");
        assert_eq!(parsed, issuer_fingerprint(&p));
    }

    #[test]
    fn parse_fingerprint_hex_rejects_uppercase_and_short_input() {
        assert!(parse_fingerprint_hex("").is_none());
        assert!(parse_fingerprint_hex("abcd").is_none());
        // 63 chars (odd) is short.
        assert!(parse_fingerprint_hex(&"a".repeat(63)).is_none());
        // Uppercase is rejected — canonicalisation is lowercase.
        let upper = "AB".repeat(32);
        assert!(parse_fingerprint_hex(&upper).is_none());
        // Non-hex chars.
        assert!(parse_fingerprint_hex(&"zz".repeat(32)).is_none());
    }

    #[test]
    fn open_creates_cache_root_but_not_revocations_subdir() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path().join("cache");
        assert!(!root.exists());
        let store = FsRevocationStore::open(&root).unwrap();
        assert!(root.exists(), "open creates cache_root");
        // Lazy: revocations/ isn't created until a write.
        assert!(!store.revocations_dir().exists());
    }

    #[test]
    fn put_then_get_roundtrips_envelope_bytes() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();

        let iss = issuer("did:web", "auth.example.com");
        let envelope = b"pretend-this-is-a-real-fcrev-envelope";
        store.put_envelope(&iss, envelope).unwrap();

        // File exists at the FC-0024-shaped path.
        let expected = td
            .path()
            .join("revocations")
            .join(hex_fingerprint(&iss))
            .join("current.fcrev");
        assert!(expected.exists());

        let round = store.get_envelope(&iss).unwrap();
        assert_eq!(round.as_deref(), Some(envelope.as_ref()));
    }

    #[test]
    fn get_returns_none_for_unknown_issuer() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();
        let iss = issuer("did:web", "nope.example.com");
        assert!(store.get_envelope(&iss).unwrap().is_none());
    }

    #[test]
    fn put_overwrites_existing_current() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();
        let iss = issuer("did:web", "auth.example.com");

        store.put_envelope(&iss, b"first").unwrap();
        store.put_envelope(&iss, b"second").unwrap();
        assert_eq!(store.get_envelope(&iss).unwrap().unwrap(), b"second");
    }

    #[test]
    fn atomic_write_leaves_no_temp_file_on_success() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();
        let iss = issuer("did:web", "auth.example.com");
        store.put_envelope(&iss, b"payload").unwrap();

        let dir = store.issuer_dir(&iss);
        let files: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        // Exactly one file: current.fcrev. No dangling .tmp.
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].as_ref().unwrap().file_name().to_string_lossy(),
            "current.fcrev"
        );
    }

    #[test]
    fn put_with_history_writes_both_current_and_history_entry() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();
        let iss = issuer("did:web", "auth.example.com");

        store.put_envelope_with_history(&iss, b"e42", 42).unwrap();
        store.put_envelope_with_history(&iss, b"e43", 43).unwrap();

        assert_eq!(store.get_envelope(&iss).unwrap().unwrap(), b"e43");
        let hist_dir = store.issuer_dir(&iss).join("history");
        assert!(hist_dir.exists());
        let mut names: Vec<_> = fs::read_dir(&hist_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(names, vec!["42.fcrev", "43.fcrev"]);
    }

    #[test]
    fn remove_issuer_wipes_directory_and_reports_prior_presence() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();
        let iss = issuer("did:web", "auth.example.com");

        assert!(!store.remove_issuer(&iss).unwrap(), "nothing to remove");
        store.put_envelope_with_history(&iss, b"x", 1).unwrap();
        assert!(store.remove_issuer(&iss).unwrap());
        assert!(store.get_envelope(&iss).unwrap().is_none());
        assert!(!store.issuer_dir(&iss).exists());
    }

    #[test]
    fn iter_envelopes_orders_by_fingerprint_ascending() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();

        // Two issuers with known-distinct fingerprints.
        let a = issuer("did:web", "aaa.example.com");
        let b = issuer("did:web", "bbb.example.com");
        store.put_envelope(&a, b"env-a").unwrap();
        store.put_envelope(&b, b"env-b").unwrap();

        let entries = store.iter_envelopes().unwrap();
        assert_eq!(entries.len(), 2);
        // Manual sort of the two fingerprints to know the
        // expected order.
        let fp_a = issuer_fingerprint(&a);
        let fp_b = issuer_fingerprint(&b);
        let (first_fp, first_env, second_fp, second_env) = if fp_a < fp_b {
            (fp_a, b"env-a" as &[u8], fp_b, b"env-b" as &[u8])
        } else {
            (fp_b, b"env-b" as &[u8], fp_a, b"env-a" as &[u8])
        };
        assert_eq!(entries[0].fingerprint, first_fp);
        assert_eq!(entries[0].envelope_bytes, first_env);
        assert_eq!(entries[1].fingerprint, second_fp);
        assert_eq!(entries[1].envelope_bytes, second_env);
    }

    #[test]
    fn iter_envelopes_on_fresh_root_returns_empty() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();
        let entries = store.iter_envelopes().unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn iter_envelopes_skips_issuer_dir_missing_current_file() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();

        let a = issuer("did:web", "a.example.com");
        store.put_envelope(&a, b"env-a").unwrap();

        // Manually create an issuer dir with only a history file
        // — no current. iter_envelopes skips it (matches the
        // "wrote history but not current" edge case).
        let phantom_hex = "0".repeat(64);
        let phantom_dir = store.revocations_dir().join(&phantom_hex).join("history");
        fs::create_dir_all(&phantom_dir).unwrap();
        fs::write(phantom_dir.join("1.fcrev"), b"hist").unwrap();

        let entries = store.iter_envelopes().unwrap();
        assert_eq!(entries.len(), 1, "phantom dir skipped, real entry kept");
        assert_eq!(entries[0].envelope_bytes, b"env-a");
    }

    #[test]
    fn iter_envelopes_surfaces_stray_non_hex_directory() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();

        fs::create_dir_all(store.revocations_dir().join("not-a-fingerprint")).unwrap();
        let err = store.iter_envelopes().unwrap_err();
        assert!(matches!(
            err,
            FsStoreError::UnexpectedEntry { ref name, .. } if name == "not-a-fingerprint"
        ));
    }

    #[test]
    fn iter_envelopes_surfaces_stray_file_at_revocations_root() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();

        // Create revocations/ then a stray FILE directly under it.
        fs::create_dir_all(store.revocations_dir()).unwrap();
        fs::write(store.revocations_dir().join("README"), b"note").unwrap();

        let err = store.iter_envelopes().unwrap_err();
        assert!(matches!(
            err,
            FsStoreError::UnexpectedEntry { ref name, .. } if name == "README"
        ));
    }
}
