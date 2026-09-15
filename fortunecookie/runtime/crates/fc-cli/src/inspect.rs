//! Implementation of `fc inspect`.
//!
//! `fc inspect` parses a `.fc` envelope, decodes the manifest and the
//! COSE signer table, and emits a structured or human-readable summary.
//! It **does not** verify signatures or the trust policy — that's what
//! `fc verify` is for.

use std::io::Write;
use std::path::Path;

use fc_artifact::Envelope;
use fc_manifest::{ComponentRole, ComponentSource, Manifest, Principal};
use fc_signature::{Algorithm, Principal as SignerPrincipal, SignatureEntry, SignatureTable};
use serde::Serialize;

use crate::{ExitCode, InspectArgs};

/// Run `fc inspect`. Returns the exit code (0 on success; 64 on any
/// framing / signature / manifest error).
pub fn run(args: &InspectArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    match inspect_file(&args.artifact) {
        Ok(report) => {
            if args.json {
                if let Err(e) = serde_json::to_writer_pretty(&mut *stdout, &report) {
                    let _ = writeln!(stderr, "fc: writing JSON output failed: {e}");
                    return ExitCode::Framing;
                }
                let _ = writeln!(stdout);
            } else {
                if let Err(e) = write_human(stdout, &report) {
                    let _ = writeln!(stderr, "fc: writing output failed: {e}");
                    return ExitCode::Framing;
                }
            }
            ExitCode::Allow
        }
        Err(e) => {
            let _ = writeln!(stderr, "fc inspect: {e}");
            ExitCode::Framing
        }
    }
}

/// Parse and summarise a `.fc` artifact from disk.
///
/// Exposed for integration tests; the CLI itself calls this via
/// [`run`].
pub fn inspect_file(path: &Path) -> Result<Report, InspectError> {
    let bytes = std::fs::read(path).map_err(InspectError::Io)?;
    inspect_bytes(&bytes)
}

/// Parse and summarise a `.fc` artifact from an in-memory byte slice.
pub fn inspect_bytes(bytes: &[u8]) -> Result<Report, InspectError> {
    let envelope = Envelope::parse(bytes)?;
    // Use lenient parse here — `fc inspect` is a diagnostic tool and
    // should surface as much as it can even on non-canonical inputs
    // that were signed under a non-canonical producer. `fc verify`
    // will do the strict canonical-form check.
    let table = SignatureTable::parse(&envelope.cose_sign_bytes)?;
    let manifest = Manifest::parse(&table.payload)?;
    let cookie_id = manifest.cookie_id();
    Ok(Report::from_parts(
        envelope.version,
        cookie_id,
        &manifest,
        &table,
    ))
}

// ─── Report shape ────────────────────────────────────────────────────

/// Structured summary of a `.fc` artifact.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct Report {
    /// Envelope-version byte (`0x01` on FC-0002 draft 0.1).
    pub envelope_version: u8,
    /// Cookie identity — SHA-256 digest of the canonical manifest
    /// bytes, hex-encoded.
    pub cookie_id: String,
    /// Logical issuer (from the manifest).
    pub issuer: PrincipalRepr,
    /// Wall-clock issuance time (POSIX seconds).
    pub issued: i64,
    /// Optional lower bound on the verification window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_before: Option<i64>,
    /// Optional upper bound on the verification window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
    /// One entry per COSE signer.
    pub signers: Vec<SignerRepr>,
    /// One entry per manifest-declared component.
    pub components: Vec<ComponentRepr>,
    /// True iff the artifact carries a delegation record.
    pub delegated: bool,
    /// FC-0031 §6 — the compiled security-model id the manifest is
    /// bound to, hex-encoded. `None` on pre-FC-0031 cookies (the
    /// field is optional in the schema).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security_model_id: Option<String>,
}

impl Report {
    fn from_parts(
        envelope_version: u8,
        cookie_id: [u8; 32],
        manifest: &Manifest,
        table: &SignatureTable,
    ) -> Self {
        Self {
            envelope_version,
            cookie_id: to_hex(&cookie_id),
            issuer: PrincipalRepr::from_manifest(&manifest.issuer),
            issued: manifest.issued,
            not_before: manifest.not_before,
            expires: manifest.expires,
            signers: table.entries.iter().map(SignerRepr::from).collect(),
            components: manifest
                .components
                .iter()
                .map(ComponentRepr::from)
                .collect(),
            delegated: manifest.delegation.is_some(),
            security_model_id: manifest.security_model_id.map(|id| id.to_string()),
        }
    }
}

/// JSON-friendly `{type, value}` shape used for issuers and signers.
///
/// The `type` field is an owned `String` because FC-0021 makes
/// [`fc_manifest::Principal`] an open `(scheme, value)` tuple — the
/// scheme is no longer restricted to the four FC-0003 defaults.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct PrincipalRepr {
    /// Principal scheme (`did:web`, `did:key`, `spiffe`, `opaque`, or
    /// any FC-0021 open-registry scheme).
    #[serde(rename = "type")]
    pub ty: String,
    /// Principal value.
    pub value: String,
}

