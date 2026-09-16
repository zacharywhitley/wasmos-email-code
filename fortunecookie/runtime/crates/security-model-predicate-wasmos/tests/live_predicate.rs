//! Live end-to-end predicate test.
//!
//! Loads the FC-0031 Phase 6 fixture component (built by
//! `security-model-predicate-fixture-verified-user` — a
//! cargo-component guest exporting `security-model:predicate@0.1.0`)
//! through `WasmosRegistry` on a wasmtime-v48 backed Runtime and
//! confirms the full loop (register → content-hash check →
//! instantiate → marshal context → evaluate → lift decision).
//!
//! Gated behind the `live-predicate` feature (see Cargo.toml).
//! Run with:
//!
//! ```sh
//! # first, build the fixture
//! cd .../security-model-predicate-fixture-verified-user
//! cargo component build --release
//!
//! # then, run the tests
//! cargo test -p security-model-predicate-wasmos --features live-predicate
//! ```
//!
//! Skips itself when the fixture wasm isn't on disk so a
//! developer without cargo-component installed can still run
//! the workspace test suite.

#![cfg(feature = "live-predicate")]

use std::path::PathBuf;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use security_model_core::{
    compile, AttributeDef, AttributeType, CapabilityDef, CompiledModel, ModelSource,
    PredicateContentHash, PredicateSpec, PrincipalType, SecurityModel,
};
use security_model_iam::{
    predicate::PredicateInput,
    AttributeValue, Decision, IdentityContext, IssuanceContext, PrincipalRef,
};
use security_model_predicate_wasmos::{
    SignaturePolicy, WasmosRegistry, WasmosRegistryBuilder,
};
use wasmos_runtime_api::{Runtime, RuntimeConfig};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// Where cargo-component drops the built fixture. `--release` is
/// the flavour we build in — debug builds double the wasm size
/// without changing the test contract.
fn fixture_path() -> PathBuf {
    let manifest = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest).join(
        "../security-model-predicate-fixture-verified-user/target/\
         wasm32-unknown-unknown/release/\
         security_model_predicate_fixture_verified_user.wasm",
    )
}

/// Load the fixture bytes + build a matching PredicateSpec. Returns
/// `None` when the wasm isn't on disk (the test skips itself in
/// that case).
fn load_fixture(id: &str) -> Option<(Vec<u8>, PredicateSpec)> {
    let path = fixture_path();
    if !path.exists() {
        eprintln!(
            "note: skipping live predicate test — fixture wasm not built at {}",
            path.display()
        );
        return None;
    }
    let bytes = std::fs::read(&path).expect("read fixture");
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let hash: [u8; 32] = hasher.finalize().into();
    Some((bytes, PredicateSpec::pure(id, PredicateContentHash(hash))))
}

fn build_registry() -> Arc<WasmosRegistry> {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())
        .expect("build wasmtime v48 runtime");
    let runtime: Arc<dyn Runtime> = Arc::new(runtime);
    Arc::new(
        WasmosRegistryBuilder::new(runtime)
            // Fixture is unsigned; the wire test needs Permissive.
            .signature_policy(SignaturePolicy::Permissive)
            .build()
            .expect("build registry"),
    )
}

fn build_model() -> CompiledModel {
    compile(&ModelSource {
        model: SecurityModel {
            namespace: "test:live-predicate".into(),
            version: "1.0.0".into(),
            principals: vec![PrincipalType { name: "user".into() }],
            attributes: vec![AttributeDef {
                principal: "user".into(),
                name: "verified".into(),
                ty: AttributeType::Bool,
            }],
            relationships: Vec::new(),
            resources: Vec::new(),
            capabilities: vec![CapabilityDef {
                operation: "test:svc/op@1".into(),
                resource_parameter: None,
            }],
        },
    })
    .expect("compile model")
}

fn identity(verified: Option<bool>) -> IdentityContext {
    let mut attributes = std::collections::BTreeMap::new();
    if let Some(v) = verified {
        attributes.insert("verified".into(), AttributeValue::Bool(v));
    }
    IdentityContext {
        principal: PrincipalRef::new("user", "alice"),
        attributes,
        relationships: Vec::new(),
    }
}

#[tokio::test]
async fn live_predicate_allows_when_verified_attribute_is_true() {
    let Some((bytes, spec)) = load_fixture("verified-user") else {
        return;
    };
    let reg = build_registry();
    reg.register(bytes, spec).await.expect("register");
    let model = build_model();
    let identity = identity(Some(true));
    let ctx = IssuanceContext::new(&model, identity, 0);
    let decision = reg
        .evaluate_async("verified-user", PredicateInput { context: &ctx })
        .await
        .expect("evaluate");
    assert_eq!(decision, Decision::Allow);
}

#[tokio::test]
async fn live_predicate_denies_when_verified_attribute_is_false() {
    let Some((bytes, spec)) = load_fixture("verified-user-2") else {
        return;
    };
    let reg = build_registry();
    reg.register(bytes, spec).await.expect("register");
    let model = build_model();
    let identity = identity(Some(false));
    let ctx = IssuanceContext::new(&model, identity, 0);
    let decision = reg
        .evaluate_async("verified-user-2", PredicateInput { context: &ctx })
        .await
        .expect("evaluate");
    assert_eq!(decision, Decision::Deny);
}

#[tokio::test]
async fn live_predicate_denies_when_verified_attribute_missing() {
    let Some((bytes, spec)) = load_fixture("verified-user-3") else {
        return;
    };
    let reg = build_registry();
    reg.register(bytes, spec).await.expect("register");
    let model = build_model();
    let identity = identity(None);
    let ctx = IssuanceContext::new(&model, identity, 0);
    let decision = reg
        .evaluate_async("verified-user-3", PredicateInput { context: &ctx })
        .await
        .expect("evaluate");
    assert_eq!(decision, Decision::Deny);
}

/// Confirms the content-hash pre-flight catches drift. Feed the
/// fixture bytes with a `PredicateSpec` whose content_hash is
/// intentionally wrong; `register` MUST refuse with
/// ContentHashMismatch.
#[tokio::test]
async fn live_predicate_content_hash_mismatch_is_rejected() {
    let Some((bytes, _)) = load_fixture("verified-user-4") else {
        return;
    };
    let bogus_hash = PredicateContentHash([0xAA; 32]);
    let spec = PredicateSpec::pure("verified-user-4", bogus_hash);
    let reg = build_registry();
    let err = reg.register(bytes, spec).await.unwrap_err();
    assert!(matches!(
        err,
        security_model_iam::predicate::PredicateError::ContentHashMismatch { .. }
    ));
}

