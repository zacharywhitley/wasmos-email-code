//! FC-0024 § CLI: `fc revocation fetch | list | inspect`.
//!
//! Operates on the directory-shaped operational cache
//! (`<cache_root>/revocations/<issuer-fingerprint>/current.fcrev`)
//! that [`fc_revocation::FsRevocationStore`] owns. Distinct from
//! the FC-0012 `fc revoke` command family, which drives the
//! portable Appendix-A single-file cache.
//!
//! ## `fc revocation fetch`
//!
//! 1. Load the trust-store TOML.
//! 2. Open the [`FsRevocationStore`] rooted at `--cache-root`.
//! 3. Build a [`RevocationPoller`] against an in-memory
//!    [`RevocationCache`] with the trust list; call
//!    [`RevocationPoller::poll_once_capturing`] so the raw
//!    envelope bytes come back alongside the outcome.
//! 4. On `Merged`, persist the envelope bytes via
//!    [`FsRevocationStore::put_envelope`] (or
//!    `put_envelope_with_history` when `--keep-history` is set).
//! 5. Print a one-line summary describing what happened.
//!
//! ## `fc revocation list`
//!
//! Walks [`FsRevocationStore::iter_envelopes`], parses each
//! envelope, and prints one row per issuer. Signature
//! verification is **not** performed; this is a state-of-the-
//! cache inspector, not a trust decision.
//!
//! ## `fc revocation inspect`
//!
//! Reads a single `.fcrev` file, parses envelope + payload, and
//! dumps a human-readable summary (or JSON when `--json`). Also
//! does not verify signatures.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fc_revocation::{
    FsRevocationStore, FsStoreError, PollError, PollOutcome, PolledEnvelope, RevocationCache,
    RevocationEntry, RevocationEnvelope, RevocationError, RevocationPoller, RevocationScope,
    RevocationSet, SignerRef, StoredEnvelope, issuer_fingerprint,
};
use fc_signature::SignatureTable;
use fc_trust_store::{TrustStore, TrustStoreError};

use crate::{ExitCode, RevocationFetchArgs, RevocationInspectArgs, RevocationListArgs};

// ─── fetch ────────────────────────────────────────────────────

/// Run `fc revocation fetch`.
pub fn run_fetch(
    args: &RevocationFetchArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    // 1. Trust store.
    let trust_store = match TrustStore::from_path(&args.trust_store) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "fc revocation fetch: trust-store: {e}");
            return exit_code_for_trust_store(&e);
        }
    };

    // 2. Open the FS store. Creates <cache_root>/ if missing.
    let store = match FsRevocationStore::open(&args.cache_root) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "fc revocation fetch: opening cache_root {}: {e}",
                args.cache_root.display()
            );
            return ExitCode::RevocationCacheIo;
        }
    };

    // 3. Build a poller. The in-memory `RevocationCache` is
    //    ephemeral for this invocation — we only care about the
    //    captured envelope bytes on Merged. Wrap in Arc<Mutex<_>>
    //    to satisfy the builder.
    let cache = Arc::new(Mutex::new(RevocationCache::new()));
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
            let _ = writeln!(stderr, "fc revocation fetch: builder: {e}");
            return ExitCode::Config;
        }
    };

    // 4. Poll — capturing variant so we get the envelope bytes.
    let (outcome, captured) = match poller.poll_once_capturing() {
        Ok(o) => o,
        Err(e) => {
            let code = exit_code_for_poll(&e);
            let _ = writeln!(stderr, "fc revocation fetch: {e}");
            return code;
        }
    };

    // 5. On Merged, persist. On NoChange, no-op.
    match (outcome, captured) {
        (PollOutcome::Merged { epoch, entries_added }, Some(PolledEnvelope { envelope_bytes, issuer, .. })) => {
            let put_result = if args.keep_history {
                store.put_envelope_with_history(&issuer, &envelope_bytes, epoch)
            } else {
                store.put_envelope(&issuer, &envelope_bytes)
            };
            if let Err(e) = put_result {
                let _ = writeln!(stderr, "fc revocation fetch: persist: {e}");
                return ExitCode::RevocationCacheIo;
            }
            let fp_hex = hex_fp(&issuer_fingerprint(&issuer));
            let _ = writeln!(
                stdout,
                "merged epoch={epoch} entries={entries_added} issuer={} fingerprint={fp_hex}",
                render_principal(&issuer)
            );
            ExitCode::Allow
        }
        (PollOutcome::NoChange, _) => {
            let _ = writeln!(stdout, "no change (fetched set was not newer)");
            ExitCode::Allow
        }
        // The poller guarantees `Some(_)` on Merged, so this arm
        // is defensive only.
        (PollOutcome::Merged { .. }, None) => {
            let _ = writeln!(
                stderr,
                "fc revocation fetch: poller returned Merged without envelope bytes (bug)"
            );
            ExitCode::RevocationCacheIo
        }
    }
}

