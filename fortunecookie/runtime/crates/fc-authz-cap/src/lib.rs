//! FC-0029 Phase 5 — hash-bound capability derivation + verification.
//!
//! Normative references:
//! * FC-0029 §30 — operation-hash binding.
//! * FC-0029 §32 — policy-version binding.
//! * FC-0029 §33 — scope + use-count taxonomy.
//!
//! # Surface
//! * [`derive_operation_hash`] — canonical-CBOR + SHA-256 over [`Operation`].
//! * [`issue_hash_bound`] / [`issue_from_binding`] — mint a
//!   [`fc_authz_request::CapabilityReference`] with §32/§33 fields populated.
//! * [`verify_binding`] / [`verify_binding_with_scope`] — invocation-time gate.
//! * [`UseTracker`] — atomic stateful use-count enforcement.

use std::sync::atomic::{AtomicU32, Ordering};

use ciborium::Value as CborValue;
use sha2::{Digest, Sha256};
use thiserror::Error;

use fc_authz_request::{
    CapabilityReference, Operation, OperationHash, RequestBinding, Scope, UseCount,
};
use security_model_core::{CompiledModel, ModelId};
use security_model_fc_verify::VerifyError as ModelVerifyError;

/// FC-0029 §30 — canonical-CBOR + SHA-256 over [`Operation`].
pub fn derive_operation_hash(op: &Operation) -> OperationHash {
    let mut entries: Vec<(CborValue, CborValue)> = Vec::with_capacity(4);
    entries.push((
        CborValue::Text("interface".into()),
        CborValue::Text(op.interface.clone()),
    ));
    entries.push((
        CborValue::Text("method".into()),
        CborValue::Text(op.method.clone()),
    ));
    entries.push((
        CborValue::Text("resource".into()),
        match &op.resource {
            Some(r) => CborValue::Text(r.clone()),
            None => CborValue::Null,
        },
    ));
    entries.push((
        CborValue::Text("arguments".into()),
        CborValue::Bytes(op.arguments.clone()),
    ));
    let cbor = CborValue::Map(entries);
    let mut buf = Vec::new();
    ciborium::ser::into_writer(&cbor, &mut buf).expect("ciborium serialize of owned value");
    let mut hasher = Sha256::new();
    hasher.update(&buf);
    OperationHash(hasher.finalize().to_vec())
}

/// Compose a [`RequestBinding`] from an [`Operation`] + `policy_version`.
pub fn binding_for(
    request_id: fc_authz_request::RequestId,
    op: &Operation,
    policy_version: u32,
) -> RequestBinding {
    RequestBinding {
        request_id,
        operation_hash: derive_operation_hash(op),
        policy_version,
    }
}

/// Mint a hash-bound [`CapabilityReference`] from an operation.
pub fn issue_hash_bound(
    op: &Operation,
    cap_id: impl Into<String>,
    policy_version: u32,
    scope: Scope,
    expires_at: Option<i64>,
    use_count: UseCount,
) -> CapabilityReference {
    CapabilityReference {
        id: cap_id.into(),
        operation_hash: derive_operation_hash(op),
        policy_version,
        scope,
        use_count,
        expires_at,
    }
}

/// Mint from a pre-computed [`RequestBinding`].
pub fn issue_from_binding(
    binding: &RequestBinding,
    cap_id: impl Into<String>,
    scope: Scope,
    expires_at: Option<i64>,
    use_count: UseCount,
) -> CapabilityReference {
    CapabilityReference {
        id: cap_id.into(),
        operation_hash: binding.operation_hash.clone(),
        policy_version: binding.policy_version,
        scope,
        use_count,
        expires_at,
    }
}

