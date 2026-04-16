//! Attestation report construction + lineage chain walking —
//! Phase 3 of the Trust / Integrity / Attestation Component.
//!
//! Provides [`ReportBuilder`] for composing attestation reports
//! from measurements + policy decisions, and [`ChainWalker`] for
//! verifying lineage continuity across stored measurement records.

use std::collections::HashMap;

use super::attestation::AttestationReport;
use super::measurement::MeasurementRecord;
use super::policy::TrustDecision;
use super::types::{MeasuredObjectType, TrustOutcome};

// ----------------------------------------------------------------
// ReportBuilder
// ----------------------------------------------------------------

/// Builds an [`AttestationReport`] from a current measurement,
/// optional parent chain, and trust decision.
pub struct ReportBuilder {
    next_id: u64,
}

impl ReportBuilder {
    pub fn new() -> Self {
        Self { next_id: 0 }
    }

    /// Build a report for a single lifecycle measurement.
    ///
    /// `chain_root` should be the digest of the specification
    /// measurement at the head of the chain.  Pass `None` when
    /// the current measurement IS the chain root.
    pub fn build(
        &mut self,
        measurement: &MeasurementRecord,
        decision: &TrustDecision,
        chain_root: Option<&str>,
    ) -> AttestationReport {
        self.next_id += 1;
        let report_id = format!(
            "rpt-{}-{:04}",
            measurement.object_type, self.next_id,
        );
        let mut report = AttestationReport::new(
            report_id,
            measurement.object_type,
            &measurement.object_id,
            &measurement.digest,
            decision.outcome,
        );

        if let Some(parent) = &measurement.parent_digest_ref {
            report = report.with_parent(parent);
        }
        if let Some(root) = chain_root {
            report = report.with_chain_root(root);
        } else if measurement.is_chain_root() {
            report = report.with_chain_root(&measurement.digest);
        }

        for reason in &decision.reasons {
            report = report.with_reason(reason);
        }
        if let Some(log_ref) = &measurement.input_log_root_ref {
            report = report.with_input_log_ref(log_ref);
        }

        report
    }

    /// Build reports for an entire measurement chain (ordered root
    /// to tip) and a single trust decision that applies to the
    /// whole chain.  Returns one report per measurement.
    pub fn build_chain(
        &mut self,
        chain: &[MeasurementRecord],
        decision: &TrustDecision,
    ) -> Vec<AttestationReport> {
        if chain.is_empty() {
            return Vec::new();
        }
        let chain_root = &chain[0].digest;
        chain
            .iter()
            .map(|m| {
                let root = if m.is_chain_root() {
                    None
                } else {
                    Some(chain_root.as_str())
                };
                self.build(m, decision, root)
            })
            .collect()
    }
}

impl Default for ReportBuilder {
    fn default() -> Self {
        Self::new()
    }
}

// ----------------------------------------------------------------
// ChainWalker
// ----------------------------------------------------------------

/// Verifies lineage continuity across a set of stored measurement
/// records.
///
/// Callers register known measurements, then ask the walker to
/// verify the chain from a given tip back to the root.
pub struct ChainWalker {
    records: HashMap<String, MeasurementRecord>,
}

/// Result of a chain walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainWalkResult {
    /// Ordered chain from root to tip (inclusive).
    pub chain: Vec<MeasurementRecord>,
    /// Whether the chain is complete (reached a root with no
    /// parent).  `false` means a dangling parent ref was
    /// encountered.
    pub complete: bool,
    /// If `complete` is false, the missing parent digest ref.
    pub missing_parent: Option<String>,
}

impl ChainWalker {
    pub fn new() -> Self {
        Self {
            records: HashMap::new(),
        }
    }

    /// Register a measurement record.  Keyed by digest.
    pub fn add(&mut self, record: MeasurementRecord) {
        self.records.insert(record.digest.clone(), record);
    }

