//! FC-0031 Phase 3 — FortuneCookie verification bridge.
//!
//! Small bridge crate that answers the two load-bearing questions:
//!
//! > 1. "Is this FortuneCookie bound to the security model I am
//! >    holding?" — [`verify_model_binding`]
//! > 2. "Is the FortuneCookie's declared operation grounded in that
//! >    model?" — [`verify_operation`]
//! >
//! > Composed by [`verify_bound_operation`] for the common case
//! > where both need to hold.
//!
//! Kept as its own crate so [`security_model_core`] stays free of
//! FortuneCookie type dependencies, and [`fc_authz_request`] stays
//! free of security-model dependencies.
//!
//! # Non-goals
//!
//! - No token parsing. Callers hand in a
//!   [`fc_authz_request::Operation`] (or the individual `interface`
//!   + `method` strings) — verifying that a specific
//!   FortuneCookie's envelope carries these values is the caller's
//!   job.
//! - No signature verification. That's `fc-verify`.
//! - No policy evaluation. The security model describes the
//!   vocabulary; issuance rules run elsewhere.

#![deny(missing_docs)]

use fc_authz_request::Operation;
use security_model_core::{CapabilityId, CompiledModel, ModelId};
use thiserror::Error;

/// The FortuneCookie operation vocabulary depends on the security
/// model's WIT-canonical operation name (`interface.method@version`).
/// This helper turns the `Operation` shape's flat `interface` +
/// `method` fields into that combined name so a caller can lookup
/// against a [`CompiledModel`].
///
/// Format: `{operation.interface}.{operation.method}`. The
/// `interface` component is expected to already carry the
/// `namespace:package/interface@version` prefix — the same shape
/// [`security_model_wit::extract_from_world`] produces.
pub fn operation_key(op: &Operation) -> String {
    // Insert the '.' between the interface qualifier and the method
    // BEFORE any `@version` suffix. FC-0031 §4 canonical form is
    // `namespace:package/interface.method@version` — so the '.' goes
    // between `interface` and `method`, and the whole thing appears
    // as one string. We handle both the `iface@ver` and bare `iface`
    // shapes callers may hand in.
    match op.interface.rfind('@') {
        Some(at) => {
            let (iface, ver) = op.interface.split_at(at);
            format!("{}.{}{}", iface, op.method, ver)
        }
        None => format!("{}.{}", op.interface, op.method),
    }
}

/// FC-0031 §6 verification — check that `operation` names a
/// capability the model grants. Returns the model's stable
/// [`CapabilityId`] on success.
///
/// # Errors
///
/// - [`VerifyError::UnknownCapability`] when the operation isn't
///   in the model's capability vocabulary.
pub fn verify_operation(
    model: &CompiledModel,
    operation: &Operation,
) -> Result<CapabilityId, VerifyError> {
    let key = operation_key(operation);
    model
        .capability_id(&key)
        .copied()
        .ok_or(VerifyError::UnknownCapability(key))
}

/// FC-0031 §6 — check that the FortuneCookie is bound to the same
/// compiled security model the verifier holds. `token_model_id` is
/// the id declared inside the cookie's manifest
/// (`fc_manifest::Manifest::security_model_id`, surfaced by
/// [`fc_verify::Verification::security_model_id`] in the standard
/// FortuneCookie verifier); `model` is the compiled model the
/// application actually uses.
///
/// Callers who don't require a model binding on their tokens can
/// skip this and reach for [`verify_operation`] directly. Callers
/// who do require the binding SHOULD call this before
/// [`verify_operation`] — an operation lookup against the "wrong"
/// model would still succeed if that model happened to declare a
/// capability with the same name, so validating the binding first
/// is what makes the operation lookup semantically meaningful.
///
/// # Errors
///
/// - [`VerifyError::MissingModelId`] when the token carried no
///   `security_model_id`.
/// - [`VerifyError::ModelIdMismatch`] when the ids are both set but
///   differ.
pub fn verify_model_binding(
    model: &CompiledModel,
    token_model_id: Option<ModelId>,
) -> Result<(), VerifyError> {
    match token_model_id {
        Some(id) if id == model.id => Ok(()),
        Some(id) => Err(VerifyError::ModelIdMismatch {
            expected: model.id.to_string(),
            actual: id.to_string(),
        }),
        None => Err(VerifyError::MissingModelId),
    }
}

/// FC-0031 §6 — compose [`verify_model_binding`] and
/// [`verify_operation`] into the single check most callers actually
/// want: "the token is bound to this model AND its operation is
/// grounded in the model's vocabulary."
///
/// Returns the [`CapabilityId`] the model grants for the operation
/// on success. Bindings are checked first so an
/// [`VerifyError::UnknownCapability`] cannot leak from an unrelated
/// model.
///
/// # Errors
///
/// See [`verify_model_binding`] and [`verify_operation`].
pub fn verify_bound_operation(
    model: &CompiledModel,
    token_model_id: Option<ModelId>,
    operation: &Operation,
) -> Result<CapabilityId, VerifyError> {
    verify_model_binding(model, token_model_id)?;
    verify_operation(model, operation)
}

