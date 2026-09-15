//! FC-0031 Phase 3 — FortuneCookie verification bridge.
//!
//! Small bridge crate that answers the load-bearing question:
//!
//! > "Is this FortuneCookie's declared operation grounded in the
//! > security model whose id the token carries?"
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
use security_model_core::{CapabilityId, CompiledModel};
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

/// Errors surfaced by the verification bridge.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum VerifyError {
    /// The declared operation is not in the compiled model.
    #[error("operation not in security model: {0}")]
    UnknownCapability(String),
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
        }
    }
}
