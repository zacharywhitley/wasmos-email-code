//! HTTP request resource profile — bridges an in-memory reference HTTP
//! client to the WasmOS continuity [`ResourceProfile`] trait.
//!
//! An HTTP request has both a request identity — `(method, url, headers,
//! body, idempotency-key)` — and, once dispatched, an in-flight status:
//! the workload is waiting for the response the server produced (or is
//! producing). Freeze may fire in either state.
//!
//! [`InMemoryHttpClient`] is the reference backend. It records every
//! dispatched op in a journal keyed by [`HttpOp::id`], so a caller that
//! lost the response can still ask [`InMemoryHttpClient::lookup_op`]
//! for the recorded outcome. This is the same op-id-based idempotency
//! and query-by-op-id contract the KV backend implements.
//!
//! [`HttpResourceProfile::freeze_resource`] serializes the client's
//! journal into [`ResourceState::profile_state`] with
//! [`Disposition::Reconnect`] — HTTP is a live-session profile; the
//! destination reconstructs its own client and reconciles any
//! in-flight requests via the journal.
//! [`HttpResourceProfile::restore_resource`] deserializes the journal
//! into a fresh client on the destination.
//! [`HttpResourceProfile::reconcile_effect`] consults
//! [`InMemoryHttpClient::lookup_op`] via the effect's `operation_id`:
//! `Completed → Succeeded`, `Rejected → Failed`, `Uncertain` or `None
//! → Indeterminate`.
//!
//! ## Snapshot design
//!
//! Stub matchers are closures — `Fn(&HttpRequest) -> bool` — and
//! closures cannot serialize. The snapshot therefore carries only the
//! journal (op-id → outcome) and the order ops were first seen. On
//! restore, the destination profile must have its own stubs seeded
//! (or a real HTTP adapter wired) before it dispatches anything new.
//! This mirrors how a real system works: the source and destination
//! have their own network stacks; the substrate ensures logical
//! continuity via the journal, not by shipping the client itself.
//!
//! ## Serialization
//!
//! [`ResourceState::profile_state`] is opaque bytes at the envelope
//! level; this profile encodes the [`HttpSnapshot`] as JSON, matching
//! the KV profile's convention and requiring no new dependencies.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, RwLock};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use wasm_continuity::{
    CapabilityRequirement, Disposition, EffectState, EffectStatus, ProfileError,
    ReconciliationOutcome, ReplayPolicy, ResourceProfile, ResourceState, RestoreContext,
};

/// Profile name — matches [`ResourceState::profile`] and
/// [`EffectState::profile`] on any envelope this profile produces or
/// consumes.
pub const PROFILE_NAME: &str = "http";

/// The HTTP methods the profile understands. Subset intentional — a
/// migration substrate has no business inventing PROPFIND semantics.
/// Add variants when a workload needs them.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    /// HTTP `GET`. Safe and idempotent by RFC 9110 — a replay after an
    /// `Uncertain` outcome is harmless.
    Get,
    /// HTTP `POST`. Not safe to replay blindly — a replay after
    /// `Uncertain` must go through
    /// [`HttpResourceProfile::reconcile_effect`] or carry an
    /// idempotency key the server honours.
    Post,
    /// HTTP `PUT`. Idempotent by RFC 9110 — replays after `Uncertain`
    /// are safe against a compliant server.
    Put,
    /// HTTP `DELETE`. Idempotent by RFC 9110 — a replay against an
    /// already-deleted resource is a no-op.
    Delete,
    /// HTTP `PATCH`. Not defined as idempotent — treat like `Post` for
    /// reconciliation purposes.
    Patch,
    /// HTTP `HEAD`. Safe and idempotent, mirroring `Get` without a
    /// response body.
    Head,
}

/// Request identity — everything a server needs to (re)produce the
/// same response, plus everything the profile needs to reconstruct
/// the request on the destination.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HttpRequest {
    /// The HTTP verb. See [`HttpMethod`] for replay semantics per
    /// method — critical when reasoning about `Uncertain` outcomes.
    pub method: HttpMethod,
    /// Absolute request URL, e.g. `https://api.example.com/items`.
    /// Also used as the "endpoint" key for freeze-time validation —
    /// see [`HttpResourceProfile::freeze_resource`].
    pub url: String,
    /// Request headers as `(name, value)` pairs, in the order the
    /// workload supplied them. No canonicalisation — headers a server
    /// treats as case-insensitive still round-trip exactly as sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<(String, String)>,
    /// Request body bytes. Opaque to the profile; whatever encoding
    /// the workload chose (JSON, form, protobuf, raw) travels verbatim.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body: Vec<u8>,
}

