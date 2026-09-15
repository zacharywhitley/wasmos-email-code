//! Implementation of `fc verify`.
//!
//! Routes through [`fc_verify::Verifier`] for the full FC-0005 Phases
//! 1..5 pipeline: envelope framing, COSE structural parse, strict
//! canonical-CBOR manifest decode, timing bounds (issued / not-before /
//! expires against the process clock), embedded-component hash checks,
//! and execution-graph construction.
//!
//! ## Trust posture
//!
//! Two modes, selected by whether `--trust-config` is set:
//!
//! * **Scaffold auto-trust** (no `--trust-config`) — every principal
//!   the artifact declares is added to the verifier's trust list.
//!   Signature *cryptography* is not exercised. This is the "trust
//!   everyone the artifact claims" posture a scaffold CLI uses when no
//!   operator configuration has been supplied; the stdout note is
//!   explicit about it.
//!
//! * **Cryptographic** (with `--trust-config <path>`) — the file is
//!   parsed via [`fc_trust_store::TrustStore::from_path`]; each entry
//!   becomes a call to [`fc_verify::VerifierBuilder::trusted_signer_key`].
//!   Auto-trust is **not** stacked on top; the config file *replaces*
//!   the auto-trust posture entirely so an operator who forgets to list
//!   a signer sees a denial rather than a silent auto-accept.
//!
//! A trust-config file that fails to parse (I/O, TOML, hex, unknown
//! algorithm, wrong key length, unknown principal type) surfaces as
//! [`ExitCode::Config`] (exit 65 per FC-0012 §CLI) — not
//! [`ExitCode::Framing`] and not a decision code. This keeps
//! configuration mistakes clearly separable from artifact-shape
//! problems in shell pipelines and audit logs.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use fc_artifact::Envelope;
use fc_principal_resolver::PrincipalResolverRegistry;
use fc_signature::{Principal as SigPrincipal, SignatureTable};
use fc_trust_store::{TrustStore, TrustStoreError};
use fc_verify::{
    MemoryParentSource, ParentSource, Verification, Verifier, VerifierBuilder, VerifierError,
};
use serde::Serialize;

use crate::trust_config_resolver::{build_registry_from_str, TrustConfigResolverError};
use crate::{ExitCode, VerifyArgs};

/// Stdout note that makes the scaffold trust posture visible. Downstream
/// tooling can grep for it.
pub const TRUST_NOTE: &str =
    "verification: structural + timing (no trust policy configured; every signer accepted)";

/// Stdout note when `--trust-config` was loaded and cryptographic
/// verification is in force. Contains the loaded signer count so the
/// operator can spot an accidentally-empty file.
pub const CRYPTO_TRUST_NOTE_PREFIX: &str = "verification: cryptographic (loaded";

/// Errors surfaced from `fc verify` that are not
/// [`VerifierError`] — currently only trust-config loading.
///
/// Exposed publicly because [`run_verified`] and
/// [`run_verified_with_config`] return it.
pub enum VerifyRunError {
    /// The verifier itself refused the artifact.
    Verifier(VerifierError),
    /// The trust-config file could not be loaded or parsed.
    TrustConfig(TrustStoreError),
    /// The `[[principal_resolver]]` half of the trust-config file could
    /// not be parsed or a resolver could not be built. Same exit-code
    /// bucket as [`Self::TrustConfig`] (config, 65) — the caller cannot
    /// distinguish the two from the outside but the diagnostic wording
    /// makes the failing half obvious.
    TrustConfigResolver(TrustConfigResolverError),
}

impl std::fmt::Display for VerifyRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyRunError::Verifier(e) => write!(f, "{e}"),
            VerifyRunError::TrustConfig(e) => write!(f, "trust-config: {e}"),
            VerifyRunError::TrustConfigResolver(e) => {
                write!(f, "trust-config resolver: {e}")
            }
        }
    }
}

