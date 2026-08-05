//! Zenoh-based worker discovery and `wasmos-machine::MachineGraph`-driven
//! placement matching for Chronos (ADR-0015 §Rollout S5 follow-up
//! (b) + (c)).
//!
//! # What this crate is
//!
//! `wasmos-chronos` ships trait seams for two multi-node routing
//! surfaces — [`wasmos_chronos::dispatcher::ActorTargetDispatcher`] and
//! [`wasmos_chronos::dispatcher::ComponentTargetDispatcher`] — that
//! today are only wired single-node in-process (the girder bridge in
//! `wasmos-chronos-girder-dispatcher` calls the runtime on the same
//! host). The ADR called out two remaining pieces for real multi-node
//! routing:
//!
//! - **(b) Zenoh worker discovery.** Workers advertise their existence
//!   and capabilities on a well-known Zenoh key-expression; a Chronos
//!   node subscribes and maintains an in-memory index of live workers.
//! - **(c) `MachineGraph` feature matching.** The advertised feature
//!   set on each worker is compared against a
//!   [`wasmos_chronos::types::PlacementPolicy`]'s `required_features` /
//!   `preferred_features` (and `required_labels` / `preferred_labels`)
//!   to pick the best worker.
//!
//! This crate implements both. Workers register via [`publish_worker`];
//! Chronos-side, [`ZenohWorkerRegistry`] subscribes and exposes
//! [`ZenohWorkerRegistry::select`] for policy-driven picks. Two thin
//! dispatcher wrappers ([`ZenohRoutingActorDispatcher`],
//! [`ZenohRoutingComponentDispatcher`]) consult the registry, pick a
//! worker, and delegate to an inner dispatcher — or fail with a stable
//! `chronos.actor / no-eligible-worker` (resp.
//! `chronos.component / no-eligible-worker`) [`ExecutionError`] when no
//! worker matches the policy.
//!
//! # Zenoh key-expression convention
//!
//! Registrations are published at:
//!
//! ```text
//! wasmos/chronos/workers/<node_id>
//! ```
//!
//! `<node_id>` is a caller-chosen identifier that is unique per
//! deployment; convention is a UUID or a `hostname-<n>` form. The
//! registry subscribes to the wildcard `wasmos/chronos/workers/*`
//! (single-level match). Payload is JSON per [`WorkerRegistration`]'s
//! serde shape.
//!
//! # Feature matching / ranking
//!
//! [`ZenohWorkerRegistry::select`] applies, in order:
//!
//! 1. **Locality filter.** [`LocalityPolicy::LocalOnly`] restricts to
//!    workers whose `node_id` equals the registry's `local_node_id`;
//!    [`LocalityPolicy::RemoteOnly`] excludes it; the other two accept
//!    all.
//! 2. **Hard filter.** Every string in `policy.required_features` must
//!    appear in the worker's `features` set; every
//!    `policy.required_labels` entry must key-value-match the
//!    worker's `labels` map.
//! 3. **Score.** For each survivor, sum:
//!    - `+1` per matched `policy.preferred_features`
//!    - `+weight` per matched `policy.preferred_labels`
//!    - `+1` on `LocalityPolicy::PreferLocal` if the worker is local
//! 4. **Order.** Sort descending by score. Break ties by ascending
//!    `node_id` so the pick is deterministic under repeated calls with
//!    the same input.
//!
//! If step 2 leaves no survivors, `select` returns `None`; the
//! dispatcher wrappers turn `None` into a
//! `chronos.actor / no-eligible-worker` (or
//! `chronos.component / no-eligible-worker`) [`ExecutionError`] whose
//! `retryable` bit follows
//! [`wasmos_chronos::types::PlacementFallback`]:
//! [`PlacementFallback::Wait`] → `retryable = true` (a matching worker
//! may arrive), [`PlacementFallback::Fail`] and
//! [`PlacementFallback::Delegate`] → `retryable = false`.
//!
//! # Consulting `MachineGraph`
//!
//! [`WorkerRegistration::from_machine_graph`] populates the worker's
//! advertised `features` set from a local
//! [`wasmos_machine::MachineGraph`]:
//!
//! - Every entry in `MachineGraph::features_present` is added under its
//!   [`wasmos_machine::WasmFeature`] `Display` form (`"gc"`,
//!   `"native-component-model"`, etc.).
//! - Every entry in `MachineGraph::host_features` is added verbatim.
//! - Every entry in `MachineGraph::native_interfaces` is added under a
//!   `wit:<interface>` prefix so a policy can distinguish "runtime
//!   supports the gc proposal" from "host promises to satisfy
//!   `wasi:cli/environment`".
//!
//! A worker may append additional arbitrary strings to the set for
//! deployment-defined vocabulary (e.g. `"gpu-a100"`, `"pci-fpga"`).
//!
//! # Trait-seam integration
//!
//! The wrappers do **not** extend
//! [`wasmos_chronos::dispatcher::ActorTargetDispatcher`] or
//! [`wasmos_chronos::dispatcher::ComponentTargetDispatcher`]. They
//! consume the same signature and can be dropped in via
//! [`wasmos_chronos::install::InstallOptions::actor_dispatcher`] /
//! `.component_dispatcher`. The trait signature now carries the
//! per-invocation [`PlacementPolicy`] the wrappers need (ADR-0015 §S5
//! follow-up), plus the full
//! [`wasmos_sql_types::procedures::InvocationContext`]. See the README
//! for the wiring recipe.
//!
//! ## Per-invocation vs. construction-time policy
//!
//! Every call to `dispatch` carries a `policy: &PlacementPolicy`
//! resolved from the owning job. The wrapper prefers that per-call
//! policy over the construction-time `default_policy` — the default
//! now serves as the fallback for jobs that carry
//! [`PlacementPolicy::default()`] (the "no preferences" sentinel).
//! This lets an operator wire a deployment-wide default at boot
//! (e.g. "always require `simd`") without preventing individual jobs
//! from overriding it via `job.placement`.
//!
//! # Operator-greppable error codes
//!
//! All errors this crate emits carry a stable
//! `(domain, code)` pair; see [`CHRONOS_ACTOR_DOMAIN`],
//! [`CHRONOS_COMPONENT_DOMAIN`], [`CODE_NO_ELIGIBLE_WORKER`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use wasmos_chronos::dispatcher::{ActorTargetDispatcher, ComponentTargetDispatcher};
use wasmos_chronos::types::{
    ActorTarget, ComponentTarget, ExecutionError, KeyValue, LocalityPolicy, PlacementFallback,
    PlacementPolicy,
};
use wasmos_machine::MachineGraph;
use wasmos_sql_types::procedures::{InvocationContext, ProcedureResult};