    /// Walk the chain backwards from `tip_digest` to the root,
    /// then reverse so the result is root-first.
    pub fn walk(&self, tip_digest: &str) -> ChainWalkResult {
        let mut chain = Vec::new();
        let mut current = tip_digest.to_string();
        let mut complete = false;
        let mut missing_parent = None;

        loop {
            let Some(record) = self.records.get(&current) else {
                missing_parent = Some(current);
                break;
            };
            chain.push(record.clone());
            if record.is_chain_root() {
                complete = true;
                break;
            }
            match &record.parent_digest_ref {
                Some(parent) => current = parent.clone(),
                None => {
                    complete = true;
                    break;
                }
            }
        }
        chain.reverse();
        ChainWalkResult {
            chain,
            complete,
            missing_parent,
        }
    }

    /// Convenience: walk and check that the chain is complete AND
    /// the root is a Specification measurement.
    pub fn verify_full_lineage(
        &self,
        tip_digest: &str,
    ) -> Result<ChainWalkResult, String> {
        let result = self.walk(tip_digest);
        if !result.complete {
            return Err(format!(
                "incomplete chain: missing parent {}",
                result.missing_parent.as_deref().unwrap_or("unknown"),
            ));
        }
        if let Some(root) = result.chain.first() {
            if root.object_type != MeasuredObjectType::Specification {
                return Err(format!(
                    "chain root is {} not specification",
                    root.object_type,
                ));
            }
        }
        Ok(result)
    }
}