/// Errors surfaced by the verification bridge.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum VerifyError {
    /// The declared operation is not in the compiled model.
    #[error("operation not in security model: {0}")]
    UnknownCapability(String),

    /// The token declared no `security_model_id` — a caller that
    /// requires a model binding cannot proceed. Distinct from
    /// `ModelIdMismatch`, which fires when the id is set but wrong,
    /// so operators can distinguish "pre-FC-0031 cookie" from "wrong
    /// model."
    #[error("token carries no security_model_id (pre-FC-0031 cookie?)")]
    MissingModelId,

    /// The token declared a `security_model_id` that does not
    /// match the compiled model this verifier is checking against.
    #[error("token security_model_id {actual} does not match model {expected}")]
    ModelIdMismatch {
        /// The compiled model's id (hex).
        expected: String,
        /// The token's declared id (hex).
        actual: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use security_model_core::{
        compile, CapabilityDef, ModelSource, SecurityModel,
    };

    fn model_with_ops(ops: &[&str]) -> CompiledModel {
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

    fn op(interface: &str, method: &str) -> Operation {
        Operation {
            interface: interface.into(),
            method: method.into(),
            resource: None,
            arguments: Vec::new(),
        }
    }

    #[test]
    fn operation_key_inserts_dot_before_at_version() {
        // interface `tegmentum:git/repository@1.0.0` + method
        // `write` should become `tegmentum:git/repository.write@1.0.0`.
        let k = operation_key(&op("tegmentum:git/repository@1.0.0", "write"));
        assert_eq!(k, "tegmentum:git/repository.write@1.0.0");
    }

    #[test]
    fn operation_key_handles_unversioned_interface() {
        let k = operation_key(&op("tegmentum:git/repository", "write"));
        assert_eq!(k, "tegmentum:git/repository.write");
    }

    #[test]
    fn verify_operation_returns_capability_id_when_grounded() {
        let model = model_with_ops(&["tegmentum:git/repository.write@1.0.0"]);
        let id = verify_operation(&model, &op("tegmentum:git/repository@1.0.0", "write"))
            .expect("grounded");
        // The id should be the same one the compiled model exposes
        // through the direct lookup.
        assert_eq!(
            Some(&id),
            model.capability_id("tegmentum:git/repository.write@1.0.0")
        );
    }

    #[test]
    fn verify_operation_rejects_ungrounded_operation() {
        let model = model_with_ops(&["tegmentum:git/repository.read@1.0.0"]);
        let err =
            verify_operation(&model, &op("tegmentum:git/repository@1.0.0", "write"))
                .expect_err("ungrounded");
        match err {
            VerifyError::UnknownCapability(k) => {
                assert_eq!(k, "tegmentum:git/repository.write@1.0.0");
            }
            other => panic!("expected UnknownCapability, got {other:?}"),
        }
    }

    // ── FC-0031 §6 — model binding checks ────────────────────────

    #[test]
    fn verify_model_binding_ok_when_ids_match() {
        let model = model_with_ops(&["a:b/c.d@1"]);
        verify_model_binding(&model, Some(model.id)).expect("ids equal");
    }

    #[test]
    fn verify_model_binding_rejects_missing_id() {
        let model = model_with_ops(&["a:b/c.d@1"]);
        assert_eq!(
            verify_model_binding(&model, None),
            Err(VerifyError::MissingModelId)
        );
    }

    #[test]
    fn verify_model_binding_rejects_mismatched_id() {
        let model = model_with_ops(&["a:b/c.d@1"]);
        // A ModelId literal that is definitively not `model.id` —
        // 0xff repeated is astronomically unlikely to collide with
        // the SHA-256 of any real model.
        let other = ModelId([0xff; security_model_core::MODEL_ID_LEN]);
        let err = verify_model_binding(&model, Some(other)).expect_err("mismatch");
        assert!(matches!(err, VerifyError::ModelIdMismatch { .. }));
    }

    #[test]
    fn verify_bound_operation_composes_both_checks() {
        // Happy path: correct id AND grounded operation → returns
        // the same CapabilityId `verify_operation` alone would.
        let model = model_with_ops(&["tegmentum:git/repository.read@1.0.0"]);
        let id = verify_bound_operation(
            &model,
            Some(model.id),
            &op("tegmentum:git/repository@1.0.0", "read"),
        )
        .expect("bound + grounded");
        assert_eq!(
            Some(&id),
            model.capability_id("tegmentum:git/repository.read@1.0.0")
        );
    }

    #[test]
    fn verify_bound_operation_fails_on_binding_before_operation() {
        // Model has a *matching operation name* on paper — but a
        // caller who mixes up which model they hold must NOT
        // succeed because the operation happens to exist in the
        // wrong model. The binding check must fire first.
        let model = model_with_ops(&["tegmentum:git/repository.read@1.0.0"]);
        let wrong_id = ModelId([0x01; security_model_core::MODEL_ID_LEN]);
        let err = verify_bound_operation(
            &model,
            Some(wrong_id),
            &op("tegmentum:git/repository@1.0.0", "read"),
        )
        .expect_err("wrong-model must beat operation lookup");
        assert!(matches!(err, VerifyError::ModelIdMismatch { .. }));
    }

    #[test]
    fn verify_bound_operation_fails_on_operation_when_binding_ok() {
        let model = model_with_ops(&["tegmentum:git/repository.read@1.0.0"]);
        let err = verify_bound_operation(
            &model,
            Some(model.id),
            &op("tegmentum:git/repository@1.0.0", "delete"),
        )
        .expect_err("bound but ungrounded");
        assert!(matches!(err, VerifyError::UnknownCapability(_)));
    }
}