// ─── list ─────────────────────────────────────────────────────

/// Run `fc revocation list`.
pub fn run_list(
    args: &RevocationListArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let store = match FsRevocationStore::open(&args.cache_root) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "fc revocation list: opening cache_root {}: {e}",
                args.cache_root.display()
            );
            return ExitCode::RevocationCacheIo;
        }
    };

    let entries = match store.iter_envelopes() {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(stderr, "fc revocation list: {e}");
            return exit_code_for_fs_store(&e);
        }
    };

    if !args.json && entries.is_empty() {
        // Fresh/empty cache — print nothing on human-format so a
        // caller piping through `wc -l` gets zero rows.
        return ExitCode::Allow;
    }

    for entry in &entries {
        match parse_stored_set(entry) {
            Ok(set) => {
                if args.json {
                    if let Err(e) = write_list_row_json(stdout, entry, &set) {
                        let _ = writeln!(stderr, "fc revocation list: write: {e}");
                        return ExitCode::RevocationCacheIo;
                    }
                } else {
                    let _ = writeln!(
                        stdout,
                        "{fp}  {issuer}  epoch={epoch}  expires={expires}  entries={entries}",
                        fp = hex_fp(&entry.fingerprint),
                        issuer = render_principal(&set.issuer),
                        epoch = set.epoch,
                        expires = set.expires,
                        entries = set.revocations.len(),
                    );
                }
            }
            Err(parse_err) => {
                // Malformed on-disk envelope is surfaced but not
                // fatal — the list keeps going so a single bad
                // entry doesn't hide the rest.
                let _ = writeln!(
                    stderr,
                    "fc revocation list: {fp}: {parse_err}",
                    fp = hex_fp(&entry.fingerprint),
                );
            }
        }
    }
    ExitCode::Allow
}

fn write_list_row_json(
    stdout: &mut dyn Write,
    entry: &StoredEnvelope,
    set: &RevocationSet,
) -> std::io::Result<()> {
    // Hand-rolled to avoid pulling serde_json's ordering surprises
    // — cache-file format is spec-normative, this list output is
    // just an operator-facing summary so a minimal stable shape
    // is fine.
    writeln!(
        stdout,
        r#"{{"fingerprint":"{fp}","issuer_scheme":{s},"issuer_value":{v},"epoch":{e},"issued":{i},"expires":{x},"entries":{n}}}"#,
        fp = hex_fp(&entry.fingerprint),
        s = json_string(&set.issuer.scheme),
        v = json_string(&set.issuer.value),
        e = set.epoch,
        i = set.issued,
        x = set.expires,
        n = set.revocations.len(),
    )
}

// ─── inspect ──────────────────────────────────────────────────

/// Run `fc revocation inspect`.
pub fn run_inspect(
    args: &RevocationInspectArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> ExitCode {
    let bytes = match std::fs::read(&args.path) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "fc revocation inspect: read {}: {e}",
                args.path.display()
            );
            return ExitCode::RevocationCacheIo;
        }
    };

    let set = match parse_envelope_bytes(&bytes) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "fc revocation inspect: {e}");
            return ExitCode::Framing;
        }
    };

    if args.json {
        if let Err(e) = write_inspect_json(stdout, &set) {
            let _ = writeln!(stderr, "fc revocation inspect: write: {e}");
            return ExitCode::RevocationCacheIo;
        }
    } else {
        write_inspect_human(stdout, &set);
    }
    ExitCode::Allow
}

