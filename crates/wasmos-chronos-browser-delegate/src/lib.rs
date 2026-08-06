//! `wasmos-chronos-browser-delegate` — browser-flavour Chronos client
//! that delegates every mutating scheduler call to a remote WasmOS
//! node satisfying durability requirements (ADR-0015 §Rollout S7
//! browser-scheduling side).
//!
//! # Why delegate?
//!
//! Chronos's spec §16 pins at-least-once delivery and requires the
//! store to survive process restart. A Chronos instance running
//! **inside a browser** (via `browser-wasi` Layer-2) cannot honour
//! either invariant on its own:
//!
//! * `LocalStorage` / `IndexedDB` are per-origin and vanish on
//!   private-mode close or a device swap. There is no equivalent of
//!   SQLite WAL + fsync for durability.
//! * There is no cluster to fence claims against — a browser tab
//!   dropped by the OS mid-execution has no way to hand ownership to
//!   another worker without a coordinator to hand ownership TO.
//!
//! Chronos spec §24 ("browser scheduling model") therefore names four
//! durability tiers — `ephemeral`, `restart-durable`, `node-durable`,
//! `cluster-durable` — and only the `ephemeral` tier is safe to
//! satisfy locally in a browser. For every other tier, the browser
//! flavour delegates to a remote WasmOS endpoint that DOES have the
//! substrate to honour the guarantee. This crate is the client-side
//! seam for that delegation.
//!
//! # What this crate ships
//!
//! * [`RemoteChronosBackend`] — the trait a browser embedder implements
//!   against whatever transport it has (WebSocket, HTTP fetch,
//!   postMessage, in-process channel). Semantic API mirroring Chronos
//!   spec §28's scheduler surface, one method per procedure. The
//!   trait's minimum viable subset (`create-job`, `get-job`,
//!   `list-jobs`) has a real HTTP transport wired below; the mutating
//!   ops (`update-job` / `pause-job` / `resume-job` / `delete-job` /
//!   `cancel-execution`) have default methods that return
//!   [`SchedulerError::UnsupportedGuarantee`] so a caller who
//!   accidentally exercises them gets a stable, operator-greppable
//!   error rather than a compile break — extending the trait in a
//!   later landing will not break existing impls.
//! * [`BrowserChronosDelegate`] — the browser-side facade. Wraps a
//!   `RemoteChronosBackend` and exposes the scheduler surface
//!   Chronos-in-browser calls instead of hitting a local
//!   [`ChronosStore`](wasmos_chronos::store::ChronosStore).
//! * [`InProcessBackend`] — a testing / smoke backend that wraps a
//!   local `InMemoryStore`. Proves that the delegation seam round-trips
//!   faithfully; used by the smoke test in
//!   `tests/browser_delegate_roundtrip.rs`.
//! * `wire` — the JSON envelope shape a remote WasmOS node must
//!   accept + emit to be compatible with the HTTP backend below. Pure
//!   serde types, no transport dep.
//! * `wasi_http::WasiHttpBackend` (behind the `wasi-http` feature) —
//!   the real HTTP transport. POSTs each RPC's [`wire`]-serialized
//!   request to `<endpoint>/<procedure>` via
//!   `wasi:http/outgoing-handler`. Under `~/git/browser-wasi/` Phase
//!   2 that surface is backed by `browser:fetch/fetch@0.2.0`; a
//!   wasm-component built for `wasm32-wasip2` and linked against this
//!   crate runs in a browser verbatim.
//!
//! # Trait choice: why NOT impl `ChronosStore` directly
//!
//! `ChronosStore` is a 30-method surface spanning jobs, occurrences,
//! executions, claims, and retention (`create_job`,
//! `materialize_occurrences`, `create_execution`, `scan_due_jobs`, and
//! ~25 more). A browser flavour that shipped stub impls of all thirty
//! would be more scaffolding than substance. Instead, we introduce
//! [`RemoteChronosBackend`] — a narrow semantic surface matching
//! Chronos spec §28's scheduler interface (the caller-facing WIT
//! `interface scheduler`), which is the actual surface a browser
//! caller invokes. `ChronosStore` is a persistence-level trait; the
//! browser delegate lives one layer up, at the scheduler-API level.
//! When browser-wasi lands the real transport, wiring this crate into
//! the Chronos-in-browser dispatcher is a one-liner (swap the
//! [`ChronosStore`] handle on the local Chronos with a
//! [`BrowserChronosDelegate`]-backed adaptor), not a 30-method
//! rewrite.
//!
//! # Delegation posture
//!
//! * **Mutations:** always delegated. The browser flavour never writes
//!   to a local store — anything durable-worthy MUST cross the wire.
//! * **Reads:** the shape-baseline delegates all reads too (via the
//!   `RemoteChronosBackend` read methods, which default to
//!   [`SchedulerError::UnsupportedGuarantee`]). A future landing may
//!   introduce an optional read-through cache; documenting the tradeoff
//!   here so an operator investigating cache-freshness questions has
//!   the design intent recorded.
//! * **Failure mode:** transport-level errors (network, server crash,
//!   RPC timeout) surface as [`SchedulerError::StorageError`] — the
//!   remote is the "storage" from the browser flavour's point of
//!   view. Retries are the caller's concern; this crate does not
//!   retry on their behalf.
//!
//! # Operator-greppable error codes
//!
//! * `browser-delegate: backend rejected {op}: ...` —
//!   [`SchedulerError::StorageError`] carrying the wrapped backend
//!   error (transport-level failure, JSON decode failure, HTTP 5xx
//!   without a decodable [`SchedulerError`] body).
//! * `browser-delegate: {op} not wired by this backend ...` —
//!   [`SchedulerError::UnsupportedGuarantee`] returned by the default
//!   impls of the not-yet-wired methods on [`RemoteChronosBackend`].
//!
//! # Wiring recipe
//!
//! See the crate README for the runnable equivalent.
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_chronos_browser_delegate::{
//!     BrowserChronosDelegate, InProcessBackend,
//! };
//! use wasmos_chronos::store::InMemoryStore;
//!
//! // Substrate the "remote node" would use. In production this is a
//! // real WasmOS node reachable over the transport of your choice.
//! let remote_store = Arc::new(InMemoryStore::default());
//! let backend = Arc::new(InProcessBackend::new(remote_store));
//! let delegate = BrowserChronosDelegate::new(backend);
//!
//! // From the browser: call the same scheduler surface as any Chronos
//! // caller. The delegate ships the request across the wire and
//! // returns whatever the remote node produced.
//! let job = delegate.create_job(spec, principal, now)?;
//! ```
//!
//! [`ChronosStore`]: wasmos_chronos::store::ChronosStore

#![forbid(unsafe_code)]
#![warn(clippy::pedantic)]
#![warn(missing_docs)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

use std::sync::Arc;

use wasmos_chronos::store::{ChronosStore, JobPage, JobsFilter};
use wasmos_chronos::types::{
    Datetime, ExecutionId, Job, JobId, JobSpec, PrincipalRef, SchedulerError,
};

pub mod wire;

#[cfg(feature = "wasi-http")]
pub mod wasi_http;

#[cfg(feature = "wasi-http")]
pub use wasi_http::WasiHttpBackend;

// ---------------------------------------------------------------------
// The delegation seam
// ---------------------------------------------------------------------

/// Stable domain code every delegation-owned [`SchedulerError`] carries
/// in its message prefix. Operator tooling greps for
/// `"browser-delegate:"` to filter the wall of scheduler errors down
/// to just the ones that crossed the delegation boundary.
pub const BROWSER_DELEGATE_ERROR_PREFIX: &str = "browser-delegate";

/// Client-side transport that talks to the remote WasmOS Chronos node.
///
/// Impls are supplied by the browser embedder — WebSocket, HTTP fetch,
/// postMessage into a service worker, or an in-process channel for
/// tests. The trait is the ONLY seam this crate depends on for
/// reaching the remote node; swapping transports is a single-impl
/// concern.
///
/// # Contract
///
/// Every method is synchronous — browser environments today do not
/// have a shared async runtime the way native Chronos does. Impls
/// that need to block on async work MUST bridge internally (e.g.
/// `wasm_bindgen_futures::spawn_local` + oneshot channel + spin;
/// wit-bindgen's `block_on` if the transport uses component-model
/// async imports). The trait signature stays sync so browser callers
/// don't force the crate to pull in `futures`, `tokio`, or `wasm-bindgen`
/// as required deps.
///
/// # Default impls
///
/// Every method except [`create_job`](Self::create_job) has a default
/// impl that returns
/// [`SchedulerError::UnsupportedGuarantee`] with a stable message.
/// This is deliberate: embedders that impl more methods override
/// them, and the trait can grow additional methods without breaking
/// existing impls. The bundled [`WasiHttpBackend`](wasi_http::WasiHttpBackend)
/// overrides the minimum viable subset —
/// [`create_job`](Self::create_job), [`get_job`](Self::get_job),
/// [`list_jobs`](Self::list_jobs) — for the ADR-0015 §S7 real-
/// transport landing; mutating ops beyond `create-job`
/// (`update-job`, `pause-job`, `resume-job`, `delete-job`,
/// `cancel-execution`) stay defaults until the wire protocol grows
/// their envelopes.
pub trait RemoteChronosBackend: Send + Sync {
    /// Delegate `create-job` to the remote node. Returns the [`Job`]
    /// row the remote wrote — MUST be the same row a caller
    /// invoking `create-job` directly on the remote would have
    /// received.
    ///
    /// # Errors
    ///
    /// Any [`SchedulerError`] the remote produces. Transport-level
    /// failures (network partition, server crash) surface as
    /// [`SchedulerError::StorageError`] with a `browser-delegate:`
    /// prefix.
    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError>;

    /// Delegate `get-job` to the remote node. Default:
    /// [`SchedulerError::UnsupportedGuarantee`].
    ///
    /// # Errors
    ///
    /// See [`create_job`](Self::create_job).
    fn get_job(&self, _id: JobId) -> Result<Option<Job>, SchedulerError> {
        Err(unwired("get-job"))
    }

    /// Delegate `list-jobs` to the remote node. Default:
    /// [`SchedulerError::UnsupportedGuarantee`].
    ///
    /// # Errors
    ///
    /// See [`create_job`](Self::create_job).
    fn list_jobs(&self, _filter: JobsFilter) -> Result<JobPage, SchedulerError> {
        Err(unwired("list-jobs"))
    }

    /// Delegate `update-job` to the remote node. Default:
    /// [`SchedulerError::UnsupportedGuarantee`].
    ///
    /// # Errors
    ///
    /// See [`create_job`](Self::create_job).
    fn update_job(
        &self,
        _id: JobId,
        _expected_revision: u64,
        _spec: JobSpec,
        _updated_by: PrincipalRef,
        _now: Datetime,
    ) -> Result<Job, SchedulerError> {
        Err(unwired("update-job"))
    }

    /// Delegate `pause-job` to the remote node. Default:
    /// [`SchedulerError::UnsupportedGuarantee`].
    ///
    /// # Errors
    ///
    /// See [`create_job`](Self::create_job).
    fn pause_job(
        &self,
        _id: JobId,
        _expected_revision: u64,
        _updated_by: PrincipalRef,
        _now: Datetime,
    ) -> Result<Job, SchedulerError> {
        Err(unwired("pause-job"))
    }

    /// Delegate `resume-job` to the remote node. Default:
    /// [`SchedulerError::UnsupportedGuarantee`].
    ///
    /// # Errors
    ///
    /// See [`create_job`](Self::create_job).
    fn resume_job(
        &self,
        _id: JobId,
        _expected_revision: u64,
        _updated_by: PrincipalRef,
        _now: Datetime,
    ) -> Result<Job, SchedulerError> {
        Err(unwired("resume-job"))
    }

    /// Delegate `delete-job` to the remote node. Default:
    /// [`SchedulerError::UnsupportedGuarantee`].
    ///
    /// # Errors
    ///
    /// See [`create_job`](Self::create_job).
    fn delete_job(&self, _id: JobId, _expected_revision: u64) -> Result<(), SchedulerError> {
        Err(unwired("delete-job"))
    }

    /// Delegate `cancel-execution` to the remote node. Default:
    /// [`SchedulerError::UnsupportedGuarantee`].
    ///
    /// # Errors
    ///
    /// See [`create_job`](Self::create_job).
    fn cancel_execution(
        &self,
        _id: ExecutionId,
        _reason: Option<String>,
    ) -> Result<(), SchedulerError> {
        Err(unwired("cancel-execution"))
    }
}

/// Build the stable [`SchedulerError::UnsupportedGuarantee`] returned
/// by the not-yet-wired default-methoded ops on [`RemoteChronosBackend`].
/// Exposed via `pub(crate)` so [`wasi_http::WasiHttpBackend`]'s
/// unimplemented arms carry the same operator-greppable message.
pub(crate) fn unwired(op: &str) -> SchedulerError {
    SchedulerError::UnsupportedGuarantee(format!(
        "{BROWSER_DELEGATE_ERROR_PREFIX}: `{op}` not wired by this backend; \
         embedder must override the `RemoteChronosBackend` default \
         (see ADR-0015 §Rollout S7)"
    ))
}

// ---------------------------------------------------------------------
// The delegate facade
// ---------------------------------------------------------------------

/// Browser-side facade over a [`RemoteChronosBackend`]. Every scheduler
/// mutation the browser flavour exposes is a thin forwarding call to
/// the backend — no local persistence, no local claims.
///
/// The struct itself owns nothing beyond the backend handle; it is
/// safe to `Clone` (through the `Arc<dyn RemoteChronosBackend>`) and
/// share across whichever async-y browser event loop the embedder
/// uses.
///
/// See the crate root docs for the wiring recipe.
#[derive(Clone)]
pub struct BrowserChronosDelegate {
    backend: Arc<dyn RemoteChronosBackend>,
}

impl std::fmt::Debug for BrowserChronosDelegate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserChronosDelegate")
            .field("backend", &"<dyn RemoteChronosBackend>")
            .finish()
    }
}