impl PrincipalRepr {
    fn from_manifest(p: &Principal) -> Self {
        // FC-0021: Principal exposes `scheme` + `value` directly, so no
        // enum walk is needed. Any open-registry scheme is echoed
        // verbatim.
        Self {
            ty: p.scheme.clone(),
            value: p.value.clone(),
        }
    }

    fn from_signer(p: &SignerPrincipal) -> Self {
        // fc_signature::Principal is still a closed FC-0006 enum, so we
        // dispatch on the variant and map to the matching scheme
        // string.
        let (ty, value) = match p {
            SignerPrincipal::DidWeb(v) => ("did:web", v.clone()),
            SignerPrincipal::DidKey(v) => ("did:key", v.clone()),
            SignerPrincipal::Spiffe(v) => ("spiffe", v.clone()),
            SignerPrincipal::Opaque(v) => ("opaque", v.clone()),
        };
        Self {
            ty: ty.to_string(),
            value,
        }
    }
}

/// A COSE signer entry summarised for humans.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct SignerRepr {
    /// Signer principal (`fc.signer` header).
    pub principal: PrincipalRepr,
    /// COSE algorithm as a spec-style name (`EdDSA`, `ES256`, …).
    pub algorithm: &'static str,
    /// Hex-encoded `kid`, if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kid: Option<String>,
    /// Signer-supplied POSIX timestamp, if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issued_at: Option<i64>,
}

impl From<&SignatureEntry> for SignerRepr {
    fn from(entry: &SignatureEntry) -> Self {
        Self {
            principal: PrincipalRepr::from_signer(&entry.signer),
            algorithm: algorithm_name(entry.algorithm),
            kid: entry.kid.as_deref().map(to_hex),
            issued_at: entry.issued_at,
        }
    }
}

/// A manifest-declared component summarised for humans.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct ComponentRepr {
    /// Component name (unique within the manifest).
    pub name: String,
    /// Component identity — SHA-256 of the binary, hex.
    pub id: String,
    /// Component role.
    pub role: &'static str,
    /// Component source description (`embedded`, `oci://…`, …).
    pub source: String,
}

impl From<&fc_manifest::ComponentDecl> for ComponentRepr {
    fn from(decl: &fc_manifest::ComponentDecl) -> Self {
        Self {
            name: decl.name.clone(),
            id: to_hex(&decl.id),
            role: role_name(decl.role),
            source: source_description(&decl.source),
        }
    }
}

fn algorithm_name(alg: Algorithm) -> &'static str {
    match alg {
        Algorithm::EdDSA => "EdDSA",
        Algorithm::ES256 => "ES256",
        Algorithm::ES384 => "ES384",
        Algorithm::PS256 => "PS256",
    }
}

fn role_name(role: ComponentRole) -> &'static str {
    match role {
        ComponentRole::Verify => "verify",
        ComponentRole::Produce => "produce",
        ComponentRole::Authorize => "authorize",
        ComponentRole::Explain => "explain",
        ComponentRole::Delegate => "delegate",
    }
}