fn write_inspect_human(stdout: &mut dyn Write, set: &RevocationSet) {
    let fp = hex_fp(&issuer_fingerprint(&set.issuer));
    let _ = writeln!(stdout, "issuer     : {} (fp {})", render_principal(&set.issuer), fp);
    let _ = writeln!(stdout, "version    : {}", set.version);
    let _ = writeln!(stdout, "epoch      : {}", set.epoch);
    let _ = writeln!(stdout, "issued     : {}", set.issued);
    let _ = writeln!(stdout, "expires    : {}", set.expires);
    if let Some(scope) = &set.scope {
        let _ = writeln!(stdout, "scope      :");
        write_scope_human(stdout, scope);
    }
    let _ = writeln!(stdout, "entries    : {}", set.revocations.len());
    for (i, entry) in set.revocations.iter().enumerate() {
        write_entry_human(stdout, i, entry);
    }
}

fn write_scope_human(stdout: &mut dyn Write, scope: &RevocationScope) {
    if let Some(issuers) = &scope.issuers {
        let list: Vec<String> = issuers.iter().map(render_principal).collect();
        let _ = writeln!(stdout, "  issuers    : {}", list.join(", "));
    }
    if let Some(signers) = &scope.signers {
        let list: Vec<String> = signers.iter().map(render_signer).collect();
        let _ = writeln!(stdout, "  signers    : {}", list.join(", "));
    }
    if let Some(interfaces) = &scope.interfaces {
        let list: Vec<String> = interfaces
            .iter()
            .map(|iface| {
                format!(
                    "{}:{}/{}@{}",
                    iface.namespace, iface.package, iface.interface, iface.version
                )
            })
            .collect();
        let _ = writeln!(stdout, "  interfaces : {}", list.join(", "));
    }
}

fn write_entry_human(stdout: &mut dyn Write, i: usize, entry: &RevocationEntry) {
    match entry {
        RevocationEntry::Cookie { id, since, reason } => {
            let _ = writeln!(
                stdout,
                "  [{i}] cookie id={id}  since={since}  reason={reason}",
                id = hex_fp(id),
                since = fmt_opt_i64(since),
                reason = reason.as_deref().unwrap_or("-"),
            );
        }
        RevocationEntry::Signer {
            signer,
            since,
            reason,
        } => {
            let _ = writeln!(
                stdout,
                "  [{i}] signer {sig}  since={since}  reason={reason}",
                sig = render_signer(signer),
                since = fmt_opt_i64(since),
                reason = reason.as_deref().unwrap_or("-"),
            );
        }
        RevocationEntry::SignerKey {
            signer,
            kid,
            since,
            reason,
        } => {
            let _ = writeln!(
                stdout,
                "  [{i}] signer-key {sig} kid={kid}  since={since}  reason={reason}",
                sig = render_signer(signer),
                kid = hex_bytes(kid),
                since = fmt_opt_i64(since),
                reason = reason.as_deref().unwrap_or("-"),
            );
        }
    }
}

fn write_inspect_json(stdout: &mut dyn Write, set: &RevocationSet) -> std::io::Result<()> {
    writeln!(
        stdout,
        r#"{{"fingerprint":"{fp}","issuer_scheme":{s},"issuer_value":{v},"version":{ver},"epoch":{e},"issued":{i},"expires":{x},"entries":{n}}}"#,
        fp = hex_fp(&issuer_fingerprint(&set.issuer)),
        s = json_string(&set.issuer.scheme),
        v = json_string(&set.issuer.value),
        ver = set.version,
        e = set.epoch,
        i = set.issued,
        x = set.expires,
        n = set.revocations.len(),
    )
}

// ─── Helpers ──────────────────────────────────────────────────

