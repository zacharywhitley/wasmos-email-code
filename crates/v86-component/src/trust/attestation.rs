//! Attestation report types — §10 of the design doc.
//!
//! An [`AttestationReport`] is a structured claim about a
//! WasmMachine's identity, lineage, and trust status at a
//! specific lifecycle point.  Reports are composable: a boot-ready
//! report references the assembly plan measurement, a runtime
//! snapshot report references the boot-ready measurement, etc.
//!
//! Phase 1 defines the data types only.  Phase 3 will add report
//! construction logic.

use super::types::{MeasuredObjectType, TrustOutcome, TRUST_SCHEMA_VERSION};

// ----------------------------------------------------------------
// AttestationReport
// ----------------------------------------------------------------

/// §19.3.5 — a structured claim that links a current measurement
/// to its lineage chain, optional signatures/quotes, and the
/// result of trust policy evaluation.
#[derive(
    Debug, Clone, PartialEq, Eq,
    serde::Serialize, serde::Deserialize,
)]
pub struct AttestationReport {
    pub report_id: String,
    pub schema_version: u32,
    /// What kind of object this report attests to.
    pub subject_type: MeasuredObjectType,
    /// Identifier of the attested object (machine id, snapshot
    /// id, log id, ...).
    pub subject_id: String,
    /// Hex-encoded digest of the current measurement.
    pub current_measurement_ref: String,
    /// Hex-encoded digest of the parent measurement in the
    /// lineage chain.  `None` for the chain root.
    pub parent_measurement_ref: Option<String>,
    /// Hex-encoded digest of the chain root (always the
    /// specification measurement for a complete chain).
    /// May be `None` if the chain has not been walked.
    pub chain_root_ref: Option<String>,
    /// Hex-encoded digest refs of any signed envelopes that
    /// cover this measurement.
    pub signature_refs: Vec<String>,
    /// Summary outcome of the trust policy evaluation that
    /// produced this report.
    pub trust_outcome: TrustOutcome,
    /// Structured reasons from the trust decision.
    pub trust_reasons: Vec<String>,
    /// Input-log root refs relevant to this attestation (e.g.
    /// when attesting a runtime snapshot with replay claims).
    pub input_log_refs: Vec<String>,
}

impl AttestationReport {
    pub fn new(
        report_id: impl Into<String>,
        subject_type: MeasuredObjectType,
        subject_id: impl Into<String>,
        current_measurement_ref: impl Into<String>,
        trust_outcome: TrustOutcome,
    ) -> Self {
        Self {
            report_id: report_id.into(),
            schema_version: TRUST_SCHEMA_VERSION,
            subject_type,
            subject_id: subject_id.into(),
            current_measurement_ref: current_measurement_ref.into(),
            parent_measurement_ref: None,
            chain_root_ref: None,
            signature_refs: Vec::new(),
            trust_outcome,
            trust_reasons: Vec::new(),
            input_log_refs: Vec::new(),
        }
    }

    pub fn with_parent(mut self, digest: impl Into<String>) -> Self {
        self.parent_measurement_ref = Some(digest.into());
        self
    }

    pub fn with_chain_root(mut self, digest: impl Into<String>) -> Self {
        self.chain_root_ref = Some(digest.into());
        self
    }

    pub fn with_signature_ref(mut self, digest: impl Into<String>) -> Self {
        self.signature_refs.push(digest.into());
        self
    }

    pub fn with_reason(mut self, r: impl Into<String>) -> Self {
        self.trust_reasons.push(r.into());
        self
    }

    pub fn with_input_log_ref(mut self, log_ref: impl Into<String>) -> Self {
        self.input_log_refs.push(log_ref.into());
        self
    }

    pub fn is_trusted(&self) -> bool {
        self.trust_outcome.is_allowed()
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_spec_is_trusted() {
        let r = AttestationReport::new(
            "rpt-1",
            MeasuredObjectType::Specification,
            "m0",
            "sha256:aaa",
            TrustOutcome::Allow,
        );
        assert!(r.is_trusted());
        assert_eq!(r.schema_version, TRUST_SCHEMA_VERSION);
        assert!(r.parent_measurement_ref.is_none());
        assert!(r.chain_root_ref.is_none());
    }

    #[test]
    fn report_boot_ready_with_lineage() {
        let r = AttestationReport::new(
            "rpt-2",
            MeasuredObjectType::BootReady,
            "snap-1",
            "sha256:ddd",
            TrustOutcome::Allow,
        )
        .with_parent("sha256:ccc")
        .with_chain_root("sha256:aaa")
        .with_signature_ref("sha256:sig-1");
        assert!(r.parent_measurement_ref.is_some());
        assert!(r.chain_root_ref.is_some());
        assert_eq!(r.signature_refs.len(), 1);
    }

    #[test]
    fn report_deny_is_not_trusted() {
        let r = AttestationReport::new(
            "rpt-3",
            MeasuredObjectType::Manifest,
            "m0",
            "sha256:bbb",
            TrustOutcome::Deny,
        )
        .with_reason("missing required signature");
        assert!(!r.is_trusted());
        assert_eq!(r.trust_reasons.len(), 1);
    }

    #[test]
    fn report_with_input_log_ref() {
        let r = AttestationReport::new(
            "rpt-4",
            MeasuredObjectType::RuntimeSnapshot,
            "snap-2",
            "sha256:eee",
            TrustOutcome::AllowWithWarnings,
        )
        .with_input_log_ref("sha256:logroot");
        assert!(r.is_trusted());
        assert_eq!(r.input_log_refs.len(), 1);
    }

    #[test]
    fn report_json_roundtrip() {
        let r = AttestationReport::new(
            "rpt-5",
            MeasuredObjectType::BootReady,
            "m0",
            "sha256:fff",
            TrustOutcome::Allow,
        )
        .with_parent("sha256:eee")
        .with_chain_root("sha256:aaa");
        let json = r.to_json().unwrap();
        assert!(json.contains("\"boot-ready\""));
        let parsed = AttestationReport::from_json(&json).unwrap();
        assert_eq!(parsed, r);
    }
}