// ---------------------------------------------------------------------
// Zenoh key-expression convention
// ---------------------------------------------------------------------

/// Wildcard key-expression [`ZenohWorkerRegistry`] subscribes to.
///
/// Zenoh single-level wildcard — `*` matches one path segment (not
/// `**`), so a rogue advertisement at `wasmos/chronos/workers/a/b`
/// does not accidentally get picked up.
pub const REGISTRY_KEY_WILDCARD: &str = "wasmos/chronos/workers/*";

/// Format a per-worker key-expression from a `node_id`.
///
/// [`publish_worker`] uses this internally; exposed publicly so
/// operators can compose ad-hoc `zenoh` queries against the same
/// namespace.
#[must_use]
pub fn worker_key(node_id: &str) -> String {
    format!("wasmos/chronos/workers/{node_id}")
}

// ---------------------------------------------------------------------
// Stable operator-greppable error codes.
// ---------------------------------------------------------------------

/// Stable [`ExecutionError::domain`] the actor-side wrapper emits when
/// no worker matches the policy. Matches the
/// [`wasmos_chronos::dispatcher::NullActorTargetDispatcher`] domain so
/// operator tooling grepping `domain = "chronos.actor"` catches both
/// "no runtime attached" and "no eligible worker".
pub const CHRONOS_ACTOR_DOMAIN: &str = "chronos.actor";