impl BrowserChronosDelegate {
    /// Construct a delegate wrapping `backend`.
    #[must_use]
    pub fn new(backend: Arc<dyn RemoteChronosBackend>) -> Self {
        Self { backend }
    }

    /// Borrow the underlying backend — mostly useful for tests that
    /// want to introspect the mock's post-delegation state.
    #[must_use]
    pub fn backend(&self) -> &Arc<dyn RemoteChronosBackend> {
        &self.backend
    }

    /// Delegate `create-job` to the remote node.
    ///
    /// # Errors
    ///
    /// Whatever [`RemoteChronosBackend::create_job`] returned. The
    /// browser flavour surfaces the remote's error verbatim so the
    /// caller sees the same failure vocabulary Chronos exposes
    /// natively.
    pub fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        self.backend.create_job(spec, created_by, now)
    }

    /// Delegate `get-job` to the remote node.
    ///
    /// # Errors
    ///
    /// Whatever [`RemoteChronosBackend::get_job`] returned. The
    /// default backend impl returns
    /// [`SchedulerError::UnsupportedGuarantee`] with the stable
    /// `browser-delegate:` prefix.
    pub fn get_job(&self, id: JobId) -> Result<Option<Job>, SchedulerError> {
        self.backend.get_job(id)
    }

    /// Delegate `list-jobs` to the remote node.
    ///
    /// # Errors
    ///
    /// Whatever [`RemoteChronosBackend::list_jobs`] returned. The
    /// default backend impl returns
    /// [`SchedulerError::UnsupportedGuarantee`] with the stable
    /// `browser-delegate:` prefix.
    pub fn list_jobs(&self, filter: JobsFilter) -> Result<JobPage, SchedulerError> {
        self.backend.list_jobs(filter)
    }

    /// Delegate `update-job` to the remote node.
    ///
    /// # Errors
    ///
    /// Whatever the backend returned; shape-baseline default is
    /// [`SchedulerError::UnsupportedGuarantee`].
    pub fn update_job(
        &self,
        id: JobId,
        expected_revision: u64,
        spec: JobSpec,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        self.backend
            .update_job(id, expected_revision, spec, updated_by, now)
    }

    /// Delegate `pause-job` to the remote node.
    ///
    /// # Errors
    ///
    /// Whatever the backend returned; shape-baseline default is
    /// [`SchedulerError::UnsupportedGuarantee`].
    pub fn pause_job(
        &self,
        id: JobId,
        expected_revision: u64,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        self.backend.pause_job(id, expected_revision, updated_by, now)
    }

    /// Delegate `resume-job` to the remote node.
    ///
    /// # Errors
    ///
    /// Whatever the backend returned; shape-baseline default is
    /// [`SchedulerError::UnsupportedGuarantee`].
    pub fn resume_job(
        &self,
        id: JobId,
        expected_revision: u64,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        self.backend
            .resume_job(id, expected_revision, updated_by, now)
    }

    /// Delegate `delete-job` to the remote node.
    ///
    /// # Errors
    ///
    /// Whatever the backend returned; shape-baseline default is
    /// [`SchedulerError::UnsupportedGuarantee`].
    pub fn delete_job(&self, id: JobId, expected_revision: u64) -> Result<(), SchedulerError> {
        self.backend.delete_job(id, expected_revision)
    }

    /// Delegate `cancel-execution` to the remote node.
    ///
    /// # Errors
    ///
    /// Whatever the backend returned; shape-baseline default is
    /// [`SchedulerError::UnsupportedGuarantee`].
    pub fn cancel_execution(
        &self,
        id: ExecutionId,
        reason: Option<String>,
    ) -> Result<(), SchedulerError> {
        self.backend.cancel_execution(id, reason)
    }
}

