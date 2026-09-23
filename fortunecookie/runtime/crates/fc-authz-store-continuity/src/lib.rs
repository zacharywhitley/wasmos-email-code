//! FC-0029 §45 Stage 5 — Continuity-backed [`AuthorizationStore`].
//!
//! This crate exists so downstream callers can name the type in
//! their store selection (e.g. `Arc<dyn AuthorizationStore> =
//! ContinuityAuthorizationStore::new()`) without compiling in the
//! Continuity dependency graph unconditionally.
//!
//! # Feature `continuity`
//!
//! Off by default. When off, [`ContinuityAuthorizationStore`] is a
//! zero-sized struct whose only constructor panics; the
//! [`AuthorizationStore`] trait impl unconditionally returns
//! [`StoreError::Backend`] with the "requires `continuity` feature"
//! message. Standalone FortuneCookie builds compile without the
//! wasm-continuity crate graph.
//!
//! When on, the store is backed by
//! [`wasm_continuity_kv_backend::KvStore`] — an op-id-keyed KV store
//! with a journal and snapshot/restore. Each authorization mutation
//! is issued as a [`KvOp`] with a stable op-id, so the journal both
//! records the applied sequence (for reconciliation across a
//! continuity boundary) and the durable state (for
//! [`to_bytes`](ContinuityAuthorizationStore::to_bytes) /
//! [`from_bytes`](ContinuityAuthorizationStore::from_bytes)).

use fc_authz_request::{
    AuthorizationEvent, AuthorizationOutcome, OperationHash, Provenance, RequestId, RequestSnapshot,
    RequestState, Requirement, RequirementId, SatisfiedValue,
};
use fc_authz_store::{AuthorizationStore, StoreError};

/// Continuity-backed [`AuthorizationStore`]. See crate-level docs.
///
/// The type is intentionally opaque — construction goes through
/// [`ContinuityAuthorizationStore::new`] so future evolution (a
/// version field for optimistic concurrency, a driver handle when
/// the crate wires into the freeze/restore flow) can extend the
/// backing without breaking callers.
pub struct ContinuityAuthorizationStore {
    #[cfg(feature = "continuity")]
    inner: continuity_impl::Inner,
    // Zero-sized without the `continuity` feature — the stub-only
    // build carries no state.
    #[cfg(not(feature = "continuity"))]
    _private: (),
}

impl ContinuityAuthorizationStore {
    /// Construct a store. Panics without the `continuity` feature
    /// enabled — FC-0029 §1 preserves "FortuneCookie usable outside
    /// WasmOS", so the default posture is a compile-time stub rather
    /// than a silent fallback to memory.
    pub fn new() -> Self {
        #[cfg(not(feature = "continuity"))]
        {
            panic!(
                "ContinuityAuthorizationStore requires the `continuity` feature. \
                 Standalone FortuneCookie builds should use \
                 `fc_authz_store::MemoryAuthorizationStore` instead; \
                 wasmos integrations enable this feature after adding \
                 the wasm-continuity sibling workspace."
            );
        }
        #[cfg(feature = "continuity")]
        Self {
            inner: continuity_impl::Inner::new(),
        }
    }

    /// Serialise the store to a byte buffer. Round-trips through
    /// [`from_bytes`](Self::from_bytes) via the KV store's
    /// snapshot/restore path — the returned bytes carry every
    /// applied op's outcome in the journal so a caller that lost the
    /// acknowledgement across the continuity boundary can still
    /// reconcile.
    ///
    /// Without the `continuity` feature this returns an empty
    /// buffer — the store carries no state to serialise.
    pub fn to_bytes(&self) -> Vec<u8> {
        #[cfg(not(feature = "continuity"))]
        {
            Vec::new()
        }
        #[cfg(feature = "continuity")]
        {
            self.inner.to_bytes()
        }
    }

    /// Reconstruct a store from bytes produced by
    /// [`to_bytes`](Self::to_bytes). Rejects buffers whose
    /// `format_version` is not the current
    /// [`SNAPSHOT_FORMAT_VERSION`] with
    /// [`StoreError::Deserialise`].
    ///
    /// Without the `continuity` feature this returns a
    /// [`StoreError::Backend`] carrying [`FEATURE_DISABLED_MESSAGE`]
    /// — the stub carries no state, so restoring from a snapshot
    /// would be lossy.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            let _ = bytes;
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            Ok(Self {
                inner: continuity_impl::Inner::from_bytes(bytes)?,
            })
        }
    }
}