/// Parse a stored envelope through envelope framing → COSE
/// payload extraction → set-payload parse. Signature is NOT
/// verified — the caller decides whether to trust the on-disk
/// cache.
fn parse_stored_set(entry: &StoredEnvelope) -> Result<RevocationSet, String> {
    parse_envelope_bytes(&entry.envelope_bytes)
}

fn parse_envelope_bytes(bytes: &[u8]) -> Result<RevocationSet, String> {
    let envelope = RevocationEnvelope::parse(bytes)
        .map_err(|e: RevocationError| format!("envelope framing: {e}"))?;
    let table = SignatureTable::parse(&envelope.cose_sign_bytes)
        .map_err(|e| format!("COSE parse: {e}"))?;
    RevocationSet::parse_payload(&table.payload)
        .map_err(|e| format!("payload parse: {e}"))
}

fn hex_fp(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn hex_bytes(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        "-".into()
    } else {
        hex_fp(bytes)
    }
}

fn render_principal(p: &fc_revocation::Principal) -> String {
    format!("{}:{}", p.scheme, p.value)
}

fn render_signer(s: &SignerRef) -> String {
    format!("{}:{}", s.kind, s.value)
}

fn fmt_opt_i64(v: &Option<i64>) -> String {
    v.map(|n| n.to_string()).unwrap_or_else(|| "-".into())
}

/// JSON-string encoder for the two-string principal fields.
/// Handles the small subset of characters that need escaping in
/// canonical did:/opaque principals; enough for the operator-
/// facing summary output.
fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn exit_code_for_trust_store(_err: &TrustStoreError) -> ExitCode {
    ExitCode::Config
}

fn exit_code_for_poll(err: &PollError) -> ExitCode {
    match err {
        PollError::Http(_) | PollError::BodyTooLarge(_) => ExitCode::RevocationHttp,
        PollError::Envelope(_) | PollError::Signature(_) => ExitCode::Framing,
        PollError::UntrustedIssuer(_) | PollError::Expired(_) => ExitCode::Revocation,
        PollError::Build(_) => ExitCode::Config,
    }
}

fn exit_code_for_fs_store(err: &FsStoreError) -> ExitCode {
    match err {
        FsStoreError::Io { .. } | FsStoreError::UnexpectedEntry { .. } => {
            ExitCode::RevocationCacheIo
        }
    }
}

