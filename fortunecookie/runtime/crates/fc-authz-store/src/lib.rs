//! FC-0029 authorization-request storage (Phase 0 MVP).
//!
//! Normative references:
//!
//! * FC-0029 §45 — [`AuthorizationStore`] trait shape and the
//!   durable-vs-live separation this enforces.
//! * FC-0029 §46 — state transition rules the store validates on
//!   `set_state`.
//! * FC-0029 §47 — optimistic concurrency (Phase 2+; MVP is
//!   single-threaded in test).
//! * FC-0029 §61 — event append semantics.
//! * FC-0029 §75 — restart-and-recover test the memory impl passes.
//!
//! # What this crate provides
//!
//! * [`AuthorizationStore`] — the storage contract. Any store impl
//!   that satisfies this trait can back a
//!   [`fc_authz_manager::AuthorizationRequestManager`].
//! * [`MemoryAuthorizationStore`] — in-memory reference impl. All
//!   the state a Continuity-backed store would need is here;
//!   `to_bytes` + `from_bytes` prove the shape serialises without
//!   needing Continuity for the MVP restart test.
//!
//! # What lands in later phases
//!
//! * `ContinuityAuthorizationStore` — Phase 4. Same trait, backed
//!   by the Continuity crate.
//! * Optimistic-concurrency version fields on
//!   [`AuthorizationRequest`] — Phase 2. MVP relies on the store
//!   being single-threaded in test.
//! * Idempotent response submission via response-id keying — Phase
//!   2. MVP does not de-duplicate `submit_value`; the caller
//!   guarantees single-shot in test.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use fc_authz_request::{
    AuthorizationEvent, AuthorizationEventKind, AuthorizationOutcome, AuthorizationRequest,
    AuthzRequestError, Provenance, RequestId, RequestSnapshot, RequestState, Requirement,
    RequirementId, SatisfiedValue,
};

/// FC-0029 §45 — storage contract.
///
/// The trait is deliberately small: create, get, mutate, and event
/// append. Anything more elaborate (subscriptions, notifications) is
/// the manager's job — the store is a persistence layer, not a
/// message bus. Phase 2+ grows this to include compare-and-set
/// version tokens; MVP is single-writer.
pub trait AuthorizationStore: Send + Sync {
    /// Persist a new [`AuthorizationRequest`]. The store assigns the
    /// [`RequestId`] and returns it — caller-generated ids would break
    /// the Continuity-backed impl's version-vector prefix scheme.
    fn create(
        &self,
        operation_hash: fc_authz_request::OperationHash,
        requirements: Vec<Requirement>,
        now: i64,
    ) -> Result<RequestId, StoreError>;

    /// Read the current snapshot. Returns
    /// [`AuthzRequestError::NotFound`] if the id is unknown to this
    /// store.
    fn get(&self, request_id: &RequestId) -> Result<RequestSnapshot, StoreError>;

    /// Attach a satisfied value to one requirement. The store
    /// validates that:
    ///
    /// * The request exists and is in [`RequestState::Waiting`].
    /// * The requirement exists under that request.
    /// * The requirement is not already satisfied (MVP is
    ///   single-shot; idempotent replay is Phase 2).
    ///
    /// Appends a [`AuthorizationEventKind::RequirementSatisfied`]
    /// event to the request's event log.
    fn submit_value(
        &self,
        request_id: &RequestId,
        requirement_id: &RequirementId,
        value: SatisfiedValue,
        provenance: Provenance,
        now: i64,
    ) -> Result<RequestSnapshot, StoreError>;

    /// Transition the request to a terminal state
    /// ([`RequestState::Allowed`], [`RequestState::Denied`],
    /// [`RequestState::Expired`], [`RequestState::Cancelled`]).
    ///
    /// Enforces FC-0029 §46: transitioning out of a terminal state
    /// is illegal; setting `outcome` inconsistently with the state
    /// is illegal. Appends the corresponding
    /// [`AuthorizationEventKind`] variant.
    fn set_state(
        &self,
        request_id: &RequestId,
        new_state: RequestState,
        outcome: Option<AuthorizationOutcome>,
        now: i64,
    ) -> Result<RequestSnapshot, StoreError>;

    /// Read the append-only event log for a request. Ordered by
    /// [`AuthorizationEvent::sequence`], oldest first.
    fn events(&self, request_id: &RequestId) -> Result<Vec<AuthorizationEvent>, StoreError>;

