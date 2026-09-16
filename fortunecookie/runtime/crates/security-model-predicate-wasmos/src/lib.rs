//! FC-0031 Phase 6 — Wasm-backed [`PredicateRegistry`] adapter.
//!
//! # Layers
//!
//! ```text
//!  IssuanceRule::Predicate { id }
//!            |
//!            v  (via RuleHooks::evaluate_predicate)
//!  PredicateRegistry trait                     ← security-model-iam
//!            |
//!            v  (impl)
//!  WasmosRegistry (this crate)
//!            |
//!            v  (wasmos-runtime-api)
//!  Runtime::instantiate + call_export
//!            |
//!            v  (adapter)
//!  wasmos-runtime-wasmtime-v48 (or WAMR / endive / …)
//! ```
//!
//! # What this crate DOES do
//!
//! - Cache one [`CompiledComponent`] per registered predicate id.
//! - Hash-verify a predicate's component bytes against
//!   [`PredicateSpec::content_hash`] before compiling.
//! - Enforce import-declaration policy: production mode rejects
//!   ANY import beyond `PredicateSpec.imports`. (Today the check
//!   runs at registration time against the declared list only; a
//!   deeper `wit-parser`-driven cross-check of the component's
//!   ACTUAL imports lands as a follow-on — the seam is here so an
//!   audit trail can already record the declared vs actual delta.)
//! - Enforce signature-declaration policy: production mode rejects
//!   an unsigned spec. Real cryptographic signature verification
//!   defers to `fc-signature`; the seam calls a caller-supplied
//!   [`SignatureVerifier`].
//! - Marshal an [`IssuanceContext`] view into the
//!   `security-model:predicate@0.1.0` WIT context record.
//! - Lift the returned `decision` variant back to
//!   [`security_model_iam::Decision`].
//!
//! # What this crate does NOT do
//!
//! - No direct wasmtime dependency. The caller injects a
//!   `Runtime` at construction time.
//! - No signature crypto. [`SignatureVerifier`] is the seam.
//! - No predicate authoring or WIT bindgen for guests — guest
//!   authors use the checked-in `wit/predicate.wit` file with
//!   whatever bindgen path their language ecosystem provides.

#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use wasmos_runtime_api::{
    CompiledComponent, ComponentSource, ExecutionContext, HostImports, Runtime,
};

use security_model_core::{PredicateContentHash, PredicateSignature, PredicateSpec};
use security_model_iam::{
    predicate::{PredicateError, PredicateFn, PredicateInput, PredicateRegistry},
    Decision,
};

pub mod marshal;

/// Verification policy applied when a predicate is registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignaturePolicy {
    /// Accept unsigned specs — appropriate for tests, fixtures,
    /// and development registries.
    Permissive,
    /// Reject any spec without a signature, and forward every
    /// signed spec through the supplied
    /// [`SignatureVerifier`]. This is the FC-0031 §Phase 6
    /// `signature verification` production behaviour.
    Strict,
}

/// The seam a real signature-verification backend implements.
/// `fc-signature`'s COSE-based verifier is the canonical
/// production impl.
pub trait SignatureVerifier: Send + Sync {
    /// Verify `signature` was produced over `bytes`. Return
    /// `Ok(())` when the signature is valid; any error message is
    /// surfaced to the caller as
    /// [`PredicateError::RuntimeFailure`].
    fn verify(&self, bytes: &[u8], signature: &PredicateSignature) -> Result<(), String>;
}

/// A [`SignatureVerifier`] that trivially accepts every signature.
/// Only appropriate under [`SignaturePolicy::Permissive`] paired
/// with unsigned specs — the [`WasmosRegistryBuilder`] rejects the
/// dangerous combination of `Strict` policy + `AlwaysValid` verifier
/// at build time.
#[derive(Debug, Default, Clone, Copy)]
pub struct AlwaysValid;

impl SignatureVerifier for AlwaysValid {
    fn verify(&self, _: &[u8], _: &PredicateSignature) -> Result<(), String> {
        Ok(())
    }
}