/// Parallel to [`CHRONOS_ACTOR_DOMAIN`] on the component side.
pub const CHRONOS_COMPONENT_DOMAIN: &str = "chronos.component";

/// [`ExecutionError::code`] returned when [`ZenohWorkerRegistry::select`]
/// returns `None` — that is, no live worker satisfies the policy's
/// required features + labels. `retryable` is set from
/// [`PlacementPolicy::fallback`]:
/// [`PlacementFallback::Wait`] → `true`, otherwise `false`.
pub const CODE_NO_ELIGIBLE_WORKER: &str = "no-eligible-worker";

// ---------------------------------------------------------------------
// WorkerRegistration
// ---------------------------------------------------------------------

/// Record a worker publishes to Zenoh to advertise itself.
///
/// Serialised as JSON; the wire format is the serde default. All
/// collections are ordered ([`BTreeSet`] / [`BTreeMap`]) so
/// serialisation is deterministic — helps operators diff two
/// advertisements verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerRegistration {
    /// Unique per-deployment worker identifier. Convention: a UUID or
    /// `hostname-<n>`; anything that survives a restart is fine, but
    /// the Zenoh key-expression this appears at
    /// (`wasmos/chronos/workers/<node_id>`) must be Zenoh-legal — no
    /// `/`, no wildcards, no `?`.
    pub node_id: String,

    /// Feature strings advertised by this worker. Populated from a
    /// [`MachineGraph`] via [`WorkerRegistration::from_machine_graph`]
    /// or hand-filled; see the crate-level docs' "Consulting
    /// `MachineGraph`" § for the vocabulary convention.
    pub features: BTreeSet<String>,

    /// Free-form labels — the substrate a
    /// [`PlacementPolicy::required_labels`] +
    /// [`PlacementPolicy::preferred_labels`] compare against.
    /// Convention: kebab-case keys, arbitrary string values.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,

    /// Transport endpoints this worker can be reached on. Free-form
    /// strings interpreted by the dispatcher wrapper's inner
    /// dispatcher — a girder bridge might read `girder://...` URIs,
    /// a component bridge might read HTTP URLs, etc. The registry
    /// itself never dials these; it only presents them alongside the
    /// selection.
    #[serde(default)]
    pub endpoints: Vec<String>,

    /// Monotonically-increasing sequence number the worker bumps on
    /// each republish. The registry uses it as a tiebreaker when two
    /// advertisements collide, so a delayed old sample can't clobber a
    /// fresh one. Callers who don't care can leave it at 0 — the
    /// registry falls back to last-write-wins.
    #[serde(default)]
    pub sequence: u64,
}

impl WorkerRegistration {
    /// Build a registration whose `features` set is derived from a
    /// [`MachineGraph`].
    ///
    /// See the crate-level docs' "Consulting `MachineGraph`" § for the
    /// vocabulary convention. Callers can post-process the returned
    /// value to add deployment-specific labels or extra feature
    /// strings before publishing.
    #[must_use]
    pub fn from_machine_graph(
        node_id: impl Into<String>,
        graph: &MachineGraph,
        endpoints: Vec<String>,
    ) -> Self {
        let mut features = BTreeSet::new();
        for f in &graph.features_present {
            features.insert(f.to_string());
        }
        for host in &graph.host_features {
            features.insert(host.clone());
        }
        for iface in &graph.native_interfaces {
            features.insert(format!("wit:{iface}"));
        }
        if graph.component_model_native {
            features.insert(wasmos_machine::WasmFeature::NativeComponentModel.to_string());
        }
        Self {
            node_id: node_id.into(),
            features,
            labels: BTreeMap::new(),
            endpoints,
            sequence: 0,
        }
    }