// ---------------------------------------------------------------------
// InProcessBackend — the mock used for smokes + local dev
// ---------------------------------------------------------------------

/// In-process [`RemoteChronosBackend`] backed by a real
/// [`ChronosStore`]. The point of this impl is to prove the
/// delegation seam faithfully round-trips a mutation through a
/// "remote" — i.e. that whatever the backend returns is what
/// [`BrowserChronosDelegate`] hands back to its caller, and that the
/// backend's post-delegation state is what a same-mutation caller on
/// the remote would have produced.
///
/// Not for production use; the smoke test uses it to drive
/// `create-job` end-to-end without needing a real transport.
pub struct InProcessBackend {
    store: Arc<dyn ChronosStore>,
}

impl std::fmt::Debug for InProcessBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InProcessBackend")
            .field("store", &"<dyn ChronosStore>")
            .finish()
    }
}

impl InProcessBackend {
    /// Construct a backend that forwards mutations into `store`.
    #[must_use]
    pub fn new(store: Arc<dyn ChronosStore>) -> Self {
        Self { store }
    }

    /// Borrow the underlying store — for tests that want to inspect
    /// what landed after a delegated call.
    #[must_use]
    pub fn store(&self) -> &Arc<dyn ChronosStore> {
        &self.store
    }
}