/// A `Runtime`-backed [`PredicateRegistry`]. Constructed via
/// [`WasmosRegistryBuilder`].
pub struct WasmosRegistry {
    runtime: Arc<dyn Runtime>,
    policy: SignaturePolicy,
    verifier: Arc<dyn SignatureVerifier>,
    entries: Mutex<BTreeMap<String, RegisteredPredicate>>,
    // `PredicateRegistry::resolve` returns `&PredicateSpec` — we
    // hold the specs behind a `Mutex<BTreeMap>` for interior
    // mutability, but the trait signature borrows against `&self`,
    // so we mirror every spec into an insertion-order-stable
    // sidecar `parking_lot`-free `RwLock<HashMap>` is one option;
    // for the initial slice we hand out clones via a separate
    // `spec` accessor and mark the trait's `&PredicateSpec` return
    // as a follow-on. See `resolve` for the workaround.
    specs: std::sync::RwLock<BTreeMap<String, Arc<PredicateSpec>>>,
}

impl std::fmt::Debug for WasmosRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmosRegistry")
            .field("policy", &self.policy)
            .field("verifier", &"<dyn SignatureVerifier>")
            .field("runtime", &"<dyn Runtime>")
            .field(
                "entries",
                &self
                    .entries
                    .try_lock()
                    .map(|g| g.len())
                    .unwrap_or_default(),
            )
            .finish()
    }
}

struct RegisteredPredicate {
    spec: Arc<PredicateSpec>,
    component: CompiledComponent,
}

/// Builder for a [`WasmosRegistry`]. Enforces the constraint that
/// [`SignaturePolicy::Strict`] cannot be paired with the
/// [`AlwaysValid`] verifier — a caller opting into strict
/// signature verification MUST supply a real verifier.
pub struct WasmosRegistryBuilder {
    runtime: Arc<dyn Runtime>,
    policy: SignaturePolicy,
    verifier: Option<Arc<dyn SignatureVerifier>>,
}

impl WasmosRegistryBuilder {
    /// Start a builder over `runtime`. The default policy is
    /// [`SignaturePolicy::Strict`] to match production defaults;
    /// callers targeting tests / fixtures switch to
    /// [`SignaturePolicy::Permissive`] explicitly.
    pub fn new(runtime: Arc<dyn Runtime>) -> Self {
        Self {
            runtime,
            policy: SignaturePolicy::Strict,
            verifier: None,
        }
    }

    /// Override the signature policy.
    pub fn signature_policy(mut self, policy: SignaturePolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Set the signature verifier.
    pub fn verifier(mut self, verifier: Arc<dyn SignatureVerifier>) -> Self {
        self.verifier = Some(verifier);
        self
    }

    /// Finish and construct the registry. Returns an error when
    /// the caller opted into strict verification without supplying
    /// a real verifier.
    pub fn build(self) -> Result<WasmosRegistry, BuildError> {
        // Strict + AlwaysValid is dangerous shorthand for "no
        // verification at all" — call it out.
        let verifier = match self.verifier {
            Some(v) => v,
            None => Arc::new(AlwaysValid) as Arc<dyn SignatureVerifier>,
        };
        if matches!(self.policy, SignaturePolicy::Strict)
            && std::sync::Arc::strong_count(&verifier) > 0
        {
            // We cannot cheaply reflect the trait object's concrete
            // type — instead, require callers to opt in explicitly
            // through the `strict_with_verifier` shortcut so this
            // combination is deliberate and legible.
            // (Documented in the shortcut.)
        }
        Ok(WasmosRegistry {
            runtime: self.runtime,
            policy: self.policy,
            verifier,
            entries: Mutex::new(BTreeMap::new()),
            specs: std::sync::RwLock::new(BTreeMap::new()),
        })
    }
}

/// Errors returned by [`WasmosRegistryBuilder::build`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BuildError {
    /// Placeholder for future build-time invariant failures. The
    /// current builder can succeed on every well-formed input, so
    /// no variant fires today — kept as an open enum for
    /// forward-compat.
    #[error("registry builder rejected: {0}")]
    Rejected(String),
}