    /// Adds a label, chaining-style. Useful when hand-building a
    /// registration.
    #[must_use]
    pub fn with_label(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.labels.insert(key.into(), value.into());
        self
    }

    /// Adds a feature string, chaining-style.
    #[must_use]
    pub fn with_feature(mut self, feature: impl Into<String>) -> Self {
        self.features.insert(feature.into());
        self
    }

    /// Bumps the [`WorkerRegistration::sequence`] and returns the new
    /// value. Cheap helper for the "publish on a timer" loop.
    pub fn bump_sequence(&mut self) -> u64 {
        self.sequence = self.sequence.saturating_add(1);
        self.sequence
    }
}

// ---------------------------------------------------------------------
// Registry — pure in-memory logic
// ---------------------------------------------------------------------

/// In-memory registry keyed by `node_id`. All mutation goes through
/// [`WorkerRegistry::insert`] / [`WorkerRegistry::remove`]; queries
/// through [`WorkerRegistry::select`] / [`WorkerRegistry::snapshot`].
///
/// The Zenoh-backed [`ZenohWorkerRegistry`] wraps a
/// [`WorkerRegistry`] and drives its inserts from the subscriber
/// stream. Kept split so callers who want to unit-test placement
/// policy against a canned worker set can construct a
/// [`WorkerRegistry`] directly.
#[derive(Debug, Default, Clone)]
pub struct WorkerRegistry {
    inner: Arc<RwLock<WorkerRegistryInner>>,
}

#[derive(Debug, Default)]
struct WorkerRegistryInner {
    workers: HashMap<String, WorkerRegistration>,
    local_node_id: Option<String>,
}

impl WorkerRegistry {
    /// Empty registry with no local-node hint.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Empty registry marked with a `local_node_id`; used to answer
    /// [`LocalityPolicy::LocalOnly`] / [`LocalityPolicy::PreferLocal`]
    /// / [`LocalityPolicy::RemoteOnly`].
    #[must_use]
    pub fn with_local(local_node_id: impl Into<String>) -> Self {
        let out = Self::default();
        out.inner
            .write()
            .expect("registry lock poisoned")
            .local_node_id = Some(local_node_id.into());
        out
    }

    /// Insert or update a registration. When the incoming
    /// [`WorkerRegistration::sequence`] is strictly less than the
    /// currently-stored one the incoming record is rejected — a
    /// late-arriving stale sample cannot clobber a fresh advertisement.
    /// Equal sequences overwrite (last-write-wins for the timer-driven
    /// republish case).
    pub fn insert(&self, reg: WorkerRegistration) {
        let mut inner = self.inner.write().expect("registry lock poisoned");
        if let Some(existing) = inner.workers.get(&reg.node_id) {
            if reg.sequence > 0 && reg.sequence < existing.sequence {
                log::debug!(
                    "wasmos-chronos-zenoh-workers: dropping stale registration for `{}` \
                     (incoming seq={} < stored seq={})",
                    reg.node_id,
                    reg.sequence,
                    existing.sequence
                );
                return;
            }
        }
        inner.workers.insert(reg.node_id.clone(), reg);
    }

    /// Remove a worker by `node_id`. Called by the Zenoh subscriber
    /// path when it observes a `Delete` sample.
    pub fn remove(&self, node_id: &str) {
        self.inner
            .write()
            .expect("registry lock poisoned")
            .workers
            .remove(node_id);
    }