fn source_description(source: &ComponentSource) -> String {
    match source {
        ComponentSource::Embedded => "embedded".to_string(),
        ComponentSource::Oci(v) => format!("oci://{v}"),
        ComponentSource::Https(v) => format!("https://{v}"),
        ComponentSource::Cas(v) => format!("cas://{v}"),
    }
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

// ─── Human-readable output ────────────────────────────────────────────

fn write_human(w: &mut dyn Write, r: &Report) -> std::io::Result<()> {
    writeln!(w, "envelope-version : 0x{:02x}", r.envelope_version)?;
    writeln!(w, "cookie-id        : {}", r.cookie_id)?;
    writeln!(w, "issuer           : {}:{}", r.issuer.ty, r.issuer.value)?;
    writeln!(w, "issued           : {}", r.issued)?;
    if let Some(nb) = r.not_before {
        writeln!(w, "not-before       : {nb}")?;
    }
    if let Some(exp) = r.expires {
        writeln!(w, "expires          : {exp}")?;
    }
    writeln!(w, "delegated        : {}", r.delegated)?;
    if let Some(id) = &r.security_model_id {
        writeln!(w, "security-model-id: {id}")?;
    }
    writeln!(w, "signers ({}):", r.signers.len())?;
    for s in &r.signers {
        write!(
            w,
            "  - {}:{}  alg={}",
            s.principal.ty, s.principal.value, s.algorithm
        )?;
        if let Some(kid) = &s.kid {
            write!(w, "  kid={kid}")?;
        }
        if let Some(t) = s.issued_at {
            write!(w, "  issued-at={t}")?;
        }
        writeln!(w)?;
    }
    writeln!(w, "components ({}):", r.components.len())?;
    for c in &r.components {
        writeln!(
            w,
            "  - name={}  role={}  source={}\n    id={}",
            c.name, c.role, c.source, c.id
        )?;
    }
    Ok(())
}

// ─── Error surface ───────────────────────────────────────────────────

/// Errors surfaced by [`inspect_file`] / [`inspect_bytes`].
#[derive(Debug, thiserror::Error)]
pub enum InspectError {
    /// The artifact could not be read from disk.
    #[error("reading artifact: {0}")]
    Io(#[source] std::io::Error),

    /// The envelope failed FC-0002 framing.
    #[error("envelope: {0}")]
    Artifact(#[from] fc_artifact::ArtifactError),

    /// The COSE signature table failed FC-0006 structural checks.
    #[error("signature: {0}")]
    Signature(#[from] fc_signature::SignatureError),

    /// The manifest CBOR failed FC-0003 schema checks.
    #[error("manifest: {0}")]
    Manifest(#[from] fc_manifest::ManifestError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn algorithm_names_are_stable() {
        assert_eq!(algorithm_name(Algorithm::EdDSA), "EdDSA");
        assert_eq!(algorithm_name(Algorithm::ES256), "ES256");
        assert_eq!(algorithm_name(Algorithm::ES384), "ES384");
        assert_eq!(algorithm_name(Algorithm::PS256), "PS256");
    }

    #[test]
    fn role_names_match_manifest_encoding() {
        assert_eq!(role_name(ComponentRole::Verify), "verify");
        assert_eq!(role_name(ComponentRole::Produce), "produce");
        assert_eq!(role_name(ComponentRole::Authorize), "authorize");
        assert_eq!(role_name(ComponentRole::Explain), "explain");
        assert_eq!(role_name(ComponentRole::Delegate), "delegate");
    }

    #[test]
    fn source_description_prefixes_scheme() {
        assert_eq!(source_description(&ComponentSource::Embedded), "embedded");
        assert_eq!(
            source_description(&ComponentSource::Oci("registry/x:1".into())),
            "oci://registry/x:1"
        );
        assert_eq!(
            source_description(&ComponentSource::Https("example.com/x.wasm".into())),
            "https://example.com/x.wasm"
        );
        assert_eq!(
            source_description(&ComponentSource::Cas("abc123".into())),
            "cas://abc123"
        );
    }

    #[test]
    fn inspect_bytes_rejects_garbage() {
        match inspect_bytes(b"") {
            Err(InspectError::Artifact(_)) => {}
            other => panic!("expected artifact framing error, got {other:?}"),
        }
    }

    // Helpers to end-to-end an envelope through `inspect_bytes`.

    fn make_manifest(smi: Option<security_model_core::ModelId>) -> fc_manifest::Manifest {
        use fc_manifest::{Manifest, Principal as ManifestPrincipal, MANIFEST_VERSION};
        Manifest {
            version: MANIFEST_VERSION,
            issuer: ManifestPrincipal::did_web("auth.example.com"),
            issued: 0,
            not_before: None,
            expires: None,
            nonce: None,
            components: Vec::new(),
            graph: None,
            delegation: None,
            metadata: Default::default(),
            delegation_constraints: Default::default(),
            static_grants: None,
            security_model_id: smi,
        }
    }

    struct StubSigner;

    impl fc_issuer::Signer for StubSigner {
        fn algorithm(&self) -> Algorithm {
            Algorithm::EdDSA
        }
        fn kid(&self) -> Vec<u8> {
            b"kid".to_vec()
        }
        fn signer_principal(&self) -> Principal {
            Principal::did_web("test")
        }
        fn sign(&self, _: &[u8]) -> Result<Vec<u8>, fc_issuer::SignerError> {
            Ok(vec![0x00; 64])
        }
    }

    fn envelope_for(smi: Option<security_model_core::ModelId>) -> Vec<u8> {
        use std::collections::BTreeMap;
        let manifest = make_manifest(smi);
        fc_issuer::issue(&manifest, &BTreeMap::new(), &StubSigner).expect("issue")
    }

    #[test]
    fn report_omits_security_model_id_when_absent() {
        // The struct field defaults to None; that value must be
        // skipped in JSON serialisation and left off the human
        // rendering. Guards against a report accidentally emitting
        // "null" for the field.
        let bytes = envelope_for(None);
        let report = inspect_bytes(&bytes).expect("inspect");
        assert!(report.security_model_id.is_none());
        let json = serde_json::to_string(&report).unwrap();
        assert!(
            !json.contains("security_model_id"),
            "absent security-model-id must be omitted from JSON, got: {json}"
        );

        let mut buf: Vec<u8> = Vec::new();
        write_human(&mut buf, &report).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(
            !s.contains("security-model-id"),
            "human render must omit the line, got:\n{s}"
        );
    }

    #[test]
    fn report_carries_security_model_id_when_present() {
        use security_model_core::{ModelId, MODEL_ID_LEN};
        let id = ModelId([0xab; MODEL_ID_LEN]);
        let expected_hex: String = id.to_string();

        let bytes = envelope_for(Some(id));
        let report = inspect_bytes(&bytes).expect("inspect");
        assert_eq!(report.security_model_id.as_deref(), Some(expected_hex.as_str()));
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains(&expected_hex));

        let mut buf: Vec<u8> = Vec::new();
        write_human(&mut buf, &report).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(
            s.contains(&format!("security-model-id: {expected_hex}")),
            "human render must include the id, got:\n{s}"
        );
    }
}