impl RemoteChronosBackend for InProcessBackend {
    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        self.store.create_job(spec, created_by, now)
    }

    fn get_job(&self, id: JobId) -> Result<Option<Job>, SchedulerError> {
        self.store.get_job(id)
    }

    fn list_jobs(&self, filter: JobsFilter) -> Result<JobPage, SchedulerError> {
        self.store.list_jobs(filter)
    }
}

// ---------------------------------------------------------------------
// Unit tests — just the trait defaults + error prefix.
// The full create-job round-trip smoke lives in
// tests/browser_delegate_roundtrip.rs.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    struct AlwaysUnimpl;
    impl RemoteChronosBackend for AlwaysUnimpl {
        fn create_job(
            &self,
            _spec: JobSpec,
            _created_by: PrincipalRef,
            _now: Datetime,
        ) -> Result<Job, SchedulerError> {
            Err(SchedulerError::StorageError(format!(
                "{BROWSER_DELEGATE_ERROR_PREFIX}: backend rejected create-job: test-forced"
            )))
        }
    }

    #[test]
    fn not_wired_defaults_return_unsupported_guarantee() {
        // Every default-methoded op returns UnsupportedGuarantee with
        // the browser-delegate prefix — pinned so a future edit that
        // silently changes the error surface fails loudly.
        let backend = AlwaysUnimpl;
        let del = BrowserChronosDelegate::new(Arc::new(backend));

        let dummy_id = uuid::Uuid::now_v7();
        let dummy_principal = PrincipalRef {
            kind: wasmos_chronos::types::PrincipalKind::Service,
            id: "test".into(),
        };
        let dummy_now = Datetime::from_unix_secs(0);

        // pause-job and resume-job must carry the standard prefix.
        for (label, res) in [
            (
                "pause-job",
                del.pause_job(dummy_id, 1, dummy_principal.clone(), dummy_now),
            ),
            (
                "resume-job",
                del.resume_job(dummy_id, 1, dummy_principal.clone(), dummy_now),
            ),
        ] {
            match res.unwrap_err() {
                SchedulerError::UnsupportedGuarantee(msg) => {
                    assert!(
                        msg.contains(BROWSER_DELEGATE_ERROR_PREFIX),
                        "{label} error must carry the browser-delegate prefix; got: {msg}"
                    );
                    assert!(
                        msg.contains("not wired"),
                        "{label} error must name the unwired-op gap; got: {msg}"
                    );
                    assert!(
                        msg.contains(label),
                        "{label} error must name the op; got: {msg}"
                    );
                }
                other => panic!("expected UnsupportedGuarantee, got {other:?}"),
            }
        }

        let del_err = del.delete_job(dummy_id, 1).unwrap_err();
        assert!(matches!(del_err, SchedulerError::UnsupportedGuarantee(_)));
        let cancel_err = del.cancel_execution(dummy_id, None).unwrap_err();
        assert!(matches!(cancel_err, SchedulerError::UnsupportedGuarantee(_)));
    }

    #[test]
    fn browser_delegate_forwards_backend_error_verbatim() {
        // A backend-level error must not be swallowed / rewrapped; the
        // browser flavour presents the same failure vocabulary Chronos
        // exposes natively.
        let backend = AlwaysUnimpl;
        let del = BrowserChronosDelegate::new(Arc::new(backend));

        let spec = minimal_job_spec("smoke", "test-job");
        let err = del
            .create_job(
                spec,
                PrincipalRef {
                    kind: wasmos_chronos::types::PrincipalKind::Service,
                    id: "smoke".into(),
                },
                Datetime::from_unix_secs(0),
            )
            .unwrap_err();

        match err {
            SchedulerError::StorageError(msg) => {
                assert!(msg.contains(BROWSER_DELEGATE_ERROR_PREFIX));
                assert!(msg.contains("test-forced"));
            }
            other => panic!("expected StorageError, got {other:?}"),
        }
    }

    // Minimal JobSpec builder — enough to satisfy `create_job` on the
    // in-memory store. Kept in `tests` because it's test-only and
    // mirrors the shape `wasmos_chronos::store` uses in its own
    // in-crate tests (`sample_spec`).
    fn minimal_job_spec(namespace: &str, name: &str) -> JobSpec {
        use wasmos_chronos::types::{
            ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy, Duration,
            ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy, JobPolicies,
            LocalityPolicy, MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy,
            PrincipalKind, RetentionPolicy, RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
        };
        JobSpec {
            namespace: namespace.into(),
            name: name.into(),
            schedule: Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_000),
            }),
            target: InvocationTarget::Service(ServiceTarget {
                service: "wasmos.example".into(),
                operation: "noop".into(),
                request: b"{}".to_vec(),
                argument_encoding: ArgumentEncoding::Json,
            }),
            identity: ExecutionIdentity {
                principal: PrincipalRef {
                    kind: PrincipalKind::Service,
                    id: "browser-delegate-smoke".into(),
                },
                grants: Vec::new(),
                interface_hash: None,
            },
            policies: JobPolicies {
                misfire_grace_period: Duration::from_secs(0),
                misfire: MisfirePolicy::Skip,
                concurrency: ConcurrencyPolicy::AllowOverlap,
                retry: RetryPolicy {
                    maximum_attempts: 1,
                    backoff: BackoffPolicy::Exponential(ExponentialBackoff {
                        initial_delay: Duration::from_secs(1),
                        multiplier: 2.0,
                        maximum_delay: Duration::from_secs(60),
                        jitter: JitterPolicy::None,
                    }),
                    retryable_errors: Vec::new(),
                    non_retryable_errors: Vec::new(),
                },
                timeout: TimeoutPolicy {
                    start_timeout: None,
                    execution_timeout: None,
                    cancellation_grace_period: Duration::from_secs(0),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: Duration::from_secs(3_600),
                    failed_executions: Duration::from_secs(3_600),
                    maximum_executions: None,
                },
            },
            placement: PlacementPolicy {
                required_features: Vec::new(),
                preferred_features: Vec::new(),
                required_labels: Vec::new(),
                preferred_labels: Vec::new(),
                locality: LocalityPolicy::PreferLocal,
                fallback: PlacementFallback::Delegate,
            },
            metadata: Vec::new(),
            enabled: true,
        }
    }
}
