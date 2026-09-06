//! Abstraction-side host handler satisfying
//! `sys:compose/emit@1.0.0`.
//!
//! # What this crate is
//!
//! A `wasmos_runtime_api::SyncHostCall` handler + `install_on`
//! shim that lets a wasmos-hosted guest call
//! `sys:compose/emit::{compose, get-artifact, check-cache}`.
//! The handler translates the WIT surface into native calls
//! against [`wasmos_compose::compose`], honors the canonical
//! CBOR wire format `wasmos_compose::PlanV1::to_cbor` /
//! `from_cbor` define, and stores composed artifacts in a
//! caller-supplied cache keyed by both the content digest
//! (for `get-artifact`) and the emit-key (for `check-cache`).
//!
//! # Positioning
//!
//! This is the runtime-side companion to cognitionc's
//! `cognitionc plan --format cbor` output (see the framework
//! spec §15 stage 3). The two ship the last piece of the
//! wac → sys-compose migration:
//!
//! ```text
//!   cognitionc plan --format cbor    →    plan-v1 CBOR bytes
//!                                             │
//!                                             ▼
//!                                    sys:compose/emit::compose
//!                                             │
//!                                             ▼
//!                                    wasmos-compose::compose
//!                                             │
//!                                             ▼
//!                                    composed .wasm bytes
//!                                    (stored + reachable via
//!                                    get-artifact by digest)
//! ```
//!
//! # Caller responsibilities
//!
//! Callers plug two seams:
//!
//! - [`BlobProvider`] — hands the composer the bytes for each
//!   component referenced in the plan. Common shapes: a `HashMap`
//!   from digest → bytes (built at plan-load time from a CMP
//!   archive), or a closure that hits a Xet CAS.
//!   `wasmos_compose::BlobProvider` is re-exported for convenience.
//!
//! - [`ArtifactCache`] — where the composer stores the composed
//!   bytes so `get-artifact` + `check-cache` can find them later.
//!   Two builtins ship: [`InMemoryArtifactCache`] (test / smoke
//!   use) + a stub `NoopArtifactCache` that fails every
//!   `get-artifact`. Real deployments wire the wasmos artifact
//!   cache in a follow-on.
//!
//! # Use
//!
//! ```ignore
//! use wasmos_compose_host::{HostSysComposeEmit, InMemoryArtifactCache};
//! use wasmos_runtime_api::HostImports;
//! use std::collections::HashMap;
//!
//! let blobs: HashMap<Vec<u8>, Vec<u8>> = /* digest → bytes */ HashMap::new();
//! let cache = InMemoryArtifactCache::default();
//! let handler = HostSysComposeEmit::new(blobs, cache);
//! let imports = handler.install_on(HostImports::new());
//! ```

pub mod cache_adapter;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_compose::{
    compose, derive_emit_key, CompositionResult, Error as ComposeError,
    ErrorCode as ComposeErrorCode, PlanV1,
};
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, RuntimeResult, WitRecord, WitVariant,
};

/// Re-export the composer's blob-provider trait so a caller
/// building an [`HostSysComposeEmit`] handler only needs one
/// dep.
pub use wasmos_compose::BlobProvider;

/// Canonical interface name the guest imports + this handler
/// registers under. Matches
/// `~/git/wasmos/wit/deps/sys-compose/emit.wit`.
pub const INTERFACE_NAME: &str = "sys:compose/emit@1.0.0";

// ── WIT mirror types ────────────────────────────────────────

/// Wire mirror of `sys:compose/types::error-code`. Kept in
/// step with `wasmos_compose::ErrorCode`; every variant round-
/// trips 1:1 through [`from_compose_error`].
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum SysComposeErrorCode {
    PlanInvalidSchema,
    PlanInvalidCbor,
    PlanMissingField,
    PlanInvalidGraph,
    PlanCycleDetected,
    EmitMissingBlob,
    EmitInvalidDigest,
    EmitCompositionFailed,
    EmitLinkError,
    ExecTrap,
    ExecTimeout,
    ExecResourceExhausted,
    ExecCapabilityDenied,
    ExecMissingExport,
    BlobNotFound,
    BlobDigestMismatch,
    BlobIoError,
    TrustVerificationFailed,
    TrustSignatureInvalid,
    TrustCertificateExpired,
    TrustUntrustedSource,
    SecretNotFound,
    SecretAccessDenied,
    SecretBackendError,
    InvalidInput,
    InternalError,
    NotImplemented,
}