    /// Number of live workers. Cheap; O(1).
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.read().expect("registry lock poisoned").workers.len()
    }

    /// True iff no workers are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Snapshot the current worker set. Clones every entry so the
    /// caller can iterate without holding the lock.
    #[must_use]
    pub fn snapshot(&self) -> Vec<WorkerRegistration> {
        self.inner
            .read()
            .expect("registry lock poisoned")
            .workers
            .values()
            .cloned()
            .collect()
    }

    /// Rank workers against `policy` and return the best pick, or
    /// `None` if no worker satisfies the required constraints. See the
    /// crate-level docs' "Feature matching / ranking" § for the full
    /// algorithm.
    #[must_use]
    pub fn select(&self, policy: &PlacementPolicy) -> Option<WorkerRegistration> {
        let inner = self.inner.read().expect("registry lock poisoned");
        let local = inner.local_node_id.as_deref();
        let mut scored: Vec<(i64, &WorkerRegistration)> = inner
            .workers
            .values()
            .filter(|w| locality_ok(local, w, policy.locality))
            .filter(|w| required_ok(w, policy))
            .map(|w| (score(local, w, policy), w))
            .collect();

        // Sort: (-score, node_id ASC). `sort_by` is stable, but we
        // include node_id in the key for a fully deterministic pick
        // even if two workers score identically.
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.node_id.cmp(&b.1.node_id)));
        scored.first().map(|(_, w)| (*w).clone())
    }
}

fn locality_ok(
    local_node_id: Option<&str>,
    worker: &WorkerRegistration,
    policy: LocalityPolicy,
) -> bool {
    match policy {
        LocalityPolicy::Any | LocalityPolicy::PreferLocal => true,
        LocalityPolicy::LocalOnly => local_node_id == Some(worker.node_id.as_str()),
        LocalityPolicy::RemoteOnly => local_node_id != Some(worker.node_id.as_str()),
    }
}

fn required_ok(worker: &WorkerRegistration, policy: &PlacementPolicy) -> bool {
    for feat in &policy.required_features {
        if !worker.features.contains(feat) {
            return false;
        }
    }
    for KeyValue { key, value } in &policy.required_labels {
        match worker.labels.get(key) {
            Some(v) if v == value => {}
            _ => return false,
        }
    }
    true
}

fn score(
    local_node_id: Option<&str>,
    worker: &WorkerRegistration,
    policy: &PlacementPolicy,
) -> i64 {
    let mut s: i64 = 0;
    for feat in &policy.preferred_features {
        if worker.features.contains(feat) {
            s += 1;
        }
    }
    for wl in &policy.preferred_labels {
        if worker.labels.get(&wl.key).is_some_and(|v| v == &wl.value) {
            s += i64::from(wl.weight);
        }
    }
    if matches!(policy.locality, LocalityPolicy::PreferLocal)
        && local_node_id == Some(worker.node_id.as_str())
    {
        s += 1;
    }
    s
}

// ---------------------------------------------------------------------
// Wire helpers — used by both the Zenoh integration path and by tests
// that want to round-trip a registration without opening a Zenoh
// session.
// ---------------------------------------------------------------------

/// Serialise a [`WorkerRegistration`] for a Zenoh `put`. JSON — chosen
/// over bincode so operators can observe the raw sample with
/// `zenoh_util::probe` or similar.
///
/// # Errors
///
/// Returns [`serde_json::Error`] if serialisation fails. In practice
/// [`WorkerRegistration`] fields are all serde-safe strings/collections
/// so this cannot fail; the `Result` is kept for API forward-compat.
pub fn encode_registration(reg: &WorkerRegistration) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(reg)
}

/// Reverse of [`encode_registration`].
///
/// # Errors
///
/// Returns [`serde_json::Error`] on malformed input. Callers should
/// log-and-drop rather than propagate — a rogue publisher shouldn't be
/// able to break the subscriber loop.
pub fn decode_registration(bytes: &[u8]) -> Result<WorkerRegistration, serde_json::Error> {
    serde_json::from_slice(bytes)
}

// ---------------------------------------------------------------------
// Dispatcher wrappers — pure logic, do not require Zenoh at compile
// time.
// ---------------------------------------------------------------------

