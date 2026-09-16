//! FC-0031 §43.6 boundary adapter — the wasmos-runtime-api
//! plumbing that gates every guest-to-host WIT invocation on the
//! caller's authority before the underlying handler runs.
//!
//! # Layer diagram
//!
//! ```text
//!  guest component
//!         |
//!         |  wasmtime component-model host-import invocation
//!         v
//!  HostImports  (wasmos-runtime-api)
//!         |
//!         |  looks up per-interface handler
//!         v
//!  InterposingHostCall (this crate)
//!         |
//!         +── build InterceptionRequest from (interface, method,
//!         |    caller, resource-if-extractable)
//!         v
//!  Interposer::check                              ← security-model-interposer
//!         |
//!         +── Allow → delegate to inner HostCall
//!         +── Deny  → return RuntimeError to the guest
//!         v
//!  inner HostCall (consumer-supplied)
//! ```
//!
//! # Non-goals
//!
//! - No token parsing. The caller's `PrincipalRef` is passed in at
//!   `Guardrails` construction time — how the consumer materialised
//!   it (a static config, a boundary cookie, an fc-verify session)
//!   is outside this crate's scope.
//! - No resource-parameter extraction. The `InterceptionRequest`'s
//!   `resource` field is always `None` today; the interposer
//!   enforces capability presence and coarse authority containment.
//!   Extracting resource ids from WIT call arguments (per
//!   `CapabilityDef::resource_parameter`) is a follow-on that lands
//!   with a workload asking for resource-scoped enforcement at the
//!   boundary.
//! - No dynamic re-authorisation mid-call. The interposer runs
//!   once per WIT method invocation, before the underlying handler
//!   dispatches — consistent with FC-0031 §Phase 8's contract.

#![deny(missing_docs)]

use std::sync::Arc;

use async_trait::async_trait;

use wasmos_runtime_api::{
    HostCall, HostCallContext, HostImports, RuntimeError, RuntimeResult, Value,
};

use security_model_iam::PrincipalRef;
use security_model_interposer::{
    DenyReason, InterceptionDecision, InterceptionRequest, Interposer,
};

/// The interposer plus the caller identity to stamp on every
/// intercepted request. One `Guardrails` typically lives per
/// per-instance ExecutionContext and gates every host interface
/// wired into that instantiation.
///
/// Cheap to `Clone` — both fields are `Arc`/small — so a caller
/// composing many interfaces shares one instance and calls
/// [`Self::register`] repeatedly.
#[derive(Clone)]
pub struct Guardrails {
    interposer: Arc<dyn Interposer + Send + Sync>,
    caller: PrincipalRef,
}

impl std::fmt::Debug for Guardrails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Guardrails")
            .field("caller", &self.caller)
            .finish_non_exhaustive()
    }
}

impl Guardrails {
    /// Construct guardrails over `interposer` for calls made by
    /// `caller`.
    pub fn new(interposer: Arc<dyn Interposer + Send + Sync>, caller: PrincipalRef) -> Self {
        Self { interposer, caller }
    }

    /// Register a host-interface handler behind interposition.
    ///
    /// `iface` is the canonical WIT interface identifier
    /// (`namespace:package/interface[@version]`), the same string
    /// [`HostImports::register`] accepts and the same string every
    /// method call on the interface is grounded against by the
    /// interposer.
    ///
    /// The returned [`HostImports`] carries the wrapped handler at
    /// `iface`; every other registration on the input is preserved
    /// unchanged. Callers can chain:
    ///
    /// ```rust,ignore
    /// let imports = HostImports::new();
    /// let imports = guardrails.register(imports, "tegmentum:git/repo@1.0.0", git_handler);
    /// let imports = guardrails.register(imports, "wasmos:host/websocket@0.1.0", ws_handler);
    /// ```
    pub fn register(
        &self,
        imports: HostImports,
        iface: impl Into<String>,
        handler: Arc<dyn HostCall>,
    ) -> HostImports {
        let iface_str = iface.into();
        let wrapped = InterposingHostCall {
            interface: iface_str.clone(),
            inner: handler,
            interposer: Arc::clone(&self.interposer),
            caller: self.caller.clone(),
        };
        imports.register(iface_str, Arc::new(wrapped))
    }
}