impl From<ComposeErrorCode> for SysComposeErrorCode {
    fn from(c: ComposeErrorCode) -> Self {
        match c {
            ComposeErrorCode::PlanInvalidSchema => Self::PlanInvalidSchema,
            ComposeErrorCode::PlanInvalidCbor => Self::PlanInvalidCbor,
            ComposeErrorCode::PlanMissingField => Self::PlanMissingField,
            ComposeErrorCode::PlanInvalidGraph => Self::PlanInvalidGraph,
            ComposeErrorCode::PlanCycleDetected => Self::PlanCycleDetected,
            ComposeErrorCode::EmitMissingBlob => Self::EmitMissingBlob,
            ComposeErrorCode::EmitInvalidDigest => Self::EmitInvalidDigest,
            ComposeErrorCode::EmitCompositionFailed => Self::EmitCompositionFailed,
            ComposeErrorCode::EmitLinkError => Self::EmitLinkError,
            ComposeErrorCode::ExecTrap => Self::ExecTrap,
            ComposeErrorCode::ExecTimeout => Self::ExecTimeout,
            ComposeErrorCode::ExecResourceExhausted => Self::ExecResourceExhausted,
            ComposeErrorCode::ExecCapabilityDenied => Self::ExecCapabilityDenied,
            ComposeErrorCode::ExecMissingExport => Self::ExecMissingExport,
            ComposeErrorCode::BlobNotFound => Self::BlobNotFound,
            ComposeErrorCode::BlobDigestMismatch => Self::BlobDigestMismatch,
            ComposeErrorCode::BlobIoError => Self::BlobIoError,
            ComposeErrorCode::TrustVerificationFailed => Self::TrustVerificationFailed,
            ComposeErrorCode::TrustSignatureInvalid => Self::TrustSignatureInvalid,
            ComposeErrorCode::TrustCertificateExpired => Self::TrustCertificateExpired,
            ComposeErrorCode::TrustUntrustedSource => Self::TrustUntrustedSource,
            ComposeErrorCode::SecretNotFound => Self::SecretNotFound,
            ComposeErrorCode::SecretAccessDenied => Self::SecretAccessDenied,
            ComposeErrorCode::SecretBackendError => Self::SecretBackendError,
            ComposeErrorCode::InvalidInput => Self::InvalidInput,
            ComposeErrorCode::InternalError => Self::InternalError,
            ComposeErrorCode::NotImplemented => Self::NotImplemented,
        }
    }
}

/// Wire mirror of `sys:compose/types::error`. Rust-side
/// snake_case fields; the `#[derive(WitRecord)]` macro auto-
/// kebabs at wire time.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct SysComposeError {
    pub code: SysComposeErrorCode,
    pub message: String,
    pub context: Option<String>,
}

impl From<ComposeError> for SysComposeError {
    fn from(e: ComposeError) -> Self {
        Self {
            code: e.code.into(),
            message: e.message,
            context: e.context,
        }
    }
}

/// Wire mirror of `sys:compose/emit::composition-result`.
///
/// - `digest` — sha256 of the composed component bytes.
/// - `size` — length of those bytes.
/// - `emit_key` — cache key derived from the plan + inputs
///   (see [`derive_emit_key`]). The `check-cache` verb takes
///   an emit-key and returns the previously-emitted content
///   digest, letting the caller skip a full compose when the
///   inputs match.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct CompositionResultWire {
    pub digest: Vec<u8>,
    pub size: u64,
    pub emit_key: Vec<u8>,
}

impl From<CompositionResult> for CompositionResultWire {
    fn from(r: CompositionResult) -> Self {
        Self {
            digest: r.digest,
            size: r.size,
            emit_key: r.emit_key,
        }
    }
}

// ── Artifact cache seam ──────────────────────────────────────