/// Run `fc verify`. Returns the exit code.
pub fn run(args: &VerifyArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    let bytes = match std::fs::read(&args.artifact) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(stderr, "fc verify: reading artifact: {e}");
            return ExitCode::Framing;
        }
    };

    // Load the trust config first if requested — a config error must
    // outrank an artifact-shape error in the error surface (operator
    // will fix the config before looking at the artifact).
    let mut resolver_registry: Option<Arc<PrincipalResolverRegistry>> = None;
    let trust_store = match args.trust_config.as_deref() {
        Some(path) => {
            let text = match std::fs::read_to_string(path) {
                Ok(t) => t,
                Err(e) => {
                    let _ = writeln!(stderr, "fc verify: trust-config: I/O: {e}");
                    return ExitCode::Config;
                }
            };
            let store = match TrustStore::from_toml_str(&text) {
                Ok(s) => s,
                Err(e) => {
                    let _ = writeln!(stderr, "fc verify: trust-config: {e}");
                    return ExitCode::Config;
                }
            };
            // Parse the `[[principal_resolver]]` half of the same file,
            // if present. Warnings (e.g. a stub cert_fetcher) land on
            // stderr so operators see them at start-up rather than only
            // at first resolve.
            match build_registry_from_str(&text, stderr) {
                Ok(r) => resolver_registry = r,
                Err(e) => {
                    let _ = writeln!(stderr, "fc verify: trust-config: {e}");
                    return ExitCode::Config;
                }
            }
            Some(store)
        }
        None => None,
    };

    // Eagerly load parent envelopes: if any fails to read or parse we
    // surface the failure now, before the verify pipeline even sees
    // the target artifact. This keeps operator-facing diagnostics
    // pinned to the file that caused them.
    let mut options = VerifyOptions::default();
    if !args.parent_envelopes.is_empty() {
        let mut source = MemoryParentSource::new();
        for path in &args.parent_envelopes {
            let raw = match std::fs::read(path) {
                Ok(b) => b,
                Err(e) => {
                    let _ = writeln!(
                        stderr,
                        "fc verify: reading parent envelope {}: {e}",
                        path.display()
                    );
                    return ExitCode::Framing;
                }
            };
            // Pre-parse so `MemoryParentSource::insert` (which panics
            // on malformed input) is always reached with a
            // well-formed envelope. Both the envelope frame and the
            // COSE signature table have to parse — either failure is
            // an FC-0002 framing error.
            match Envelope::parse(&raw)
                .map_err(VerifierError::from)
                .and_then(|env| {
                    SignatureTable::parse(&env.cose_sign_bytes)
                        .map_err(VerifierError::from)
                        .map(|_| ())
                }) {
                Ok(()) => {}
                Err(e) => {
                    let _ = writeln!(
                        stderr,
                        "fc verify: parsing parent envelope {}: {e}",
                        path.display()
                    );
                    return ExitCode::Framing;
                }
            }
            let id = source.insert(raw);
            let _ = writeln!(stderr, "fc verify: loaded parent {}", to_hex(&id));
            options.parent_envelopes_loaded += 1;
        }
        options.parent_source = Some(Arc::new(source));
    }
    options.max_delegation_depth = args.max_delegation_depth;
    options.principal_resolver_registry = resolver_registry;

    let (report, decision_code) =
        match run_verified_with_options(&bytes, trust_store.as_ref(), options) {
            Ok(r) => (r, ExitCode::Allow),
            Err(VerifyRunError::Verifier(e)) => {
                let _ = writeln!(stderr, "fc verify: {e}");
                return exit_code_for(&e);
            }
            Err(VerifyRunError::TrustConfig(e)) => {
                let _ = writeln!(stderr, "fc verify: trust-config: {e}");
                return ExitCode::Config;
            }
            Err(VerifyRunError::TrustConfigResolver(e)) => {
                let _ = writeln!(stderr, "fc verify: trust-config: {e}");
                return ExitCode::Config;
            }
        };

    if args.json {
        if let Err(e) = serde_json::to_writer_pretty(&mut *stdout, &report) {
            let _ = writeln!(stderr, "fc verify: writing JSON output failed: {e}");
            return ExitCode::Framing;
        }
        let _ = writeln!(stdout);
    } else {
        let _ = writeln!(
            stdout,
            "envelope-version : 0x{:02x}",
            report.envelope_version
        );
        let _ = writeln!(stdout, "cookie-id        : {}", report.cookie_id);
        let _ = writeln!(stdout, "signers          : {}", report.signer_count);
        let _ = writeln!(stdout, "trusted-signers  : {}", report.trusted_signer_count);
        let _ = writeln!(
            stdout,
            "verified-signers : {}",
            report.verified_signer_count
        );
        let _ = writeln!(stdout, "components       : {}", report.component_count);
        let _ = writeln!(stdout, "graph-nodes      : {}", report.graph_node_count);
        let _ = writeln!(
            stdout,
            "parents-loaded   : {}",
            report.parent_envelopes_loaded
        );
        let _ = writeln!(stdout, "delegation-depth : {}", report.delegation_depth);
        if !report.delegation_chain.is_empty() {
            let _ = writeln!(
                stdout,
                "delegation-chain : {}",
                report.delegation_chain.join(",")
            );
        }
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
    /// Number of signers whose principals matched the trust list.
    ///
    /// In scaffold auto-trust mode (`--trust-config` unset) this equals
    /// [`Self::signer_count`] because every principal is auto-trusted.
    /// In cryptographic mode it counts only signers whose principal
    /// appears in the trust config; that count may be smaller.
    pub trusted_signer_count: usize,
    /// Number of signers that both matched a trusted principal *and*
    /// verified cryptographically against a configured public key.
    ///
    /// Always zero in scaffold auto-trust mode. In cryptographic mode
    /// this is the count that actually gates the allow / deny decision
    /// — an artifact only passes when it is non-zero.
    pub verified_signer_count: usize,
    /// Number of manifest-declared components.
    pub component_count: usize,
    /// Number of nodes in the constructed execution graph.
    pub graph_node_count: usize,
    /// `true` iff a `--trust-config` file was loaded for this run.
    pub trust_config_loaded: bool,
    /// Number of parent envelopes the operator supplied via
    /// `--parent-envelope`.
    ///
    /// Zero when the flag was not used or the artifact is a root
    /// cookie that never consults the parent source; a non-zero value
    /// records how many envelopes were pre-loaded, not how many the
    /// verifier actually resolved (that count is
    /// [`Self::delegation_depth`]).
    pub parent_envelopes_loaded: usize,
    /// Depth of the verified delegation chain (root = 0, first
    /// delegate = 1, …).
    ///
    /// `0` for non-delegate cookies. Mirrors
    /// [`fc_verify::Verification::delegation_depth`].
    pub delegation_depth: u32,
    /// Ancestry chain of the verified cookie in root-first order,
    /// **excluding** the verified cookie itself. Each entry is the
    /// hex-encoded SHA-256 cookie id of the parent at that depth.
    ///
    /// Empty for non-delegate cookies. Mirrors
    /// [`fc_verify::Verification::delegation_chain`].
    pub delegation_chain: Vec<String>,
    /// Human-readable note describing the trust posture.
    ///
    /// Static string in scaffold mode; a dynamically-built message in
    /// cryptographic mode (containing the loaded signer count), so the
    /// field is `String` rather than `&'static str`.
    pub note: String,
}

