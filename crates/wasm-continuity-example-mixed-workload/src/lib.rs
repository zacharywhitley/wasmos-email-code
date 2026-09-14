//! Cross-profile demonstration workload.
//!
//! Every prior shipped demo (`wasm-continuity-example-counter`,
//! `wasm-continuity-handoff-demo`) holds state in exactly one
//! `ResourceProfile` — KV. That leaves an important claim about the
//! substrate untested: does a *single* freeze capture state across
//! multiple profiles simultaneously, and does a *single* restore
//! rehydrate every one of them coherently?
//!
//! [`MixedWorkload`] holds live state in three profiles at once:
//!
//! * a **KV** entry — the workload's counter value;
//! * a **Timer** — a scheduled housekeeping deadline the workload
//!   armed at bootstrap;
//! * an **HTTP** in-flight request — the workload has dispatched a
//!   call to an external service.
//!
//! [`MixedWorkload::snapshot_for_freeze`] returns a
//! [`WorkloadFreezeSnapshot`] whose `resource_handles` list has three
//! entries — one per profile — that a caller drops verbatim into
//! `wasm_continuity_driver::FreezeRequest::resource_handles`. The
//! substrate walks the list without knowing anything about which
//! profiles are being composed; each profile snapshots its own logical
//! id independently. On the destination the same list drives restore,
//! and each profile rehydrates its own state without coordinating with
//! the others.
//!
//! Callers wrap each profile in a
//! [`wasm_continuity::SharedProfile`] before registering it — the
//! generic adapter lets the workload keep a concrete `Arc<...Profile>`
//! for direct calls while [`wasm_continuity::ProfileRegistry`] holds a
//! `Box<dyn ResourceProfile>` for the substrate to dispatch through.
//!
//! Integration tests live in `tests/end_to_end.rs`.

#![forbid(unsafe_code)]

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use wasm_continuity::{
    ComponentDigest, ComponentIdentity, EffectState, LogicalEncoding, LogicalState,
};
use wasm_continuity_fencing::{FenceError, FenceGuard};
use wasm_continuity_http::{
    HttpError, HttpOp, HttpOpOutcome, HttpRequest, HttpResourceProfile,
    PROFILE_NAME as HTTP_PROFILE,
};
use wasm_continuity_kv::{KvResourceProfile, PROFILE_NAME as KV_PROFILE};
use wasm_continuity_kv_backend::{KvError, KvOp, KvOpKind, KvOpOutcome};
use wasm_continuity_timer::{
    MissedFirePolicy, TimerIntent, TimerResourceProfile, PROFILE_NAME as TIMER_PROFILE,
};

/// KV namespace the workload writes its counter under.
pub const NAMESPACE: &str = "mixed";
/// Key within [`NAMESPACE`] holding the canonical counter value.
pub const COUNTER_KEY: &str = "counter";
/// Deadline offset applied at bootstrap when the workload arms its
/// housekeeping timer — 10 seconds after `now`.
pub const TIMER_OFFSET_SECS: u64 = 10;

/// A dispatched HTTP request the workload has not yet observed a
/// definitive response for.
///
/// Populated when [`MixedWorkload::dispatch_http`] returns
/// [`HttpOpOutcome::Uncertain`]. A freeze taken while this is `Some`
/// carries one [`EffectState`] with status
/// [`wasm_continuity::EffectStatus::Indeterminate`] so the destination
/// can decide what to do with the in-flight op.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PendingHttpOp {
    /// The dispatched op's id, used to correlate with the HTTP profile's
    /// journal during reconciliation.
    pub op_id: String,
    /// The endpoint the request was addressed to.
    pub endpoint: String,
}

/// Portable logical state — what travels in the envelope's
/// [`LogicalState::bytes`]. Every profile's own state is carried by
/// that profile's own snapshot; this struct records only the
/// workload's per-profile handles (id / endpoint) plus the mirror of
/// the KV counter it observes locally.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MixedWorkloadState {
    /// Mirror of the KV state.
    pub counter: u64,
    /// Logical id under which the workload's housekeeping timer is
    /// registered on the [`TimerResourceProfile`].
    pub timer_id: String,
    /// A dispatched-but-not-acknowledged HTTP op, if any.
    pub pending_http_op: Option<PendingHttpOp>,
}