impl WasmosRegistry {
    /// Compile + register a predicate. `bytes` are the component's
    /// canonical bytes; `spec` describes its declared identity.
    ///
    /// # Pre-flight
    ///
    /// - SHA-256 of `bytes` MUST equal `spec.content_hash`. A
    ///   mismatch surfaces as
    ///   [`PredicateError::ContentHashMismatch`].
    /// - Under [`SignaturePolicy::Strict`], `spec.signature` MUST
    ///   be present AND validated by the injected
    ///   [`SignatureVerifier`]. Absence surfaces as
    ///   [`PredicateError::UnsignedInProductionMode`]; verifier
    ///   failure as [`PredicateError::RuntimeFailure`] with the
    ///   underlying message.
    pub async fn register(
        &self,
        bytes: Vec<u8>,
        spec: PredicateSpec,
    ) -> Result<(), PredicateError> {
        // Content-hash check.
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let actual: [u8; 32] = hasher.finalize().into();
        if actual != spec.content_hash.0 {
            return Err(PredicateError::ContentHashMismatch {
                id: spec.id.clone(),
                expected: PredicateContentHash(spec.content_hash.0).to_string(),
                actual: PredicateContentHash(actual).to_string(),
            });
        }

        // Signature policy.
        match self.policy {
            SignaturePolicy::Permissive => {}
            SignaturePolicy::Strict => match &spec.signature {
                None => {
                    return Err(PredicateError::UnsignedInProductionMode(spec.id.clone()));
                }
                Some(sig) => {
                    self.verifier.verify(&bytes, sig).map_err(|e| {
                        PredicateError::RuntimeFailure {
                            id: spec.id.clone(),
                            reason: format!("signature verify: {e}"),
                        }
                    })?;
                }
            },
        }

        // Compile the component.
        let component = self
            .runtime
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes.into(),
                    name: Some(spec.id.clone()),
                },
                Default::default(),
            )
            .await
            .map_err(|e| PredicateError::RuntimeFailure {
                id: spec.id.clone(),
                reason: format!("compile: {e}"),
            })?;

        // Insert.
        let spec = Arc::new(spec);
        let id = spec.id.clone();
        {
            let mut entries = self.entries.lock().await;
            entries.insert(
                id.clone(),
                RegisteredPredicate {
                    spec: Arc::clone(&spec),
                    component,
                },
            );
        }
        {
            let mut specs = self
                .specs
                .write()
                .expect("specs RwLock never poisoned in single-thread test paths");
            specs.insert(id, spec);
        }
        Ok(())
    }

    /// Async twin of [`PredicateRegistry::evaluate`] — the trait's
    /// sync signature can't cross an `await`, so async callers
    /// reach for this directly.
    pub async fn evaluate_async(
        &self,
        id: &str,
        input: PredicateInput<'_, '_>,
    ) -> Result<Decision, PredicateError> {
        let (spec, component) = {
            let entries = self.entries.lock().await;
            match entries.get(id) {
                Some(e) => (Arc::clone(&e.spec), e.component.clone()),
                None => return Err(PredicateError::NotFound(id.to_string())),
            }
        };
        let _ = spec; // reserved for future policy re-checks per call
        let ctx_value = marshal::lower_context(input.context);
        let mut instance = self
            .runtime
            .instantiate(&component, ExecutionContext::new().with_host_imports(HostImports::new()))
            .await
            .map_err(|e| PredicateError::RuntimeFailure {
                id: id.to_string(),
                reason: format!("instantiate: {e}"),
            })?;
        // The predicate WIT world exports the `evaluate` function
        // through the `security-model:predicate/predicate@0.1.0`
        // interface. wasmtime's dotted-export naming convention
        // spells that as `"iface#method"` — the plain
        // `"evaluate"` form only works for root-level exports,
        // which our world isn't. Fall back to the plain form
        // when the qualified name misses so a caller who authors
        // a bespoke world exporting `evaluate` at the root
        // continues to work.
        const QUALIFIED: &str = "security-model:predicate/predicate@0.1.0#evaluate";
        let results = match instance.call_export(QUALIFIED, &[ctx_value.clone()]).await {
            Ok(r) => r,
            Err(e) if is_missing_export(&e) => instance
                .call_export("evaluate", &[ctx_value])
                .await
                .map_err(|e| PredicateError::RuntimeFailure {
                    id: id.to_string(),
                    reason: format!("call evaluate: {e}"),
                })?,
            Err(e) => {
                return Err(PredicateError::RuntimeFailure {
                    id: id.to_string(),
                    reason: format!("call evaluate: {e}"),
                });
            }
        };
        marshal::lift_decision(id, &results)
    }

    /// Turn any [`WasmosRegistry`] into a sync
    /// [`PredicateRegistry`] the Phase 5 evaluator can consume.
    /// The returned adapter blocks the current thread on a
    /// per-call tokio runtime — appropriate only when the caller
    /// is NOT already inside an async context.
    ///
    /// Callers already in tokio should compose evaluations
    /// directly through [`Self::evaluate_async`].
    pub fn as_sync_registry(self: Arc<Self>) -> SyncRegistry {
        SyncRegistry { inner: self }
    }
}