/// Extra knobs the CLI threads into the verifier for delegation-chain
/// verification. Everything is optional — a fully-default value drives
/// the same behaviour as [`run_verified`] on a root cookie.
#[derive(Default)]
pub struct VerifyOptions {
    /// Parent-envelope resolver. Populated when `--parent-envelope`
    /// was supplied one or more times; left `None` otherwise.
    ///
    /// A delegate cookie verified with `None` here yields
    /// [`VerifierError::ParentSourceMissing`] — mapped to
    /// [`ExitCode::Framing`] by [`exit_code_for`].
    pub parent_source: Option<Arc<dyn ParentSource>>,
    /// Maximum delegation depth. `None` keeps the fc-verify default
    /// ([`fc_verify::DEFAULT_MAX_DELEGATION_DEPTH`]). Setting `0`
    /// makes every delegate fail with
    /// [`VerifierError::ChainTooDeep`].
    pub max_delegation_depth: Option<u32>,
    /// Number of parent envelopes the caller pre-loaded into
    /// [`Self::parent_source`]. Threaded into
    /// [`VerifiedReport::parent_envelopes_loaded`] verbatim so the
    /// caller does not have to double-count.
    pub parent_envelopes_loaded: usize,
    /// FC-0021 principal-resolver registry. Populated from
    /// `[[principal_resolver]]` blocks in the trust-config TOML file;
    /// left `None` when the file has no resolver blocks.
    ///
    /// The registry is threaded into
    /// [`VerifierBuilder::with_principal_resolver_registry`] as a
    /// secondary trust source: signatures whose principals are pinned
    /// via inline trust-store rows still win, but any principal not
    /// pinned falls through to the resolver's `resolve()` call.
    pub principal_resolver_registry: Option<Arc<PrincipalResolverRegistry>>,
}