impl Default for ContinuityAuthorizationStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Sentinel error string surfaced when the trait impl is invoked
/// without the `continuity` feature. Kept as a constant so callers
/// can pattern-match on it if they want to distinguish "backend
/// unavailable" from other [`StoreError::Backend`] failures.
pub const FEATURE_DISABLED_MESSAGE: &str =
    "ContinuityAuthorizationStore trait impl requires the `continuity` feature";

/// Snapshot format version stamped into every
/// [`ContinuityAuthorizationStore::to_bytes`] payload. Mirrors
/// `fc_authz_store::MemoryAuthorizationStore`'s versioning — bump on
/// schema-breaking changes and reject unknown values on
/// [`ContinuityAuthorizationStore::from_bytes`].
pub const SNAPSHOT_FORMAT_VERSION: u32 = 1;

impl AuthorizationStore for ContinuityAuthorizationStore {
    fn create(
        &self,
        operation_hash: OperationHash,
        requirements: Vec<Requirement>,
        now: i64,
    ) -> Result<RequestId, StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            let _ = (operation_hash, requirements, now);
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            self.inner.create(operation_hash, requirements, now)
        }
    }

    fn get(&self, request_id: &RequestId) -> Result<RequestSnapshot, StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            let _ = request_id;
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            self.inner.get(request_id)
        }
    }

    fn submit_value(
        &self,
        request_id: &RequestId,
        requirement_id: &RequirementId,
        value: SatisfiedValue,
        provenance: Provenance,
        now: i64,
    ) -> Result<RequestSnapshot, StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            let _ = (request_id, requirement_id, value, provenance, now);
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            self.inner
                .submit_value(request_id, requirement_id, value, provenance, now)
        }
    }

    fn set_state(
        &self,
        request_id: &RequestId,
        new_state: RequestState,
        outcome: Option<AuthorizationOutcome>,
        now: i64,
    ) -> Result<RequestSnapshot, StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            let _ = (request_id, new_state, outcome, now);
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            self.inner.set_state(request_id, new_state, outcome, now)
        }
    }

    fn events(&self, request_id: &RequestId) -> Result<Vec<AuthorizationEvent>, StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            let _ = request_id;
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            self.inner.events(request_id)
        }
    }

    fn add_requirement(
        &self,
        request_id: &RequestId,
        requirement: Requirement,
        at: i64,
    ) -> Result<(), StoreError> {
        #[cfg(not(feature = "continuity"))]
        {
            let _ = (request_id, requirement, at);
            Err(StoreError::Backend(FEATURE_DISABLED_MESSAGE.into()))
        }
        #[cfg(feature = "continuity")]
        {
            self.inner.add_requirement(request_id, requirement, at)
        }
    }
}

#[cfg(feature = "continuity")]
mod continuity_impl {
    //! Real Continuity-backed store body.
    //!
    //! Persistence maps AuthorizationStore ops onto
    //! [`wasm_continuity_kv_backend::KvStore`] as follows:
    //!
    //! * Namespace `fc-authz/requests` holds one entry per request,
    //!   keyed by `RequestId` string, valued as serde_json bytes of
    //!   [`AuthorizationRequest`]. Each mutation is a full rewrite —
    //!   the op journal preserves the transition history.
    //! * Namespace `fc-authz/events` holds the event log for each
    //!   request, keyed the same way, valued as serde_json bytes of
    //!   `Vec<AuthorizationEvent>`.
    //! * Namespace `fc-authz/meta` holds bookkeeping values (the
    //!   next request sequence number and the request-id index).
    //!
    //! Every mutation issues a [`KvOp`] with a monotonic op-id, so
    //! the KV journal both records the applied sequence for
    //! reconciliation and carries the durable state for
    //! snapshot/restore.

    use std::sync::{Mutex, atomic::AtomicU64};

    use fc_authz_request::{
        AuthorizationEvent, AuthorizationEventKind, AuthorizationOutcome, AuthorizationRequest,
        AuthzRequestError, OperationHash, Provenance, RequestId, RequestSnapshot, RequestState,
        Requirement, RequirementId, SatisfiedValue,
    };
    use fc_authz_store::StoreError;
    use serde::{Deserialize, Serialize};
    use wasm_continuity_kv_backend::{KvError, KvOp, KvOpKind, KvOpOutcome, KvSnapshot, KvStore};