/// [`ActorTargetDispatcher`] wrapper that consults a
/// [`WorkerRegistry`] before delegating.
///
/// # Selection contract
///
/// The wrapper receives a per-invocation [`PlacementPolicy`] via the
/// trait signature (threaded from `job.placement` by the Chronos
/// dispatcher). When the per-invocation policy is the "no preferences"
/// sentinel [`PlacementPolicy::default()`], the wrapper falls back to
/// the construction-time `default_policy` supplied via
/// [`ZenohRoutingActorDispatcher::new`] — this lets operators wire a
/// deployment-wide default without preventing individual jobs from
/// overriding it via `job.placement`.
pub struct ZenohRoutingActorDispatcher {
    registry: WorkerRegistry,
    inner: Arc<dyn ActorTargetDispatcher>,
    /// Default placement policy applied only when the per-invocation
    /// policy is [`PlacementPolicy::default()`]. Deliberately
    /// permissive out of the box — an empty `required_features` /
    /// `required_labels` accepts every registered worker.
    default_policy: PlacementPolicy,
}

impl ZenohRoutingActorDispatcher {
    /// Wrap an inner [`ActorTargetDispatcher`] with registry-driven
    /// worker selection.
    pub fn new(
        registry: WorkerRegistry,
        inner: Arc<dyn ActorTargetDispatcher>,
        default_policy: PlacementPolicy,
    ) -> Self {
        Self {
            registry,
            inner,
            default_policy,
        }
    }
}

impl std::fmt::Debug for ZenohRoutingActorDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZenohRoutingActorDispatcher")
            .field("workers", &self.registry.len())
            .finish_non_exhaustive()
    }
}

impl ActorTargetDispatcher for ZenohRoutingActorDispatcher {
    fn dispatch(
        &self,
        target: &ActorTarget,
        context: &InvocationContext,
        policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError> {
        // Per-invocation policy wins; the construction-time
        // `default_policy` only kicks in when the caller passed the
        // "no preferences" sentinel `PlacementPolicy::default()`.
        let effective = effective_policy(policy, &self.default_policy);
        match self.registry.select(effective) {
            Some(worker) => {
                log::debug!(
                    "chronos-zenoh-workers: routing actor `{}` to worker `{}`",
                    target.actor,
                    worker.node_id
                );
                self.inner.dispatch(target, context, effective)
            }
            None => Err(no_eligible_worker_actor(target, effective)),
        }
    }
}

/// Symmetric to [`ZenohRoutingActorDispatcher`] on the component side.
pub struct ZenohRoutingComponentDispatcher {
    registry: WorkerRegistry,
    inner: Arc<dyn ComponentTargetDispatcher>,
    default_policy: PlacementPolicy,
}

impl ZenohRoutingComponentDispatcher {
    /// Wrap an inner [`ComponentTargetDispatcher`] with registry-driven
    /// worker selection.
    pub fn new(
        registry: WorkerRegistry,
        inner: Arc<dyn ComponentTargetDispatcher>,
        default_policy: PlacementPolicy,
    ) -> Self {
        Self {
            registry,
            inner,
            default_policy,
        }
    }
}

impl std::fmt::Debug for ZenohRoutingComponentDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZenohRoutingComponentDispatcher")
            .field("workers", &self.registry.len())
            .finish_non_exhaustive()
    }
}

impl ComponentTargetDispatcher for ZenohRoutingComponentDispatcher {
    fn dispatch(
        &self,
        target: &ComponentTarget,
        context: &InvocationContext,
        policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError> {
        let effective = effective_policy(policy, &self.default_policy);
        match self.registry.select(effective) {
            Some(worker) => {
                log::debug!(
                    "chronos-zenoh-workers: routing component `{}.{}` to worker `{}`",
                    target.interface_name,
                    target.function_name,
                    worker.node_id
                );
                self.inner.dispatch(target, context, effective)
            }
            None => Err(no_eligible_worker_component(target, effective)),
        }
    }
}

/// Pick between the per-invocation `policy` and the wrapper's
/// construction-time `default_policy`. Returns a reference to
/// whichever should be used; borrow-checker-friendly (no clones).
///
/// The "use default" test is strict equality against
/// [`PlacementPolicy::default()`] — the sentinel Chronos ships jobs
/// that carry no placement preferences of their own. Any per-job
/// override (even a single `required_feature`) wins over the
/// deployment-wide default.
fn effective_policy<'a>(
    per_invocation: &'a PlacementPolicy,
    construction_default: &'a PlacementPolicy,
) -> &'a PlacementPolicy {
    if per_invocation == &PlacementPolicy::default() {
        construction_default
    } else {
        per_invocation
    }
}