/// Verify raw artifact bytes end-to-end through `fc-verify`. Exposed
/// for tests.
///
/// When `trust_store` is `None`, keeps the scaffold auto-trust posture
/// (every signer principal declared in the artifact is added as a
/// structural-only trusted signer). When it is `Some`, the trust store
/// entirely replaces auto-trust — cryptographic verification is
/// required.
///
/// This is a thin convenience wrapper over
/// [`run_verified_with_options`] with default (no parent source, no
/// depth override) options. Callers that need delegation-chain
/// resolution — the `--parent-envelope` / `--max-delegation-depth`
/// path — should reach for [`run_verified_with_options`] directly.
pub fn run_verified(
    bytes: &[u8],
    trust_store: Option<&TrustStore>,
) -> Result<VerifiedReport, VerifyRunError> {
    run_verified_with_options(bytes, trust_store, VerifyOptions::default())
}

/// Verify raw artifact bytes end-to-end through `fc-verify`, with
/// operator-supplied delegation-chain plumbing.
///
/// See [`run_verified`] for the trust-store half of the API; the
/// [`VerifyOptions`] argument adds a [`ParentSource`] and an optional
/// [`fc_verify::VerifierBuilder::max_delegation_depth`] override that
/// the CLI populates from `--parent-envelope` and
/// `--max-delegation-depth`.
///
/// Failure modes are unchanged from [`run_verified`] — a delegate
/// cookie without a configured parent source surfaces as
/// [`VerifierError::ParentSourceMissing`], and any chain-integrity
/// failure surfaces as the specific FC-0007 error variant it maps to.
pub fn run_verified_with_options(
    bytes: &[u8],
    trust_store: Option<&TrustStore>,
    options: VerifyOptions,
) -> Result<VerifiedReport, VerifyRunError> {
    // Extract signature principals up front so we can drive either
    // posture without re-parsing the artifact.
    let envelope = Envelope::parse(bytes).map_err(|e| VerifyRunError::Verifier(e.into()))?;
    let table = SignatureTable::parse(&envelope.cose_sign_bytes)
        .map_err(|e| VerifyRunError::Verifier(e.into()))?;

    let mut builder: VerifierBuilder = Verifier::builder().now(current_now());
    let (note, trust_config_loaded) = match trust_store {
        None => {
            for entry in &table.entries {
                builder = builder.trusted_signer(principal_sig_to_manifest(&entry.signer));
            }
            (TRUST_NOTE.to_string(), false)
        }
        Some(store) => {
            for entry in store.entries() {
                builder = builder.trusted_signer_key(entry.principal.clone(), entry.key.clone());
            }
            let n = store.len();
            let note = format!("{CRYPTO_TRUST_NOTE_PREFIX} {n} signer(s) from trust config)");
            (note, true)
        }
    };

    if let Some(source) = options.parent_source {
        builder = builder.parent_source(source);
    }
    if let Some(max) = options.max_delegation_depth {
        builder = builder.max_delegation_depth(max);
    }
    if let Some(registry) = options.principal_resolver_registry {
        builder = builder.with_principal_resolver_registry(registry);
    }

    let verifier = builder.build().map_err(VerifyRunError::Verifier)?;
    let verification: Verification = verifier.verify(bytes).map_err(VerifyRunError::Verifier)?;

    Ok(VerifiedReport {
        envelope_version: verification.envelope.version,
        cookie_id: to_hex(&verification.cookie_id),
        signer_count: verification.signatures.entries.len(),
        trusted_signer_count: verification.trusted_signers.len(),
        verified_signer_count: verification.verified_signatures.len(),
        component_count: verification.manifest.components.len(),
        graph_node_count: verification.graph.len(),
        trust_config_loaded,
        parent_envelopes_loaded: options.parent_envelopes_loaded,
        delegation_depth: verification.delegation_depth,
        delegation_chain: verification
            .delegation_chain
            .iter()
            .map(|id| to_hex(id))
            .collect(),
        note,
    })
}