    use super::SNAPSHOT_FORMAT_VERSION;

    /// KV namespace for `RequestId → serde_json(AuthorizationRequest)`.
    const NS_REQUESTS: &str = "fc-authz/requests";
    /// KV namespace for `RequestId → serde_json(Vec<AuthorizationEvent>)`.
    const NS_EVENTS: &str = "fc-authz/events";
    /// KV namespace for store metadata: sequence counter and id index.
    const NS_META: &str = "fc-authz/meta";
    /// Metadata key for the monotonic request-id sequence counter.
    const META_NEXT_SEQ: &str = "next_request_seq";
    /// Metadata key for the JSON-encoded ordered id list; kept
    /// separately so a snapshot deserialised into a fresh store can
    /// enumerate requests without scanning the KV.
    const META_ID_INDEX: &str = "id_index";
    /// Metadata key for the snapshot format version stamp.
    const META_FORMAT_VERSION: &str = "format_version";

    /// Extract the highest `fc-authz-op-N` sequence number recorded
    /// in the KV journal, so a restored store can resume issuing ops
    /// without colliding with previously-journalled ids.
    fn max_op_seq_after(kv: &KvStore) -> u64 {
        let mut max = 0u64;
        for id in kv.journal_ids() {
            if let Some(rest) = id.strip_prefix("fc-authz-op-") {
                if let Ok(n) = rest.parse::<u64>() {
                    if n + 1 > max {
                        max = n + 1;
                    }
                }
            }
        }
        max
    }

    /// Wire form of the store carried by
    /// [`to_bytes`](Inner::to_bytes) / [`from_bytes`](Inner::from_bytes).
    ///
    /// Wrapping the [`KvSnapshot`] in an outer struct lets us stamp a
    /// `format_version` at the fc-authz layer without depending on the
    /// KV backend's own on-wire versioning story.
    #[derive(Serialize, Deserialize)]
    struct WireSnapshot {
        format_version: u32,
        kv: KvSnapshot,
    }

    /// The real store body. Held behind a `Mutex` because
    /// AuthorizationStore ops need read-modify-write semantics
    /// (submit_value / set_state validate the current state before
    /// writing) that the KV backend's per-op interior locking does
    /// not compose into.
    pub struct Inner {
        kv: Mutex<KvStore>,
        // Monotonic counter for KvOp ids. Op-ids only need to be
        // unique within the journal — a per-process atomic beats
        // pulling in `uuid` for a store that already uses BTreeMap
        // for determinism.
        op_seq: AtomicU64,
    }

    impl Inner {
        pub fn new() -> Self {
            let kv = KvStore::new();
            kv.create_namespace(NS_REQUESTS);
            kv.create_namespace(NS_EVENTS);
            kv.create_namespace(NS_META);
            Self {
                kv: Mutex::new(kv),
                op_seq: AtomicU64::new(0),
            }
        }

        pub fn to_bytes(&self) -> Vec<u8> {
            let kv = self.kv.lock().expect("continuity KV mutex poisoned");
            let snap = WireSnapshot {
                format_version: SNAPSHOT_FORMAT_VERSION,
                kv: kv.snapshot(),
            };
            serde_json::to_vec_pretty(&snap).expect("serde_json cannot fail on owned data")
        }

        pub fn from_bytes(bytes: &[u8]) -> Result<Self, StoreError> {
            let snap: WireSnapshot = serde_json::from_slice(bytes)
                .map_err(|e| StoreError::Deserialise(e.to_string()))?;
            if snap.format_version != SNAPSHOT_FORMAT_VERSION {
                return Err(StoreError::Deserialise(format!(
                    "unknown format_version {}, expected {}",
                    snap.format_version, SNAPSHOT_FORMAT_VERSION
                )));
            }
            let kv = KvStore::restore(snap.kv);
            // KvStore::apply short-circuits on any op-id already in
            // the journal — the KV backend's replay-safety
            // guarantee. Advance the counter past every op-id we've
            // ever issued so newly-generated ops do not collide with
            // the persisted journal.
            let next_seq = max_op_seq_after(&kv);
            Ok(Self {
                kv: Mutex::new(kv),
                op_seq: AtomicU64::new(next_seq),
            })
        }