/// One HTTP-in-flight op.
///
/// [`id`](Self::id) is the reconciliation handle — stable across the
/// caller's retries and the substrate's freeze/restore.
/// [`idempotency_key`](Self::idempotency_key) is carried alongside so
/// a profile layer can echo it into an [`EffectState::idempotency_key`]
/// without a second lookup; the client itself dedupes on op id.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HttpOp {
    /// Reconciliation handle — must be stable across the caller's
    /// retries and across freeze/restore. A replay dispatch of the
    /// same id returns the journalled outcome without hitting stubs.
    pub id: String,
    /// Optional caller-supplied idempotency token. Echoed into any
    /// [`EffectState::idempotency_key`](wasm_continuity::EffectState)
    /// this op produces; the client itself dedupes on [`Self::id`],
    /// not this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// The concrete request — method, URL, headers, body.
    pub request: HttpRequest,
}

/// A recorded HTTP response, carried inside
/// [`HttpOpOutcome::Completed`] and reconstructed verbatim on the
/// destination when the journal is restored.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HttpResponse {
    /// HTTP status code, e.g. `200`, `404`, `503`. Numeric so callers
    /// don't have to enumerate every RFC-registered code.
    pub status: u16,
    /// Response headers as `(name, value)` pairs, preserved verbatim.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<(String, String)>,
    /// Response body bytes. Opaque to the profile — the workload owns
    /// the decoding.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body: Vec<u8>,
}

/// Recorded outcome of dispatching a [`HttpOp`].
///
/// * [`Completed`](Self::Completed) — dispatched, server produced a
///   response, client received it;
/// * [`Rejected`](Self::Rejected) — a policy or non-retryable network
///   error; reserved for future rejection paths, not produced by the
///   current in-memory client;
/// * [`Uncertain`](Self::Uncertain) — the request was dispatched but
///   the ack path failed; the server may or may not have processed
///   it. See [`HttpFailurePoint::AfterDispatchBeforeAck`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HttpOpOutcome {
    /// Dispatch succeeded end-to-end: server produced a response and
    /// the client received it.
    /// [`HttpResourceProfile::reconcile_effect`] maps this to
    /// [`ReconciliationOutcome::Succeeded`].
    Completed {
        /// The response the server produced. Carried verbatim so a
        /// destination that queries this outcome sees exactly what
        /// the source saw.
        response: HttpResponse,
    },
    /// A policy or non-retryable network error refused the dispatch.
    /// Reserved for future rejection paths; not produced by the
    /// current in-memory client but part of the wire shape so
    /// reconciliation code can enumerate every variant.
    Rejected {
        /// Human-readable reason the op was refused.
        reason: String,
    },
    /// The request was dispatched but the ack path failed — the
    /// server may or may not have processed it. See
    /// [`HttpFailurePoint::AfterDispatchBeforeAck`].
    Uncertain,
}

/// Where in the dispatch path an injected failure should fire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpFailurePoint {
    /// [`InMemoryHttpClient::dispatch`] returns `Err` — request never
    /// went out; the journal is untouched.
    BeforeDispatch,
    /// The recorded outcome journals [`HttpOpOutcome::Completed`] but
    /// [`InMemoryHttpClient::dispatch`] returns
    /// [`HttpOpOutcome::Uncertain`] — analogous to KV's
    /// `AfterCommitBeforeAck`. Exercises the indeterminate
    /// reconciliation path.
    AfterDispatchBeforeAck,
}