    /// FC-0029 §23/§24 — append a fresh [`Requirement`] to an
    /// in-flight authorization request. Rejects a terminal request
    /// (state != Waiting). Appends
    /// [`AuthorizationEventKind::RequirementAdded`] and bumps
    /// `updated_at`.
    fn add_requirement(
        &self,
        request_id: &RequestId,
        requirement: Requirement,
        at: i64,
    ) -> Result<(), StoreError>;

    /// FC-0029 §47 — atomic compare-and-set state transition.
    ///
    /// Like [`Self::set_state`] but rejects the write when the
    /// stored request's `version` does not equal
    /// `expected_version`, guarding against lost updates when
    /// two writers race to terminate the same request. On
    /// success, the request's version bumps by one.
    ///
    /// The default implementation reads the current version via
    /// [`Self::get`] and then delegates to [`Self::set_state`];
    /// backends whose native store supports atomic
    /// compare-and-swap (Continuity, a real database) SHOULD
    /// override with a true single-round-trip implementation.
    ///
    /// # Errors
    ///
    /// - [`StoreError::VersionMismatch`] when the stored
    ///   version does not equal `expected_version`. The stored
    ///   state is left unchanged.
    /// - Every error [`Self::set_state`] returns for the
    ///   underlying transition (unknown request, illegal
    ///   transition, outcome-shape mismatch).
    fn compare_and_set_state(
        &self,
        request_id: &RequestId,
        expected_version: u64,
        new_state: RequestState,
        outcome: Option<AuthorizationOutcome>,
        now: i64,
    ) -> Result<RequestSnapshot, StoreError> {
        let current = self.get(request_id)?;
        if current.version != expected_version {
            return Err(StoreError::VersionMismatch {
                request_id: request_id.clone(),
                expected: expected_version,
                actual: current.version,
            });
        }
        self.set_state(request_id, new_state, outcome, now)
    }
}

/// FC-0029 §45 error surface. Every store impl produces the same
/// error taxonomy so the manager can pattern-match without knowing
/// the backing store.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum StoreError {
    /// Bubbled from [`fc_authz_request::AuthzRequestError`] — either
    /// the request / requirement was not found, a state transition
    /// was rejected, or a value shape mismatched.
    #[error(transparent)]
    Request(#[from] AuthzRequestError),
    /// Backing store failure (Continuity commit rejected, disk full,
    /// ...). Free-form because backing stores vary. MVP's memory
    /// impl never emits this — only the trait carries it.
    #[error("store backend error: {0}")]
    Backend(String),
    /// The serialised snapshot at `from_bytes` did not deserialise
    /// cleanly. Emitted by [`MemoryAuthorizationStore::from_bytes`]
    /// on a corrupt or version-mismatched buffer.
    #[error("store deserialisation failed: {0}")]
    Deserialise(String),
    /// FC-0029 §47 — a compare-and-set operation observed a
    /// stored `version` different from the caller's expected
    /// value. The write is rejected; the stored state is
    /// unchanged. The caller SHOULD re-read the request and
    /// re-issue with the fresh version if the intended
    /// transition still applies.
    #[error(
        "request {request_id} version mismatch: expected {expected}, actual {actual}"
    )]
    VersionMismatch {
        /// The request that observed the mismatch.
        request_id: RequestId,
        /// Version the caller passed in.
        expected: u64,
        /// Version currently stored — always strictly greater
        /// than `expected` when a concurrent writer moved the
        /// request forward, or strictly less if the caller
        /// invented a version that never existed.
        actual: u64,
    },
}

/// FC-0029 §45 reference implementation. Everything lives in an
/// `Arc<Mutex<Inner>>` so a store can be shared across manager
/// instances without lifetime gymnastics. `Send + Sync` is provided
/// by the Mutex.
///
/// Not designed for high write throughput — Continuity is the target
/// for a production deployment. This impl is the correctness /
/// reference implementation the shape is validated against.
#[derive(Clone, Debug, Default)]
pub struct MemoryAuthorizationStore {
    inner: Arc<Mutex<MemoryStoreInner>>,
}

