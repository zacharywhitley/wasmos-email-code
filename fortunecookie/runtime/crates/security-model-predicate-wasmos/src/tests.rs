//! Registry-level tests.
//!
//! The marshalling logic is exhaustively covered in `marshal.rs`.
//! The tests here exercise the pre-flight checks (content-hash
//! verification, signature policy) using a **stub Runtime** that
//! rejects any attempt to actually compile a component. A follow-
//! on slice adds real end-to-end tests against
//! `wasmos-runtime-wasmtime-v48` with a checked-in wasm predicate
//! fixture.

#![cfg(test)]

use std::sync::Arc;

use async_trait::async_trait;
use wasmos_runtime_api::{
    CompileOptions, CompiledComponent, CompiledModule, ComponentSource, ExecutionContext, Instance,
    ModuleInstance, Runtime, RuntimeApiVersion, RuntimeCapabilities, RuntimeChannel, RuntimeError,
    RuntimeMetadata, RuntimeResult,
};

use security_model_core::{
    PredicateContentHash, PredicateSignature, PredicateSpec, PREDICATE_CONTENT_HASH_LEN,
};

use crate::{
    AlwaysValid, SignaturePolicy, SignatureVerifier, WasmosRegistry, WasmosRegistryBuilder,
};

use security_model_iam::predicate::PredicateError;

/// A Runtime that traps at compile time — the only path the
/// registry pre-flight tests exercise. `compile_component` returns
/// a hard error so a test that accidentally reached the compile
/// path surfaces immediately.
struct TrappingRuntime {
    metadata: RuntimeMetadata,
}

impl TrappingRuntime {
    fn new() -> Self {
        Self {
            metadata: RuntimeMetadata {
                api_version: RuntimeApiVersion::new(0),
                implementation: std::borrow::Cow::Borrowed("trapping-test-runtime"),
                implementation_version: std::borrow::Cow::Borrowed("0.0.0"),
                channel: RuntimeChannel::Lts,
                capabilities: RuntimeCapabilities::default(),
                adapter: std::borrow::Cow::Borrowed(
                    "security-model-predicate-wasmos::TrappingRuntime 0.0.0",
                ),
            },
        }
    }
}

#[async_trait]
impl Runtime for TrappingRuntime {
    fn metadata(&self) -> &RuntimeMetadata {
        &self.metadata
    }