/// Failure modes surfaced by [`InMemoryHttpClient::dispatch`]. An
/// `Err` here means the client did not journal an outcome — either
/// the stub table did not know how to answer, or a
/// [`HttpFailurePoint::BeforeDispatch`] injection fired. The
/// `Uncertain` case that mutates the journal is signalled via
/// [`HttpOpOutcome::Uncertain`] on the `Ok` side instead.
#[derive(Debug, Error)]
pub enum HttpError {
    /// No stub matched the dispatched request. Only produced by the
    /// in-memory reference client; a real HTTP adapter would surface
    /// transport errors here instead.
    #[error("stub not found for {method:?} {url}")]
    NoMatchingStub {
        /// Method of the request that had no matching stub.
        method: HttpMethod,
        /// URL of the request that had no matching stub.
        url: String,
    },
    /// A previously-armed [`HttpFailurePoint::BeforeDispatch`]
    /// injection fired — the request never went out, the journal is
    /// untouched. Safe to retry.
    #[error("network error injected before dispatch")]
    InjectedBeforeDispatch,
    /// Anything the reference client cannot express in a more
    /// specific variant. Reserved for adapters that extend the
    /// reference behaviour.
    #[error("internal http error: {0}")]
    Internal(String),
}

/// Journal-only snapshot of an [`InMemoryHttpClient`].
///
/// Stub closures cannot serialize, so a snapshot carries only what the
/// reconciliation contract needs: the op-id → outcome map, plus the
/// order ops were first seen (parity with the KV backend, useful for
/// deterministic replay tooling). `endpoints` is the set of request
/// URLs the client has ever recorded a journal entry against — used by
/// [`HttpResourceProfile::freeze_resource`] to validate the caller's
/// `logical_id` names an endpoint the workload has actually been
/// talking to. Older snapshots produced before this field existed
/// deserialise with an empty set via the serde default.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct HttpSnapshot {
    journal: BTreeMap<String, HttpOpOutcome>,
    op_order: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    endpoints: BTreeSet<String>,
}

type StubMatcher = Box<dyn Fn(&HttpRequest) -> bool + Send + Sync + 'static>;

struct Stub {
    matcher: StubMatcher,
    response: HttpResponse,
}

impl std::fmt::Debug for Stub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stub")
            .field("response", &self.response)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct Inner {
    stubs: Vec<Stub>,
    journal: BTreeMap<String, HttpOpOutcome>,
    op_order: Vec<String>,
    /// Request URLs the client has recorded a journal entry against —
    /// see [`HttpSnapshot::endpoints`].
    endpoints: BTreeSet<String>,
    armed_failure: Option<HttpFailurePoint>,
}

/// In-memory reference HTTP client.
///
/// Doesn't actually talk HTTP — it's a deterministic mock a test
/// seeds with `(request → response)` mappings before dispatching.
/// Dispatch is idempotent by [`HttpOp::id`]: a replay returns the
/// recorded outcome without hitting the stubs again.
#[derive(Debug, Default)]
pub struct InMemoryHttpClient {
    inner: Mutex<Inner>,
}

impl InMemoryHttpClient {
    /// Construct an empty client — no stubs seeded, empty journal. The
    /// workload seeds stubs via [`stub`](Self::stub) before dispatching
    /// through the reference client.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Seed: when a request matching `matcher` is dispatched, respond
    /// with `response`. Stubs are checked in insertion order; the
    /// first match wins.
    pub fn stub<F>(&self, matcher: F, response: HttpResponse)
    where
        F: Fn(&HttpRequest) -> bool + Send + Sync + 'static,
    {
        let mut inner = self.inner.lock().expect("http client mutex poisoned");
        inner.stubs.push(Stub {
            matcher: Box::new(matcher),
            response,
        });
    }

    /// Arm the next [`dispatch`](Self::dispatch) to simulate a failure
    /// at `point`. Consumed on use; replays that hit the journal do
    /// not consume it.
    pub fn inject_failure(&self, point: HttpFailurePoint) {
        let mut inner = self.inner.lock().expect("http client mutex poisoned");
        inner.armed_failure = Some(point);
    }

    /// Dispatch `op`. Replays of a previously-seen [`HttpOp::id`]
    /// return the journalled outcome without touching the stubs.
    pub fn dispatch(&self, op: HttpOp) -> Result<HttpOpOutcome, HttpError> {
        let mut inner = self.inner.lock().expect("http client mutex poisoned");

        if let Some(existing) = inner.journal.get(&op.id) {
            return Ok(existing.clone());
        }

        let armed = inner.armed_failure.take();
        if matches!(armed, Some(HttpFailurePoint::BeforeDispatch)) {
            return Err(HttpError::InjectedBeforeDispatch);
        }

        let response = inner
            .stubs
            .iter()
            .find(|s| (s.matcher)(&op.request))
            .map(|s| s.response.clone())
            .ok_or_else(|| HttpError::NoMatchingStub {
                method: op.request.method,
                url: op.request.url.clone(),
            })?;

        let recorded = HttpOpOutcome::Completed { response };
        inner.endpoints.insert(op.request.url.clone());
        inner.journal.insert(op.id.clone(), recorded.clone());
        inner.op_order.push(op.id);

        if matches!(armed, Some(HttpFailurePoint::AfterDispatchBeforeAck)) {
            return Ok(HttpOpOutcome::Uncertain);
        }
        Ok(recorded)
    }