// ─── Tests ────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use fc_revocation::{Principal as RevPrincipal, COOKIE_ID_LEN};

    #[test]
    fn hex_fp_is_lowercase_and_full_length() {
        let bytes: [u8; 32] = [0xAB; 32];
        let s = hex_fp(&bytes);
        assert_eq!(s.len(), 64);
        assert!(s.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    }

    #[test]
    fn json_string_escapes_quotes_backslash_and_controls() {
        assert_eq!(json_string("plain"), "\"plain\"");
        assert_eq!(json_string("a\"b"), "\"a\\\"b\"");
        assert_eq!(json_string("a\\b"), "\"a\\\\b\"");
        assert_eq!(json_string("a\nb"), "\"a\\nb\"");
        assert_eq!(json_string("\x01"), "\"\\u0001\"");
    }

    #[test]
    fn render_principal_uses_scheme_colon_value() {
        let p = RevPrincipal {
            scheme: "did:web".into(),
            value: "auth.example.com".into(),
        };
        assert_eq!(render_principal(&p), "did:web:auth.example.com");
    }

    #[test]
    fn exit_code_for_poll_covers_every_variant() {
        assert_eq!(
            exit_code_for_poll(&PollError::Http("boom".into())),
            ExitCode::RevocationHttp
        );
        assert_eq!(
            exit_code_for_poll(&PollError::BodyTooLarge(1)),
            ExitCode::RevocationHttp
        );
        assert_eq!(
            exit_code_for_poll(&PollError::Envelope("f".into())),
            ExitCode::Framing
        );
        assert_eq!(
            exit_code_for_poll(&PollError::Signature("f".into())),
            ExitCode::Framing
        );
        assert_eq!(
            exit_code_for_poll(&PollError::UntrustedIssuer("i".into())),
            ExitCode::Revocation
        );
        assert_eq!(
            exit_code_for_poll(&PollError::Expired(0)),
            ExitCode::Revocation
        );
        assert_eq!(
            exit_code_for_poll(&PollError::Build("b".into())),
            ExitCode::Config
        );
    }

    #[test]
    fn exit_code_for_fs_store_maps_variants_to_cache_io() {
        let io_err = FsStoreError::Io {
            path: "/tmp/x".into(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "no"),
        };
        assert_eq!(exit_code_for_fs_store(&io_err), ExitCode::RevocationCacheIo);
        let stray = FsStoreError::UnexpectedEntry {
            parent: "/tmp".into(),
            name: "foo".into(),
        };
        assert_eq!(exit_code_for_fs_store(&stray), ExitCode::RevocationCacheIo);
    }

    #[test]
    fn list_empty_cache_writes_nothing_and_returns_allow() {
        let td = tempfile::tempdir().unwrap();
        let args = RevocationListArgs {
            cache_root: td.path().to_path_buf(),
            json: false,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_list(&args, &mut stdout, &mut stderr);
        assert_eq!(code, ExitCode::Allow);
        assert!(stdout.is_empty(), "no rows on empty cache");
        assert!(stderr.is_empty(), "no errors on fresh root");
    }

    // ── Build an envelope inline so list/inspect have something to parse.

    /// Minimal `.fcrev` envelope for a set with one Cookie
    /// revocation. Signature bytes are dummy — the CLI paths
    /// under test do NOT verify.
    fn build_test_envelope(
        issuer: &RevPrincipal,
        epoch: u64,
    ) -> Vec<u8> {
        use ciborium::{cbor, Value};

        let mut payload = Vec::new();
        let mut cookie_id = [0u8; COOKIE_ID_LEN];
        cookie_id[0] = 0x11;
        let payload_map = cbor!({
            "version" => 1,
            "issuer" => {"type" => issuer.scheme.clone(), "value" => issuer.value.clone()},
            "issued" => 1_700_000_000_i64,
            "expires" => 2_000_000_000_i64,
            "epoch" => epoch,
            "revocations" => [
                {
                    "type" => "cookie",
                    "value" => {
                        "id" => Value::Bytes(cookie_id.to_vec()),
                    }
                }
            ]
        })
        .unwrap();
        ciborium::ser::into_writer(&payload_map, &mut payload).unwrap();

        // Build a COSE_Sign structure with an empty body-protected
        // header, one signature with alg=EdDSA + fc.signer set to
        // the same principal, and a dummy 64-byte signature.
        let protected_body = Vec::<u8>::new();
        let alg_ed_dsa: i64 = -8;
        let mut sig_protected = Vec::new();
        let sig_hdr = cbor!({
            1 => alg_ed_dsa,
            "fc.signer" => {"type" => issuer.scheme.clone(), "value" => issuer.value.clone()},
        })
        .unwrap();
        ciborium::ser::into_writer(&sig_hdr, &mut sig_protected).unwrap();
        let cose_sign = cbor!([
            Value::Bytes(protected_body),
            {},
            Value::Bytes(payload.clone()),
            [
                [
                    Value::Bytes(sig_protected),
                    {},
                    Value::Bytes(vec![0u8; 64]),
                ]
            ]
        ])
        .unwrap();

        // Wrap in CBOR tag 98 (COSE_Sign_Tagged).
        let tagged = Value::Tag(98, Box::new(cose_sign));
        let mut cose_bytes = Vec::new();
        ciborium::ser::into_writer(&tagged, &mut cose_bytes).unwrap();

        // Envelope header: magic 0x00 'r' 'f' 'c' + version 0x01.
        let mut out = Vec::new();
        out.extend_from_slice(&[0x00, b'r', b'f', b'c', 0x01]);
        out.extend_from_slice(&cose_bytes);
        out
    }

    #[test]
    fn list_prints_one_row_per_persisted_issuer() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();
        let iss = RevPrincipal {
            scheme: "did:web".into(),
            value: "auth.example.com".into(),
        };
        let env = build_test_envelope(&iss, 7);
        store.put_envelope(&iss, &env).unwrap();

        let args = RevocationListArgs {
            cache_root: td.path().to_path_buf(),
            json: false,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_list(&args, &mut stdout, &mut stderr);
        assert_eq!(code, ExitCode::Allow);
        let out = String::from_utf8(stdout).unwrap();
        assert!(out.contains("did:web:auth.example.com"), "got {out:?}");
        assert!(out.contains("epoch=7"), "got {out:?}");
        assert!(out.contains("entries=1"), "got {out:?}");
        // Fingerprint present.
        let fp_hex = hex_fp(&issuer_fingerprint(&iss));
        assert!(out.contains(&fp_hex), "fingerprint missing from row: {out:?}");
    }

    #[test]
    fn list_json_emits_one_object_per_row() {
        let td = tempfile::tempdir().unwrap();
        let store = FsRevocationStore::open(td.path()).unwrap();
        let iss = RevPrincipal {
            scheme: "did:web".into(),
            value: "auth.example.com".into(),
        };
        store.put_envelope(&iss, &build_test_envelope(&iss, 3)).unwrap();

        let args = RevocationListArgs {
            cache_root: td.path().to_path_buf(),
            json: true,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_list(&args, &mut stdout, &mut stderr);
        assert_eq!(code, ExitCode::Allow);
        let out = String::from_utf8(stdout).unwrap();
        // Each row starts with {"fingerprint": and ends with a newline.
        let rows: Vec<&str> = out.lines().collect();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].starts_with("{\"fingerprint\":\""));
        assert!(rows[0].contains(r#""epoch":3"#));
        assert!(rows[0].contains(r#""issuer_scheme":"did:web""#));
        assert!(rows[0].contains(r#""issuer_value":"auth.example.com""#));
    }

    #[test]
    fn inspect_reads_and_dumps_envelope_file() {
        let td = tempfile::tempdir().unwrap();
        let iss = RevPrincipal {
            scheme: "did:web".into(),
            value: "auth.example.com".into(),
        };
        let env = build_test_envelope(&iss, 11);
        let path = td.path().join("current.fcrev");
        std::fs::write(&path, &env).unwrap();

        let args = RevocationInspectArgs {
            path: path.clone(),
            json: false,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_inspect(&args, &mut stdout, &mut stderr);
        assert_eq!(code, ExitCode::Allow, "stderr: {}", String::from_utf8_lossy(&stderr));
        let out = String::from_utf8(stdout).unwrap();
        assert!(out.contains("epoch      : 11"));
        assert!(out.contains("issuer     : did:web:auth.example.com"));
        assert!(out.contains("entries    : 1"));
        assert!(out.contains("cookie id="));
    }

    #[test]
    fn inspect_missing_file_maps_to_cache_io() {
        let td = tempfile::tempdir().unwrap();
        let args = RevocationInspectArgs {
            path: td.path().join("nonexistent.fcrev"),
            json: false,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_inspect(&args, &mut stdout, &mut stderr);
        assert_eq!(code, ExitCode::RevocationCacheIo);
    }

    #[test]
    fn inspect_malformed_envelope_maps_to_framing() {
        let td = tempfile::tempdir().unwrap();
        let path = td.path().join("bad.fcrev");
        std::fs::write(&path, b"nowhere near a valid envelope").unwrap();
        let args = RevocationInspectArgs {
            path,
            json: false,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_inspect(&args, &mut stdout, &mut stderr);
        assert_eq!(code, ExitCode::Framing);
    }

    #[test]
    fn list_surfaces_stray_dir_as_revocation_cache_io() {
        let td = tempfile::tempdir().unwrap();
        // Create a stray non-hex directory under revocations/ so
        // iter_envelopes surfaces UnexpectedEntry.
        let rev = td.path().join("revocations").join("not-a-fingerprint");
        std::fs::create_dir_all(&rev).unwrap();
        let args = RevocationListArgs {
            cache_root: td.path().to_path_buf(),
            json: false,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_list(&args, &mut stdout, &mut stderr);
        assert_eq!(code, ExitCode::RevocationCacheIo);
    }
}