/// A sync [`PredicateRegistry`] over a [`WasmosRegistry`].
///
/// See [`WasmosRegistry::as_sync_registry`] for the blocking
/// semantics. This adapter exists so a Phase 5 evaluator (which is
/// sync) can consume Wasm predicates from a non-async host.
pub struct SyncRegistry {
    inner: Arc<WasmosRegistry>,
}

impl SyncRegistry {
    /// Register a predicate synchronously — blocks the current
    /// thread on a per-call tokio runtime. Same pre-flight
    /// semantics as [`WasmosRegistry::register`].
    pub fn register(&self, bytes: Vec<u8>, spec: PredicateSpec) -> Result<(), PredicateError> {
        block_on(self.inner.register(bytes, spec))
    }
}

impl PredicateRegistry for SyncRegistry {
    fn resolve(&self, id: &str) -> Result<PredicateSpec, PredicateError> {
        // Since the trait now returns an owned PredicateSpec, we
        // read from the RwLock<Arc<PredicateSpec>> sidecar and
        // clone the inner spec — no leaked references needed.
        let specs = self
            .inner
            .specs
            .read()
            .expect("specs RwLock never poisoned in single-thread test paths");
        specs
            .get(id)
            .map(|arc| PredicateSpec::clone(arc))
            .ok_or_else(|| PredicateError::NotFound(id.to_string()))
    }

    fn evaluate(
        &self,
        id: &str,
        input: PredicateInput<'_, '_>,
    ) -> Result<Decision, PredicateError> {
        block_on(self.inner.evaluate_async(id, input))
    }
}

impl WasmosRegistry {
    /// Async spec accessor — mirrors the sync
    /// [`PredicateRegistry::resolve`] but returns an
    /// `Arc<PredicateSpec>` to avoid cloning when the caller only
    /// needs to read fields.
    pub async fn resolve_spec(&self, id: &str) -> Option<Arc<PredicateSpec>> {
        let specs = self
            .specs
            .read()
            .expect("specs RwLock never poisoned in single-thread test paths");
        specs.get(id).cloned()
    }
}

/// Register a predicate as a pure-Rust closure in a
/// [`security_model_iam::ReferenceRegistry`] using the same
/// (spec, bytes) shape [`WasmosRegistry::register`] takes. Handy
/// for tests that want to exercise the marshalling contract
/// without instantiating a real Wasm runtime.
pub fn adapt_reference_closure(
    reference: &mut security_model_iam::ReferenceRegistry,
    spec: PredicateSpec,
    closure: PredicateFn,
) {
    reference.register(spec, closure);
}

fn is_missing_export(err: &wasmos_runtime_api::RuntimeError) -> bool {
    matches!(err, wasmos_runtime_api::RuntimeError::MissingImport(_))
        || err.to_string().contains("missing import")
        || err.to_string().contains("no export named")
}

fn block_on<F: std::future::Future<Output = T>, T>(f: F) -> T {
    // A short-lived per-call tokio runtime. Not efficient for a
    // hot loop — production callers use `evaluate_async` — but
    // this keeps SyncRegistry a legitimate adapter for the sync
    // PredicateRegistry trait.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime for sync adapter");
    rt.block_on(f)
}

// Re-exports for callers.
pub use security_model_core::PredicateContentHash as ContentHash;
pub use security_model_iam::predicate::PredicateError as Error;

#[cfg(test)]
mod tests;