        pub fn create(
            &self,
            operation_hash: OperationHash,
            requirements: Vec<Requirement>,
            now: i64,
        ) -> Result<RequestId, StoreError> {
            let kv = self.kv.lock().expect("continuity KV mutex poisoned");
            let next_seq = self.read_next_seq(&kv)? + 1;
            let id = RequestId::new(format!("FC-{}", next_seq));

            let request = AuthorizationRequest {
                id: id.clone(),
                operation_hash,
                state: RequestState::Waiting,
                outcome: None,
                requirements,
                created_at: now,
                updated_at: now,
                // FC-0029 §47 — fresh requests start at version 0.
                // The continuity backend's mutating paths (submit_value,
                // set_state, add_requirement) MUST bump this counter
                // on every commit; the reference MemoryStore's tests
                // are the shape-spec continuity should mirror.
                version: 0,
            };
            let events = vec![AuthorizationEvent {
                request_id: id.clone(),
                sequence: 0,
                at: now,
                kind: AuthorizationEventKind::Created,
            }];

            self.put(&kv, NS_REQUESTS, id.to_string(), &request)?;
            self.put(&kv, NS_EVENTS, id.to_string(), &events)?;
            self.put(&kv, NS_META, META_NEXT_SEQ.to_string(), &next_seq)?;
            self.put(
                &kv,
                NS_META,
                META_FORMAT_VERSION.to_string(),
                &SNAPSHOT_FORMAT_VERSION,
            )?;

            let mut index = self.read_id_index(&kv)?;
            index.push(id.to_string());
            self.put(&kv, NS_META, META_ID_INDEX.to_string(), &index)?;

            Ok(id)
        }

        pub fn get(&self, request_id: &RequestId) -> Result<RequestSnapshot, StoreError> {
            let kv = self.kv.lock().expect("continuity KV mutex poisoned");
            self.load_request(&kv, request_id)
        }

        pub fn submit_value(
            &self,
            request_id: &RequestId,
            requirement_id: &RequirementId,
            value: SatisfiedValue,
            provenance: Provenance,
            now: i64,
        ) -> Result<RequestSnapshot, StoreError> {
            let kv = self.kv.lock().expect("continuity KV mutex poisoned");
            let mut request = self.load_request(&kv, request_id)?;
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

            let mut events = self.load_events(&kv, request_id)?;
            let seq = events.len() as u64;
            events.push(AuthorizationEvent {
                request_id: request_id.clone(),
                sequence: seq,
                at: now,
                kind: AuthorizationEventKind::RequirementSatisfied {
                    requirement_id: requirement_id.clone(),
                },
            });

            self.put(&kv, NS_REQUESTS, request_id.to_string(), &request)?;
            self.put(&kv, NS_EVENTS, request_id.to_string(), &events)?;
            Ok(request)
        }

        pub fn set_state(
            &self,
            request_id: &RequestId,
            new_state: RequestState,
            outcome: Option<AuthorizationOutcome>,
            now: i64,
        ) -> Result<RequestSnapshot, StoreError> {
            let kv = self.kv.lock().expect("continuity KV mutex poisoned");
            let mut request = self.load_request(&kv, request_id)?;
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

            let mut events = self.load_events(&kv, request_id)?;
            let seq = events.len() as u64;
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
            events.push(AuthorizationEvent {
                request_id: request_id.clone(),
                sequence: seq,
                at: now,
                kind: event_kind,
            });

            self.put(&kv, NS_REQUESTS, request_id.to_string(), &request)?;
            self.put(&kv, NS_EVENTS, request_id.to_string(), &events)?;
            Ok(request)
        }

        pub fn events(
            &self,
            request_id: &RequestId,
        ) -> Result<Vec<AuthorizationEvent>, StoreError> {
            let kv = self.kv.lock().expect("continuity KV mutex poisoned");
            self.load_events(&kv, request_id)
        }

        pub fn add_requirement(
            &self,
            request_id: &RequestId,
            requirement: Requirement,
            at: i64,
        ) -> Result<(), StoreError> {
            let kv = self.kv.lock().expect("continuity KV mutex poisoned");
            let mut request = self.load_request(&kv, request_id)?;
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

            let mut events = self.load_events(&kv, request_id)?;
            let seq = events.len() as u64;
            events.push(AuthorizationEvent {
                request_id: request_id.clone(),
                sequence: seq,
                at,
                kind: AuthorizationEventKind::RequirementAdded { requirement_id },
            });

            self.put(&kv, NS_REQUESTS, request_id.to_string(), &request)?;
            self.put(&kv, NS_EVENTS, request_id.to_string(), &events)?;
            Ok(())
        }