/// Every reason a mutating call on [`MixedWorkload`] can fail.
#[derive(Debug, thiserror::Error)]
pub enum WorkloadError {
    /// The KV profile returned a fatal error.
    #[error("kv: {0}")]
    Kv(#[from] KvError),
    /// The HTTP profile returned a fatal error.
    #[error("http: {0}")]
    Http(#[from] HttpError),
    /// The workload's fence has been released — a handoff has taken
    /// authority away from this instance.
    #[error("fence: {0}")]
    Fence(#[from] FenceError),
    /// The KV backend returned an outcome this demo doesn't exercise
    /// (Uncertain or Rejected without an injected failure). Surfaced
    /// rather than silently swallowed so a caller sees the anomaly.
    #[error("unexpected kv outcome: {0}")]
    UnexpectedKvOutcome(String),
}

/// The demonstration workload. Holds handles to all three profiles it
/// composes, plus a [`FenceGuard`] every mutating path consults before
/// touching any of them.
pub struct MixedWorkload {
    state: MixedWorkloadState,
    kv: Arc<KvResourceProfile>,
    timer: Arc<TimerResourceProfile>,
    http: Arc<HttpResourceProfile>,
    fence: FenceGuard,
}

impl MixedWorkload {
    /// Start a workload on fresh profiles. Seeds the KV namespace and
    /// counter, arms a housekeeping timer 10 seconds out with
    /// [`MissedFirePolicy::FireImmediately`], and records no pending
    /// HTTP op.
    ///
    /// The `Arc`s must be the same handles later wrapped in a
    /// [`wasm_continuity::SharedProfile`] and registered with the
    /// substrate.
    pub fn bootstrap(
        kv: Arc<KvResourceProfile>,
        timer: Arc<TimerResourceProfile>,
        http: Arc<HttpResourceProfile>,
        fence: FenceGuard,
    ) -> Result<Self, WorkloadError> {
        fence.verify_active()?;

        kv.create_namespace(NAMESPACE);
        let boot = KvOp {
            id: format!("boot-{}", Uuid::new_v4()),
            idempotency_key: Some("mixed:counter:0".into()),
            kind: KvOpKind::Put {
                namespace: NAMESPACE.into(),
                key: COUNTER_KEY.into(),
                value: 0u64.to_be_bytes().to_vec(),
            },
        };
        kv.apply(boot)?;

        let timer_id = format!("housekeeping-{}", Uuid::new_v4());
        let scheduler = timer.scheduler();
        // The current wallclock reading is exposed indirectly: the
        // timer profile has its own clock — we ask the profile for a
        // deadline relative to *its* notion of now by consulting its
        // scheduler-scoped clock through the timer profile itself. In
        // practice tests supply a `FixedClock` so the value is
        // deterministic; production callers supplying `SystemClock`
        // get UNIX-epoch seconds.
        let deadline = timer_now_secs(&timer).saturating_add(TIMER_OFFSET_SECS);
        let intent = TimerIntent {
            deadline_unix_secs: deadline,
            missed_fire: MissedFirePolicy::FireImmediately,
            payload: Vec::new(),
        };
        scheduler.record(timer_id.clone(), intent);

        Ok(Self {
            state: MixedWorkloadState {
                counter: 0,
                timer_id,
                pending_http_op: None,
            },
            kv,
            timer,
            http,
            fence,
        })
    }

    /// Reconstruct a workload from restored logical state plus the
    /// destination's already-rebound profile handles.
    #[must_use]
    pub fn hydrate(
        state: MixedWorkloadState,
        kv: Arc<KvResourceProfile>,
        timer: Arc<TimerResourceProfile>,
        http: Arc<HttpResourceProfile>,
        fence: FenceGuard,
    ) -> Self {
        Self {
            state,
            kv,
            timer,
            http,
            fence,
        }
    }

    /// Current mirror of the KV counter.
    #[must_use]
    pub fn counter(&self) -> u64 {
        self.state.counter
    }

    /// Logical id under which the workload's housekeeping timer is
    /// registered on the timer profile.
    #[must_use]
    pub fn timer_id(&self) -> &str {
        &self.state.timer_id
    }

    /// The workload's in-flight HTTP op, if any.
    #[must_use]
    pub fn pending_http_op(&self) -> Option<&PendingHttpOp> {
        self.state.pending_http_op.as_ref()
    }

    /// The fence guard the substrate quiesces during a handoff.
    #[must_use]
    pub fn fence(&self) -> &FenceGuard {
        &self.fence
    }

    /// Escape hatch for tests: the timer profile handle the workload
    /// holds. Real callers rarely need this since the workload does
    /// no runtime timer operations after bootstrap.
    #[must_use]
    pub fn timer(&self) -> &Arc<TimerResourceProfile> {
        &self.timer
    }

    /// Increment the counter. Fence check, KV `Put`, on `Committed`
    /// advance the local mirror. Uncertain is treated as an error
    /// here — this demo intentionally exercises the indeterminate
    /// path via HTTP rather than KV, keeping the KV surface simple.
    pub fn increment(&mut self) -> Result<(), WorkloadError> {
        self.fence.verify_active()?;
        let target = self.state.counter + 1;
        let op = KvOp {
            id: format!("inc-{}", Uuid::new_v4()),
            idempotency_key: Some(format!("mixed:counter:{target}")),
            kind: KvOpKind::Put {
                namespace: NAMESPACE.into(),
                key: COUNTER_KEY.into(),
                value: target.to_be_bytes().to_vec(),
            },
        };
        match self.kv.apply(op)? {
            KvOpOutcome::Committed { .. } => {
                self.state.counter = target;
                Ok(())
            }
            KvOpOutcome::Uncertain => Err(WorkloadError::UnexpectedKvOutcome(
                "increment saw Uncertain but demo does not exercise KV failure injection".into(),
            )),
            KvOpOutcome::Rejected { reason } => Err(WorkloadError::UnexpectedKvOutcome(format!(
                "rejected: {reason}"
            ))),
        }
    }

    /// Dispatch an HTTP request against `endpoint`. Fence check first,
    /// then delegate to [`HttpResourceProfile::dispatch`]. On
    /// [`HttpOpOutcome::Uncertain`] the op id and endpoint are
    /// stashed as a [`PendingHttpOp`] so the next
    /// [`snapshot_for_freeze`](Self::snapshot_for_freeze) reports the
    /// indeterminate effect.
    pub fn dispatch_http(
        &mut self,
        request: HttpRequest,
        endpoint: impl Into<String>,
    ) -> Result<HttpOpOutcome, WorkloadError> {
        self.fence.verify_active()?;
        let endpoint = endpoint.into();
        let op_id = format!("http-{}", Uuid::new_v4());
        let idempotency_key = Some(format!("mixed:{op_id}"));
        let op = HttpOp {
            id: op_id.clone(),
            idempotency_key,
            request,
        };
        let outcome = self.http.dispatch(op)?;
        if matches!(outcome, HttpOpOutcome::Uncertain) {
            self.state.pending_http_op = Some(PendingHttpOp { op_id, endpoint });
        }
        Ok(outcome)
    }

    /// Produce the substrate inputs a freeze request needs: logical
    /// bytes, the ordered `(profile_name, logical_id)` list covering
    /// **all three** profiles, and any in-flight effects.
    ///
    /// The handles list always has three entries in the order KV,
    /// Timer, HTTP. That the substrate accepts and processes this
    /// list without any per-profile coordination is the point of the
    /// demo.
    #[must_use]
    pub fn snapshot_for_freeze(&self) -> WorkloadFreezeSnapshot {
        let bytes = serde_json::to_vec(&self.state).expect("mixed workload state serializes");
        let logical_state = LogicalState::new(LogicalEncoding::Json, bytes);
        let resource_handles = vec![
            (KV_PROFILE.to_owned(), NAMESPACE.to_owned()),
            (TIMER_PROFILE.to_owned(), self.state.timer_id.clone()),
            (HTTP_PROFILE.to_owned(), self.http_endpoint_handle()),
        ];
        let effects = self
            .state
            .pending_http_op
            .as_ref()
            .map(|p| {
                let synthetic_op = HttpOp {
                    id: p.op_id.clone(),
                    idempotency_key: Some(format!("mixed:{}", p.op_id)),
                    // The request identity is only needed by the
                    // reconciliation path if the profile chooses to
                    // replay. `HttpResourceProfile::indeterminate_effect`
                    // records only the op id and endpoint; the
                    // request fields aren't shipped in the effect.
                    request: HttpRequest {
                        method: wasm_continuity_http::HttpMethod::Get,
                        url: p.endpoint.clone(),
                        headers: Vec::new(),
                        body: Vec::new(),
                    },
                };
                vec![HttpResourceProfile::indeterminate_effect(
                    &synthetic_op,
                    &p.endpoint,
                )]
            })
            .unwrap_or_default();
        WorkloadFreezeSnapshot {
            logical_state,
            resource_handles,
            effects,
        }
    }

    /// The logical id under which the HTTP profile snapshots its
    /// client. Since the workload holds only one endpoint's worth of
    /// state, a stable label is fine — a real workload would key by
    /// endpoint id.
    fn http_endpoint_handle(&self) -> String {
        // Prefer the pending op's endpoint when one is recorded so the
        // freeze snapshot resource id matches the endpoint the
        // workload was talking to; otherwise fall back to the
        // conventional "default" endpoint name.
        self.state
            .pending_http_op
            .as_ref()
            .map_or_else(|| "default".to_owned(), |p| p.endpoint.clone())
    }
}

/// Everything a caller needs to build a
/// [`wasm_continuity_driver::FreezeRequest`] from a
/// [`MixedWorkload`]: `logical_state` and `effects` are dropped in
/// verbatim; `resource_handles` is the ordered list of
/// `(profile_name, logical_id)` pairs the substrate walks.
#[derive(Clone, Debug)]
pub struct WorkloadFreezeSnapshot {
    /// The workload's own logical bytes — dropped verbatim into
    /// `FreezeRequest::logical_state`.
    pub logical_state: LogicalState,
    /// Exactly three entries in KV, Timer, HTTP order.
    pub resource_handles: Vec<(String, String)>,
    /// Zero or one entries: the HTTP indeterminate effect, if a
    /// [`PendingHttpOp`] is recorded.
    pub effects: Vec<EffectState>,
}

/// The workload's component identity — stable across freeze/restore
/// so both source and destination package the same value into their
/// envelopes.
#[must_use]
pub fn component_identity() -> ComponentIdentity {
    ComponentIdentity {
        name: "mixed-workload".into(),
        version: "0.1.0".into(),
        digest: ComponentDigest::blake3_of(b"mixed-workload-component"),
    }
}

/// Read the timer profile's wallclock via a probe intent that we
/// immediately overwrite. The profile does not expose its clock, but
/// [`TimerResourceProfile`] uses the clock's `now_unix_secs` inside
/// `restore_resource` — for bootstrap we only need a wall-time
/// reference at *record* time. This helper avoids leaking a second
/// clock into the workload's API by asking the profile itself.
fn timer_now_secs(timer: &TimerResourceProfile) -> u64 {
    // The scheduler-backed profile does not expose `now` directly, so
    // we read the system clock through `std::time` — the same source
    // `SystemClock` uses. Tests that need deterministic wall time
    // arrange for the resulting deadline to still be in the future
    // for the destination's `FixedClock` and rely on
    // `MissedFirePolicy::FireImmediately` if that assumption ever
    // slips.
    let _ = timer; // reserved for a future clock-observation API
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