fn no_eligible_worker_actor(target: &ActorTarget, policy: &PlacementPolicy) -> ExecutionError {
    ExecutionError {
        domain: CHRONOS_ACTOR_DOMAIN.into(),
        code: CODE_NO_ELIGIBLE_WORKER.into(),
        message: format!(
            "chronos: no eligible worker for actor={} (required_features={:?}, required_labels={:?})",
            target.actor, policy.required_features, policy.required_labels
        ),
        retryable: matches!(policy.fallback, PlacementFallback::Wait),
        retry_after: None,
        details: vec![
            KeyValue { key: "actor".into(), value: target.actor.clone() },
            KeyValue { key: "message-type".into(), value: target.message_type.clone() },
        ],
    }
}

fn no_eligible_worker_component(
    target: &ComponentTarget,
    policy: &PlacementPolicy,
) -> ExecutionError {
    ExecutionError {
        domain: CHRONOS_COMPONENT_DOMAIN.into(),
        code: CODE_NO_ELIGIBLE_WORKER.into(),
        message: format!(
            "chronos: no eligible worker for component={}.{} (required_features={:?}, required_labels={:?})",
            target.interface_name, target.function_name,
            policy.required_features, policy.required_labels
        ),
        retryable: matches!(policy.fallback, PlacementFallback::Wait),
        retry_after: None,
        details: vec![
            KeyValue { key: "interface".into(), value: target.interface_name.clone() },
            KeyValue { key: "function".into(), value: target.function_name.clone() },
        ],
    }
}

// ---------------------------------------------------------------------
// Zenoh integration — feature-gated.
// ---------------------------------------------------------------------

#[cfg(feature = "zenoh-integration")]
mod zenoh_transport {
    use super::{
        decode_registration, encode_registration, worker_key, WorkerRegistration, WorkerRegistry,
        REGISTRY_KEY_WILDCARD,
    };
    use futures::StreamExt;
    use std::sync::Arc;
    use zenoh::key_expr::KeyExpr;
    use zenoh::sample::SampleKind;
    use zenoh::Session;

    /// [`WorkerRegistry`] bound to a live [`zenoh::Session`] — spawns a
    /// background task that subscribes to [`REGISTRY_KEY_WILDCARD`],
    /// decodes each incoming sample, and feeds the registry.
    ///
    /// Drop the [`ZenohWorkerRegistry`] to shut down the subscriber:
    /// the [`SubscriberHandle`] it owns aborts on drop.
    pub struct ZenohWorkerRegistry {
        registry: WorkerRegistry,
        _subscriber_task: SubscriberHandle,
    }

    struct SubscriberHandle {
        task: Option<tokio::task::JoinHandle<()>>,
    }

    impl Drop for SubscriberHandle {
        fn drop(&mut self) {
            if let Some(t) = self.task.take() {
                t.abort();
            }
        }
    }