        // --- helpers -----------------------------------------------------

        fn next_op_id(&self) -> String {
            let n = self
                .op_seq
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            format!("fc-authz-op-{}", n)
        }

        fn put<T: Serialize>(
            &self,
            kv: &KvStore,
            namespace: &str,
            key: String,
            value: &T,
        ) -> Result<(), StoreError> {
            let bytes = serde_json::to_vec(value)
                .map_err(|e| StoreError::Backend(format!("serialize {}: {}", namespace, e)))?;
            let op = KvOp {
                id: self.next_op_id(),
                idempotency_key: None,
                kind: KvOpKind::Put {
                    namespace: namespace.to_string(),
                    key,
                    value: bytes,
                },
            };
            self.apply(kv, op).map(|_| ())
        }

        fn get_bytes(
            &self,
            kv: &KvStore,
            namespace: &str,
            key: String,
        ) -> Result<Option<Vec<u8>>, StoreError> {
            let op = KvOp {
                id: self.next_op_id(),
                idempotency_key: None,
                kind: KvOpKind::Get {
                    namespace: namespace.to_string(),
                    key,
                },
            };
            match self.apply(kv, op)? {
                KvOpOutcome::Committed { previous } => Ok(previous),
                KvOpOutcome::Rejected { reason } => {
                    Err(StoreError::Backend(format!("KV get rejected: {}", reason)))
                }
                KvOpOutcome::Uncertain => Err(StoreError::Backend(
                    "KV get returned Uncertain — read consistency broken".into(),
                )),
            }
        }

        fn apply(&self, kv: &KvStore, op: KvOp) -> Result<KvOpOutcome, StoreError> {
            kv.apply(op).map_err(|e| match e {
                KvError::UnknownNamespace(ns) => {
                    StoreError::Backend(format!("continuity KV missing namespace: {}", ns))
                }
                KvError::InjectedBeforeCommit => {
                    StoreError::Backend("continuity KV injected pre-commit failure".into())
                }
            })
        }

        fn load_request(
            &self,
            kv: &KvStore,
            request_id: &RequestId,
        ) -> Result<AuthorizationRequest, StoreError> {
            let bytes = self
                .get_bytes(kv, NS_REQUESTS, request_id.to_string())?
                .ok_or_else(|| {
                    StoreError::Request(AuthzRequestError::NotFound(request_id.clone()))
                })?;
            serde_json::from_slice(&bytes).map_err(|e| {
                StoreError::Backend(format!("deserialize request {}: {}", request_id, e))
            })
        }

        fn load_events(
            &self,
            kv: &KvStore,
            request_id: &RequestId,
        ) -> Result<Vec<AuthorizationEvent>, StoreError> {
            let bytes = self
                .get_bytes(kv, NS_EVENTS, request_id.to_string())?
                .ok_or_else(|| {
                    StoreError::Request(AuthzRequestError::NotFound(request_id.clone()))
                })?;
            serde_json::from_slice(&bytes).map_err(|e| {
                StoreError::Backend(format!("deserialize events {}: {}", request_id, e))
            })
        }

        fn read_next_seq(&self, kv: &KvStore) -> Result<u64, StoreError> {
            match self.get_bytes(kv, NS_META, META_NEXT_SEQ.to_string())? {
                Some(bytes) => serde_json::from_slice(&bytes)
                    .map_err(|e| StoreError::Backend(format!("deserialize next_seq: {}", e))),
                None => Ok(0),
            }
        }