/// The wire form of a [`MemoryAuthorizationStore`]. `to_bytes` /
/// `from_bytes` round-trip through this shape via serde_json.
///
/// The `format_version` field lets the wire format evolve without
/// silently misinterpreting old bytes — the deserialiser checks
/// the value and rejects unknown ones with
/// [`StoreError::Deserialise`].
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct MemoryStoreInner {
    /// Snapshot format version. `1` for MVP; bump on schema-breaking
    /// changes (e.g. Phase 2's `AuthorizationRequest.version`
    /// field).
    #[serde(default = "default_format_version")]
    format_version: u32,
    /// Monotonic counter used to mint request ids. `1`-based —
    /// zero-valued ids would be indistinguishable from
    /// `RequestId::default()` in error surfaces.
    next_request_seq: u64,
    /// Request records, keyed by id. `BTreeMap` (not `HashMap`) so
    /// serde output is deterministically ordered — critical for the
    /// restart test that compares byte buffers.
    requests: BTreeMap<RequestId, AuthorizationRequest>,
    /// Per-request event log. Same `BTreeMap` rationale.
    events: BTreeMap<RequestId, Vec<AuthorizationEvent>>,
}

/// Wire-format-version constant. See
/// [`MemoryStoreInner::format_version`] for the version-check
/// rationale.
const MEMORY_STORE_FORMAT_VERSION: u32 = 1;

fn default_format_version() -> u32 {
    MEMORY_STORE_FORMAT_VERSION
}

impl MemoryAuthorizationStore {
    /// Empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Serialise the store to a byte buffer. Round-trips through
    /// [`MemoryAuthorizationStore::from_bytes`]. Uses serde_json —
    /// a Continuity-backed store would pick CBOR for smaller wire
    /// size, but JSON is human-readable and adequate for MVP.
    pub fn to_bytes(&self) -> Vec<u8> {
        let inner = self.inner.lock().expect("MemoryStore mutex poisoned");
        // Force the format-version tag onto the wire even on an
        // empty store so the deserialiser can validate.
        let mut snapshot = inner.clone();
        snapshot.format_version = MEMORY_STORE_FORMAT_VERSION;
        serde_json::to_vec_pretty(&snapshot).expect("serde_json cannot fail on owned data")
    }