    /// Returns the recorded outcome of a previously-dispatched op, if
    /// any. This is the reconciliation entry point.
    #[must_use]
    pub fn lookup_op(&self, op_id: &str) -> Option<HttpOpOutcome> {
        let inner = self.inner.lock().expect("http client mutex poisoned");
        inner.journal.get(op_id).cloned()
    }

    /// Snapshot the journal. Stubs are not carried — see the module
    /// header for the rationale.
    #[must_use]
    pub fn snapshot(&self) -> HttpSnapshot {
        let inner = self.inner.lock().expect("http client mutex poisoned");
        HttpSnapshot {
            journal: inner.journal.clone(),
            op_order: inner.op_order.clone(),
            endpoints: inner.endpoints.clone(),
        }
    }

    /// Rebuild a client from a snapshot. The journal is restored, so
    /// [`lookup_op`](Self::lookup_op) works for ops dispatched before
    /// the snapshot; the stub set is empty and must be re-seeded on
    /// the destination before any new dispatches.
    #[must_use]
    pub fn restore(snapshot: HttpSnapshot) -> Self {
        Self {
            inner: Mutex::new(Inner {
                stubs: Vec::new(),
                journal: snapshot.journal,
                op_order: snapshot.op_order,
                endpoints: snapshot.endpoints,
                armed_failure: None,
            }),
        }
    }

    /// Op ids in the order they were first dispatched. Escape hatch
    /// for tests and reconciliation tooling.
    #[must_use]
    pub fn journal_ids(&self) -> Vec<String> {
        let inner = self.inner.lock().expect("http client mutex poisoned");
        inner.op_order.clone()
    }

    /// True when at least one dispatched op has recorded a journal
    /// entry against `endpoint` (i.e. `HttpRequest::url == endpoint`).
    /// Used by [`HttpResourceProfile::freeze_resource`] to validate the
    /// caller's `logical_id`. Failed-before-dispatch requests do not
    /// register — they never produced a journal entry.
    #[must_use]
    pub fn contains_endpoint(&self, endpoint: &str) -> bool {
        let inner = self.inner.lock().expect("http client mutex poisoned");
        inner.endpoints.contains(endpoint)
    }
}

/// Bridges an [`InMemoryHttpClient`] to the [`ResourceProfile`] trait.
///
/// The trait's methods take `&self`, but
/// [`restore_resource`](ResourceProfile::restore_resource) must be able
/// to replace the client's journal from an incoming snapshot. An
/// interior [`RwLock`] gives that atomic swap while leaving all other
/// operations concurrent.
#[derive(Debug)]
pub struct HttpResourceProfile {
    client: RwLock<InMemoryHttpClient>,
}

impl HttpResourceProfile {
    /// Construct a profile backed by a fresh (empty) client. Used on
    /// the destination — [`restore_resource`](ResourceProfile::restore_resource)
    /// populates it from the envelope.
    #[must_use]
    pub fn new() -> Self {
        Self {
            client: RwLock::new(InMemoryHttpClient::new()),
        }
    }

    /// Construct a profile backed by a caller-supplied client. Used
    /// on the source when the workload has already been dispatching
    /// through a client.
    #[must_use]
    pub fn with_client(client: InMemoryHttpClient) -> Self {
        Self {
            client: RwLock::new(client),
        }
    }

    /// Escape hatch for the workload to dispatch ops. Delegates
    /// straight through to [`InMemoryHttpClient::dispatch`].
    pub fn dispatch(&self, op: HttpOp) -> Result<HttpOpOutcome, HttpError> {
        let guard = self.client.read().expect("http profile client poisoned");
        guard.dispatch(op)
    }

    /// Escape hatch matching [`InMemoryHttpClient::inject_failure`].
    /// Tests use this.
    pub fn inject_failure(&self, point: HttpFailurePoint) {
        let guard = self.client.read().expect("http profile client poisoned");
        guard.inject_failure(point);
    }

