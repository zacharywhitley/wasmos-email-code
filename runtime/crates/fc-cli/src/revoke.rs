//! Implementation of `fc revoke poll` and `fc revoke show`.
//!
//! Both subcommands operate against an on-disk
//! [`fc_revocation::RevocationCache`] file. The layout is defined by
//! `fc-revocation` (magic `0x00 'c' 'f' 'c'`, canonical CBOR body); the
//! CLI is a thin operator-facing driver on top of the poller and the
//! cache-serialisation API.
//!
//! ## `fc revoke poll`
//!
//! 1. Load the `fc-trust-store` TOML into an in-memory list of
//!    `(Principal, PublicKey)` pairs.
//! 2. If the cache file already exists, parse it via
//!    [`fc_revocation::RevocationCache::parse_from_bytes`]; otherwise
//!    start from an empty cache.
//! 3. Wrap the cache in an `Arc<Mutex<_>>` and hand it plus the trust
//!    list to [`fc_revocation::RevocationPoller`].
//! 4. Call [`fc_revocation::RevocationPoller::poll_once`].
//! 5. Serialise the (possibly updated) cache back to disk.
//! 6. Print a one-line summary describing what happened.
//!
//! The exit codes exercised by `poll` are:
//!
//! - [`ExitCode::Allow`] on any successful outcome (merged or no-change).
//! - [`ExitCode::Config`] when the trust-store TOML fails to load.
//! - [`ExitCode::Framing`] for envelope framing or signature-verification
//!   failures.
//! - [`ExitCode::Revocation`] for untrusted-issuer or expired-set
//!   outcomes.
//! - [`ExitCode::RevocationHttp`] for transport or non-2xx status
//!   failures.
//! - [`ExitCode::RevocationCacheIo`] when the cache file cannot be
//!   read, parsed, or written.
//!
//! ## `fc revoke show`
//!
//! Reads the cache file and dumps a human-readable table with one row
//! per revocation entry. Purely local — no network, no crypto.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fc_revocation::{
    PollError, PollOutcome, RevocationCache, RevocationEntry, RevocationError,
    RevocationPoller,
};
use fc_trust_store::{TrustStore, TrustStoreError};

use crate::{ExitCode, RevokePollArgs, RevokeShowArgs};

/// Run `fc revoke poll`. Returns the exit code.
pub fn run_poll(
    args: &RevokePollArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    // 1. Load the trust store. A config-file failure outranks any
    //    downstream error: the operator has to fix the config before
    //    they can meaningfully retry.
    let trust_store = match TrustStore::from_path(&args.trust_store) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "fc revoke poll: trust-store: {e}");
            return exit_code_for_trust_store(&e);
        }
    };

    // 2. Load the existing cache from disk, if any. A missing file is
    //    the first-run bootstrap case — start with an empty cache and
    //    let the poll populate it.
    let existing_cache = match load_cache_optional(&args.cache) {
        Ok(cache) => cache,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "fc revoke poll: reading cache {}: {e}",
                args.cache.display()
            );
            return ExitCode::RevocationCacheIo;
        }
    };

    // 3. Build the poller. Wrap the cache under an Arc<Mutex<_>> so
    //    poll_once can merge into it while we keep our own reference
    //    for the eventual on-disk write.
    let cache = Arc::new(Mutex::new(existing_cache));
    let mut builder = RevocationPoller::builder()
        .url(args.url.clone())
        .cache(cache.clone())
        .request_timeout(Duration::from_secs(args.timeout_secs));
    for entry in trust_store.entries() {
        builder = builder.trusted_signer(entry.principal.clone(), entry.key.clone());
    }
    let mut poller = match builder.build() {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(stderr, "fc revoke poll: builder: {e}");
            return ExitCode::Config;
        }
    };

    // 4. Poll once. Every branch of PollError maps to a distinct exit
    //    code so operators can wire an alerting pipeline off the exit
    //    surface alone.
    let outcome = match poller.poll_once() {
        Ok(outcome) => outcome,
        Err(e) => {
            let _ = writeln!(stderr, "fc revoke poll: {e}");
            return exit_code_for_poll(&e);
        }
    };

    // 5. Write the (possibly updated) cache back to disk. Even on a
    //    NoChange outcome we still create the file if it was absent —
    //    the operator asked us to point at this path, so leaving them
    //    with no file at all would surprise them.
    let cache_guard = match cache.lock() {
        Ok(g) => g,
        Err(_) => {
            let _ = writeln!(
                stderr,
                "fc revoke poll: cache mutex poisoned mid-flight"
            );
            return ExitCode::RevocationCacheIo;
        }
    };
    let bytes = match cache_guard.write_to_bytes() {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(stderr, "fc revoke poll: encoding cache: {e}");
            return ExitCode::RevocationCacheIo;
        }
    };
    drop(cache_guard);
    if let Err(e) = std::fs::write(&args.cache, &bytes) {
        let _ = writeln!(
            stderr,
            "fc revoke poll: writing cache {}: {e}",
            args.cache.display()
        );
        return ExitCode::RevocationCacheIo;
    }

    // 6. One-line summary. Downstream tooling greps for the
    //    inserted/rejected counts — pin the wording.
    match outcome {
        PollOutcome::Merged {
            epoch,
            entries_added,
        } => {
            let _ = writeln!(
                stdout,
                "fc revoke poll: merged (epoch={epoch}, inserted={entries_added}, rejected=0)",
            );
        }
        PollOutcome::NoChange => {
            let _ = writeln!(
                stdout,
                "fc revoke poll: no-change (inserted=0, rejected=1)",
            );
        }
    }
    ExitCode::Allow
}