    /// Reconstruct a store from bytes produced by
    /// [`MemoryAuthorizationStore::to_bytes`]. Rejects buffers whose
    /// `format_version` is not [`MEMORY_STORE_FORMAT_VERSION`] with
    /// [`StoreError::Deserialise`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, StoreError> {
        let inner: MemoryStoreInner = serde_json::from_slice(bytes)
            .map_err(|e| StoreError::Deserialise(e.to_string()))?;
        if inner.format_version != MEMORY_STORE_FORMAT_VERSION {
            return Err(StoreError::Deserialise(format!(
                "unknown format_version {}, expected {}",
                inner.format_version, MEMORY_STORE_FORMAT_VERSION
            )));
        }
        Ok(Self {
            inner: Arc::new(Mutex::new(inner)),
        })
    }

    /// How many requests are currently persisted. Test-oriented
    /// helper; production callers should iterate via the trait
    /// entries (which the MVP does not expose — a follow-up
    /// `list_waiting` lands in Phase 2 for the CLI).
    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .expect("MemoryStore mutex poisoned")
            .requests
            .len()
    }

    /// True if the store carries no requests.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl AuthorizationStore for MemoryAuthorizationStore {
    fn create(
        &self,
        operation_hash: fc_authz_request::OperationHash,
        requirements: Vec<Requirement>,
        now: i64,
    ) -> Result<RequestId, StoreError> {
        let mut inner = self.inner.lock().expect("MemoryStore mutex poisoned");
        inner.next_request_seq += 1;
        // FC-N naming keeps the id human-readable in test output;
        // Continuity-backed store will use a version-vector-prefixed
        // string, both fit `RequestId`'s opaque-string contract.
        let id = RequestId::new(format!("FC-{}", inner.next_request_seq));

        let request = AuthorizationRequest {
            id: id.clone(),
            operation_hash,
            state: RequestState::Waiting,
            outcome: None,
            requirements,
            created_at: now,
            updated_at: now,
            // FC-0029 §47 — every request starts at version 0.
            version: 0,
        };
        inner.requests.insert(id.clone(), request);
        inner.events.insert(
            id.clone(),
            vec![AuthorizationEvent {
                request_id: id.clone(),
                sequence: 0,
                at: now,
                kind: AuthorizationEventKind::Created,
            }],
        );
        Ok(id)
    }

    fn get(&self, request_id: &RequestId) -> Result<RequestSnapshot, StoreError> {
        let inner = self.inner.lock().expect("MemoryStore mutex poisoned");
        inner
            .requests
            .get(request_id)
            .cloned()
            .ok_or_else(|| StoreError::Request(AuthzRequestError::NotFound(request_id.clone())))
    }

    fn submit_value(
        &self,
        request_id: &RequestId,
        requirement_id: &RequirementId,
        value: SatisfiedValue,
        provenance: Provenance,
        now: i64,
    ) -> Result<RequestSnapshot, StoreError> {
        let mut inner = self.inner.lock().expect("MemoryStore mutex poisoned");
        let request = inner
            .requests
            .get_mut(request_id)
            .ok_or_else(|| StoreError::Request(AuthzRequestError::NotFound(request_id.clone())))?;
        if request.state.is_terminal() {
            return Err(StoreError::Request(AuthzRequestError::IllegalTransition(
                format!(
                    "cannot submit value on terminal request {} (state={:?})",
                    request_id, request.state
                ),
            )));
        }
        let req = request
            .requirements
            .iter_mut()
            .find(|r| &r.id == requirement_id)
            .ok_or_else(|| {
                StoreError::Request(AuthzRequestError::RequirementNotFound {
                    request: request_id.clone(),
                    requirement: requirement_id.clone(),
                })
            })?;
        if req.satisfied.is_some() {
            return Err(StoreError::Request(AuthzRequestError::IllegalTransition(
                format!(
                    "requirement {} on request {} already satisfied (MVP is single-shot)",
                    requirement_id, request_id
                ),
            )));
        }
        req.satisfied = Some(value);
        req.provenance = Some(provenance);
        request.updated_at = now;
        // FC-0029 §47 — every mutation bumps the version.
        request.version = request.version.saturating_add(1);

        // Append the event so `events()` reflects the mutation.
        let seq = inner
            .events
            .get(request_id)
            .map(|v| v.len() as u64)
            .unwrap_or(0);
        inner
            .events
            .entry(request_id.clone())
            .or_default()
            .push(AuthorizationEvent {
                request_id: request_id.clone(),
                sequence: seq,
                at: now,
                kind: AuthorizationEventKind::RequirementSatisfied {
                    requirement_id: requirement_id.clone(),
                },
            });

        Ok(inner
            .requests
            .get(request_id)
            .cloned()
            .expect("just-mutated request is present"))
    }

    fn set_state(
        &self,
        request_id: &RequestId,
        new_state: RequestState,
        outcome: Option<AuthorizationOutcome>,
        now: i64,
    ) -> Result<RequestSnapshot, StoreError> {
        let mut inner = self.inner.lock().expect("MemoryStore mutex poisoned");
        let request = inner
            .requests
            .get_mut(request_id)
            .ok_or_else(|| StoreError::Request(AuthzRequestError::NotFound(request_id.clone())))?;
        if request.state.is_terminal() {
            return Err(StoreError::Request(AuthzRequestError::IllegalTransition(
                format!(
                    "cannot transition terminal request {} (state={:?})",
                    request_id, request.state
                ),
            )));
        }
        if !new_state.is_terminal() {
            return Err(StoreError::Request(AuthzRequestError::IllegalTransition(
                format!(
                    "set_state only accepts terminal states; got {:?}",
                    new_state
                ),
            )));
        }
        // Consistency check: state and outcome variants must match.
        let outcome_ok = match (&new_state, &outcome) {
            (RequestState::Allowed, Some(AuthorizationOutcome::Allowed(_))) => true,
            (RequestState::Denied, Some(AuthorizationOutcome::Denied(_))) => true,
            (RequestState::Expired, None) => true,
            (RequestState::Cancelled, None) => true,
            _ => false,
        };
        if !outcome_ok {
            return Err(StoreError::Request(AuthzRequestError::IllegalTransition(
                format!(
                    "outcome shape does not match state: state={:?}, outcome_present={}",
                    new_state,
                    outcome.is_some()
                ),
            )));
        }

        request.state = new_state;
        request.outcome = outcome.clone();
        request.updated_at = now;
        // FC-0029 §47 — every mutation bumps the version.
        request.version = request.version.saturating_add(1);

        let seq = inner
            .events
            .get(request_id)
            .map(|v| v.len() as u64)
            .unwrap_or(0);
        let event_kind = match (&new_state, &outcome) {
            (RequestState::Allowed, _) => AuthorizationEventKind::DecisionAllowed,
            (RequestState::Denied, Some(AuthorizationOutcome::Denied(denial))) => {
                AuthorizationEventKind::DecisionDenied {
                    code: denial.code.clone(),
                }
            }
            (RequestState::Denied, _) => AuthorizationEventKind::DecisionDenied {
                code: "fc.authz.denied".to_string(),
            },
            // Expired + Cancelled are Phase 1+; MVP shouldn't hit
            // these paths, but the store should still record
            // *something* for the event log.
            _ => AuthorizationEventKind::DecisionDenied {
                code: format!("fc.authz.{:?}", new_state).to_ascii_lowercase(),
            },
        };
        inner
            .events
            .entry(request_id.clone())
            .or_default()
            .push(AuthorizationEvent {
                request_id: request_id.clone(),
                sequence: seq,
                at: now,
                kind: event_kind,
            });

        Ok(inner
            .requests
            .get(request_id)
            .cloned()
            .expect("just-mutated request is present"))
    }

    fn events(&self, request_id: &RequestId) -> Result<Vec<AuthorizationEvent>, StoreError> {
        let inner = self.inner.lock().expect("MemoryStore mutex poisoned");
        inner
            .events
            .get(request_id)
            .cloned()
            .ok_or_else(|| StoreError::Request(AuthzRequestError::NotFound(request_id.clone())))
    }

    fn add_requirement(
        &self,
        request_id: &RequestId,
        requirement: Requirement,
        at: i64,
    ) -> Result<(), StoreError> {
        let mut inner = self.inner.lock().expect("MemoryStore mutex poisoned");
        let request = inner
            .requests
            .get_mut(request_id)
            .ok_or_else(|| StoreError::Request(AuthzRequestError::NotFound(request_id.clone())))?;
        if request.state.is_terminal() {
            return Err(StoreError::Request(AuthzRequestError::IllegalTransition(
                format!(
                    "cannot add requirement to terminal request {} (state={:?})",
                    request_id, request.state
                ),
            )));
        }
        let requirement_id = requirement.id.clone();
        request.requirements.push(requirement);
        request.updated_at = at;
        // FC-0029 §47 — every mutation bumps the version.
        request.version = request.version.saturating_add(1);

        let seq = inner
            .events
            .get(request_id)
            .map(|v| v.len() as u64)
            .unwrap_or(0);
        inner
            .events
            .entry(request_id.clone())
            .or_default()
            .push(AuthorizationEvent {
                request_id: request_id.clone(),
                sequence: seq,
                at,
                kind: AuthorizationEventKind::RequirementAdded { requirement_id },
            });
        Ok(())
    }

    /// Atomic compare-and-set override: the version check and
    /// state transition run under the SAME mutex acquisition, so
    /// a concurrent writer cannot slip in between the read and
    /// the write. The default trait impl does two separate
    /// `get` + `set_state` calls which is not race-safe.
    fn compare_and_set_state(
        &self,
        request_id: &RequestId,
        expected_version: u64,
        new_state: RequestState,
        outcome: Option<AuthorizationOutcome>,
        now: i64,
    ) -> Result<RequestSnapshot, StoreError> {
        // Check version and set_state under one lock so the two
        // operations are indivisible for other writers on this
        // store. We inline the same validation set_state runs so
        // the version check happens BEFORE any state-machine
        // gate — mismatch surfaces as VersionMismatch even for a
        // request that would otherwise be rejected as
        // terminal / bad-shape.
        let mut inner = self.inner.lock().expect("MemoryStore mutex poisoned");
        let request = inner
            .requests
            .get_mut(request_id)
            .ok_or_else(|| StoreError::Request(AuthzRequestError::NotFound(request_id.clone())))?;
        if request.version != expected_version {
            return Err(StoreError::VersionMismatch {
                request_id: request_id.clone(),
                expected: expected_version,
                actual: request.version,
            });
        }
        if request.state.is_terminal() {
            return Err(StoreError::Request(AuthzRequestError::IllegalTransition(
                format!(
                    "cannot transition terminal request {} (state={:?})",
                    request_id, request.state
                ),
            )));
        }
        if !new_state.is_terminal() {
            return Err(StoreError::Request(AuthzRequestError::IllegalTransition(
                format!(
                    "compare_and_set_state only accepts terminal states; got {:?}",
                    new_state
                ),
            )));
        }
        let outcome_ok = match (&new_state, &outcome) {
            (RequestState::Allowed, Some(AuthorizationOutcome::Allowed(_))) => true,
            (RequestState::Denied, Some(AuthorizationOutcome::Denied(_))) => true,
            (RequestState::Expired, None) => true,
            (RequestState::Cancelled, None) => true,
            _ => false,
        };
        if !outcome_ok {
            return Err(StoreError::Request(AuthzRequestError::IllegalTransition(
                format!(
                    "outcome shape does not match state: state={:?}, outcome_present={}",
                    new_state,
                    outcome.is_some()
                ),
            )));
        }

        request.state = new_state;
        request.outcome = outcome.clone();
        request.updated_at = now;
        request.version = request.version.saturating_add(1);

        let seq = inner
            .events
            .get(request_id)
            .map(|v| v.len() as u64)
            .unwrap_or(0);
        let event_kind = match (&new_state, &outcome) {
            (RequestState::Allowed, _) => AuthorizationEventKind::DecisionAllowed,
            (RequestState::Denied, Some(AuthorizationOutcome::Denied(denial))) => {
                AuthorizationEventKind::DecisionDenied {
                    code: denial.code.clone(),
                }
            }
            (RequestState::Denied, _) => AuthorizationEventKind::DecisionDenied {
                code: "fc.authz.denied".to_string(),
            },
            _ => AuthorizationEventKind::DecisionDenied {
                code: format!("fc.authz.{:?}", new_state).to_ascii_lowercase(),
            },
        };
        inner
            .events
            .entry(request_id.clone())
            .or_default()
            .push(AuthorizationEvent {
                request_id: request_id.clone(),
                sequence: seq,
                at: now,
                kind: event_kind,
            });

        Ok(inner
            .requests
            .get(request_id)
            .cloned()
            .expect("just-mutated request is present"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_authz_request::{CapabilityReference, OperationHash};

    fn sample_requirement() -> Requirement {
        Requirement {
            id: RequirementId::new("R1"),
            resolver_kind: "deterministic".into(),
            attribute: "human.confirmed".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        }
    }

    #[test]
    fn create_get_returns_waiting_snapshot() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1, 2, 3]), vec![sample_requirement()], 100)
            .expect("create");
        let snap = store.get(&id).expect("get");
        assert_eq!(snap.state, RequestState::Waiting);
        assert!(snap.outcome.is_none());
        assert_eq!(snap.requirements.len(), 1);
    }

    #[test]
    fn submit_value_marks_requirement_satisfied() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        let snap = store
            .submit_value(
                &id,
                &RequirementId::new("R1"),
                SatisfiedValue::Boolean(true),
                Provenance {
                    resolver_kind: "deterministic".into(),
                    authenticated_principal: None,
                    at: 101,
                },
                101,
            )
            .expect("submit_value");
        assert_eq!(
            snap.requirements[0].satisfied,
            Some(SatisfiedValue::Boolean(true))
        );
    }

    #[test]
    fn set_state_to_allowed_records_outcome() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        let snap = store
            .set_state(
                &id,
                RequestState::Allowed,
                Some(AuthorizationOutcome::Allowed(CapabilityReference {
                    id: "cap-1".into(),
                    operation_hash: OperationHash(vec![1]),
                    ..Default::default()
                })),
                102,
            )
            .expect("set_state");
        assert_eq!(snap.state, RequestState::Allowed);
        assert!(matches!(
            snap.outcome,
            Some(AuthorizationOutcome::Allowed(_))
        ));
    }

    #[test]
    fn set_state_rejects_state_outcome_mismatch() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        let err = store
            .set_state(&id, RequestState::Allowed, None, 102)
            .unwrap_err();
        assert!(matches!(
            err,
            StoreError::Request(AuthzRequestError::IllegalTransition(_))
        ));
    }

    #[test]
    fn set_state_rejects_transition_out_of_terminal() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        store
            .set_state(
                &id,
                RequestState::Allowed,
                Some(AuthorizationOutcome::Allowed(CapabilityReference {
                    id: "cap-1".into(),
                    operation_hash: OperationHash(vec![1]),
                    ..Default::default()
                })),
                102,
            )
            .unwrap();
        // Try to transition from Allowed → Denied.
        let err = store
            .set_state(
                &id,
                RequestState::Denied,
                Some(AuthorizationOutcome::Denied(fc_authz_request::Denial {
                    code: "test".into(),
                    message: "test".into(),
                })),
                103,
            )
            .unwrap_err();
        assert!(matches!(
            err,
            StoreError::Request(AuthzRequestError::IllegalTransition(_))
        ));
    }

    #[test]
    fn events_are_ordered_and_sequenced() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        store
            .submit_value(
                &id,
                &RequirementId::new("R1"),
                SatisfiedValue::Boolean(true),
                Provenance {
                    resolver_kind: "deterministic".into(),
                    authenticated_principal: None,
                    at: 101,
                },
                101,
            )
            .unwrap();
        store
            .set_state(
                &id,
                RequestState::Allowed,
                Some(AuthorizationOutcome::Allowed(CapabilityReference {
                    id: "cap-1".into(),
                    operation_hash: OperationHash(vec![1]),
                    ..Default::default()
                })),
                102,
            )
            .unwrap();
        let events = store.events(&id).unwrap();
        assert_eq!(events.len(), 3);
        for (i, e) in events.iter().enumerate() {
            assert_eq!(e.sequence, i as u64);
        }
        assert!(matches!(events[0].kind, AuthorizationEventKind::Created));
        assert!(matches!(
            events[1].kind,
            AuthorizationEventKind::RequirementSatisfied { .. }
        ));
        assert!(matches!(
            events[2].kind,
            AuthorizationEventKind::DecisionAllowed
        ));
    }

    #[test]
    fn to_from_bytes_round_trips() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        let bytes = store.to_bytes();
        let restored = MemoryAuthorizationStore::from_bytes(&bytes).unwrap();
        let snap = restored.get(&id).expect("get on restored");
        assert_eq!(snap.state, RequestState::Waiting);
    }

    #[test]
    fn from_bytes_rejects_bad_format_version() {
        let bad = br#"{"format_version": 42, "next_request_seq": 0, "requests": {}, "events": {}}"#;
        let err = MemoryAuthorizationStore::from_bytes(bad).unwrap_err();
        assert!(matches!(err, StoreError::Deserialise(_)));
    }

    #[test]
    fn add_requirement_appends_and_logs_event() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        let extra = Requirement {
            id: RequirementId::new("R2"),
            resolver_kind: "deterministic".into(),
            attribute: "policy.approved".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        };
        store.add_requirement(&id, extra, 110).expect("add_requirement");
        let snap = store.get(&id).unwrap();
        assert_eq!(snap.requirements.len(), 2);
        assert_eq!(snap.requirements[1].id, RequirementId::new("R2"));
        assert_eq!(snap.updated_at, 110);
        let events = store.events(&id).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].sequence, 1);
        match &events[1].kind {
            AuthorizationEventKind::RequirementAdded { requirement_id } => {
                assert_eq!(requirement_id, &RequirementId::new("R2"));
            }
            other => panic!("expected RequirementAdded, got {other:?}"),
        }
    }

    #[test]
    fn add_requirement_rejects_terminal_request() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        store
            .set_state(&id, RequestState::Cancelled, None, 101)
            .unwrap();
        let extra = Requirement {
            id: RequirementId::new("R2"),
            resolver_kind: "deterministic".into(),
            attribute: "policy.approved".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        };
        let err = store.add_requirement(&id, extra, 102).unwrap_err();
        assert!(matches!(
            err,
            StoreError::Request(AuthzRequestError::IllegalTransition(_))
        ));
    }

    // ── FC-0029 §47 — optimistic-concurrency version ───────────

    fn allowed_outcome() -> AuthorizationOutcome {
        AuthorizationOutcome::Allowed(CapabilityReference {
            id: "cap-test".into(),
            operation_hash: OperationHash(vec![1]),
            ..Default::default()
        })
    }

    #[test]
    fn fresh_request_starts_at_version_zero() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        assert_eq!(store.get(&id).unwrap().version, 0);
    }

    #[test]
    fn submit_value_bumps_version() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        store
            .submit_value(
                &id,
                &RequirementId::new("R1"),
                SatisfiedValue::Boolean(true),
                Provenance {
                    resolver_kind: "test".into(),
                    authenticated_principal: None,
                    at: 101,
                },
                101,
            )
            .unwrap();
        assert_eq!(store.get(&id).unwrap().version, 1);
    }

    #[test]
    fn set_state_bumps_version() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        store
            .set_state(&id, RequestState::Cancelled, None, 101)
            .unwrap();
        assert_eq!(store.get(&id).unwrap().version, 1);
    }

    #[test]
    fn add_requirement_bumps_version() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        let extra = Requirement {
            id: RequirementId::new("R2"),
            resolver_kind: "deterministic".into(),
            attribute: "policy.approved".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        };
        store.add_requirement(&id, extra, 102).unwrap();
        assert_eq!(store.get(&id).unwrap().version, 1);
    }

    #[test]
    fn versions_accumulate_across_mixed_mutations() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        // submit_value → v=1
        store
            .submit_value(
                &id,
                &RequirementId::new("R1"),
                SatisfiedValue::Boolean(true),
                Provenance {
                    resolver_kind: "test".into(),
                    authenticated_principal: None,
                    at: 101,
                },
                101,
            )
            .unwrap();
        // add_requirement → v=2
        let extra = Requirement {
            id: RequirementId::new("R2"),
            resolver_kind: "test".into(),
            attribute: "policy.approved".into(),
            details: None,
            satisfied: None,
            provenance: None,
            target_principal: None,
        };
        store.add_requirement(&id, extra, 102).unwrap();
        // set_state → v=3
        store
            .set_state(
                &id,
                RequestState::Allowed,
                Some(allowed_outcome()),
                103,
            )
            .unwrap();
        assert_eq!(store.get(&id).unwrap().version, 3);
    }

    #[test]
    fn compare_and_set_state_succeeds_at_expected_version() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        let outcome = store
            .compare_and_set_state(
                &id,
                0, // fresh request is at version 0
                RequestState::Cancelled,
                None,
                101,
            )
            .unwrap();
        assert_eq!(outcome.state, RequestState::Cancelled);
        assert_eq!(outcome.version, 1);
    }

    #[test]
    fn compare_and_set_state_rejects_stale_expected() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        // Bump version by one via a submit — now v=1.
        store
            .submit_value(
                &id,
                &RequirementId::new("R1"),
                SatisfiedValue::Boolean(true),
                Provenance {
                    resolver_kind: "test".into(),
                    authenticated_principal: None,
                    at: 101,
                },
                101,
            )
            .unwrap();
        // A caller that read at v=0 tries to CAS with expected=0.
        let err = store
            .compare_and_set_state(
                &id,
                0,
                RequestState::Cancelled,
                None,
                102,
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::VersionMismatch { .. }));
        // State + version unchanged after the rejection.
        let snap = store.get(&id).unwrap();
        assert_eq!(snap.state, RequestState::Waiting);
        assert_eq!(snap.version, 1);
    }

    #[test]
    fn compare_and_set_state_version_mismatch_carries_both_values() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        store
            .submit_value(
                &id,
                &RequirementId::new("R1"),
                SatisfiedValue::Boolean(true),
                Provenance {
                    resolver_kind: "test".into(),
                    authenticated_principal: None,
                    at: 101,
                },
                101,
            )
            .unwrap();
        let err = store
            .compare_and_set_state(&id, 42, RequestState::Cancelled, None, 102)
            .unwrap_err();
        match err {
            StoreError::VersionMismatch {
                request_id,
                expected,
                actual,
            } => {
                assert_eq!(request_id, id);
                assert_eq!(expected, 42);
                assert_eq!(actual, 1);
            }
            other => panic!("expected VersionMismatch, got {other:?}"),
        }
    }

    #[test]
    fn snapshot_round_trip_preserves_version() {
        let store = MemoryAuthorizationStore::new();
        let id = store
            .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
            .unwrap();
        store
            .submit_value(
                &id,
                &RequirementId::new("R1"),
                SatisfiedValue::Boolean(true),
                Provenance {
                    resolver_kind: "test".into(),
                    authenticated_principal: None,
                    at: 101,
                },
                101,
            )
            .unwrap();
        let bytes = store.to_bytes();
        let restored = MemoryAuthorizationStore::from_bytes(&bytes).unwrap();
        assert_eq!(restored.get(&id).unwrap().version, 1);
    }

    #[test]
    fn pre_phase_2_snapshots_decode_with_version_zero() {
        // A hand-crafted MVP snapshot that predates the `version`
        // field — the additive `#[serde(default)]` on
        // AuthorizationRequest.version must fill in `0` so
        // Continuity restores from the wire form still work.
        let raw = br#"{
            "format_version": 1,
            "next_request_seq": 1,
            "requests": {
                "FC-1": {
                    "id": "FC-1",
                    "operation_hash": [1],
                    "state": "waiting",
                    "outcome": null,
                    "requirements": [],
                    "created_at": 100,
                    "updated_at": 100
                }
            },
            "events": {
                "FC-1": [
                    {"request_id": "FC-1", "sequence": 0, "at": 100,
                     "kind": {"kind": "created"}}
                ]
            }
        }"#;
        let restored = MemoryAuthorizationStore::from_bytes(raw).unwrap();
        let snap = restored.get(&RequestId::new("FC-1")).unwrap();
        assert_eq!(
            snap.version, 0,
            "pre-Phase-2 snapshot must decode with version=0 for a live upgrade"
        );
    }
}