impl Default for ChainWalker {
    fn default() -> Self {
        Self::new()
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::canonicalize::measure_json;
    use crate::trust::policy::TrustDecision;
    use crate::trust::types::TrustOutcome;

    fn make_chain() -> (MeasurementRecord, MeasurementRecord, MeasurementRecord) {
        let spec = measure_json(
            MeasuredObjectType::Specification,
            "m0",
            &serde_json::json!({"machine_id": "m0"}),
            None,
        )
        .unwrap();
        let manifest = measure_json(
            MeasuredObjectType::Manifest,
            "m0",
            &serde_json::json!({"machine_id": "m0", "v": 1}),
            Some(&spec.digest),
        )
        .unwrap();
        let plan = measure_json(
            MeasuredObjectType::AssemblyPlan,
            "m0",
            &serde_json::json!({"machine_id": "m0", "devices": []}),
            Some(&manifest.digest),
        )
        .unwrap();
        (spec, manifest, plan)
    }

    // ---- ReportBuilder ----

    #[test]
    fn build_single_report_for_chain_root() {
        let mut builder = ReportBuilder::new();
        let spec = make_chain().0;
        let decision = TrustDecision::allow();
        let report = builder.build(&spec, &decision, None);
        assert!(report.is_trusted());
        assert_eq!(report.subject_type, MeasuredObjectType::Specification);
        assert_eq!(
            report.chain_root_ref.as_deref(),
            Some(spec.digest.as_str()),
        );
        assert!(report.parent_measurement_ref.is_none());
    }

    #[test]
    fn build_single_report_for_child() {
        let mut builder = ReportBuilder::new();
        let (spec, manifest, _) = make_chain();
        let decision = TrustDecision::allow();
        let report =
            builder.build(&manifest, &decision, Some(&spec.digest));
        assert_eq!(
            report.parent_measurement_ref.as_deref(),
            Some(spec.digest.as_str()),
        );
        assert_eq!(
            report.chain_root_ref.as_deref(),
            Some(spec.digest.as_str()),
        );
    }

    #[test]
    fn build_chain_produces_one_report_per_measurement() {
        let mut builder = ReportBuilder::new();
        let (spec, manifest, plan) = make_chain();
        let decision = TrustDecision::allow();
        let reports =
            builder.build_chain(&[spec, manifest, plan], &decision);
        assert_eq!(reports.len(), 3);
        assert_eq!(
            reports[0].subject_type,
            MeasuredObjectType::Specification,
        );
        assert_eq!(
            reports[1].subject_type,
            MeasuredObjectType::Manifest,
        );
        assert_eq!(
            reports[2].subject_type,
            MeasuredObjectType::AssemblyPlan,
        );
    }

    #[test]
    fn build_report_carries_deny_reasons() {
        let mut builder = ReportBuilder::new();
        let spec = make_chain().0;
        let decision = TrustDecision::deny("bad chain");
        let report = builder.build(&spec, &decision, None);
        assert!(!report.is_trusted());
        assert_eq!(report.trust_outcome, TrustOutcome::Deny);
        assert_eq!(report.trust_reasons, vec!["bad chain"]);
    }

    #[test]
    fn build_report_carries_input_log_ref() {
        let mut builder = ReportBuilder::new();
        let mut m = make_chain().0;
        m.input_log_root_ref = Some("sha256:logroot".into());
        let decision = TrustDecision::allow();
        let report = builder.build(&m, &decision, None);
        assert_eq!(report.input_log_refs, vec!["sha256:logroot"]);
    }

    #[test]
    fn report_ids_are_unique() {
        let mut builder = ReportBuilder::new();
        let spec = make_chain().0;
        let decision = TrustDecision::allow();
        let r1 = builder.build(&spec, &decision, None);
        let r2 = builder.build(&spec, &decision, None);
        assert_ne!(r1.report_id, r2.report_id);
    }

    // ---- ChainWalker ----

    #[test]
    fn walk_complete_chain() {
        let (spec, manifest, plan) = make_chain();
        let mut walker = ChainWalker::new();
        walker.add(spec.clone());
        walker.add(manifest.clone());
        walker.add(plan.clone());

        let result = walker.walk(&plan.digest);
        assert!(result.complete);
        assert_eq!(result.chain.len(), 3);
        assert_eq!(result.chain[0].digest, spec.digest);
        assert_eq!(result.chain[2].digest, plan.digest);
        assert!(result.missing_parent.is_none());
    }

    #[test]
    fn walk_incomplete_chain() {
        let (_, manifest, plan) = make_chain();
        let mut walker = ChainWalker::new();
        // spec is missing
        walker.add(manifest);
        walker.add(plan.clone());

        let result = walker.walk(&plan.digest);
        assert!(!result.complete);
        assert!(result.missing_parent.is_some());
    }

    #[test]
    fn verify_full_lineage_ok() {
        let (spec, manifest, plan) = make_chain();
        let mut walker = ChainWalker::new();
        walker.add(spec);
        walker.add(manifest);
        walker.add(plan.clone());

        let result = walker.verify_full_lineage(&plan.digest);
        assert!(result.is_ok());
        let chain = result.unwrap();
        assert!(chain.complete);
        assert_eq!(chain.chain.len(), 3);
    }

    #[test]
    fn verify_full_lineage_missing_spec() {
        let (_, manifest, plan) = make_chain();
        let mut walker = ChainWalker::new();
        walker.add(manifest);
        walker.add(plan.clone());

        let result = walker.verify_full_lineage(&plan.digest);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("incomplete"));
    }

    #[test]
    fn verify_full_lineage_wrong_root_type() {
        let manifest = measure_json(
            MeasuredObjectType::Manifest,
            "m0",
            &serde_json::json!({"x": 1}),
            None, // root but wrong type
        )
        .unwrap();
        let mut walker = ChainWalker::new();
        walker.add(manifest.clone());

        let result = walker.verify_full_lineage(&manifest.digest);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not specification"));
    }

    #[test]
    fn walk_single_root() {
        let spec = make_chain().0;
        let mut walker = ChainWalker::new();
        walker.add(spec.clone());

        let result = walker.walk(&spec.digest);
        assert!(result.complete);
        assert_eq!(result.chain.len(), 1);
    }

    #[test]
    fn walk_unknown_tip() {
        let walker = ChainWalker::new();
        let result = walker.walk("sha256:nonexistent");
        assert!(!result.complete);
        assert_eq!(
            result.missing_parent.as_deref(),
            Some("sha256:nonexistent"),
        );
    }
}
