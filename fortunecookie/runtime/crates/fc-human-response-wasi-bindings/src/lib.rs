//! FC-0030 §4.2 responses interface — host bindings via
//! `wasmos-runtime-api`'s `#[host_iface]`.
//!
//! Companion to [`fc_authz_wasi::wasmos_bindings`] — shares its
//! [`ChallengeView`] WitRecord as the wire vocabulary for the
//! read direction; the `respond` write direction needs a Response
//! WitRecord that pulls in the SatisfiedValue WitVariant, which
//! lands as a follow-on slice.
//!
//! Per ADR-0029, this crate never names `wasmtime::*` types. A
//! runtime installs [`ResponsesHost`] into a component instance
//! via a wasmos adapter (`wasmos_runtime_wasmtime_v48::
//! async_bridge::install_host_imports` or its sibling for another
//! backend).

use std::sync::Arc;

use fc_authz_wasi::wasmos_bindings::{
    AuthorizationOutcomeView, ChallengeView, ResponseResultView, ResponseView,
};
use fc_human_contact::{ChallengeId, Response, ResponseField};
use fc_human_response::HumanResponseService;
use wasmos_runtime_api::{host_iface, HostCallContext, RuntimeError, RuntimeResult};

/// FC-0030 §4.2 responses host — wraps a [`HumanResponseService`]
/// for host-side WIT dispatch. The manager the service resolves
/// through is late-bound (`HumanResponseService::attach_manager`);
/// this host_iface impl doesn't reach for the manager directly,
/// so a caller that constructs the service, wires the resolver,
/// and later attaches the manager can register `ResponsesHost` at
/// any point after the service exists.
///
/// Cheap to clone — the service handle is `Arc` internally.
#[derive(Clone)]
pub struct ResponsesHost {
    service: HumanResponseService,
}

impl ResponsesHost {
    /// Wrap `service` for host-import registration.
    pub fn new(service: HumanResponseService) -> Self {
        Self { service }
    }
}

/// Errors surfaced by this crate's own construction paths. Runtime
/// errors from the wrapped [`HumanResponseService`] flow through
/// `RuntimeError` on the host_iface return values.
#[derive(Debug, thiserror::Error)]
pub enum BindingError {
    /// The wrapped service refused a lookup (unknown challenge,
    /// caller not eligible, ...). Preserved as a message so the
    /// host_iface layer's `RuntimeError::msg` stringification is
    /// consistent.
    #[error(transparent)]
    Response(#[from] fc_human_response::ResponseError),
}

#[host_iface(sync)]
impl ResponsesHost {
    /// FC-0030 §4.2 `get-challenge(caller, id) -> challenge` —
    /// returns the sanitized [`ChallengeView`] the human's UI
    /// renders. Rejects if `caller` is not in the request's
    /// eligible-responders set.
    ///
    /// Auto-kebab: `get_challenge` → `get-challenge`.
    fn get_challenge(
        &self,
        _ctx: &mut HostCallContext<'_>,
        caller: String,
        challenge_id: String,
    ) -> RuntimeResult<ChallengeView> {
        let id = ChallengeId::new(challenge_id);
        let challenge = self
            .service
            .get_challenge(&caller, &id)
            .map_err(|e| RuntimeError::msg(format!("get_challenge: {e}")))?;
        Ok(ChallengeView {
            id: challenge.id.as_str().to_owned(),
            request_id: challenge.request_id.as_str().to_owned(),
            action_class: challenge.action_class,
            prompt: challenge.prompt,
            expires_at: challenge.expires_at,
        })
    }