/// Invocation-time gate. Checks hash, `expires_at`,
/// `Scope::TimeBounded`, `UseCount::Bounded { remaining: 0 }`, and
/// `policy_version` currency. Repository / Session scopes are
/// deferred to [`verify_binding_with_scope`].
pub fn verify_binding(
    capability: &CapabilityReference,
    op: &Operation,
    current_time: i64,
    current_policy_version: u32,
) -> Result<(), CapabilityError> {
    let expected = derive_operation_hash(op);
    if expected != capability.operation_hash {
        return Err(CapabilityError::HashMismatch);
    }
    if let Some(exp) = capability.expires_at {
        if current_time >= exp {
            return Err(CapabilityError::Expired);
        }
    }
    if let Scope::TimeBounded { until } = capability.scope {
        if current_time >= until {
            return Err(CapabilityError::Expired);
        }
    }
    if let UseCount::Bounded { remaining: 0 } = capability.use_count {
        return Err(CapabilityError::Exhausted);
    }
    if current_policy_version < capability.policy_version {
        return Err(CapabilityError::PolicyVersionOutdated {
            capability_at: capability.policy_version,
            runtime_at: current_policy_version,
        });
    }
    Ok(())
}

/// FC-0031 §6 — [`verify_binding`] plus an application-model
/// binding check.
///
/// Composes the FC-0029 hash-bound gate with
/// [`security_model_fc_verify::verify_bound_operation`]: the
/// operation MUST be a capability in `model`'s vocabulary AND
/// `token_model_id` (typically pulled from
/// `Manifest::security_model_id` on the cookie carrying this
/// capability) MUST equal `model.id`.
///
/// Callers that don't require a model binding stay on
/// [`verify_binding`]; callers that do get a single call that
/// fails if either half fails.
///
/// # Errors
///
/// - [`CapabilityError::ModelBinding`] wraps a
///   [`security_model_fc_verify::VerifyError`] (missing id,
///   mismatched id, or ungrounded operation).
/// - Every other variant is the same one [`verify_binding`]
///   returns for the identical failure mode.
pub fn verify_binding_grounded(
    capability: &CapabilityReference,
    op: &Operation,
    current_time: i64,
    current_policy_version: u32,
    model: &CompiledModel,
    token_model_id: Option<ModelId>,
) -> Result<(), CapabilityError> {
    // Check the model binding first — an operation lookup against
    // the wrong model happening to declare a same-named capability
    // must NOT succeed, so the order matters.
    security_model_fc_verify::verify_bound_operation(model, token_model_id, op)
        .map_err(CapabilityError::ModelBinding)?;
    verify_binding(capability, op, current_time, current_policy_version)
}

/// [`verify_binding`] plus repository / session context.
pub fn verify_binding_with_scope(
    capability: &CapabilityReference,
    op: &Operation,
    current_time: i64,
    current_policy_version: u32,
    context: ScopeContext<'_>,
) -> Result<(), CapabilityError> {
    verify_binding(capability, op, current_time, current_policy_version)?;
    match (&capability.scope, context) {
        (Scope::OneShot, _) => Ok(()),
        (Scope::TimeBounded { .. }, _) => Ok(()),
        (Scope::Repository(expected), ScopeContext::Repository(actual)) if expected == actual => {
            Ok(())
        }
        (Scope::Session(expected), ScopeContext::Session(actual)) if expected == actual => Ok(()),
        _ => Err(CapabilityError::ScopeMismatch),
    }
}