/// A place to stash composed component bytes so
/// `get-artifact(digest)` can retrieve them later and
/// `check-cache(emit-key)` can shortcut recomputation.
///
/// Two dimensions of lookup:
///   * content digest → bytes  (`get`)
///   * emit-key → content digest  (`emit_key_lookup`)
///
/// A minimal impl backs both with hashmaps ([`InMemoryArtifactCache`]);
/// a production impl backs them with the wasmos content-addressed
/// artifact cache + a small side table.
pub trait ArtifactCache: Send + Sync {
    /// Return the bytes for `digest`, or `None` if unknown.
    fn get(&self, digest: &[u8]) -> Option<Vec<u8>>;
    /// Return the content digest previously stored under
    /// `emit_key`, or `None` if there's no cache hit.
    fn emit_key_lookup(&self, emit_key: &[u8]) -> Option<Vec<u8>>;
    /// Store `bytes` under both `digest` (content-address) and
    /// `emit_key` (short-circuit lookup).
    fn put(&self, digest: &[u8], emit_key: &[u8], bytes: Vec<u8>);
}

/// In-memory cache — good for tests, smoke rigs, and stateless
/// pipelines. Two `Mutex<HashMap>`s keyed by the two lookup
/// axes. `Send + Sync` so it can back the handler's `Arc`.
#[derive(Debug, Default)]
pub struct InMemoryArtifactCache {
    by_digest: Mutex<HashMap<Vec<u8>, Vec<u8>>>,
    by_emit_key: Mutex<HashMap<Vec<u8>, Vec<u8>>>,
}

impl ArtifactCache for InMemoryArtifactCache {
    fn get(&self, digest: &[u8]) -> Option<Vec<u8>> {
        self.by_digest.lock().unwrap().get(digest).cloned()
    }
    fn emit_key_lookup(&self, emit_key: &[u8]) -> Option<Vec<u8>> {
        self.by_emit_key.lock().unwrap().get(emit_key).cloned()
    }
    fn put(&self, digest: &[u8], emit_key: &[u8], bytes: Vec<u8>) {
        self.by_digest
            .lock()
            .unwrap()
            .insert(digest.to_vec(), bytes);
        self.by_emit_key
            .lock()
            .unwrap()
            .insert(emit_key.to_vec(), digest.to_vec());
    }
}

// ── Handler ─────────────────────────────────────────────────

/// Handler backing `sys:compose/emit@1.0.0`. Wraps a
/// [`BlobProvider`] (component-source lookup) + an
/// [`ArtifactCache`] (composed-artifact stash). Both are
/// `Arc<dyn ...>` internally so the handler is `Send + Sync`
/// — a requirement for [`wasmos_runtime_api::SyncHostCall`].
pub struct HostSysComposeEmit {
    blobs: Arc<dyn BlobProvider + Send + Sync>,
    cache: Arc<dyn ArtifactCache>,
}

impl HostSysComposeEmit {
    /// Build a handler from a blob provider + artifact cache.
    ///
    /// Any type implementing [`BlobProvider`] works (including
    /// `HashMap<Vec<u8>, Vec<u8>>` and closures — see
    /// `wasmos_compose::BlobProvider`'s blanket impls).
    pub fn new(
        blobs: impl BlobProvider + Send + Sync + 'static,
        cache: impl ArtifactCache + 'static,
    ) -> Self {
        Self {
            blobs: Arc::new(BlobProviderWrapper(blobs)),
            cache: Arc::new(cache),
        }
    }

