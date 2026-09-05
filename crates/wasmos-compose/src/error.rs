//! Error taxonomy mirroring `sys:compose/types::error-code`.
//!
//! Every variant of the WIT enum maps 1:1 onto a Rust variant on
//! [`ErrorCode`]. Errors carry a human-readable message and an
//! optional structured JSON context blob — same shape as
//! `sys:compose/types::error`.

use std::fmt;

/// One-to-one Rust mirror of `sys:compose/types::error-code`.
///
/// Kept exhaustive (no `#[non_exhaustive]`) because the WIT
/// enum is authoritative — a new variant in WIT should be a
/// matching change here, not a silent catch-all in Rust.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// Plan structure or field type doesn't match the schema.
    PlanInvalidSchema,
    /// Plan bytes are not valid CBOR.
    PlanInvalidCbor,
    /// A required plan field is absent.
    PlanMissingField,
    /// Plan structure is valid but the graph is not (unknown provider, etc.).
    PlanInvalidGraph,
    /// Provider->consumer graph contains a cycle.
    PlanCycleDetected,

    /// Composer needs a component blob the caller has not supplied.
    EmitMissingBlob,
    /// A component's declared digest disagrees with its bytes.
    EmitInvalidDigest,
    /// wac-graph refused to lay a composition for this plan.
    EmitCompositionFailed,
    /// wac-graph laid a graph but the encoder failed.
    EmitLinkError,

    /// A guest trap occurred. Not raised by this crate; kept for taxonomy fidelity.
    ExecTrap,
    /// A guest exceeded its execution deadline.
    ExecTimeout,
    /// A guest exhausted a resource limit.
    ExecResourceExhausted,
    /// A guest attempted a capability its policy denies.
    ExecCapabilityDenied,
    /// A guest imported an export that wasn't provided.
    ExecMissingExport,

    /// Blob store has no entry for the given digest.
    BlobNotFound,
    /// Blob bytes do not hash to the requested digest.
    BlobDigestMismatch,
    /// Blob store I/O failed.
    BlobIoError,

    /// Trust verification could not be completed.
    TrustVerificationFailed,
    /// Signature check failed cryptographically.
    TrustSignatureInvalid,
    /// A signing certificate is past its expiry.
    TrustCertificateExpired,
    /// The signer is not on the trust list.
    TrustUntrustedSource,

    /// Referenced secret does not exist in the backend.
    SecretNotFound,
    /// Caller is not permitted to read this secret.
    SecretAccessDenied,
    /// Secret backend I/O failed.
    SecretBackendError,

    /// Caller-supplied input failed argument validation.
    InvalidInput,
    /// Unclassified internal error.
    InternalError,
    /// The requested capability isn't wired up in this build.
    NotImplemented,
}

impl ErrorCode {
    /// Kebab-case name matching the WIT variant. Used in the
    /// canonical CBOR encoding of an error record and for
    /// human-facing diagnostics.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PlanInvalidSchema => "plan-invalid-schema",
            Self::PlanInvalidCbor => "plan-invalid-cbor",
            Self::PlanMissingField => "plan-missing-field",
            Self::PlanInvalidGraph => "plan-invalid-graph",
            Self::PlanCycleDetected => "plan-cycle-detected",
            Self::EmitMissingBlob => "emit-missing-blob",
            Self::EmitInvalidDigest => "emit-invalid-digest",
            Self::EmitCompositionFailed => "emit-composition-failed",
            Self::EmitLinkError => "emit-link-error",
            Self::ExecTrap => "exec-trap",
            Self::ExecTimeout => "exec-timeout",
            Self::ExecResourceExhausted => "exec-resource-exhausted",
            Self::ExecCapabilityDenied => "exec-capability-denied",
            Self::ExecMissingExport => "exec-missing-export",
            Self::BlobNotFound => "blob-not-found",
            Self::BlobDigestMismatch => "blob-digest-mismatch",
            Self::BlobIoError => "blob-io-error",
            Self::TrustVerificationFailed => "trust-verification-failed",
            Self::TrustSignatureInvalid => "trust-signature-invalid",
            Self::TrustCertificateExpired => "trust-certificate-expired",
            Self::TrustUntrustedSource => "trust-untrusted-source",
            Self::SecretNotFound => "secret-not-found",
            Self::SecretAccessDenied => "secret-access-denied",
            Self::SecretBackendError => "secret-backend-error",
            Self::InvalidInput => "invalid-input",
            Self::InternalError => "internal-error",
            Self::NotImplemented => "not-implemented",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Rust mirror of `sys:compose/types::error`.
///
/// `context` is a JSON-serializable string (per the WIT
/// contract); Rust callers assemble it on their side. Kept
/// as `Option<String>` rather than `serde_json::Value` so
/// this crate does not force a JSON dep on downstream — the
/// audit crate follows the same pattern.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{code}: {message}")]
pub struct Error {
    /// Which error taxonomy variant this failure falls under.
    pub code: ErrorCode,
    /// Human-readable diagnostic string.
    pub message: String,
    /// Optional structured JSON-serializable context blob.
    pub context: Option<String>,
}

impl Error {
    /// Build an error carrying `code` and `message`, no context.
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            context: None,
        }
    }

    /// Attach a structured context blob (typically JSON).
    #[must_use]
    pub fn with_context(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into());
        self
    }
}