        fn read_id_index(&self, kv: &KvStore) -> Result<Vec<String>, StoreError> {
            match self.get_bytes(kv, NS_META, META_ID_INDEX.to_string())? {
                Some(bytes) => serde_json::from_slice(&bytes)
                    .map_err(|e| StoreError::Backend(format!("deserialize id_index: {}", e))),
                None => Ok(Vec::new()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(feature = "continuity"))]
    mod stub {
        use super::*;

        #[test]
        #[should_panic(expected = "requires the `continuity` feature")]
        fn new_without_feature_panics() {
            let _ = ContinuityAuthorizationStore::new();
        }

        #[test]
        fn feature_disabled_message_is_exported() {
            assert!(FEATURE_DISABLED_MESSAGE.contains("continuity"));
        }
    }

    #[cfg(feature = "continuity")]
    mod continuity_feature {
        use super::*;
        use fc_authz_request::{
            AuthorizationEventKind, CapabilityReference, Denial, OperationHash, Provenance,
            RequirementId, SatisfiedValue,
        };
        use fc_authz_store::AuthorizationStore;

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
            let store = ContinuityAuthorizationStore::new();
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
            let store = ContinuityAuthorizationStore::new();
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
                        response_id: None,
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
            let store = ContinuityAuthorizationStore::new();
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
            let store = ContinuityAuthorizationStore::new();
            let id = store
                .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
                .unwrap();
            let err = store
                .set_state(&id, RequestState::Allowed, None, 102)
                .unwrap_err();
            assert!(matches!(
                err,
                StoreError::Request(fc_authz_request::AuthzRequestError::IllegalTransition(_))
            ));
        }

        #[test]
        fn set_state_rejects_transition_out_of_terminal() {
            let store = ContinuityAuthorizationStore::new();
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
            let err = store
                .set_state(
                    &id,
                    RequestState::Denied,
                    Some(AuthorizationOutcome::Denied(Denial {
                        code: "test".into(),
                        message: "test".into(),
                    })),
                    103,
                )
                .unwrap_err();
            assert!(matches!(
                err,
                StoreError::Request(fc_authz_request::AuthzRequestError::IllegalTransition(_))
            ));
        }

        #[test]
        fn events_are_ordered_and_sequenced() {
            let store = ContinuityAuthorizationStore::new();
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
                        response_id: None,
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
        fn restart_and_recover_via_snapshot() {
            // FC-0029 §75 acceptance surface — round-trip through
            // to_bytes / from_bytes preserves the full request +
            // event state, so a caller that lost the continuity
            // boundary can rehydrate and keep going.
            let src = ContinuityAuthorizationStore::new();
            let id1 = src
                .create(OperationHash(vec![1]), vec![sample_requirement()], 100)
                .unwrap();
            let id2 = src
                .create(OperationHash(vec![2]), vec![sample_requirement()], 100)
                .unwrap();
            src.submit_value(
                &id1,
                &RequirementId::new("R1"),
                SatisfiedValue::Boolean(true),
                Provenance {
                    resolver_kind: "deterministic".into(),
                    authenticated_principal: None,
                    at: 101,
                    response_id: None,
                },
                101,
            )
            .unwrap();
            src.set_state(
                &id1,
                RequestState::Allowed,
                Some(AuthorizationOutcome::Allowed(CapabilityReference {
                    id: "cap-1".into(),
                    operation_hash: OperationHash(vec![1]),
                    ..Default::default()
                })),
                102,
            )
            .unwrap();

            let bytes = src.to_bytes();
            let restored = ContinuityAuthorizationStore::from_bytes(&bytes)
                .expect("from_bytes should accept a fresh snapshot");

            let snap1 = restored.get(&id1).expect("id1 present after restore");
            assert_eq!(snap1.state, RequestState::Allowed);
            let snap2 = restored.get(&id2).expect("id2 present after restore");
            assert_eq!(snap2.state, RequestState::Waiting);

            let events1 = restored.events(&id1).unwrap();
            assert_eq!(events1.len(), 3);
        }

        #[test]
        fn from_bytes_rejects_unknown_format_version() {
            // Hand-craft a wire payload with an unknown
            // format_version to prove the version gate rejects it.
            let bogus = serde_json::json!({
                "format_version": 999u32,
                "kv": { "namespaces": {}, "journal": {}, "op_order": [] },
            });
            let bytes = serde_json::to_vec(&bogus).unwrap();
            match ContinuityAuthorizationStore::from_bytes(&bytes) {
                Err(StoreError::Deserialise(_)) => {}
                Err(other) => panic!("expected Deserialise, got {:?}", other),
                Ok(_) => panic!("expected an error"),
            }
        }

        #[test]
        fn get_missing_request_returns_not_found() {
            let store = ContinuityAuthorizationStore::new();
            let err = store.get(&RequestId::new("nope")).unwrap_err();
            assert!(matches!(
                err,
                StoreError::Request(fc_authz_request::AuthzRequestError::NotFound(_))
            ));
        }
    }
}
