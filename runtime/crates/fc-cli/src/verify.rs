//! Implementation of `fc verify`.
//!
//! Routes through [`fc_verify::Verifier`] for the full FC-0005 Phases
//! 1..5 pipeline: envelope framing, COSE structural parse, strict
//! canonical-CBOR manifest decode, timing bounds (issued / not-before /
//! expires against the process clock), embedded-component hash checks,
//! and execution-graph construction.
//!
//! Signature *cryptography* is out of scope for this crate — the CLI
//! reads every principal declared in the artifact's signature table and
//! adds each one to the verifier's trust list. That is *not* a real
//! trust policy; it is the "trust everyone the artifact claims"
//! posture that a scaffold CLI uses when no operator configuration has
//! been supplied. The stdout note is explicit about this.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use fc_artifact::Envelope;
use fc_signature::{Principal as SigPrincipal, SignatureTable};
use fc_verify::{Verification, Verifier, VerifierError};
use serde::Serialize;

use crate::{ExitCode, VerifyArgs};

/// Stdout note that makes the trust posture visible. Downstream
/// tooling can grep for it.
pub const TRUST_NOTE: &str =
    "verification: structural + timing (no trust policy configured; every signer accepted)";

/// Run `fc verify`. Returns the exit code.
pub fn run(args: &VerifyArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    let bytes = match std::fs::read(&args.artifact) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(stderr, "fc verify: reading artifact: {e}");
            return ExitCode::Framing;
        }
    };

    let (report, decision_code) = match run_verified(&bytes) {
        Ok(r) => (r, ExitCode::Allow),
        Err(e) => {
            let _ = writeln!(stderr, "fc verify: {e}");
            return exit_code_for(&e);
        }
    };

    if args.json {
        if let Err(e) = serde_json::to_writer_pretty(&mut *stdout, &report) {
            let _ = writeln!(stderr, "fc verify: writing JSON output failed: {e}");
            return ExitCode::Framing;
        }
        let _ = writeln!(stdout);
    } else {
        let _ = writeln!(stdout, "envelope-version : 0x{:02x}", report.envelope_version);
        let _ = writeln!(stdout, "cookie-id        : {}", report.cookie_id);
        let _ = writeln!(stdout, "signers          : {}", report.signer_count);
        let _ = writeln!(stdout, "trusted-signers  : {}", report.trusted_signer_count);
        let _ = writeln!(stdout, "components       : {}", report.component_count);
        let _ = writeln!(stdout, "graph-nodes      : {}", report.graph_node_count);
        let _ = writeln!(stdout, "note             : {}", report.note);
    }

    decision_code.apply_mapping(args.abstain_as, args.challenge_as)
}

/// Verified report shape surfaced to callers.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct VerifiedReport {
    /// Envelope-version byte.
    pub envelope_version: u8,
    /// Cookie identity — hex SHA-256 of the canonical manifest.
    pub cookie_id: String,
    /// Number of COSE signers on the artifact.
    pub signer_count: usize,
    /// Number of signers whose principals matched the trust list. In
    /// the current scaffold this equals `signer_count` because every
    /// principal is auto-trusted; a future trust-policy build will
    /// diverge.
    pub trusted_signer_count: usize,
    /// Number of manifest-declared components.
    pub component_count: usize,
    /// Number of nodes in the constructed execution graph.
    pub graph_node_count: usize,
    /// Static note describing the trust posture.
    pub note: &'static str,
}