    /// Install `self` on `imports` under [`INTERFACE_NAME`].
    /// Returns the updated `HostImports` for chained-
    /// registration style.
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

/// Adapter so a caller-supplied `BlobProvider` (which is a
/// `Send + Sync` trait) can be stored behind `Arc<dyn BlobProvider>`.
/// Newtype-wrapper because `BlobProvider` isn't dyn-safe with
/// the Send + Sync bounds inline in the trait bound above.
struct BlobProviderWrapper<T>(T);

impl<T: BlobProvider> BlobProvider for BlobProviderWrapper<T> {
    fn get(&self, digest: &[u8]) -> Option<Vec<u8>> {
        self.0.get(digest)
    }
}

/// Wasmos-native handler impl. The `#[host_iface(sync)]` macro
/// classifies each fn into a `SyncMethodHandler`, generates
/// `SyncHostCall::call` dispatch keyed on the WIT method name,
/// and routes each verb by its declared name.
#[host_iface(sync)]
impl HostSysComposeEmit {
    /// `compose(plan: plan-v1) -> result<composition-result, error>`
    ///
    /// The wasmtime bindgen decodes the guest's plan bytes into
    /// the WIT `plan-v1` record; wasmos then re-encodes to
    /// canonical CBOR (via `wasmos-runtime-api`'s type-lift
    /// layer) and hands us the plan as a byte blob at
    /// `#[host_iface]` boundary. We decode it with
    /// `PlanV1::from_cbor`, hand to `wasmos_compose::compose`,
    /// derive the emit-key, stash the bytes in the cache, and
    /// return the composition-result triple.
    ///
    /// # Errors
    ///
    /// Every failure from `wasmos_compose::compose` surfaces
    /// through the WIT `error` variant with the matching
    /// error-code (see [`SysComposeErrorCode`]).
    ///
    /// # Note on wire shape
    ///
    /// This slice takes `plan-v1` as a `Vec<u8>` of canonical
    /// CBOR (the same shape `wasmos_compose::PlanV1::to_cbor`
    /// emits + cognitionc's `--format cbor` emits). A future
    /// slice can add a variant that accepts a fully-lifted
    /// WIT record once the abstraction layer's record-lift
    /// story stabilizes for nested records + variants.
    fn compose(
        &self,
        _ctx: &mut HostCallContext<'_>,
        plan_cbor: Vec<u8>,
    ) -> RuntimeResult<Result<CompositionResultWire, SysComposeError>> {
        let plan = match PlanV1::from_cbor(&plan_cbor) {
            Ok(p) => p,
            Err(e) => return Ok(Err(e.into())),
        };
        let result = match compose(&plan, self.blobs.as_ref()) {
            Ok(r) => r,
            Err(e) => return Ok(Err(e.into())),
        };
        // derive_emit_key sits inside wasmos_compose::compose
        // already; the CompositionResult carries the emit-key
        // it derived. We re-derive here defensively — cheap
        // sha256 + kept identical to what the composer wrote —
        // and cross-check as a sanity guard against future
        // internal drift. Both paths return Result; we skip the
        // cross-check when derive_emit_key errors (a plan that
        // encodes it would have failed compose() upstream, so
        // this is defensive-only).
        if let Ok(derived) = derive_emit_key(&plan) {
            debug_assert_eq!(
                derived, result.emit_key,
                "composer emit-key drifted from derive_emit_key output"
            );
        }
        self.cache
            .put(&result.digest, &result.emit_key, result.bytes.clone());
        Ok(Ok(result.into()))
    }

    /// `get-artifact(digest) -> result<list<u8>, error>` —
    /// content-addressed retrieval of a previously-composed
    /// artifact. Returns `blob-not-found` when the cache has
    /// no entry for `digest`.
    #[method("get-artifact")]
    fn get_artifact(
        &self,
        _ctx: &mut HostCallContext<'_>,
        digest: Vec<u8>,
    ) -> RuntimeResult<Result<Vec<u8>, SysComposeError>> {
        match self.cache.get(&digest) {
            Some(bytes) => Ok(Ok(bytes)),
            None => Ok(Err(SysComposeError {
                code: SysComposeErrorCode::BlobNotFound,
                message: format!(
                    "artifact cache has no entry for digest {}",
                    hex_short(&digest)
                ),
                context: None,
            })),
        }
    }