    /// Escape hatch matching [`InMemoryHttpClient::stub`].
    pub fn stub<F>(&self, matcher: F, response: HttpResponse)
    where
        F: Fn(&HttpRequest) -> bool + Send + Sync + 'static,
    {
        let guard = self.client.read().expect("http profile client poisoned");
        guard.stub(matcher, response);
    }

    /// Escape hatch matching [`InMemoryHttpClient::lookup_op`].
    /// Callers reaching this profile through a WIT host binding need
    /// a public entry point to reconcile an effect's outcome —
    /// `reconcile_effect` is the trait-facing consumer, but external
    /// substrates driving their own reconciliation loop need direct
    /// access to the underlying journal.
    #[must_use]
    pub fn lookup_op(&self, op_id: &str) -> Option<HttpOpOutcome> {
        let guard = self.client.read().expect("http profile client poisoned");
        guard.lookup_op(op_id)
    }

    /// Build the [`EffectState`] the workload should include in the
    /// freeze request after [`dispatch`](Self::dispatch) returned
    /// [`HttpOpOutcome::Uncertain`]. `endpoint` is the logical HTTP
    /// resource name so the destination can resolve it. The resulting
    /// effect has status [`EffectStatus::Indeterminate`], replay
    /// policy [`ReplayPolicy::Query`], `operation_id = op.id`, and
    /// the `idempotency_key` echoed.
    #[must_use]
    pub fn indeterminate_effect(op: &HttpOp, endpoint: &str) -> EffectState {
        EffectState {
            operation_id: op.id.clone(),
            profile: PROFILE_NAME.to_owned(),
            resource: endpoint.to_owned(),
            status: EffectStatus::Indeterminate,
            idempotency_key: op.idempotency_key.clone(),
            replay_policy: ReplayPolicy::Query,
            payload: Vec::new(),
        }
    }
}

impl Default for HttpResourceProfile {
    fn default() -> Self {
        Self::new()
    }
}

impl ResourceProfile for HttpResourceProfile {
    fn name(&self) -> &str {
        PROFILE_NAME
    }