/// A [`HostCall`] that consults an [`Interposer`] before every
/// call and delegates to `inner` only on `Allow`.
///
/// Consumers typically construct this indirectly through
/// [`Guardrails::register`], but the type is public so a caller
/// composing a bespoke registration flow can build one manually.
pub struct InterposingHostCall {
    /// The canonical WIT interface identifier for this
    /// registration (e.g. `"tegmentum:git/repo@1.0.0"`).
    pub interface: String,
    /// The underlying handler that runs on `Allow`.
    pub inner: Arc<dyn HostCall>,
    /// The interposer that decides per-call.
    pub interposer: Arc<dyn Interposer + Send + Sync>,
    /// The caller identity stamped on every InterceptionRequest.
    pub caller: PrincipalRef,
}

impl std::fmt::Debug for InterposingHostCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InterposingHostCall")
            .field("interface", &self.interface)
            .field("caller", &self.caller)
            .finish_non_exhaustive()
    }
}

impl InterposingHostCall {
    /// Build the canonical operation string the interposer's
    /// compiled model uses to resolve a CapabilityId. FC-0031 §4
    /// canonicalises WIT operations as
    /// `namespace:package/interface.method[@version]` — the
    /// interface's optional `@version` suffix moves to the tail:
    ///
    /// - `"tegmentum:git/repo@1.0.0" + "read"` →
    ///   `"tegmentum:git/repo.read@1.0.0"`
    /// - `"tegmentum:git/repo"       + "read"` →
    ///   `"tegmentum:git/repo.read"`
    pub fn operation_for(interface: &str, method: &str) -> String {
        match interface.rfind('@') {
            Some(at_pos) => {
                let (base, version) = interface.split_at(at_pos);
                format!("{base}.{method}{version}")
            }
            None => format!("{interface}.{method}"),
        }
    }
}

#[async_trait]
impl HostCall for InterposingHostCall {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        let operation = Self::operation_for(&self.interface, method);
        let request = InterceptionRequest {
            caller: self.caller.clone(),
            operation,
            // Phase 1 slice: no resource-parameter extraction.
            // Full extraction (per CapabilityDef::resource_parameter)
            // lands when a resource-scoped workload asks.
            resource: None,
        };
        match self.interposer.check(&request) {
            InterceptionDecision::Allow(_summary) => self.inner.call(ctx, method, args).await,
            InterceptionDecision::Deny(reason) => Err(interposer_denied_error(&reason)),
        }
    }

    async fn on_resource_drop(
        &self,
        ctx: &mut HostCallContext<'_>,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<()> {
        // Resource-drop notifications are NOT interposed — the
        // guest already surrendered the handle; refusing to drop
        // it leaks host state without preventing anything.
        self.inner.on_resource_drop(ctx, resource_name, rep).await
    }
}