/// Convenience wrapper for callers that want to load a trust store from
/// a filesystem path and immediately run verification. Threads the two
/// error paths through the same [`VerifyRunError`] surface `run` uses.
pub fn run_verified_with_config(
    bytes: &[u8],
    trust_config_path: Option<&Path>,
) -> Result<VerifiedReport, VerifyRunError> {
    let store = match trust_config_path {
        Some(path) => Some(TrustStore::from_path(path).map_err(VerifyRunError::TrustConfig)?),
        None => None,
    };
    run_verified(bytes, store.as_ref())
}

/// Bridge fc-signature's [`Principal`] enum (a closed FC-0006 set) into
/// fc-manifest's FC-0021 open `(scheme, value)` struct. Every FC-0006
/// signer principal has an exact analogue in the four FC-0003 default
/// schemes.
///
/// [`Principal`]: fc_signature::Principal
fn principal_sig_to_manifest(p: &SigPrincipal) -> fc_manifest::Principal {
    match p {
        SigPrincipal::DidWeb(s) => fc_manifest::Principal::did_web(s.clone()),
        SigPrincipal::DidKey(s) => fc_manifest::Principal::did_key(s.clone()),
        SigPrincipal::Spiffe(s) => fc_manifest::Principal::spiffe(s.clone()),
        SigPrincipal::Opaque(s) => fc_manifest::Principal::opaque(s.clone()),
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
/// - No trusted signature, or no cryptographically-verified signature
///   → 1 (deny).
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
        | VerifierError::NoVerifiedSignature { .. }
        // FC-0021 resolver denied a signer principal — trust-policy
        // outcome, same category as the other "no verified signer"
        // paths.
        | VerifierError::UnknownSigner { .. }
        // Delegation-chain policy denies (FC-0007) surface as Deny —
        // they are trust-policy outcomes, not framing errors.
        | VerifierError::ChainHashMismatch { .. }
        | VerifierError::ChainTooDeep { .. }
        | VerifierError::ChainCycle(_)
        | VerifierError::ChainExpiresWidens { .. }
        // FC-0031 §6 — mid-chain model rebinding and caller-required
        // model-id mismatches are both trust-policy outcomes on a
        // well-formed artifact.
        | VerifierError::ChainSecurityModelMismatch { .. }
        | VerifierError::ExpectedSecurityModel { .. } => ExitCode::Deny,
        // Missing operator configuration for parent resolution is a
        // framing-class error — the artifact is well-formed but the
        // runtime cannot verify it.
        VerifierError::ParentSourceMissing | VerifierError::ParentResolve(_) => {
            ExitCode::Framing
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_surfaces_as_framing() {
        match run_verified(b"", None) {
            Err(VerifyRunError::Verifier(e)) => {
                assert!(matches!(exit_code_for(&e), ExitCode::Framing))
            }
            other => panic!("expected framing error, got {other:?}"),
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
    fn crypto_trust_note_prefix_is_stable() {
        // The prefix is what downstream tooling greps for; pin it.
        assert_eq!(
            CRYPTO_TRUST_NOTE_PREFIX,
            "verification: cryptographic (loaded"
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

        let deny3 = VerifierError::NoVerifiedSignature {
            trusted_count: 1,
            key_count: 1,
        };
        assert_eq!(exit_code_for(&deny3) as i32, ExitCode::Deny as i32);
    }
}

// Small manual `Debug` for VerifyRunError so the `panic!("... {other:?}")`
// diagnostic in tests survives without a `#[derive(Debug)]` on our
// wrapped `VerifierError` (which is already Debug).
impl std::fmt::Debug for VerifyRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyRunError::Verifier(e) => f.debug_tuple("Verifier").field(e).finish(),
            VerifyRunError::TrustConfig(e) => f.debug_tuple("TrustConfig").field(e).finish(),
            VerifyRunError::TrustConfigResolver(e) => {
                f.debug_tuple("TrustConfigResolver").field(e).finish()
            }
        }
    }
}