/// Run `fc revoke show`. Returns the exit code.
pub fn run_show(
    args: &RevokeShowArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let bytes = match std::fs::read(&args.cache) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "fc revoke show: reading cache {}: {e}",
                args.cache.display()
            );
            return ExitCode::RevocationCacheIo;
        }
    };
    let cache = match RevocationCache::parse_from_bytes(&bytes) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "fc revoke show: parsing cache {}: {e}",
                args.cache.display()
            );
            return ExitCode::RevocationCacheIo;
        }
    };

    if let Err(e) = write_show_table(stdout, &cache) {
        let _ = writeln!(stderr, "fc revoke show: writing output: {e}");
        return ExitCode::RevocationCacheIo;
    }
    ExitCode::Allow
}

/// Read a cache file, treating "file not found" as an empty cache.
///
/// Any other I/O or parse failure is surfaced so the caller can map it
/// to [`ExitCode::RevocationCacheIo`].
fn load_cache_optional(path: &Path) -> Result<RevocationCache, CacheLoadError> {
    match std::fs::read(path) {
        Ok(bytes) => {
            RevocationCache::parse_from_bytes(&bytes).map_err(CacheLoadError::Parse)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(RevocationCache::new()),
        Err(e) => Err(CacheLoadError::Io(e)),
    }
}

/// Error surface for [`load_cache_optional`].
#[derive(Debug, thiserror::Error)]
enum CacheLoadError {
    #[error("I/O: {0}")]
    Io(#[source] std::io::Error),
    #[error("parse: {0}")]
    Parse(#[source] RevocationError),
}

/// Human-readable table dump for `fc revoke show`. One line per issuer
/// header, then one indented line per revocation entry with its reason
/// (advisory string, may be empty).
fn write_show_table(
    w: &mut dyn Write,
    cache: &RevocationCache,
) -> std::io::Result<()> {
    writeln!(w, "revocation-cache: {} issuer(s)", cache.len())?;
    for set in cache.iter_sets_canonical() {
        writeln!(
            w,
            "  issuer={}:{}  epoch={}  issued={}  expires={}  entries={}",
            set.issuer.scheme,
            set.issuer.value,
            set.epoch,
            set.issued,
            set.expires,
            set.revocations.len(),
        )?;
        for entry in &set.revocations {
            write_entry_row(w, entry)?;
        }
    }
    Ok(())
}

/// Render one revocation-entry line. The row layout mirrors
/// `fc inspect` — one line per entry, key=value tokens separated by
/// two spaces.
fn write_entry_row(w: &mut dyn Write, entry: &RevocationEntry) -> std::io::Result<()> {
    match entry {
        RevocationEntry::Cookie { id, since, reason } => {
            let hex = hex_of(id);
            let since_s = since.map(|t| t.to_string()).unwrap_or_else(|| "-".into());
            let reason_s = reason.as_deref().unwrap_or("");
            writeln!(
                w,
                "    - kind=cookie      cookie-id={hex}  since={since_s}  reason={reason_s:?}",
            )
        }
        RevocationEntry::Signer {
            signer,
            since,
            reason,
        } => {
            let since_s = since.map(|t| t.to_string()).unwrap_or_else(|| "-".into());
            let reason_s = reason.as_deref().unwrap_or("");
            writeln!(
                w,
                "    - kind=signer      signer={}:{}  since={since_s}  reason={reason_s:?}",
                signer.kind, signer.value,
            )
        }
        RevocationEntry::SignerKey {
            signer,
            kid,
            since,
            reason,
        } => {
            let kid_hex = hex_of(kid);
            let since_s = since.map(|t| t.to_string()).unwrap_or_else(|| "-".into());
            let reason_s = reason.as_deref().unwrap_or("");
            writeln!(
                w,
                "    - kind=signer-key  signer={}:{}  kid={kid_hex}  since={since_s}  reason={reason_s:?}",
                signer.kind, signer.value,
            )
        }
    }
}

fn hex_of(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

/// Bridge a [`fc_trust_store::TrustStoreError`] into an [`ExitCode`].
///
/// I/O failures on the config path map to [`ExitCode::Config`] rather
/// than [`ExitCode::RevocationCacheIo`]: the trust store is operator
/// configuration, not runtime state.
fn exit_code_for_trust_store(_err: &TrustStoreError) -> ExitCode {
    ExitCode::Config
}

/// Map a [`PollError`] to the appropriate exit code.
fn exit_code_for_poll(err: &PollError) -> ExitCode {
    match err {
        PollError::Http(_) | PollError::BodyTooLarge(_) => ExitCode::RevocationHttp,
        PollError::Envelope(_) | PollError::Signature(_) => ExitCode::Framing,
        PollError::UntrustedIssuer(_) | PollError::Expired(_) => ExitCode::Revocation,
        PollError::Build(_) => ExitCode::Config,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_revocation::{
        Principal as RevPrincipal, RevocationSet, SignerRef, COOKIE_ID_LEN,
    };

    #[test]
    fn poll_error_mapping_uses_distinct_codes() {
        assert_eq!(
            exit_code_for_poll(&PollError::Http("boom".into())),
            ExitCode::RevocationHttp,
        );
        assert_eq!(
            exit_code_for_poll(&PollError::BodyTooLarge(999)),
            ExitCode::RevocationHttp,
        );
        assert_eq!(
            exit_code_for_poll(&PollError::Envelope("boom".into())),
            ExitCode::Framing,
        );
        assert_eq!(
            exit_code_for_poll(&PollError::Signature("boom".into())),
            ExitCode::Framing,
        );
        assert_eq!(
            exit_code_for_poll(&PollError::UntrustedIssuer("boom".into())),
            ExitCode::Revocation,
        );
        assert_eq!(
            exit_code_for_poll(&PollError::Expired(0)),
            ExitCode::Revocation,
        );
        assert_eq!(
            exit_code_for_poll(&PollError::Build("boom".into())),
            ExitCode::Config,
        );
    }

    #[test]
    fn trust_store_errors_land_at_config() {
        let e = TrustStoreError::UnknownAlgorithm(0, "MadeUp".into());
        assert_eq!(exit_code_for_trust_store(&e), ExitCode::Config);
    }

    #[test]
    fn show_prints_header_and_entries() {
        let mut cache = RevocationCache::new();
        cache
            .insert(RevocationSet {
                version: fc_revocation::REVOCATION_SET_VERSION,
                issuer: RevPrincipal {
                    scheme: "did:web".into(),
                    value: "auth.example.com".into(),
                },
                issued: 10,
                expires: 1_000,
                epoch: 3,
                scope: None,
                revocations: vec![
                    RevocationEntry::Cookie {
                        id: [0xab; COOKIE_ID_LEN],
                        since: Some(20),
                        reason: Some("issued in error".into()),
                    },
                    RevocationEntry::Signer {
                        signer: SignerRef {
                            kind: "did:key".into(),
                            value: "z6Mk...abc".into(),
                        },
                        since: None,
                        reason: Some("compromise".into()),
                    },
                ],
            })
            .unwrap();

        let mut out: Vec<u8> = Vec::new();
        write_show_table(&mut out, &cache).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("revocation-cache: 1 issuer(s)"));
        assert!(s.contains("issuer=did:web:auth.example.com"));
        assert!(s.contains("epoch=3"));
        assert!(s.contains("kind=cookie"));
        assert!(s.contains("kind=signer"));
        assert!(s.contains("issued in error"));
        assert!(s.contains("compromise"));
    }

}