    async fn compile_component(
        &self,
        _source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent> {
        Err(RuntimeError::msg(
            "TrappingRuntime::compile_component invoked (pre-flight test reached the wasm compile path)",
        ))
    }

    async fn compile_module(
        &self,
        _source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledModule> {
        Err(RuntimeError::msg("no module compilation in these tests"))
    }

    async fn instantiate(
        &self,
        _component: &CompiledComponent,
        _context: ExecutionContext,
    ) -> RuntimeResult<Instance> {
        Err(RuntimeError::msg("no instantiate in these tests"))
    }

    async fn instantiate_module(
        &self,
        _module: &CompiledModule,
        _context: ExecutionContext,
    ) -> RuntimeResult<ModuleInstance> {
        Err(RuntimeError::msg("no module instantiation in these tests"))
    }
}

fn stub_spec(id: &str, bytes: &[u8], signed: bool) -> PredicateSpec {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    let mut hash = [0u8; PREDICATE_CONTENT_HASH_LEN];
    hash.copy_from_slice(&h.finalize());
    PredicateSpec {
        id: id.into(),
        content_hash: PredicateContentHash(hash),
        imports: Vec::new(),
        signature: if signed {
            Some(PredicateSignature {
                algorithm: "EdDSA".into(),
                signer: "did:web:test".into(),
                signature: vec![0xaa; 64],
            })
        } else {
            None
        },
    }
}

fn permissive_registry() -> Arc<WasmosRegistry> {
    Arc::new(
        WasmosRegistryBuilder::new(Arc::new(TrappingRuntime::new()))
            .signature_policy(SignaturePolicy::Permissive)
            .build()
            .unwrap(),
    )
}

fn strict_registry(verifier: Arc<dyn SignatureVerifier>) -> Arc<WasmosRegistry> {
    Arc::new(
        WasmosRegistryBuilder::new(Arc::new(TrappingRuntime::new()))
            .signature_policy(SignaturePolicy::Strict)
            .verifier(verifier)
            .build()
            .unwrap(),
    )
}

#[tokio::test]
async fn register_content_hash_mismatch_short_circuits_before_compile() {
    // Spec claims a hash that isn't SHA-256(bytes). The pre-flight
    // check must fire BEFORE we reach compile_component — the
    // TrappingRuntime would have exploded otherwise.
    let reg = permissive_registry();
    let bytes = b"predicate bytes".to_vec();
    let mut wrong = stub_spec("p", &bytes, false);
    wrong.content_hash = PredicateContentHash([0xff; PREDICATE_CONTENT_HASH_LEN]);
    let err = reg.register(bytes, wrong).await.unwrap_err();
    assert!(matches!(err, PredicateError::ContentHashMismatch { .. }));
}

#[tokio::test]
async fn register_strict_rejects_unsigned_spec_before_compile() {
    let reg = strict_registry(Arc::new(AlwaysValid));
    let bytes = b"predicate bytes".to_vec();
    let spec = stub_spec("p", &bytes, false); // unsigned
    let err = reg.register(bytes, spec).await.unwrap_err();
    assert!(matches!(err, PredicateError::UnsignedInProductionMode(_)));
}

#[tokio::test]
async fn register_strict_forwards_signed_spec_to_verifier() {
    // The Rejecter verifier's error message reaches the caller
    // through PredicateError::RuntimeFailure. Also proves the
    // signature-check step runs BEFORE compile_component (the
    // TrappingRuntime would have surfaced compile_component
    // instead).
    struct Rejecter;
    impl SignatureVerifier for Rejecter {
        fn verify(&self, _: &[u8], _: &PredicateSignature) -> Result<(), String> {
            Err("bad signature".into())
        }
    }
    let reg = strict_registry(Arc::new(Rejecter));
    let bytes = b"predicate bytes".to_vec();
    let spec = stub_spec("p", &bytes, true);
    let err = reg.register(bytes, spec).await.unwrap_err();
    match err {
        PredicateError::RuntimeFailure { reason, .. } => {
            assert!(reason.contains("signature verify"), "reason: {reason}");
            assert!(reason.contains("bad signature"), "reason: {reason}");
        }
        other => panic!("expected RuntimeFailure, got {other:?}"),
    }
}

#[tokio::test]
async fn register_permissive_accepts_unsigned_spec_and_only_fails_at_compile() {
    // Permissive policy skips signature enforcement — the failure
    // path is compile_component, not the pre-flight. Surfaces as
    // RuntimeFailure with `compile: …`.
    let reg = permissive_registry();
    let bytes = b"predicate bytes".to_vec();
    let spec = stub_spec("p", &bytes, false);
    let err = reg.register(bytes, spec).await.unwrap_err();
    match err {
        PredicateError::RuntimeFailure { reason, .. } => {
            assert!(reason.starts_with("compile:"), "reason: {reason}");
        }
        other => panic!("expected RuntimeFailure(compile), got {other:?}"),
    }
}

#[tokio::test]
async fn evaluate_before_register_is_not_found() {
    let reg = permissive_registry();
    let model = tests_support::build_model();
    let identity = tests_support::alice_ctx();
    let ctx = security_model_iam::IssuanceContext::new(&model, identity, 0);
    let err = reg
        .evaluate_async(
            "ghost",
            security_model_iam::predicate::PredicateInput { context: &ctx },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, PredicateError::NotFound(_)));
}

#[tokio::test]
async fn resolve_spec_returns_none_when_missing() {
    let reg = permissive_registry();
    assert!(reg.resolve_spec("ghost").await.is_none());
}

#[test]
fn sync_registry_resolve_reports_not_found_when_empty() {
    // The sync trait resolve method now returns an owned
    // PredicateSpec (no leaked reference) — guards against the
    // earlier workaround stub. Empty registry → NotFound.
    let reg = permissive_registry();
    let sync = Arc::clone(&reg).as_sync_registry();
    use security_model_iam::predicate::PredicateRegistry;
    match sync.resolve("ghost") {
        Err(PredicateError::NotFound(id)) => assert_eq!(id, "ghost"),
        other => panic!("expected NotFound, got {other:?}"),
    }
}

mod tests_support {
    use security_model_core::{
        compile, CapabilityDef, CompiledModel, ModelSource, PrincipalType, SecurityModel,
    };
    use security_model_iam::{AttributeValue, IdentityContext, PrincipalRef};
    use std::collections::BTreeMap;

    pub(super) fn build_model() -> CompiledModel {
        compile(&ModelSource {
            model: SecurityModel {
                namespace: "test".into(),
                version: "1.0.0".into(),
                principals: vec![PrincipalType {
                    name: "user".into(),
                }],
                attributes: Vec::new(),
                relationships: Vec::new(),
                resources: Vec::new(),
                capabilities: vec![CapabilityDef {
                    operation: "test:svc/op@1".into(),
                    resource_parameter: None,
                }],
            },
        })
        .unwrap()
    }

    pub(super) fn alice_ctx() -> IdentityContext {
        let attributes: BTreeMap<String, AttributeValue> = BTreeMap::new();
        IdentityContext {
            principal: PrincipalRef::new("user", "alice"),
            attributes,
            relationships: Vec::new(),
        }
    }
}