    /// Snapshots the client's journal — the piece
    /// [`reconcile_effect`](Self::reconcile_effect) on the destination
    /// needs to answer "did my request actually happen?" — and
    /// serializes the [`HttpSnapshot`] into
    /// [`ResourceState::profile_state`] as JSON. Returns
    /// [`Disposition::Reconnect`]: HTTP is a live-session profile;
    /// the destination reconstructs its own client and rebinds via
    /// the journal.
    ///
    /// `logical_id` is validated as a "known endpoint": it must equal
    /// the [`HttpRequest::url`] of at least one op the client has
    /// journalled. An endpoint no dispatch has ever touched is not
    /// held by the workload in any meaningful sense — freezing it
    /// would ship an empty reference the destination cannot bind to —
    /// so this returns [`ProfileError::NotFound`] with the offending
    /// id. Workloads that carry multiple logical endpoints per client
    /// should key their `logical_id` on the request URL; the mixed
    /// workload demo does exactly this.
    fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
        let guard = self.client.read().expect("http profile client poisoned");
        if !guard.contains_endpoint(logical_id) {
            return Err(ProfileError::NotFound(logical_id.to_owned()));
        }
        let snapshot = guard.snapshot();
        let bytes = serde_json::to_vec(&snapshot)
            .map_err(|e| ProfileError::Internal(format!("snapshot serialize: {e}")))?;
        Ok(ResourceState {
            profile: PROFILE_NAME.to_owned(),
            logical_id: logical_id.to_owned(),
            disposition: Disposition::Reconnect,
            profile_state: bytes,
        })
    }

    /// Deserializes the snapshot from [`ResourceState::profile_state`]
    /// and installs a fresh client carrying that journal, replacing
    /// this profile's client. The new client has no stubs — the
    /// destination is expected to seed its own before dispatching
    /// anything new. Returns [`ProfileError::Incompatible`] if
    /// [`ResourceState::profile`] does not match [`PROFILE_NAME`].
    /// [`RestoreContext`] is currently unused.
    fn restore_resource(
        &self,
        state: &ResourceState,
        _ctx: &RestoreContext,
    ) -> Result<(), ProfileError> {
        if state.profile != PROFILE_NAME {
            return Err(ProfileError::Incompatible(format!(
                "expected profile {PROFILE_NAME}, got {}",
                state.profile
            )));
        }
        let snapshot: HttpSnapshot = serde_json::from_slice(&state.profile_state)
            .map_err(|e| ProfileError::Internal(format!("snapshot deserialize: {e}")))?;
        let new_client = InMemoryHttpClient::restore(snapshot);
        let mut guard = self.client.write().expect("http profile client poisoned");
        *guard = new_client;
        Ok(())
    }

    /// Consults [`InMemoryHttpClient::lookup_op`] for the effect's
    /// `operation_id` and maps the outcome to a
    /// [`ReconciliationOutcome`]. See the crate-level docs for the
    /// exact mapping. Returns [`ProfileError::Incompatible`] if the
    /// effect's profile does not match [`PROFILE_NAME`].
    fn reconcile_effect(
        &self,
        effect: &EffectState,
    ) -> Result<ReconciliationOutcome, ProfileError> {
        if effect.profile != PROFILE_NAME {
            return Err(ProfileError::Incompatible(format!(
                "expected profile {PROFILE_NAME}, got {}",
                effect.profile
            )));
        }
        let guard = self.client.read().expect("http profile client poisoned");
        Ok(match guard.lookup_op(&effect.operation_id) {
            Some(HttpOpOutcome::Completed { .. }) => ReconciliationOutcome::Succeeded,
            Some(HttpOpOutcome::Rejected { .. }) => ReconciliationOutcome::Failed,
            Some(HttpOpOutcome::Uncertain) | None => ReconciliationOutcome::Indeterminate,
        })
    }

    fn capability_requirements(&self, logical_id: &str) -> Vec<CapabilityRequirement> {
        vec![CapabilityRequirement {
            name: format!("http:{logical_id}"),
            scope: Some("dispatch".into()),
            claims: serde_json::json!({ "endpoint": logical_id }),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_continuity::{Generation, WorkloadId};

    fn ctx() -> RestoreContext {
        RestoreContext::new(WorkloadId::new(), Generation::new(2))
    }

    fn request(method: HttpMethod, url: &str) -> HttpRequest {
        HttpRequest {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    fn op(id: &str, method: HttpMethod, url: &str) -> HttpOp {
        HttpOp {
            id: id.into(),
            idempotency_key: Some(format!("idem-{id}")),
            request: request(method, url),
        }
    }

    fn ok_response(status: u16, body: &[u8]) -> HttpResponse {
        HttpResponse {
            status,
            headers: Vec::new(),
            body: body.to_vec(),
        }
    }

    #[test]
    fn dispatch_is_idempotent_by_op_id() {
        let client = InMemoryHttpClient::new();
        client.stub(
            |req| req.url == "https://api.example.com/items",
            ok_response(200, b"first"),
        );

        let first = client
            .dispatch(op("op-1", HttpMethod::Get, "https://api.example.com/items"))
            .unwrap();
        assert_eq!(
            first,
            HttpOpOutcome::Completed {
                response: ok_response(200, b"first"),
            }
        );

        // Swap the stub — a replay must still return the recorded
        // outcome, proving the stubs weren't consulted twice.
        client.stub(
            |req| req.url == "https://api.example.com/items",
            ok_response(500, b"different"),
        );
        let replay = client
            .dispatch(op("op-1", HttpMethod::Get, "https://api.example.com/items"))
            .unwrap();
        assert_eq!(replay, first);

        assert_eq!(client.journal_ids(), vec!["op-1"]);
    }

    #[test]
    fn snapshot_round_trip_preserves_journal() {
        let src = InMemoryHttpClient::new();
        src.stub(|_| true, ok_response(200, b"body-a"));
        src.dispatch(op("op-1", HttpMethod::Get, "https://a"))
            .unwrap();
        src.dispatch(op("op-2", HttpMethod::Post, "https://b"))
            .unwrap();

        let snap = src.snapshot();
        let json = serde_json::to_vec(&snap).unwrap();
        let arrived: HttpSnapshot = serde_json::from_slice(&json).unwrap();
        assert_eq!(snap, arrived);

        let dst = InMemoryHttpClient::restore(arrived);
        assert_eq!(
            dst.lookup_op("op-1"),
            Some(HttpOpOutcome::Completed {
                response: ok_response(200, b"body-a"),
            })
        );
        assert_eq!(
            dst.lookup_op("op-2"),
            Some(HttpOpOutcome::Completed {
                response: ok_response(200, b"body-a"),
            })
        );
        assert_eq!(dst.journal_ids(), vec!["op-1", "op-2"]);
    }

    fn effect_for(op_id: &str) -> EffectState {
        EffectState {
            operation_id: op_id.into(),
            profile: PROFILE_NAME.into(),
            resource: "api".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Query,
            payload: Vec::new(),
        }
    }

    /// Test helper — inject a journal entry the public dispatch path
    /// does not currently produce (Rejected, or bare Uncertain
    /// without an accompanying Completed), so the four-way
    /// [`reconcile_effect`] mapping can be exercised.
    fn install_journal_entry(profile: &HttpResourceProfile, id: &str, outcome: HttpOpOutcome) {
        let guard = profile
            .client
            .write()
            .expect("http profile client poisoned");
        let mut inner = guard.inner.lock().expect("http client mutex poisoned");
        inner.op_order.push(id.to_owned());
        inner.journal.insert(id.to_owned(), outcome);
    }

    #[test]
    fn reconcile_effect_maps_all_four_outcome_cases() {
        let profile = HttpResourceProfile::new();
        profile.stub(|_| true, ok_response(200, b"ok"));
        profile
            .dispatch(op("op-done", HttpMethod::Get, "https://a"))
            .unwrap();
        install_journal_entry(&profile, "op-uncertain", HttpOpOutcome::Uncertain);
        install_journal_entry(
            &profile,
            "op-rejected",
            HttpOpOutcome::Rejected {
                reason: "policy".into(),
            },
        );

        assert_eq!(
            profile.reconcile_effect(&effect_for("op-done")).unwrap(),
            ReconciliationOutcome::Succeeded
        );
        assert_eq!(
            profile
                .reconcile_effect(&effect_for("op-rejected"))
                .unwrap(),
            ReconciliationOutcome::Failed
        );
        assert_eq!(
            profile
                .reconcile_effect(&effect_for("op-uncertain"))
                .unwrap(),
            ReconciliationOutcome::Indeterminate
        );
        assert_eq!(
            profile.reconcile_effect(&effect_for("op-never")).unwrap(),
            ReconciliationOutcome::Indeterminate
        );
    }

    #[test]
    fn after_dispatch_before_ack_end_to_end() {
        let src = HttpResourceProfile::new();
        src.stub(
            |req| req.url == "https://payments/charge",
            ok_response(201, b"charged"),
        );

        src.inject_failure(HttpFailurePoint::AfterDispatchBeforeAck);
        let uncertain_op = op("op-charge", HttpMethod::Post, "https://payments/charge");
        let outcome = src.dispatch(uncertain_op.clone()).unwrap();
        assert_eq!(outcome, HttpOpOutcome::Uncertain);

        // The journal knows the request completed even though the
        // caller saw Uncertain — the reconciliation contract in one
        // line.
        assert!(matches!(
            src.lookup_op("op-charge"),
            Some(HttpOpOutcome::Completed { .. })
        ));

        // The endpoint the workload freezes against must match a URL
        // it has actually dispatched through — the URL of the
        // in-flight op is the natural key.
        let effect =
            HttpResourceProfile::indeterminate_effect(&uncertain_op, "https://payments/charge");
        let frozen = src.freeze_resource("https://payments/charge").unwrap();

        // Round-trip through JSON — profile_state is opaque bytes at
        // the envelope layer, so prove it survives real serialization.
        let wire = serde_json::to_vec(&frozen).unwrap();
        let arrived: ResourceState = serde_json::from_slice(&wire).unwrap();
        let effect_wire = serde_json::to_vec(&effect).unwrap();
        let arrived_effect: EffectState = serde_json::from_slice(&effect_wire).unwrap();

        let dst = HttpResourceProfile::new();
        dst.restore_resource(&arrived, &ctx()).unwrap();

        assert_eq!(
            dst.reconcile_effect(&arrived_effect).unwrap(),
            ReconciliationOutcome::Succeeded
        );
    }

    #[test]
    fn freeze_resource_rejects_unknown_endpoint() {
        let profile = HttpResourceProfile::new();
        profile.stub(|_| true, ok_response(200, b"ok"));
        // A dispatched op puts the URL into the known-endpoint set.
        profile
            .dispatch(op("op-1", HttpMethod::Get, "https://known/one"))
            .unwrap();

        let err = profile
            .freeze_resource("https://never/dispatched")
            .unwrap_err();
        match err {
            ProfileError::NotFound(id) => assert_eq!(id, "https://never/dispatched"),
            other => panic!("expected NotFound, got {other:?}"),
        }

        // The known URL still freezes cleanly.
        assert!(profile.freeze_resource("https://known/one").is_ok());
    }

    #[test]
    fn freeze_resource_endpoint_set_survives_snapshot_round_trip() {
        let src = HttpResourceProfile::new();
        src.stub(|_| true, ok_response(200, b"ok"));
        src.dispatch(op("op-1", HttpMethod::Get, "https://known/one"))
            .unwrap();

        let frozen = src.freeze_resource("https://known/one").unwrap();
        let dst = HttpResourceProfile::new();
        dst.restore_resource(&frozen, &ctx()).unwrap();

        // Post-restore, the destination knows the endpoint too — a
        // subsequent freeze at the destination succeeds without any
        // re-dispatch.
        assert!(dst.freeze_resource("https://known/one").is_ok());
    }

    #[test]
    fn restore_resource_rejects_profile_mismatch() {
        let profile = HttpResourceProfile::new();
        let bogus = ResourceState {
            profile: "not-http".into(),
            logical_id: "api".into(),
            disposition: Disposition::Reconnect,
            profile_state: Vec::new(),
        };
        let err = profile.restore_resource(&bogus, &ctx()).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));
    }

    #[test]
    fn reconcile_effect_rejects_profile_mismatch() {
        let profile = HttpResourceProfile::new();
        let bogus = EffectState {
            operation_id: "op-x".into(),
            profile: "not-http".into(),
            resource: "api".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Query,
            payload: Vec::new(),
        };
        let err = profile.reconcile_effect(&bogus).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));
    }

    #[test]
    fn indeterminate_effect_produces_expected_shape() {
        let uncertain_op = op("op-42", HttpMethod::Post, "https://payments/charge");
        let effect = HttpResourceProfile::indeterminate_effect(&uncertain_op, "payments");
        assert_eq!(effect.operation_id, "op-42");
        assert_eq!(effect.profile, PROFILE_NAME);
        assert_eq!(effect.resource, "payments");
        assert_eq!(effect.status, EffectStatus::Indeterminate);
        assert_eq!(effect.replay_policy, ReplayPolicy::Query);
        assert_eq!(effect.idempotency_key.as_deref(), Some("idem-op-42"));
        assert!(effect.payload.is_empty());
    }

    #[test]
    fn capability_requirements_shape_matches_spec() {
        let profile = HttpResourceProfile::new();
        let reqs = profile.capability_requirements("payments-v2");
        assert_eq!(reqs.len(), 1);
        let req = &reqs[0];
        assert_eq!(req.name, "http:payments-v2");
        assert_eq!(req.scope.as_deref(), Some("dispatch"));
        assert_eq!(req.claims, serde_json::json!({ "endpoint": "payments-v2" }));
    }

    #[test]
    fn profile_is_object_safe_and_dispatches_via_trait() {
        let profile: Box<dyn ResourceProfile + Send + Sync> = Box::new(HttpResourceProfile::new());
        assert_eq!(profile.name(), PROFILE_NAME);
    }

    #[test]
    fn before_dispatch_failure_leaves_journal_untouched() {
        let client = InMemoryHttpClient::new();
        client.stub(|_| true, ok_response(200, b"ok"));

        client.inject_failure(HttpFailurePoint::BeforeDispatch);
        let err = client
            .dispatch(op("op-nope", HttpMethod::Get, "https://a"))
            .unwrap_err();
        assert!(matches!(err, HttpError::InjectedBeforeDispatch));
        assert!(client.lookup_op("op-nope").is_none());
        assert!(client.journal_ids().is_empty());
    }

    #[test]
    fn missing_stub_reports_method_and_url() {
        let client = InMemoryHttpClient::new();
        let err = client
            .dispatch(op("op-1", HttpMethod::Delete, "https://gone"))
            .unwrap_err();
        match err {
            HttpError::NoMatchingStub { method, url } => {
                assert_eq!(method, HttpMethod::Delete);
                assert_eq!(url, "https://gone");
            }
            other => panic!("expected NoMatchingStub, got {other:?}"),
        }
    }
}