    /// FC-0030 §4.2 `respond(caller, response) -> response-result`.
    /// Runs the FC-0029 §26 authenticate → validate → persist →
    /// satisfy → reevaluate sequence via the wrapped manager.
    /// Returns the (possibly-replayed) outcome as a fully-typed
    /// [`ResponseResultView`] — reuses the same
    /// [`AuthorizationOutcomeView`] variant that `RequestsHost.wait-
    /// outcome` returns.
    ///
    /// Auto-kebab: `respond` → `respond`.
    fn respond(
        &self,
        _ctx: &mut HostCallContext<'_>,
        caller: String,
        response: ResponseView,
    ) -> RuntimeResult<ResponseResultView> {
        // Lift the wire form into the internal Response.
        let internal = Response {
            challenge_id: ChallengeId::new(response.challenge_id),
            nonce: response.nonce,
            values: response
                .values
                .into_iter()
                .map(|f| ResponseField {
                    key: f.key,
                    value: f.value.into(),
                })
                .collect(),
        };
        let result = self
            .service
            .respond(&caller, internal)
            .map_err(|e| RuntimeError::msg(format!("respond: {e}")))?;
        Ok(ResponseResultView {
            outcome: outcome_to_view(result.outcome),
            was_replay: result.was_replay,
        })
    }
}

fn outcome_to_view(
    outcome: fc_authz_request::AuthorizationOutcome,
) -> AuthorizationOutcomeView {
    // Re-use the same conversion fc_authz_wasi::wasmos_bindings
    // defines internally. Since it's not pub, mirror the shape
    // here — same three arms, same simplified payloads.
    use fc_authz_request::AuthorizationOutcome::*;
    use fc_authz_wasi::wasmos_bindings::{
        CapabilityReferenceView, DenialView, ScopeView, UseCountView,
    };
    match outcome {
        Allowed(cap) => AuthorizationOutcomeView::Allowed(CapabilityReferenceView {
            id: cap.id,
            operation_hash: cap.operation_hash.0,
            policy_version: cap.policy_version,
            scope: match cap.scope {
                fc_authz_request::Scope::OneShot => ScopeView::OneShot,
                fc_authz_request::Scope::Repository(v) => ScopeView::Repository(v),
                fc_authz_request::Scope::Session(v) => ScopeView::Session(v),
                fc_authz_request::Scope::TimeBounded { until } => {
                    ScopeView::TimeBounded(until)
                }
            },
            use_count: match cap.use_count {
                fc_authz_request::UseCount::OneShot => UseCountView::OneShot,
                fc_authz_request::UseCount::Bounded { remaining } => {
                    UseCountView::Bounded(remaining)
                }
                fc_authz_request::UseCount::Unlimited => UseCountView::Unlimited,
            },
            expires_at: cap.expires_at,
        }),
        Denied(d) => AuthorizationOutcomeView::Denied(DenialView {
            code: d.code,
            message: d.message,
        }),
        Waiting(state) => AuthorizationOutcomeView::Waiting(
            u32::try_from(state.requirements.len()).unwrap_or(u32::MAX),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_authz_wasi::wasmos_bindings::ChallengeView;
    use fc_contact_registry::MemoryContactRegistry;
    use fc_human_response::HumanResponseService;
    use wasmos_runtime_api::{HostCallCtxImpl, HostImports, Value};

    struct StubCtx;
    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _interface: &str,
            _resource_name: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            panic!("test shouldn't need new_host_resource")
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            panic!("test shouldn't need resource_rep")
        }
    }

    #[tokio::test]
    async fn responses_get_challenge_rejects_unknown_id() {
        // Fresh service — no registered challenges. `get_challenge`
        // must surface an error (not a panic) via the RuntimeError
        // channel.
        let registry: Arc<dyn fc_contact_registry::ContactRegistry> =
            Arc::new(MemoryContactRegistry::new());
        let service = HumanResponseService::new(registry);
        let host = ResponsesHost::new(service);
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/responses@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/responses@0.1.0")
            .expect("registered");
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);

        let err = handler
            .call(
                &mut ctx,
                "get-challenge",
                vec![
                    Value::String("principal:zach".into()),
                    Value::String("HC-does-not-exist".into()),
                ],
            )
            .await
            .expect_err("unknown challenge must error");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("get_challenge")
                || msg.contains("challenge")
                || msg.contains("not found"),
            "unexpected error shape: {msg}"
        );
    }

    #[tokio::test]
    async fn responses_respond_rejects_unknown_challenge() {
        // Fresh service, no registered challenges. `respond` must
        // surface an error through the RuntimeError channel — the
        // primary purpose here is proving the ResponseView WitRecord
        // arg-lift decodes correctly through the dispatcher (the
        // service-side error path is exercised as a side effect).
        use fc_authz_wasi::wasmos_bindings::{
            ResponseFieldView, ResponseView as WireResponse, SatisfiedValueView,
        };
        use wasmos_runtime_api::WitBridge;

        let registry: Arc<dyn fc_contact_registry::ContactRegistry> =
            Arc::new(fc_contact_registry::MemoryContactRegistry::new());
        let service = HumanResponseService::new(registry);
        let host = ResponsesHost::new(service);
        let imports = HostImports::new().register_sync(
            "fortunecookie:authorization-request/responses@0.1.0",
            host,
        );
        let handler = imports
            .get("fortunecookie:authorization-request/responses@0.1.0")
            .expect("registered");
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        let mut ctx = HostCallContext::new(boxed);

        let response = WireResponse {
            challenge_id: "HC-does-not-exist".into(),
            nonce: vec![1, 2, 3, 4],
            values: vec![ResponseFieldView {
                key: "human.confirmed".into(),
                value: SatisfiedValueView::Boolean(true),
            }],
        };

        let err = handler
            .call(
                &mut ctx,
                "respond",
                vec![
                    Value::String("principal:zach".into()),
                    response.to_value(),
                ],
            )
            .await
            .expect_err("unknown challenge must error");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("respond")
                || msg.contains("challenge")
                || msg.contains("not found"),
            "unexpected error shape: {msg}"
        );
    }

    // Silence dead-imports on shapes we don't dispatch through yet.
    #[allow(dead_code)]
    fn _shape_touch(_: ChallengeView) {}
}