/// Verify raw artifact bytes end-to-end through `fc-verify`. Exposed
/// for tests.
pub fn run_verified(bytes: &[u8]) -> Result<VerifiedReport, VerifierError> {
    // Extract signature principals so we can add them all to the
    // verifier's trust list. Any framing / COSE error here surfaces
    // exactly as if fc-verify had parsed the same bytes.
    let envelope = Envelope::parse(bytes)?;
    let table = SignatureTable::parse(&envelope.cose_sign_bytes)?;

    let mut builder = Verifier::builder().now(current_now());
    for entry in &table.entries {
        builder = builder.trusted_signer(principal_sig_to_manifest(&entry.signer));
    }
    let verifier = builder.build()?;
    let verification: Verification = verifier.verify(bytes)?;

    Ok(VerifiedReport {
        envelope_version: verification.envelope.version,
        cookie_id: to_hex(&verification.cookie_id),
        signer_count: verification.signatures.entries.len(),
        trusted_signer_count: verification.trusted_signers.len(),
        component_count: verification.manifest.components.len(),
        graph_node_count: verification.graph.len(),
        note: TRUST_NOTE,
    })
}

/// Bridge fc-signature's `Principal` to fc-manifest's shape. Both
/// enums have identical case data.
fn principal_sig_to_manifest(p: &SigPrincipal) -> fc_manifest::Principal {
    match p {
        SigPrincipal::DidWeb(s) => fc_manifest::Principal::DidWeb(s.clone()),
        SigPrincipal::DidKey(s) => fc_manifest::Principal::DidKey(s.clone()),
        SigPrincipal::Spiffe(s) => fc_manifest::Principal::Spiffe(s.clone()),
        SigPrincipal::Opaque(s) => fc_manifest::Principal::Opaque(s.clone()),
    }
}

/// Current wall-clock time in POSIX seconds. Panics if the system
/// clock is before the Unix epoch — an operational impossibility.
fn current_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

/// Map a [`VerifierError`] into an [`ExitCode`] per FC-0012 §Audit
/// sinks.
///
/// - Framing / signature / manifest / graph / registry → 64
/// - Timing bounds (expired / not-yet-valid / issued-in-future) → 1
///   (deny), consistent with the runtime rejecting the artifact for
///   policy reasons.
/// - No trusted signature → 1 (deny).
/// - Non-canonical manifest → 64 (framing — the bytes on the wire
///   were malformed, not the policy).
/// - Builder-missing-now cannot occur here because we always set `now`.
fn exit_code_for(err: &VerifierError) -> ExitCode {
    match err {
        VerifierError::Artifact(_)
        | VerifierError::Manifest(_)
        | VerifierError::Signature(_)
        | VerifierError::Graph(_)
        | VerifierError::Registry(_)
        | VerifierError::NonCanonicalManifest
        | VerifierError::BuilderMissingNow => ExitCode::Framing,
        VerifierError::Expired { .. }
        | VerifierError::NotYetValid { .. }
        | VerifierError::IssuedInFuture { .. }
        | VerifierError::NoTrustedSignature { .. }
        // fc-cli configures no `trusted_signer_key`s today, so this
        // arm is unreachable in practice. It is grouped with the
        // other trust-policy denies so that when fc-cli grows a
        // `--trust-signer <did> --pubkey <hex>` flag, no exit-code
        // remapping is needed to keep verification-failure denies
        // classified correctly.
        | VerifierError::NoVerifiedSignature { .. } => ExitCode::Deny,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_surfaces_as_framing() {
        match run_verified(b"") {
            Err(e) => assert!(matches!(exit_code_for(&e), ExitCode::Framing)),
            Ok(_) => panic!("empty input must not parse"),
        }
    }

    #[test]
    fn trust_note_is_stable() {
        assert_eq!(
            TRUST_NOTE,
            "verification: structural + timing (no trust policy configured; every signer accepted)"
        );
    }

    #[test]
    fn exit_code_mapping_covers_the_split() {
        // Framing side
        let framing = VerifierError::NonCanonicalManifest;
        assert_eq!(exit_code_for(&framing) as i32, ExitCode::Framing as i32);

        // Deny side
        let deny = VerifierError::Expired { expires: 0, now: 1 };
        assert_eq!(exit_code_for(&deny) as i32, ExitCode::Deny as i32);

        let deny2 = VerifierError::NoTrustedSignature { total: 1 };
        assert_eq!(exit_code_for(&deny2) as i32, ExitCode::Deny as i32);
    }
}