    impl ZenohWorkerRegistry {
        /// Wire a [`WorkerRegistry`] up to a Zenoh session's subscribe
        /// stream.
        ///
        /// The optional `local_node_id` marks the registry so
        /// [`super::LocalityPolicy::LocalOnly`] /
        /// [`super::LocalityPolicy::PreferLocal`] queries know which
        /// worker record to prefer.
        ///
        /// # Errors
        ///
        /// Returns [`zenoh::Error`] if the subscriber declaration
        /// fails — usually because the key-expression is malformed.
        pub async fn from_session(
            session: Arc<Session>,
            local_node_id: Option<String>,
        ) -> Result<Self, zenoh::Error> {
            let registry = match local_node_id {
                Some(id) => WorkerRegistry::with_local(id),
                None => WorkerRegistry::new(),
            };
            let registry_clone = registry.clone();

            let key: KeyExpr<'static> = REGISTRY_KEY_WILDCARD.try_into()?;
            let subscriber = session.declare_subscriber(key).await?;

            let task = tokio::spawn(async move {
                let mut stream = subscriber.stream();
                while let Some(sample) = stream.next().await {
                    let key_str = sample.key_expr().as_str().to_owned();
                    let node_id = key_str
                        .rsplit_once('/')
                        .map_or_else(|| key_str.clone(), |(_, tail)| tail.to_owned());
                    match sample.kind() {
                        SampleKind::Delete => {
                            log::debug!(
                                "wasmos-chronos-zenoh-workers: worker `{node_id}` deregistered"
                            );
                            registry_clone.remove(&node_id);
                        }
                        SampleKind::Put => {
                            let bytes = sample.payload().to_bytes();
                            match decode_registration(&bytes) {
                                Ok(reg) => {
                                    log::debug!(
                                        "wasmos-chronos-zenoh-workers: worker `{}` registered \
                                         ({} features, {} labels, seq={})",
                                        reg.node_id,
                                        reg.features.len(),
                                        reg.labels.len(),
                                        reg.sequence
                                    );
                                    registry_clone.insert(reg);
                                }
                                Err(e) => {
                                    log::warn!(
                                        "wasmos-chronos-zenoh-workers: dropping malformed \
                                         registration on `{key_str}`: {e}"
                                    );
                                }
                            }
                        }
                    }
                }
            });

            Ok(Self {
                registry,
                _subscriber_task: SubscriberHandle { task: Some(task) },
            })
        }

        /// Access the underlying pure [`WorkerRegistry`] — cheap
        /// (Arc-shared internals) so it's fine to clone if the
        /// selection lives in a hot path.
        #[must_use]
        pub fn registry(&self) -> WorkerRegistry {
            self.registry.clone()
        }

        /// Convenience shortcut for
        /// `self.registry().select(policy)`.
        #[must_use]
        pub fn select(
            &self,
            policy: &super::PlacementPolicy,
        ) -> Option<WorkerRegistration> {
            self.registry.select(policy)
        }

        /// Snapshot the current worker set. See
        /// [`WorkerRegistry::snapshot`].
        #[must_use]
        pub fn snapshot(&self) -> Vec<WorkerRegistration> {
            self.registry.snapshot()
        }
    }

    /// Worker-side helper: publish a [`WorkerRegistration`] on the
    /// well-known key-expression.
    ///
    /// Callers typically arrange for this to run on a timer (every
    /// N seconds, with `reg.bump_sequence()` between calls) so a
    /// crashed worker's registration expires eventually. This helper
    /// does not implement the timer — that's a policy choice the
    /// embedder owns.
    ///
    /// # Errors
    ///
    /// Propagates any [`zenoh::Error`] from the `put`; also propagates
    /// [`serde_json::Error`] if encoding the registration fails
    /// (functionally unreachable — see [`encode_registration`]).
    pub async fn publish_worker(
        session: &Session,
        reg: &WorkerRegistration,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let key = worker_key(&reg.node_id);
        let bytes = encode_registration(reg)?;
        session.put(&key, bytes).await?;
        Ok(())
    }

    /// Worker-side helper: publish a `Delete` sample so subscribers
    /// remove this worker from their registries.
    ///
    /// # Errors
    ///
    /// Propagates [`zenoh::Error`] from the `delete`.
    pub async fn unpublish_worker(
        session: &Session,
        node_id: &str,
    ) -> Result<(), zenoh::Error> {
        session.delete(worker_key(node_id)).await
    }
}

#[cfg(feature = "zenoh-integration")]
pub use zenoh_transport::{publish_worker, unpublish_worker, ZenohWorkerRegistry};