    /// `check-cache(emit-key) -> option<digest>` — non-fatal
    /// lookup for a caller that wants to skip `compose` when a
    /// prior identical plan already produced an artifact.
    #[method("check-cache")]
    fn check_cache(
        &self,
        _ctx: &mut HostCallContext<'_>,
        emit_key: Vec<u8>,
    ) -> RuntimeResult<Option<Vec<u8>>> {
        Ok(self.cache.emit_key_lookup(&emit_key))
    }
}

/// Short hex for diagnostic messages — first 8 chars of the
/// hex form. Enough to disambiguate in typical logs; a full
/// digest lives in the caller's error context.
fn hex_short(bytes: &[u8]) -> String {
    let full = hex::encode(bytes);
    if full.len() <= 8 {
        full
    } else {
        format!("{}…", &full[..8])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use wasmos_compose::{ComponentSpec as ComposeComponentSpec, DeterminismMode, Policy};
    use wasmos_runtime_api::{HostCallCtxImpl, RuntimeError, SyncHostCall, Value};

    // ── Stub HostCallCtx (no resource types on this interface) ──
    struct StubCtx;
    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            Err(RuntimeError::msg(
                "sys:compose/emit stub ctx: no resource types on this interface",
            ))
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            Err(RuntimeError::msg(
                "sys:compose/emit stub ctx: no resource types on this interface",
            ))
        }
    }