/// Invocation-side context for [`verify_binding_with_scope`].
#[derive(Clone, Copy, Debug)]
pub enum ScopeContext<'a> {
    /// No repository / session context.
    None,
    /// Repository-scoped invocation.
    Repository(&'a str),
    /// Session-scoped invocation.
    Session(&'a str),
}

/// Stateful use-count tracker.
pub struct UseTracker {
    capability: CapabilityReference,
    remaining: AtomicU32,
}

impl UseTracker {
    /// Wrap `capability`. Initial remaining is derived from
    /// [`UseCount`] variant.
    pub fn new(capability: CapabilityReference) -> Self {
        let remaining = match capability.use_count {
            UseCount::OneShot => 1,
            UseCount::Bounded { remaining } => remaining,
            UseCount::Unlimited => u32::MAX,
        };
        Self {
            capability,
            remaining: AtomicU32::new(remaining),
        }
    }

    /// Verify + decrement atomically. Unlimited never decrements.
    pub fn use_once(
        &self,
        op: &Operation,
        current_time: i64,
        current_policy_version: u32,
    ) -> Result<(), CapabilityError> {
        verify_binding(&self.capability, op, current_time, current_policy_version)?;
        if matches!(self.capability.use_count, UseCount::Unlimited) {
            return Ok(());
        }
        loop {
            let cur = self.remaining.load(Ordering::Acquire);
            if cur == 0 {
                return Err(CapabilityError::Exhausted);
            }
            if self
                .remaining
                .compare_exchange(cur, cur - 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Ok(());
            }
        }
    }

    /// Remaining count.
    pub fn remaining(&self) -> u32 {
        self.remaining.load(Ordering::Acquire)
    }

    /// Wrapped capability.
    pub fn capability(&self) -> &CapabilityReference {
        &self.capability
    }
}

/// FC-0029 §30 / §32 / §33 verification failures.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CapabilityError {
    /// Operation hashes differently to the binding.
    #[error("operation hash does not match capability binding")]
    HashMismatch,
    /// Scope does not accept invocation context.
    #[error("invocation scope does not match capability scope")]
    ScopeMismatch,
    /// `expires_at` or `Scope::TimeBounded.until` deadline passed.
    #[error("capability expired")]
    Expired,
    /// Use-count exhausted.
    #[error("capability use count exhausted")]
    Exhausted,
    /// Capability was minted against a newer policy version.
    #[error(
        "capability policy version {capability_at} is ahead of runtime policy version {runtime_at}"
    )]
    PolicyVersionOutdated {
        /// Version recorded on the capability.
        capability_at: u32,
        /// Version the runtime is currently loading.
        runtime_at: u32,
    },
    /// FC-0031 §6 — the token's model binding was rejected before
    /// the hash-bound check ran. Wraps the underlying
    /// [`security_model_fc_verify::VerifyError`] so callers can
    /// distinguish "missing model id", "wrong model", and
    /// "operation not in this model" without re-parsing the
    /// diagnostic string.
    #[error("model binding rejected: {0}")]
    ModelBinding(#[source] ModelVerifyError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_authz_request::{RequestId, Scope, UseCount};

    fn sample_op() -> Operation {
        Operation {
            interface: "wasi:filesystem/types@0.2.3".into(),
            method: "read".into(),
            resource: Some("/etc/config".into()),
            arguments: vec![1, 2, 3, 4],
        }
    }

    fn other_op() -> Operation {
        Operation {
            interface: "wasi:filesystem/types@0.2.3".into(),
            method: "read".into(),
            resource: Some("/etc/config".into()),
            arguments: vec![5, 6, 7, 8],
        }
    }

    #[test]
    fn derive_operation_hash_is_deterministic() {
        let op = sample_op();
        assert_eq!(derive_operation_hash(&op), derive_operation_hash(&op));
        assert_eq!(derive_operation_hash(&op).0.len(), 32);
    }

    #[test]
    fn distinct_operations_yield_distinct_hashes() {
        assert_ne!(
            derive_operation_hash(&sample_op()),
            derive_operation_hash(&other_op())
        );
    }

    #[test]
    fn distinct_interfaces_yield_distinct_hashes() {
        let mut op = sample_op();
        op.interface = "wasi:sockets/types@0.2.3".into();
        assert_ne!(derive_operation_hash(&sample_op()), derive_operation_hash(&op));
    }

    #[test]
    fn distinct_methods_yield_distinct_hashes() {
        let mut op = sample_op();
        op.method = "write".into();
        assert_ne!(derive_operation_hash(&sample_op()), derive_operation_hash(&op));
    }

    #[test]
    fn resource_none_vs_some_yields_distinct_hashes() {
        let op1 = sample_op();
        let mut op2 = op1.clone();
        op2.resource = None;
        assert_ne!(derive_operation_hash(&op1), derive_operation_hash(&op2));
    }

    #[test]
    fn issue_hash_bound_populates_all_fields() {
        let op = sample_op();
        let cap = issue_hash_bound(
            &op,
            "cap-1",
            42,
            Scope::Repository("acme/widgets".into()),
            Some(1_700_000_000),
            UseCount::Bounded { remaining: 3 },
        );
        assert_eq!(cap.id, "cap-1");
        assert_eq!(cap.operation_hash, derive_operation_hash(&op));
        assert_eq!(cap.policy_version, 42);
        assert!(matches!(cap.scope, Scope::Repository(ref s) if s == "acme/widgets"));
        assert_eq!(cap.expires_at, Some(1_700_000_000));
        assert!(matches!(cap.use_count, UseCount::Bounded { remaining: 3 }));
    }

    #[test]
    fn binding_for_wraps_operation_hash() {
        let op = sample_op();
        let b = binding_for(RequestId::new("FC-42"), &op, 7);
        assert_eq!(b.request_id, RequestId::new("FC-42"));
        assert_eq!(b.operation_hash, derive_operation_hash(&op));
        assert_eq!(b.policy_version, 7);
    }

    #[test]
    fn issue_from_binding_reuses_binding_fields() {
        let op = sample_op();
        let b = binding_for(RequestId::new("FC-5"), &op, 7);
        let cap = issue_from_binding(&b, "cap-b", Scope::OneShot, None, UseCount::OneShot);
        assert_eq!(cap.operation_hash, b.operation_hash);
        assert_eq!(cap.policy_version, 7);
    }

    #[test]
    fn verify_binding_accepts_matching_op() {
        let op = sample_op();
        let cap = issue_hash_bound(&op, "c", 1, Scope::OneShot, None, UseCount::OneShot);
        assert!(verify_binding(&cap, &op, 100, 1).is_ok());
    }

    #[test]
    fn verify_binding_rejects_mutated_op() {
        let op = sample_op();
        let cap = issue_hash_bound(&op, "c", 1, Scope::OneShot, None, UseCount::OneShot);
        assert_eq!(
            verify_binding(&cap, &other_op(), 100, 1).unwrap_err(),
            CapabilityError::HashMismatch
        );
    }

    #[test]
    fn verify_binding_rejects_after_expires_at() {
        let op = sample_op();
        let cap = issue_hash_bound(&op, "c", 1, Scope::OneShot, Some(1000), UseCount::OneShot);
        assert!(verify_binding(&cap, &op, 999, 1).is_ok());
        assert_eq!(
            verify_binding(&cap, &op, 1000, 1).unwrap_err(),
            CapabilityError::Expired
        );
    }

    #[test]
    fn verify_binding_rejects_after_time_bounded_scope() {
        let op = sample_op();
        let cap = issue_hash_bound(
            &op,
            "c",
            1,
            Scope::TimeBounded { until: 500 },
            None,
            UseCount::OneShot,
        );
        assert_eq!(
            verify_binding(&cap, &op, 500, 1).unwrap_err(),
            CapabilityError::Expired
        );
    }

    #[test]
    fn verify_binding_rejects_bounded_zero() {
        let op = sample_op();
        let cap = issue_hash_bound(
            &op,
            "c",
            1,
            Scope::OneShot,
            None,
            UseCount::Bounded { remaining: 0 },
        );
        assert_eq!(
            verify_binding(&cap, &op, 100, 1).unwrap_err(),
            CapabilityError::Exhausted
        );
    }

    #[test]
    fn verify_binding_rejects_outdated_policy() {
        let op = sample_op();
        let cap = issue_hash_bound(&op, "c", 5, Scope::OneShot, None, UseCount::OneShot);
        assert!(matches!(
            verify_binding(&cap, &op, 100, 4).unwrap_err(),
            CapabilityError::PolicyVersionOutdated {
                capability_at: 5,
                runtime_at: 4
            }
        ));
    }

    #[test]
    fn verify_binding_with_scope_accepts_matching_repo() {
        let op = sample_op();
        let cap = issue_hash_bound(
            &op,
            "c",
            1,
            Scope::Repository("acme".into()),
            None,
            UseCount::OneShot,
        );
        assert!(
            verify_binding_with_scope(&cap, &op, 100, 1, ScopeContext::Repository("acme")).is_ok()
        );
    }

    #[test]
    fn verify_binding_with_scope_rejects_mismatched_repo() {
        let op = sample_op();
        let cap = issue_hash_bound(
            &op,
            "c",
            1,
            Scope::Repository("acme".into()),
            None,
            UseCount::OneShot,
        );
        assert_eq!(
            verify_binding_with_scope(&cap, &op, 100, 1, ScopeContext::Repository("other"))
                .unwrap_err(),
            CapabilityError::ScopeMismatch
        );
    }

    #[test]
    fn use_tracker_one_shot_decrements_and_rejects_replay() {
        let op = sample_op();
        let cap = issue_hash_bound(&op, "c", 1, Scope::OneShot, None, UseCount::OneShot);
        let tracker = UseTracker::new(cap);
        assert_eq!(tracker.remaining(), 1);
        tracker.use_once(&op, 100, 1).unwrap();
        assert_eq!(tracker.remaining(), 0);
        assert_eq!(
            tracker.use_once(&op, 100, 1).unwrap_err(),
            CapabilityError::Exhausted
        );
    }

    #[test]
    fn use_tracker_bounded_decrements_across_calls() {
        let op = sample_op();
        let cap = issue_hash_bound(
            &op,
            "c",
            1,
            Scope::OneShot,
            None,
            UseCount::Bounded { remaining: 3 },
        );
        let tracker = UseTracker::new(cap);
        for expected in [2, 1, 0] {
            tracker.use_once(&op, 100, 1).unwrap();
            assert_eq!(tracker.remaining(), expected);
        }
        assert_eq!(
            tracker.use_once(&op, 100, 1).unwrap_err(),
            CapabilityError::Exhausted
        );
    }

    #[test]
    fn use_tracker_unlimited_never_exhausts() {
        let op = sample_op();
        let cap = issue_hash_bound(&op, "c", 1, Scope::OneShot, None, UseCount::Unlimited);
        let tracker = UseTracker::new(cap);
        for _ in 0..1000 {
            tracker.use_once(&op, 100, 1).unwrap();
        }
        assert_eq!(tracker.remaining(), u32::MAX);
    }

    #[test]
    fn capability_reference_round_trips_new_fields_via_serde() {
        let op = sample_op();
        let cap = issue_hash_bound(
            &op,
            "c",
            42,
            Scope::Session("session-abc".into()),
            Some(1_800_000_000),
            UseCount::Bounded { remaining: 2 },
        );
        let bytes = serde_json::to_vec(&cap).unwrap();
        let restored: CapabilityReference = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored, cap);
    }

    #[test]
    fn capability_reference_defaults_are_backward_compatible() {
        // MVP-era snapshots (id + operation_hash only) still deserialise.
        let old_wire = r#"{"id":"legacy","operation_hash":[1,2,3]}"#;
        let cap: CapabilityReference = serde_json::from_str(old_wire).unwrap();
        assert_eq!(cap.id, "legacy");
        assert_eq!(cap.policy_version, 0);
        assert!(matches!(cap.scope, Scope::OneShot));
        assert!(matches!(cap.use_count, UseCount::OneShot));
        assert_eq!(cap.expires_at, None);
    }

    // ── FC-0031 §6 verify_binding_grounded ────────────────────

    fn model_with_ops(ops: &[&str]) -> CompiledModel {
        use security_model_core::{compile, CapabilityDef, ModelSource, SecurityModel};
        let capabilities = ops
            .iter()
            .map(|op| CapabilityDef {
                operation: (*op).into(),
                resource_parameter: None,
            })
            .collect();
        let src = ModelSource {
            model: SecurityModel {
                namespace: "test:ns".into(),
                version: "1.0.0".into(),
                principals: Vec::new(),
                attributes: Vec::new(),
                relationships: Vec::new(),
                resources: Vec::new(),
                capabilities,
            },
        };
        compile(&src).expect("compile")
    }

    /// Build an operation and matching CapabilityReference under the
    /// canonical `namespace:package/interface.method@version` key
    /// the sample uses in the grounded tests below. The Operation's
    /// `interface` field carries `namespace:package/interface[@version]`
    /// per FC-0031 §4; `security_model_fc_verify::operation_key`
    /// splits at `@` and inserts `.method` before the version to
    /// produce the model-vocabulary key.
    fn grounded_fixture() -> (Operation, CapabilityReference, CompiledModel) {
        let model = model_with_ops(&["wasi:filesystem/types.read@0.2.3"]);
        let op = Operation {
            interface: "wasi:filesystem/types@0.2.3".into(),
            method: "read".into(),
            resource: None,
            arguments: Vec::new(),
        };
        assert!(
            model.capability_id("wasi:filesystem/types.read@0.2.3").is_some(),
            "fixture assumes this capability is in the model"
        );
        let cap = issue_hash_bound(&op, "c", 1, Scope::OneShot, None, UseCount::OneShot);
        (op, cap, model)
    }

    #[test]
    fn verify_binding_grounded_accepts_matching_model_and_op() {
        let (op, cap, model) = grounded_fixture();
        verify_binding_grounded(&cap, &op, 100, 1, &model, Some(model.id))
            .expect("both checks pass");
    }

    #[test]
    fn verify_binding_grounded_rejects_missing_token_model_id() {
        let (op, cap, model) = grounded_fixture();
        let err = verify_binding_grounded(&cap, &op, 100, 1, &model, None).unwrap_err();
        assert!(matches!(
            err,
            CapabilityError::ModelBinding(ModelVerifyError::MissingModelId)
        ));
    }

    #[test]
    fn verify_binding_grounded_rejects_wrong_model_id() {
        let (op, cap, model) = grounded_fixture();
        let wrong = ModelId([0xff; security_model_core::MODEL_ID_LEN]);
        let err = verify_binding_grounded(&cap, &op, 100, 1, &model, Some(wrong)).unwrap_err();
        assert!(matches!(
            err,
            CapabilityError::ModelBinding(ModelVerifyError::ModelIdMismatch { .. })
        ));
    }

    #[test]
    fn verify_binding_grounded_rejects_operation_not_in_model() {
        // Model declares only "read"; asking for "write" must be
        // rejected as UnknownCapability, and — critically — the
        // rejection must happen at the model layer, NOT via
        // HashMismatch, so operators get a clean "not in model"
        // signal.
        let model = model_with_ops(&["wasi:filesystem/types.read@0.2.3"]);
        let op = Operation {
            interface: "wasi:filesystem/types@0.2.3".into(),
            method: "write".into(),
            resource: None,
            arguments: Vec::new(),
        };
        let cap = issue_hash_bound(&op, "c", 1, Scope::OneShot, None, UseCount::OneShot);
        let err = verify_binding_grounded(&cap, &op, 100, 1, &model, Some(model.id))
            .unwrap_err();
        assert!(matches!(
            err,
            CapabilityError::ModelBinding(ModelVerifyError::UnknownCapability(_))
        ));
    }

    #[test]
    fn verify_binding_grounded_still_enforces_hash_bound_check() {
        // With the model binding satisfied, a mutated op that hashes
        // differently must still be caught by the hash-bound step —
        // the composed helper doesn't relax any of the FC-0029
        // guarantees.
        let (op, cap, model) = grounded_fixture();
        // Mutate ONLY the arguments (which participate in
        // operation_hash but not in the model-vocabulary lookup).
        let mut mutated = op.clone();
        mutated.arguments = vec![1, 2, 3];
        let err = verify_binding_grounded(&cap, &mutated, 100, 1, &model, Some(model.id))
            .unwrap_err();
        assert_eq!(err, CapabilityError::HashMismatch);
    }
}