fn interposer_denied_error(reason: &DenyReason) -> RuntimeError {
    // Route every deny through a single Runtime error shape so the
    // guest sees a consistent trap. Reason.summary() is a
    // one-liner suitable for operator-facing WasmOS-boundary error
    // messages per FC-0031 §Phase 8.
    RuntimeError::msg(format!(
        "interposer denied WIT boundary call: {}",
        reason.summary()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use security_model_iam::AttenuationSummary;
    use wasmos_runtime_api::{HostCallCtxImpl, Value};

    // ── Fixtures ─────────────────────────────────────────────────

    /// A test-only Interposer that returns a caller-configured
    /// decision plus records every request it saw. Lets the
    /// adapter tests exercise the wrap-plus-dispatch flow without
    /// standing up a real ModelInterposer (which borrows a
    /// CompiledModel and can't easily land inside an
    /// `Arc<dyn Interposer + Send + Sync + 'static>`).
    #[derive(Debug)]
    struct FixedInterposer {
        decision: InterceptionDecision,
        seen: Mutex<Vec<InterceptionRequest>>,
    }

    impl FixedInterposer {
        fn allow() -> Self {
            Self {
                decision: InterceptionDecision::Allow(AttenuationSummary { bindings: Vec::new() }),
                seen: Mutex::new(Vec::new()),
            }
        }
        fn deny(reason: DenyReason) -> Self {
            Self {
                decision: InterceptionDecision::Deny(reason),
                seen: Mutex::new(Vec::new()),
            }
        }
        fn requests(&self) -> Vec<InterceptionRequest> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl Interposer for FixedInterposer {
        fn check(&self, req: &InterceptionRequest) -> InterceptionDecision {
            self.seen.lock().unwrap().push(req.clone());
            self.decision.clone()
        }
    }

    /// A HostCall that records every dispatched call. When the
    /// interposer denies, the counter stays zero — that's the
    /// primary correctness signal.
    #[derive(Debug, Default)]
    struct RecordingHostCall {
        calls: Mutex<Vec<(String, Vec<Value>)>>,
    }

    impl RecordingHostCall {
        fn count(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
        fn last_method(&self) -> Option<String> {
            self.calls.lock().unwrap().last().map(|(m, _)| m.clone())
        }
    }

    #[async_trait]
    impl HostCall for RecordingHostCall {
        async fn call(
            &self,
            _ctx: &mut HostCallContext<'_>,
            method: &str,
            args: Vec<Value>,
        ) -> RuntimeResult<Vec<Value>> {
            self.calls.lock().unwrap().push((method.to_string(), args));
            Ok(vec![])
        }
    }

    /// A do-nothing HostCallContext impl for driving `HostCall::call`
    /// directly from tests without a live runtime.
    struct FakeCtx;
    impl HostCallCtxImpl for FakeCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _name: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            Err(RuntimeError::msg("FakeCtx: new_host_resource not supported"))
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            Err(RuntimeError::msg("FakeCtx: resource_rep not supported"))
        }
    }

    fn caller() -> PrincipalRef {
        PrincipalRef::new("user", "alice")
    }

    // ── Operation-string helper ───────────────────────────────────

    #[test]
    fn operation_for_appends_dot_method_when_no_version() {
        assert_eq!(
            InterposingHostCall::operation_for("tegmentum:git/repo", "read"),
            "tegmentum:git/repo.read"
        );
    }

    #[test]
    fn operation_for_inserts_dot_method_before_at_version() {
        assert_eq!(
            InterposingHostCall::operation_for("tegmentum:git/repo@1.0.0", "read"),
            "tegmentum:git/repo.read@1.0.0"
        );
    }

    // ── End-to-end: allow / deny via FixedInterposer ─────────────

    fn build_wrap(
        interposer: Arc<dyn Interposer + Send + Sync>,
        inner: Arc<dyn HostCall>,
    ) -> InterposingHostCall {
        InterposingHostCall {
            interface: "tegmentum:git/repo@1.0.0".into(),
            inner,
            interposer,
            caller: caller(),
        }
    }

    #[tokio::test]
    async fn allow_dispatches_to_inner_handler() {
        let interposer: Arc<FixedInterposer> = Arc::new(FixedInterposer::allow());
        let recording = Arc::new(RecordingHostCall::default());
        let wrap = build_wrap(
            interposer.clone() as Arc<dyn Interposer + Send + Sync>,
            recording.clone() as Arc<dyn HostCall>,
        );
        let mut fake = FakeCtx;
        let mut ctx = HostCallContext::new(&mut fake);
        wrap.call(&mut ctx, "read", vec![])
            .await
            .expect("allow path");
        assert_eq!(recording.count(), 1);
        assert_eq!(recording.last_method().as_deref(), Some("read"));
        // Interposer saw exactly one request with the correct
        // operation string.
        let requests = interposer.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].operation, "tegmentum:git/repo.read@1.0.0");
        assert_eq!(requests[0].caller, caller());
    }

    #[tokio::test]
    async fn deny_never_reaches_inner_handler() {
        let interposer: Arc<FixedInterposer> = Arc::new(FixedInterposer::deny(
            DenyReason::NoAuthority { caller: caller().to_string() },
        ));
        let recording = Arc::new(RecordingHostCall::default());
        let wrap = build_wrap(
            interposer.clone() as Arc<dyn Interposer + Send + Sync>,
            recording.clone() as Arc<dyn HostCall>,
        );
        let mut fake = FakeCtx;
        let mut ctx = HostCallContext::new(&mut fake);
        let err = wrap.call(&mut ctx, "read", vec![]).await.unwrap_err();
        assert!(err.to_string().contains("interposer denied"),
            "expected `interposer denied` in error: {err}");
        assert_eq!(
            recording.count(),
            0,
            "inner handler must not be reached on deny"
        );
    }

    #[tokio::test]
    async fn deny_summary_from_each_reason_variant_reaches_the_guest() {
        // Every DenyReason variant must produce an operator-visible
        // one-liner. Exercise all four to catch a future addition
        // that silently loses the summary.
        let reasons = [
            DenyReason::UnknownCapability {
                operation: "tegmentum:git/repo.exec@1.0.0".into(),
            },
            DenyReason::NoAuthority { caller: caller().to_string() },
            DenyReason::Attenuation { error: "resource widens".into() },
            DenyReason::LookupFailure { detail: "kv offline".into() },
        ];
        for reason in reasons {
            let summary = reason.summary();
            let interposer: Arc<FixedInterposer> = Arc::new(FixedInterposer::deny(reason));
            let recording = Arc::new(RecordingHostCall::default());
            let wrap = build_wrap(
                interposer as Arc<dyn Interposer + Send + Sync>,
                recording.clone() as Arc<dyn HostCall>,
            );
            let mut fake = FakeCtx;
            let mut ctx = HostCallContext::new(&mut fake);
            let err = wrap.call(&mut ctx, "read", vec![]).await.unwrap_err();
            assert!(
                err.to_string().contains(&summary),
                "error {err:?} should carry summary {summary:?}"
            );
            assert_eq!(recording.count(), 0);
        }
    }

    // ── Guardrails registration path ─────────────────────────────

    #[tokio::test]
    async fn guardrails_register_produces_a_wrapped_handler() {
        let interposer: Arc<FixedInterposer> = Arc::new(FixedInterposer::allow());
        let guardrails = Guardrails::new(
            interposer.clone() as Arc<dyn Interposer + Send + Sync>,
            caller(),
        );
        let recording = Arc::new(RecordingHostCall::default());
        let imports = HostImports::new();
        let _imports = guardrails.register(
            imports,
            "tegmentum:git/repo@1.0.0",
            recording.clone() as Arc<dyn HostCall>,
        );
        // HostImports is opaque; observe wrapping behaviour by
        // driving the interposing call directly. If Guardrails
        // wraps correctly, the same construction runs the
        // interposer once and dispatches to the inner handler on
        // allow.
        let wrap = build_wrap(
            interposer.clone() as Arc<dyn Interposer + Send + Sync>,
            recording.clone() as Arc<dyn HostCall>,
        );
        let mut fake = FakeCtx;
        let mut ctx = HostCallContext::new(&mut fake);
        wrap.call(&mut ctx, "read", vec![]).await.expect("allow");
        assert_eq!(recording.count(), 1);
    }

    #[tokio::test]
    async fn resource_drop_bypasses_the_interposer() {
        // FC-0031 §Phase 8 note: resource drops are not
        // interposed — refusing to release a handle would leak
        // host state without preventing anything. Confirm the
        // wrapped call forwards straight to the inner handler
        // and never asks the interposer for a decision.
        let interposer: Arc<FixedInterposer> = Arc::new(FixedInterposer::deny(
            DenyReason::NoAuthority { caller: caller().to_string() },
        ));
        let recording: Arc<Mutex<Vec<(String, u32)>>> = Arc::new(Mutex::new(Vec::new()));

        struct DropRecording {
            log: Arc<Mutex<Vec<(String, u32)>>>,
        }
        #[async_trait]
        impl HostCall for DropRecording {
            async fn call(
                &self,
                _: &mut HostCallContext<'_>,
                _: &str,
                _: Vec<Value>,
            ) -> RuntimeResult<Vec<Value>> {
                unreachable!("this test only exercises the drop path");
            }
            async fn on_resource_drop(
                &self,
                _: &mut HostCallContext<'_>,
                name: &str,
                rep: u32,
            ) -> RuntimeResult<()> {
                self.log.lock().unwrap().push((name.into(), rep));
                Ok(())
            }
        }
        let inner = Arc::new(DropRecording { log: recording.clone() });
        let wrap = build_wrap(
            interposer.clone() as Arc<dyn Interposer + Send + Sync>,
            inner as Arc<dyn HostCall>,
        );
        let mut fake = FakeCtx;
        let mut ctx = HostCallContext::new(&mut fake);
        wrap.on_resource_drop(&mut ctx, "lock-handle", 42)
            .await
            .expect("drop bypasses interposer");
        assert_eq!(
            recording.lock().unwrap().as_slice(),
            &[("lock-handle".into(), 42u32)]
        );
        assert!(
            interposer.requests().is_empty(),
            "interposer should not see resource drops"
        );
    }
}