    fn ctx() -> HostCallContext<'static> {
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        HostCallContext::new(boxed)
    }

    fn empty_plan() -> PlanV1 {
        PlanV1 {
            version: PlanV1::VERSION.to_string(),
            root: "root".to_string(),
            components: vec![ComposeComponentSpec {
                id: "root".to_string(),
                digest: vec![],
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: Default::default(),
            },
            linkage: wasmos_compose::LinkageMode::Static,
            explicit_exports: vec![],
        }
    }

    // ── ArtifactCache impl ──

    #[test]
    fn in_memory_cache_stores_and_retrieves_by_digest() {
        let cache = InMemoryArtifactCache::default();
        cache.put(b"digest1", b"key1", b"bytes-here".to_vec());
        assert_eq!(cache.get(b"digest1").as_deref(), Some(&b"bytes-here"[..]));
        assert_eq!(cache.get(b"missing"), None);
    }

    #[test]
    fn in_memory_cache_emit_key_lookup_returns_digest() {
        let cache = InMemoryArtifactCache::default();
        cache.put(b"content-hex", b"emit-key-hex", vec![1, 2, 3]);
        assert_eq!(
            cache.emit_key_lookup(b"emit-key-hex").as_deref(),
            Some(&b"content-hex"[..])
        );
        assert_eq!(cache.emit_key_lookup(b"unknown"), None);
    }

    // ── Interface registration ──

    #[test]
    fn install_registers_the_canonical_interface() {
        let blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        let handler = HostSysComposeEmit::new(blobs, InMemoryArtifactCache::default());
        let imports = handler.install_on(HostImports::new());
        assert!(
            imports.get(INTERFACE_NAME).is_some(),
            "handler should register under {INTERFACE_NAME}"
        );
    }

    // ── Error mapping ──

    #[test]
    fn compose_returns_plan_invalid_cbor_on_garbage_bytes() {
        let blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        let handler = HostSysComposeEmit::new(blobs, InMemoryArtifactCache::default());
        let mut c = ctx();
        let out = handler
            .call(&mut c, "compose", vec![Value::List(vec![
                Value::U8(0xFF),
                Value::U8(0xFF),
            ])])
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Record(fields) => {
                    let code = fields
                        .iter()
                        .find(|(k, _)| k == "code")
                        .expect("code field");
                    match &code.1 {
                        Value::Variant { discriminant, .. } => {
                            assert_eq!(discriminant, "plan-invalid-cbor");
                        }
                        other => panic!("code not a variant: {other:?}"),
                    }
                }
                other => panic!("error not a record: {other:?}"),
            },
            other => panic!("expected Result(Err(...)), got {other:?}"),
        }
    }

    #[test]
    fn compose_error_code_variants_round_trip_from_compose_error() {
        // A plan with LinkageMode::Runtime surfaces
        // `EmitCompositionFailed` from wasmos_compose::compose;
        // check the WIT code round-trip.
        let mut plan = empty_plan();
        plan.linkage = wasmos_compose::LinkageMode::Runtime;
        let plan_cbor = plan.to_cbor().unwrap();
        let blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        let handler = HostSysComposeEmit::new(blobs, InMemoryArtifactCache::default());
        let mut c = ctx();
        let out = handler
            .call(
                &mut c,
                "compose",
                vec![Value::List(
                    plan_cbor.into_iter().map(Value::U8).collect(),
                )],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Record(fields) => {
                    let code = fields.iter().find(|(k, _)| k == "code").unwrap();
                    match &code.1 {
                        Value::Variant { discriminant, .. } => {
                            assert_eq!(discriminant, "emit-composition-failed");
                        }
                        other => panic!("unexpected code shape: {other:?}"),
                    }
                }
                other => panic!("error not a record: {other:?}"),
            },
            other => panic!("expected Result(Err(...)), got {other:?}"),
        }
    }

    // ── get-artifact + check-cache ──

    #[test]
    fn get_artifact_returns_bytes_from_cache() {
        let cache = InMemoryArtifactCache::default();
        cache.put(b"digest-x", b"key-x", b"payload".to_vec());
        let blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        let handler = HostSysComposeEmit::new(blobs, cache);
        let mut c = ctx();
        let out = handler
            .call(
                &mut c,
                "get-artifact",
                vec![Value::List(b"digest-x".iter().map(|b| Value::U8(*b)).collect())],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Ok(Some(payload)))] => match payload.as_ref() {
                Value::List(items) => {
                    let bytes: Vec<u8> = items
                        .iter()
                        .map(|v| match v {
                            Value::U8(b) => *b,
                            other => panic!("expected U8, got {other:?}"),
                        })
                        .collect();
                    assert_eq!(bytes, b"payload");
                }
                other => panic!("payload not a list: {other:?}"),
            },
            other => panic!("expected Result(Ok(list)), got {other:?}"),
        }
    }

    #[test]
    fn get_artifact_returns_blob_not_found_when_missing() {
        let blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        let handler = HostSysComposeEmit::new(blobs, InMemoryArtifactCache::default());
        let mut c = ctx();
        let out = handler
            .call(
                &mut c,
                "get-artifact",
                vec![Value::List(vec![Value::U8(0xAB), Value::U8(0xCD)])],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Record(fields) => {
                    let code = fields.iter().find(|(k, _)| k == "code").unwrap();
                    match &code.1 {
                        Value::Variant { discriminant, .. } => {
                            assert_eq!(discriminant, "blob-not-found");
                        }
                        other => panic!("unexpected code shape: {other:?}"),
                    }
                }
                other => panic!("error not a record: {other:?}"),
            },
            other => panic!("expected Result(Err(...)), got {other:?}"),
        }
    }

    #[test]
    fn check_cache_returns_some_digest_on_hit() {
        let cache = InMemoryArtifactCache::default();
        cache.put(b"the-digest", b"the-key", vec![9, 9, 9]);
        let blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        let handler = HostSysComposeEmit::new(blobs, cache);
        let mut c = ctx();
        let out = handler
            .call(
                &mut c,
                "check-cache",
                vec![Value::List(b"the-key".iter().map(|b| Value::U8(*b)).collect())],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Option(Some(payload))] => match payload.as_ref() {
                Value::List(items) => {
                    let bytes: Vec<u8> = items
                        .iter()
                        .map(|v| match v {
                            Value::U8(b) => *b,
                            other => panic!("expected U8, got {other:?}"),
                        })
                        .collect();
                    assert_eq!(bytes, b"the-digest");
                }
                other => panic!("payload not a list: {other:?}"),
            },
            other => panic!("expected Option(Some(list)), got {other:?}"),
        }
    }

    #[test]
    fn check_cache_returns_none_on_miss() {
        let blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        let handler = HostSysComposeEmit::new(blobs, InMemoryArtifactCache::default());
        let mut c = ctx();
        let out = handler
            .call(
                &mut c,
                "check-cache",
                vec![Value::List(vec![Value::U8(0)])],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Option(None)] => {}
            other => panic!("expected Option(None), got {other:?}"),
        }
    }

    // ── End-to-end compose via the WIT dispatch surface ──
    //
    // Every other compose-side test hits an error path; this
    // one drives the FULL happy path — a valid plan referencing
    // real bytes, dispatched through the same `handler.call(...)`
    // route a real wasm caller would use. Locks in the shape of
    // the composition-result triple + the cache-populate
    // contract that follow-on caching slices depend on.

    #[test]
    fn compose_happy_path_returns_result_and_populates_cache() {
        // Fixture: minimal valid component (empty component-model
        // wat), sha256'd for the plan's declared digest.
        let leaf_bytes = wat::parse_str("(component)").expect("valid empty component");
        let leaf_digest = {
            use sha2::{Digest as _, Sha256};
            let mut h = Sha256::new();
            h.update(&leaf_bytes);
            h.finalize().to_vec()
        };

        // Build a plan whose one component's digest matches the
        // bytes we're about to hand the blob provider. Wasmos
        // verifies bytes-vs-declared-digest; a mismatch here
        // would surface as EmitInvalidDigest.
        let plan = PlanV1 {
            version: PlanV1::VERSION.to_string(),
            root: "root".to_string(),
            components: vec![ComposeComponentSpec {
                id: "root".to_string(),
                digest: leaf_digest.clone(),
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: Default::default(),
            },
            linkage: wasmos_compose::LinkageMode::Static,
            explicit_exports: vec![],
        };
        let plan_cbor = plan.to_cbor().expect("plan serializes");

        // Blob provider: hand out the leaf bytes for the plan's
        // declared digest. Sits behind Arc<dyn BlobProvider>
        // inside the handler.
        let mut blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        blobs.insert(leaf_digest.clone(), leaf_bytes.clone());

        // Use an Arc<InMemoryArtifactCache> so we can inspect
        // the cache post-compose without needing another
        // handler method. handler.new takes any ArtifactCache
        // impl, so an Arc<InMemoryArtifactCache> works via a
        // small forwarding impl.
        struct SharedCache(Arc<InMemoryArtifactCache>);
        impl ArtifactCache for SharedCache {
            fn get(&self, digest: &[u8]) -> Option<Vec<u8>> {
                self.0.get(digest)
            }
            fn emit_key_lookup(&self, emit_key: &[u8]) -> Option<Vec<u8>> {
                self.0.emit_key_lookup(emit_key)
            }
            fn put(&self, digest: &[u8], emit_key: &[u8], bytes: Vec<u8>) {
                self.0.put(digest, emit_key, bytes);
            }
        }
        let cache = Arc::new(InMemoryArtifactCache::default());
        let handler = HostSysComposeEmit::new(blobs, SharedCache(Arc::clone(&cache)));

        // Dispatch via the WIT surface — same route a wasm
        // guest's `sys:compose/emit::compose` call takes.
        let mut c = ctx();
        let out = handler
            .call(
                &mut c,
                "compose",
                vec![Value::List(plan_cbor.iter().map(|b| Value::U8(*b)).collect())],
            )
            .expect("dispatch");

        // Result triple: digest is 32 bytes (SHA-256), size is a
        // positive u64, emit_key is 32 bytes. Concrete values
        // depend on wac-graph output — we don't pin them
        // literally.
        let (composed_digest, composed_size, emit_key) = match out.as_slice() {
            [Value::Result(Ok(Some(payload)))] => match payload.as_ref() {
                Value::Record(fields) => {
                    let digest = fields
                        .iter()
                        .find(|(k, _)| k == "digest")
                        .expect("digest field");
                    let size = fields
                        .iter()
                        .find(|(k, _)| k == "size")
                        .expect("size field");
                    let key = fields
                        .iter()
                        .find(|(k, _)| k == "emit-key")
                        .expect("emit-key field");
                    let digest_bytes = match &digest.1 {
                        Value::List(items) => items
                            .iter()
                            .map(|v| match v {
                                Value::U8(b) => *b,
                                other => panic!("digest not u8: {other:?}"),
                            })
                            .collect::<Vec<_>>(),
                        other => panic!("digest not list: {other:?}"),
                    };
                    let size_val = match size.1 {
                        Value::U64(n) => n,
                        ref other => panic!("size not u64: {other:?}"),
                    };
                    let emit_key_bytes = match &key.1 {
                        Value::List(items) => items
                            .iter()
                            .map(|v| match v {
                                Value::U8(b) => *b,
                                other => panic!("emit-key not u8: {other:?}"),
                            })
                            .collect::<Vec<_>>(),
                        other => panic!("emit-key not list: {other:?}"),
                    };
                    (digest_bytes, size_val, emit_key_bytes)
                }
                other => panic!("payload not a record: {other:?}"),
            },
            other => panic!("expected Result(Ok(record)), got {other:?}"),
        };
        assert_eq!(composed_digest.len(), 32, "SHA-256 = 32 bytes");
        assert!(composed_size > 0, "composed size must be positive");
        assert_eq!(emit_key.len(), 32, "emit-key is a SHA-256");

        // Cache populate contract:
        //   - get(composed_digest) returns the composed bytes
        //     (so a later get-artifact call round-trips).
        //   - emit_key_lookup(emit_key) returns composed_digest
        //     (so a later check-cache call short-circuits
        //     re-compose).
        let bytes = cache
            .get(&composed_digest)
            .expect("compose should have populated cache by digest");
        assert_eq!(bytes.len() as u64, composed_size);
        let key_hit = cache
            .emit_key_lookup(&emit_key)
            .expect("compose should have populated emit-key index");
        assert_eq!(key_hit, composed_digest);
    }

    #[test]
    fn compose_twice_with_same_plan_produces_stable_emit_key() {
        // Deterministic property the emit-key contract promises:
        // (plan, blobs) → emit-key is a pure function. A second
        // compose of the same plan must produce the same
        // emit-key, so check-cache short-circuits future
        // requests. Runs through the dispatch surface to catch
        // any re-serialization drift.
        let leaf_bytes = wat::parse_str("(component)").expect("valid empty component");
        let leaf_digest = {
            use sha2::{Digest as _, Sha256};
            let mut h = Sha256::new();
            h.update(&leaf_bytes);
            h.finalize().to_vec()
        };
        let plan = PlanV1 {
            version: PlanV1::VERSION.to_string(),
            root: "root".to_string(),
            components: vec![ComposeComponentSpec {
                id: "root".to_string(),
                digest: leaf_digest.clone(),
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: Default::default(),
            },
            linkage: wasmos_compose::LinkageMode::Static,
            explicit_exports: vec![],
        };
        let plan_cbor = plan.to_cbor().expect("plan serializes");

        let extract_emit_key = |handler: &HostSysComposeEmit| -> Vec<u8> {
            let mut c = ctx();
            let out = handler
                .call(
                    &mut c,
                    "compose",
                    vec![Value::List(plan_cbor.iter().map(|b| Value::U8(*b)).collect())],
                )
                .expect("dispatch");
            match out.as_slice() {
                [Value::Result(Ok(Some(payload)))] => match payload.as_ref() {
                    Value::Record(fields) => {
                        let key = fields
                            .iter()
                            .find(|(k, _)| k == "emit-key")
                            .expect("emit-key field")
                            .1
                            .clone();
                        match key {
                            Value::List(items) => items
                                .iter()
                                .map(|v| match v {
                                    Value::U8(b) => *b,
                                    other => panic!("emit-key not u8: {other:?}"),
                                })
                                .collect::<Vec<_>>(),
                            other => panic!("emit-key not list: {other:?}"),
                        }
                    }
                    other => panic!("payload not record: {other:?}"),
                },
                other => panic!("expected Result(Ok), got {other:?}"),
            }
        };

        let mut blobs1: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        blobs1.insert(leaf_digest.clone(), leaf_bytes.clone());
        let h1 = HostSysComposeEmit::new(blobs1, InMemoryArtifactCache::default());
        let key_a = extract_emit_key(&h1);

        let mut blobs2: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        blobs2.insert(leaf_digest, leaf_bytes);
        let h2 = HostSysComposeEmit::new(blobs2, InMemoryArtifactCache::default());
        let key_b = extract_emit_key(&h2);

        assert_eq!(key_a, key_b, "emit-key must be deterministic across handlers");
    }
}
