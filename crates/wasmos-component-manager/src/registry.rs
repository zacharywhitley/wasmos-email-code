//! In-memory registry backing the component manager.
//!
//! Two flat maps: `components` and `instances`. Both keyed by
//! [`Uuid`] (UUIDv7 handles).
//!
//! Slice A held caller-supplied metadata only. Slice B (ADR-0010
//! §Rollout step 3) grew [`ComponentRecord`] to also hold the
//! compiled `wasmtime::component::Component` (through the
//! [`Compiled`] newtype so the outer struct can still derive
//! `Debug`) plus the sha256 + byte size the `list()` row shape
//! publishes. Slice C (ADR-0010 §Rollout step 4) now grows
//! [`InstanceRecord`] to also hold a live `wasmtime::Store` (via
//! `Arc<Mutex<Store<S>>>` so the record stays Send+Sync) and the
//! resulting `wasmtime::component::Instance` handle;
//! [`Registry::remove_instance`] drops the last `Arc` and the store
//! goes with it, freeing the wasmtime resources.
//!
//! ADR-0021 C.2b grows [`Registry`] / [`InstanceRecord`] generic on
//! the store-data type `S` (default `S = ()`) so an embedder-supplied
//! [`crate::LinkerBuilder`] picks the concrete type. The default
//! `S = ()` preserves every existing call site that names
//! `Registry` / `InstanceRecord` without a type argument, and
//! [`CmStoreState`] is now a thin alias for `()` retained as a
//! compatibility name for callers that referenced the old unit
//! struct.
//!
//! Task-20 (ADR-0010 §Rollout §Idle-instance reap) grew
//! [`InstanceRecord`] with a `last_used_ns` atomic + [`InstanceRecord::touch`]
//! method, and added [`Registry::sweep_expired_instances`] to reap
//! idle instances. Wired through the CM's background sweep task
//! (see [`crate::provider::ComponentManager::sweep_expired_instances`]);
//! off by default (`Config::idle_instance_ttl_secs = None`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use uuid::Uuid;
use wasmtime::component::Component;

/// Hint at which wasm-cm lane a component was loaded on. Recorded
/// at `load` time so `instantiate` for the same component uses the
/// same lane deterministically (per ADR-0010 §Lane selection).
///
/// Slice A never actually picks a lane — every fabricated load is
/// tagged [`LaneHint::Unresolved`]. Slice B populates
/// [`LaneHint::Native`] on every real compile; the WasmCM lane
/// selection arrives with Slice D.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneHint {
    /// Slice A default — lane selection deferred. Still tagged on
    /// records created via the fabricating `load_into_registry`
    /// (Slice-A stub) path that `start` uses through Slice B.
    Unresolved,
    /// Native `wasmtime::component::Component` pass-through lane.
    Native,
    /// Synthesized via the WasmCM `RuntimeGuest`.
    WasmCm,
}

/// The compiled `wasmtime::component::Component` held on a
/// [`ComponentRecord`], wrapped so the outer struct can still
/// `#[derive(Debug)]`.
///
/// `wasmtime::component::Component` derives only `Clone` (checked
/// against wasmtime 47.0.2 `runtime/component/component.rs`), so
/// this wrapper provides a `Debug` impl that prints an opaque
/// placeholder. `Clone` is auto-derived because `Arc<T>: Clone`.
#[derive(Clone)]
pub struct Compiled(pub Arc<Component>);

impl std::fmt::Debug for Compiled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Compiled(<wasmtime::component::Component>)")
    }
}

/// One loaded component.
///
/// Fields mirror the row shape `wasmos.components.list()` publishes:
/// `id`, `name`, `sha256`, `size`, `loaded_at`, `principal`. Slice B
/// (ADR-0010 §Rollout step 3) fills in `sha256` (hex-encoded) and
/// `size` from the resolved bytes and attaches the compiled
/// artifact via [`compiled`]; Slice-A `load_into_registry` still
/// used by `start` leaves those three fields empty / `None`.
///
/// [`compiled`]: Self::compiled
#[derive(Debug, Clone)]
pub struct ComponentRecord {
    /// UUIDv7 handle. Also the map key; duplicated on the record so
    /// `list()` can serialize a row without a separate lookup.
    pub id: Uuid,
    /// Caller-supplied name from the `load(name, ...)` call. Not
    /// unique — two loads of the same name produce two distinct ids.
    pub name: String,
    /// Raw source envelope string as the caller supplied it.
    /// Kept as-is even on the Slice-B real-compile path — the
    /// resolved bytes live only in the compiled component, and the
    /// envelope stays for audit / replay purposes.
    pub source_envelope: String,
    /// Raw `policy-json` provenance blob from the `load(_, _, provenance)`
    /// call. Opaque to the manager.
    pub provenance: String,
    /// Lowercase hex-encoded SHA-256 of the resolved source bytes
    /// on the Slice-B real-compile path; empty when the record
    /// came from the Slice-A `load_into_registry` stub (still used
    /// by `start`).
    pub sha256: String,
    /// Byte length of the resolved source on the Slice-B real-
    /// compile path; zero on the Slice-A stub path.
    pub size: u64,
    /// Wall-clock nanoseconds since Unix epoch at load time. Best-
    /// effort — the loader uses `SystemTime::now`; the boot-log
    /// timestamp source will replace it when the manager is wired
    /// in.
    pub loaded_at_ns: u64,
    /// Principal from the `InvocationContext` — records who loaded
    /// this component. Empty when the ctx principal is empty.
    pub principal: String,
    /// Lane recorded at load time. Slice B stamps
    /// [`LaneHint::Native`] on every real load; the Slice-A stub
    /// still tags [`LaneHint::Unresolved`].
    pub lane: LaneHint,
    /// The parsed + validated `wasmtime::component::Component`.
    /// `Some` on the Slice-B real-compile path; `None` on the
    /// Slice-A stub path used by `start`. Held under `Arc` (via
    /// [`Compiled`]) so Slice-C `instantiate` reaches the same
    /// artifact without a second parse or a defensive clone of
    /// the whole record.
    pub compiled: Option<Compiled>,
}

/// Store-data type alias retained for compatibility with the
/// pre-ADR-0021 CM API. Slice C shipped `CmStoreState` as an empty
/// unit struct — the Slice C.2b refactor genericised
/// [`ComponentManager`](crate::provider::ComponentManager),
/// [`InstanceRecord`] and [`crate::loader::InstantiateResult`] on
/// the store-data type `S` (default `S = ()`), so any consumer that
/// named `CmStoreState` continues to compile because it now aliases
/// `()` — the same shape the default type parameter picks.
///
/// New callers should either take the default (`ComponentManager`
/// with no type argument) or name their own concrete state type
/// (e.g. `ComponentManager::<HostState>::new_with_linker`).
pub type CmStoreState = ();

/// One live instance of a loaded component.
///
/// Slice A held caller-supplied metadata only. Slice C (ADR-0010
/// §Rollout step 4) now also carries:
///
/// - `store` — an `Arc<Mutex<Store<CmStoreState>>>` owning the live
///   wasmtime sub-store the instance runs in. `Arc<Mutex<...>>`
///   makes the record Send+Sync (a bare `Store` is `!Sync`) while
///   letting the interior state stay mutable when a future export
///   call reaches for `&mut Store`. The last `Arc` drop releases
///   the store and its instance memory; that happens as the record
///   leaves the map on [`Registry::remove_instance`].
/// - `instance` — the `wasmtime::component::Instance` handle
///   linker instantiation produced. `Instance` is `Copy`, so
///   storing it inline is cheap; it is only meaningful while the
///   backing `store` is alive, so it lives alongside `store` on
///   the same record.
///
/// `Clone` is deliberately NOT derived: the shared-ownership
/// story lives on the `Arc<Mutex<Store>>` field, and duplicating
/// the whole record would produce two map entries pointing at the
/// same store — semantically confusing and never needed by the
/// current call sites (`insert_instance` moves the record in,
/// `instances()` hands out `&InstanceRecord`).
///
/// ADR-0021 C.2b — generic on the store-data type `S` (default
/// `S = ()`). The default preserves every existing consumer that
/// wrote `InstanceRecord` without a type argument; an embedder
/// wiring `RuntimeLinkerBuilder` picks `S = HostState`. Bound on
/// `Send + 'static` mirrors wasmtime's `Store<S>: Send` requirement
/// and the manager's Mutex around the outer registry.
pub struct InstanceRecord<S: Send + 'static = ()> {
    /// UUIDv7 handle.
    pub id: Uuid,
    /// The component this instance was created from. Referential
    /// integrity checked by [`Registry::insert_instance`] —
    /// instantiating against an unknown component id is rejected.
    pub component_id: Uuid,
    /// Raw `policy-json` config blob from the
    /// `instantiate(_, config)` call. Opaque to Slice C.
    pub config: String,
    /// Wall-clock nanoseconds since Unix epoch at instantiation.
    pub started_at_ns: u64,
    /// Wall-clock nanoseconds since Unix epoch at the most recent
    /// "operator is watching this instance" signal. Initialized to
    /// `started_at_ns` at instantiate time and republished via
    /// [`InstanceRecord::touch`]. Read by
    /// [`Registry::sweep_expired_instances`] to identify idle
    /// instances.
    ///
    /// # Why `AtomicU64` and not `Mutex<u64>`
    ///
    /// The field will be republished on every export-call site once
    /// ADR-0010 Slice-D lands (see the `TODO(Slice-D)` on
    /// [`InstanceRecord::touch`]). A `Relaxed` atomic store is
    /// several ns cheaper than acquiring a `Mutex<u64>` and does not
    /// take a lock — critical when the hot invoke path already holds
    /// the outer `Store<CmStoreState>` mutex. `Ordering::Relaxed` on
    /// both load + store is sufficient here: the sweep only needs a
    /// "roughly recent" value, and there is no happens-before
    /// relationship to enforce against the store the instance owns.
    ///
    /// `Arc` is required so the atomic can be captured by a future
    /// export-call closure without borrowing the whole record.
    pub last_used_ns: Arc<AtomicU64>,
    /// Principal that requested the instantiation.
    pub principal: String,
    /// The lane-specific live artifact this instance owns. On the
    /// native lane this is [`InstantiateResult::Native`] carrying an
    /// `Arc<Mutex<Store<S>>>` + `Instance` (the shape Slice C
    /// shipped); on the WasmCM lane it is
    /// [`InstantiateResult::WasmCm`] carrying an opaque runtime-guest
    /// instance handle. Dropping the last reference to a Native
    /// variant releases the store; WasmCm instances live for the
    /// whole runtime-guest lifetime and have no per-instance drop.
    ///
    /// ADR-0010 §Slice D.4.a — the field replaces the previous
    /// `store` / `instance` pair to carry the lane-tagged variant
    /// directly.
    ///
    /// [`InstantiateResult::Native`]: crate::loader::InstantiateResult::Native
    /// [`InstantiateResult::WasmCm`]: crate::loader::InstantiateResult::WasmCm
    pub live: crate::loader::InstantiateResult<S>,
    /// ADR-0026 §Rollout F.6b — the router-resolved cap-strings
    /// that were granted to this instance at instantiation. Empty
    /// vec for instances created via a `caps: []` (or no `caps`)
    /// config — the pre-F.4 backward-compat path. Non-empty when
    /// the caller passed a `caps: [...]` list and the authority
    /// permitted every entry.
    ///
    /// Surfaced via [`crate::procedures::handle_instances`] on the
    /// `grants` field of the JSON row shape so operators can
    /// answer "what caps did instance X get?" without a second
    /// authority lookup. Guest-side introspection (a WIT interface
    /// the workload calls to read its own grants) is deferred to
    /// F.6c.
    pub grants: Vec<String>,
}

impl<S: Send + 'static> InstanceRecord<S> {
    /// Publish `SystemTime::now()` to [`Self::last_used_ns`] as
    /// nanoseconds since Unix epoch. Called at every "operator is
    /// watching this instance" site so the sweep does not reap an
    /// instance that is actively in use.
    ///
    /// Uses `Ordering::Relaxed` (see the field's doc for the
    /// rationale). Pre-1970 clocks and overflows both collapse to
    /// `0` — matches the `wall_clock_ns` helper below.
    ///
    // TODO(Slice-D): call touch() at every export-invocation site
    // once the invoke procedure lands. Today the only touch sites
    // are the operator-visible `instances(...)` read (see
    // `crate::procedures::handle_instances`); Slice-D adds the
    // real hot-path caller.
    pub fn touch(&self) {
        self.last_used_ns.store(wall_clock_ns(), Ordering::Relaxed);
    }

    /// Read the current [`Self::last_used_ns`] value with
    /// `Ordering::Relaxed`. See the field's doc for the ordering
    /// rationale.
    #[must_use]
    pub fn last_used_ns(&self) -> u64 {
        self.last_used_ns.load(Ordering::Relaxed)
    }
}

impl<S: Send + 'static> std::fmt::Debug for InstanceRecord<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Custom Debug: `Store<S>` is only Debug when S: Debug — a
        // constraint the generic InstanceRecord cannot rely on, so
        // the Mutex/Arc wrapping renders with an opaque placeholder.
        // Also friendlier in test-failure output than the underlying
        // `Mutex { data: Store { .. } }`. The `live` field's own
        // Debug impl handles the enum-arm split.
        f.debug_struct("InstanceRecord")
            .field("id", &self.id)
            .field("component_id", &self.component_id)
            .field("config", &self.config)
            .field("started_at_ns", &self.started_at_ns)
            .field("last_used_ns", &self.last_used_ns())
            .field("principal", &self.principal)
            .field("live", &self.live)
            .finish()
    }
}

/// The in-memory registry. Bare `HashMap`s under `&mut self` — the
/// enclosing [`crate::ComponentManager`] wraps the whole registry in a
/// single `Mutex` for the interior-mutability the `ProcedureProvider`
/// trait's `&self` signature requires.
///
/// ADR-0021 C.2b — generic on the store-data type `S` (default
/// `S = ()`) so [`InstanceRecord<S>`]'s `Store<S>` picks the shape
/// an embedder's [`crate::LinkerBuilder`] populated.
pub struct Registry<S: Send + 'static = ()> {
    components: HashMap<Uuid, ComponentRecord>,
    instances: HashMap<Uuid, InstanceRecord<S>>,
}

impl<S: Send + 'static> Default for Registry<S> {
    fn default() -> Self {
        Self {
            components: HashMap::new(),
            instances: HashMap::new(),
        }
    }
}

impl<S: Send + 'static> std::fmt::Debug for Registry<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry")
            .field("components", &self.components)
            .field("instance_count", &self.instances.len())
            .finish()
    }
}

/// Failure modes the registry surfaces. Small enum so
/// [`crate::procedures`] can map to `ProcedureError` at the API
/// boundary without a stringly-typed round-trip.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    /// The referenced [`Uuid`] is not present in the target table.
    #[error("not found: {kind} id={id}")]
    NotFound {
        /// One of `"component"` / `"instance"`.
        kind: &'static str,
        /// The id that was looked up.
        id: Uuid,
    },
    /// `instantiate` was called against a component that isn't loaded.
    #[error("component not loaded: id={0}")]
    ComponentNotLoaded(Uuid),
}

impl<S: Send + 'static> Registry<S> {
    /// Fresh registry with zero components + zero instances.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a component record. Uses the record's own [`Uuid`] as
    /// the key.
    pub fn insert_component(&mut self, record: ComponentRecord) {
        self.components.insert(record.id, record);
    }

    /// Insert an instance record. Rejects with
    /// [`RegistryError::ComponentNotLoaded`] if the referenced
    /// component id is not currently loaded — the registry honours
    /// referential integrity independently of whether the record
    /// carries a live wasmtime `Store` (Slice C) or not.
    ///
    /// # Errors
    ///
    /// [`RegistryError::ComponentNotLoaded`] when `record.component_id`
    /// is not present in the components map.
    pub fn insert_instance(
        &mut self,
        record: InstanceRecord<S>,
    ) -> Result<(), RegistryError> {
        if !self.components.contains_key(&record.component_id) {
            return Err(RegistryError::ComponentNotLoaded(record.component_id));
        }
        self.instances.insert(record.id, record);
        Ok(())
    }

    /// Slice-C convenience: build an [`InstanceRecord`] from the
    /// caller-supplied identity fields plus the live
    /// [`crate::loader::InstantiateResult`] and insert it in one
    /// shot. Wall-clock timestamp is stamped here so
    /// [`crate::procedures`] does not need to duplicate the helper.
    ///
    /// Returns `()` rather than a cloned record — [`InstanceRecord`]
    /// is intentionally non-`Clone` (see the type's doc) so the
    /// map holds the single owning copy of the `Arc<Mutex<Store>>`.
    /// Callers already know the `instance_id` they passed in.
    ///
    /// # Errors
    ///
    /// [`RegistryError::ComponentNotLoaded`] when `component_id`
    /// is not present in the components map.
    pub fn register_instance(
        &mut self,
        component_id: Uuid,
        instance_id: Uuid,
        principal: String,
        config: String,
        live: crate::loader::InstantiateResult<S>,
        grants: Vec<String>,
    ) -> Result<(), RegistryError> {
        let started_at_ns = wall_clock_ns();
        let record = InstanceRecord {
            id: instance_id,
            component_id,
            config,
            started_at_ns,
            last_used_ns: Arc::new(AtomicU64::new(started_at_ns)),
            principal,
            live,
            grants,
        };
        self.insert_instance(record)
    }

    /// Borrow a component record by id, or `None` when the id is
    /// not loaded. Slice-C `instantiate` uses this to read
    /// [`ComponentRecord::compiled`] before handing the
    /// `Arc<Component>` to [`crate::loader::instantiate_component`].
    #[must_use]
    pub fn find_component(&self, id: Uuid) -> Option<&ComponentRecord> {
        self.components.get(&id)
    }

    /// Mutable sibling of [`Self::find_component`]. Crate-private —
    /// the only in-tree caller today is the ADR-0021 Slice D
    /// scaffold test in `procedures.rs` (which re-tags a native-loaded
    /// record's [`LaneHint`] to [`LaneHint::WasmCm`] to verify the
    /// LinkerBuilder invariant); ADR-0010 §Slice D's future WasmCM-
    /// lane loader is the second intended caller (promotes an
    /// [`LaneHint::Unresolved`] record to [`LaneHint::WasmCm`] after
    /// a lane-selection decision). Kept `pub(crate)` so external
    /// embedders cannot mutate records out-of-band.
    ///
    /// `#[allow(dead_code)]` because the sole caller today lives in
    /// the `#[cfg(test)]` module and the compiler would otherwise
    /// warn on non-test builds.
    #[allow(dead_code)]
    pub(crate) fn find_component_mut(&mut self, id: Uuid) -> Option<&mut ComponentRecord> {
        self.components.get_mut(&id)
    }

    /// Drop a component. Cascades: every instance of the component
    /// is also removed, matching what the eventual native `unload`
    /// would do to a dropped `Component` (its `Instance`s go with it).
    ///
    /// # Errors
    ///
    /// [`RegistryError::NotFound`] with `kind = "component"` when the
    /// id is not present.
    pub fn remove_component(&mut self, id: Uuid) -> Result<(), RegistryError> {
        if self.components.remove(&id).is_none() {
            return Err(RegistryError::NotFound {
                kind: "component",
                id,
            });
        }
        self.instances.retain(|_, inst| inst.component_id != id);
        Ok(())
    }

    /// Drop an instance.
    ///
    /// # Errors
    ///
    /// [`RegistryError::NotFound`] with `kind = "instance"` when the
    /// id is not present.
    pub fn remove_instance(&mut self, id: Uuid) -> Result<(), RegistryError> {
        if self.instances.remove(&id).is_none() {
            return Err(RegistryError::NotFound {
                kind: "instance",
                id,
            });
        }
        Ok(())
    }

    /// Iterate every component record in insertion-agnostic order.
    /// Used by `list()`; callers sort or filter downstream if they
    /// need a stable order.
    pub fn components(&self) -> impl Iterator<Item = &ComponentRecord> + '_ {
        self.components.values()
    }

    /// Iterate every instance record, optionally filtered by
    /// component id (matching `instances(component_id?)`).
    pub fn instances<'a>(
        &'a self,
        filter: Option<Uuid>,
    ) -> impl Iterator<Item = &'a InstanceRecord<S>> + 'a {
        self.instances.values().filter(move |i| match filter {
            None => true,
            Some(cid) => i.component_id == cid,
        })
    }

    /// Number of loaded components. Kept as a top-level accessor so
    /// tests and future projections do not have to consume the iter.
    #[must_use]
    pub fn component_count(&self) -> usize {
        self.components.len()
    }

    /// Number of live instances.
    #[must_use]
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// Idle-instance TTL sweep — Task-20.
    ///
    /// Enumerates every live instance whose `now_ns - last_used_ns`
    /// exceeds `ttl_secs * 1_000_000_000`, removes it from the
    /// registry (dropping its `Arc<Mutex<Store>>` — the same drop
    /// chain [`Registry::remove_instance`] takes), and returns the
    /// ids of the reaped instances in an unspecified order. The
    /// caller is responsible for any audit emission — this method
    /// deliberately does NOT touch the audit sink so it can be
    /// called under the outer [`crate::provider::ComponentManager`]
    /// mutex without holding the mutex across a fail-closed audit
    /// commit (see the wrapper in
    /// [`crate::provider::ComponentManager::sweep_expired_instances`]).
    ///
    /// `ttl_secs = 0` is treated as "never reap" and returns an
    /// empty vector — matches the config-side default that
    /// `idle_instance_ttl_secs = None` produces zero behavior
    /// change from the pre-Task-20 CM.
    ///
    /// Saturating arithmetic on both directions: `now_ns` before
    /// `last_used_ns` cannot occur under a monotonic clock but
    /// wall-clock skew across the sweep task and the touch site can
    /// briefly produce it; the saturating subtract collapses to `0`
    /// and the instance is treated as freshly-touched.
    pub fn sweep_expired_instances(
        &mut self,
        now_ns: u64,
        ttl_secs: u64,
    ) -> Vec<Uuid> {
        if ttl_secs == 0 {
            return Vec::new();
        }
        let ttl_ns = ttl_secs.saturating_mul(1_000_000_000);
        // Collect expired ids first so the mutating retain below
        // doesn't invalidate our iteration state. `Vec<Uuid>` is
        // fine — the reap set is small (per-tick basis) and the
        // caller iterates over it once more for audit emission.
        let expired: Vec<Uuid> = self
            .instances
            .iter()
            .filter(|(_, inst)| {
                let last = inst.last_used_ns();
                now_ns.saturating_sub(last) > ttl_ns
            })
            .map(|(id, _)| *id)
            .collect();
        for id in &expired {
            self.instances.remove(id);
        }
        expired
    }
}

/// Wall-clock nanoseconds since Unix epoch. Duplicated (rather than
/// imported from [`crate::loader`]) so the registry stays free of a
/// loader dep — the two use sites are equivalent by inspection.
/// Pre-1970 `SystemTime::now()` and overflows both collapse to `0`
/// / `u64::MAX` respectively; audit correlation ids give a real
/// ordering signal.
fn wall_clock_ns() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_component(id: Uuid, name: &str) -> ComponentRecord {
        ComponentRecord {
            id,
            name: name.into(),
            source_envelope: "{}".into(),
            provenance: "{}".into(),
            sha256: String::new(),
            size: 0,
            loaded_at_ns: 0,
            principal: "test".into(),
            lane: LaneHint::Unresolved,
            compiled: None,
        }
    }

    /// Shared engine for the registry tests. `wasm_component_model(true)`
    /// is the only feature Slice C needs.
    fn test_engine() -> wasmtime::Engine {
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        wasmtime::Engine::new(&cfg).expect("engine")
    }

    /// Build a real `InstanceRecord` backed by the tiny 10-byte
    /// `(component)` fixture the loader tests use. Routes through
    /// [`crate::loader::instantiate_component`] so the registry
    /// tests exercise the same construction path Slice-C
    /// `handle_instantiate` takes.
    fn mk_live_instance(id: Uuid, component_id: Uuid) -> InstanceRecord {
        let bytes = wat::parse_str("(component)").expect("wat parses");
        let engine = test_engine();
        let component = Component::from_binary(&engine, &bytes).expect("compile");
        let builder = crate::loader::NullLinkerBuilder::<()>::new();
        let live = crate::loader::instantiate_component(&engine, &component, &builder)
            .expect("empty-import component instantiates against empty linker");
        InstanceRecord {
            id,
            component_id,
            config: "{}".into(),
            started_at_ns: 0,
            last_used_ns: Arc::new(AtomicU64::new(0)),
            principal: "test".into(),
            live,
            grants: Vec::new(),
        }
    }

    #[test]
    fn insert_then_list_components() {
        let mut r: Registry<()> = Registry::new();
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        r.insert_component(mk_component(a, "a"));
        r.insert_component(mk_component(b, "b"));
        assert_eq!(r.component_count(), 2);
        let names: Vec<String> = r.components().map(|c| c.name.clone()).collect();
        assert!(names.contains(&"a".to_string()));
        assert!(names.contains(&"b".to_string()));
    }

    #[test]
    fn instance_referential_integrity_enforced() {
        let mut r: Registry<()> = Registry::new();
        let missing = Uuid::now_v7();
        let inst_id = Uuid::now_v7();
        let err = r
            .insert_instance(mk_live_instance(inst_id, missing))
            .expect_err("must reject dangling instance");
        assert_eq!(err, RegistryError::ComponentNotLoaded(missing));
    }

    #[test]
    fn remove_component_cascades_instances() {
        let mut r: Registry<()> = Registry::new();
        let cid = Uuid::now_v7();
        let iid = Uuid::now_v7();
        r.insert_component(mk_component(cid, "c"));
        r.insert_instance(mk_live_instance(iid, cid)).unwrap();
        assert_eq!(r.instance_count(), 1);
        r.remove_component(cid).unwrap();
        assert_eq!(r.component_count(), 0);
        assert_eq!(r.instance_count(), 0);
    }

    #[test]
    fn remove_missing_reports_not_found() {
        let mut r: Registry<()> = Registry::new();
        let id = Uuid::now_v7();
        assert!(matches!(
            r.remove_component(id),
            Err(RegistryError::NotFound {
                kind: "component",
                ..
            })
        ));
        assert!(matches!(
            r.remove_instance(id),
            Err(RegistryError::NotFound {
                kind: "instance",
                ..
            })
        ));
    }

    #[test]
    fn instances_filter_by_component_id() {
        let mut r: Registry<()> = Registry::new();
        let c1 = Uuid::now_v7();
        let c2 = Uuid::now_v7();
        r.insert_component(mk_component(c1, "c1"));
        r.insert_component(mk_component(c2, "c2"));
        r.insert_instance(mk_live_instance(Uuid::now_v7(), c1))
            .unwrap();
        r.insert_instance(mk_live_instance(Uuid::now_v7(), c1))
            .unwrap();
        r.insert_instance(mk_live_instance(Uuid::now_v7(), c2))
            .unwrap();
        assert_eq!(r.instances(None).count(), 3);
        assert_eq!(r.instances(Some(c1)).count(), 2);
        assert_eq!(r.instances(Some(c2)).count(), 1);
    }

    #[test]
    fn register_instance_builds_and_inserts_live_record() {
        // Slice-C helper: `register_instance` should build an
        // `InstanceRecord` from the supplied identity + live handle
        // and insert it under referential-integrity constraints.
        let mut r: Registry<()> = Registry::new();
        let cid = Uuid::now_v7();
        r.insert_component(mk_component(cid, "c"));

        let engine = test_engine();
        let bytes = wat::parse_str("(component)").expect("wat");
        let component = Component::from_binary(&engine, &bytes).expect("compile");
        let builder = crate::loader::NullLinkerBuilder::<()>::new();
        let live = crate::loader::instantiate_component(&engine, &component, &builder)
            .expect("instantiate");

        let iid = Uuid::now_v7();
        r.register_instance(cid, iid, "p".into(), "{}".into(), live, Vec::new())
            .expect("register");
        assert_eq!(r.instance_count(), 1);
        let stored = r.instances(Some(cid)).next().expect("one instance");
        assert_eq!(stored.id, iid);
        assert_eq!(stored.component_id, cid);
        assert_eq!(stored.principal, "p");
        // wall-clock stamp is non-zero on any post-1970 host.
        assert!(stored.started_at_ns > 0);
    }

    #[test]
    fn register_instance_rejects_when_component_missing() {
        let mut r: Registry<()> = Registry::new();
        let cid = Uuid::now_v7();
        let iid = Uuid::now_v7();
        let engine = test_engine();
        let bytes = wat::parse_str("(component)").expect("wat");
        let component = Component::from_binary(&engine, &bytes).expect("compile");
        let builder = crate::loader::NullLinkerBuilder::<()>::new();
        let live = crate::loader::instantiate_component(&engine, &component, &builder)
            .expect("instantiate");
        let err = r
            .register_instance(cid, iid, "p".into(), "{}".into(), live, Vec::new())
            .expect_err("must reject");
        assert_eq!(err, RegistryError::ComponentNotLoaded(cid));
        assert_eq!(r.instance_count(), 0, "no partial insert");
    }

    #[test]
    fn remove_instance_drops_store_arc() {
        // Slice-C drop chain: removing an instance releases the last
        // `Arc<Mutex<Store>>` owned by the record, dropping the
        // wasmtime store. Assert via `Arc::strong_count` on a
        // sibling clone we hold outside the registry: it goes from
        // 2 (registry + our clone) to 1 (our clone only) after
        // `remove_instance`.
        let mut r: Registry<()> = Registry::new();
        let cid = Uuid::now_v7();
        r.insert_component(mk_component(cid, "c"));
        let iid = Uuid::now_v7();
        let record = mk_live_instance(iid, cid);
        // D.4.a — record.live is the InstantiateResult enum; assert
        // on the Native variant's store Arc.
        let (store, _instance) = record
            .live
            .as_native()
            .expect("mk_live_instance produces Native variant");
        let store_witness = store.clone();
        assert_eq!(Arc::strong_count(&store_witness), 2);
        r.insert_instance(record).expect("insert");
        r.remove_instance(iid).expect("remove");
        assert_eq!(
            Arc::strong_count(&store_witness),
            1,
            "removing the record must drop the registry-side Arc"
        );
    }

    #[test]
    fn find_component_by_id() {
        let mut r: Registry<()> = Registry::new();
        let cid = Uuid::now_v7();
        r.insert_component(mk_component(cid, "c"));
        assert!(r.find_component(cid).is_some());
        assert!(r.find_component(Uuid::now_v7()).is_none());
    }

    #[test]
    fn compiled_component_round_trips_through_registry() {
        // Slice-B check: an `Arc<Component>` stored under
        // `ComponentRecord.compiled` survives insert → fetch → drop
        // with the same underlying pointer. Uses the same tiny
        // `(component)` bytes the loader tests do.
        let bytes = wat::parse_str("(component)").expect("wat parses empty component");
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        let engine = wasmtime::Engine::new(&cfg).expect("engine");
        let component = Component::from_binary(&engine, &bytes).expect("compile");
        let arc = Arc::new(component);
        let ptr_before = Arc::as_ptr(&arc);

        let id = Uuid::now_v7();
        let mut record = mk_component(id, "compiled");
        record.compiled = Some(Compiled(arc.clone()));
        let mut r: Registry<()> = Registry::new();
        r.insert_component(record);

        let stored = r
            .components()
            .next()
            .expect("one component")
            .compiled
            .as_ref()
            .expect("compiled set")
            .0
            .clone();
        assert_eq!(
            Arc::as_ptr(&stored),
            ptr_before,
            "same Arc pointer flows through the registry"
        );
    }

    #[test]
    fn compiled_debug_impl_hides_opaque_component() {
        // `wasmtime::component::Component` doesn't derive Debug in
        // wasmtime 47.0.2; the Compiled wrapper prints an opaque
        // placeholder so `ComponentRecord` can still derive Debug.
        let bytes = wat::parse_str("(component)").expect("wat parses");
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        let engine = wasmtime::Engine::new(&cfg).expect("engine");
        let component = Component::from_binary(&engine, &bytes).expect("compile");
        let c = Compiled(Arc::new(component));
        let dbg = format!("{c:?}");
        assert!(
            dbg.contains("Compiled"),
            "Debug string should identify wrapper: {dbg}"
        );
        assert!(
            dbg.contains("wasmtime::component::Component"),
            "Debug string should name the inner type: {dbg}"
        );
    }

    // -----------------------------------------------------------------
    // Task-20 — last_used_ns + touch() + sweep_expired_instances.
    // -----------------------------------------------------------------

    #[test]
    fn instance_record_touch_updates_last_used_ns() {
        // touch() must republish a fresh wall-clock ns to
        // last_used_ns. Sleep 2ms between the pre-read and the
        // post-touch read to give the wall clock enough headroom
        // that even a low-resolution timer sees the delta.
        let cid = Uuid::now_v7();
        let iid = Uuid::now_v7();
        let mut r: Registry<()> = Registry::new();
        r.insert_component(mk_component(cid, "c"));
        r.insert_instance(mk_live_instance(iid, cid)).expect("insert");
        // mk_live_instance seeds last_used_ns to 0; touch() must
        // stamp a real wall-clock ns > 0 on any post-1970 host.
        let before = r
            .instances(None)
            .next()
            .expect("one instance")
            .last_used_ns();
        assert_eq!(before, 0, "seed value from mk_live_instance");
        std::thread::sleep(std::time::Duration::from_millis(2));
        r.instances(None).next().unwrap().touch();
        let after = r
            .instances(None)
            .next()
            .expect("one instance")
            .last_used_ns();
        assert!(
            after > 0,
            "touch() must republish a non-zero wall-clock ns; got {after}"
        );
    }

    #[test]
    fn sweep_expired_instances_returns_and_removes_expired_only() {
        // Build three instances with hand-set last_used_ns spanning
        // the sweep threshold; assert sweep returns exactly the
        // expired ones and removes them from the map.
        let mut r: Registry<()> = Registry::new();
        let cid = Uuid::now_v7();
        r.insert_component(mk_component(cid, "c"));

        let now_ns: u64 = 1_000_000_000_000; // arbitrary large stamp
        let ttl_secs: u64 = 10;
        let ttl_ns = ttl_secs * 1_000_000_000;

        // Fresh — last_used = now → not expired.
        let fresh = Uuid::now_v7();
        {
            let rec = mk_live_instance(fresh, cid);
            rec.last_used_ns.store(now_ns, Ordering::Relaxed);
            r.insert_instance(rec).expect("insert fresh");
        }
        // Boundary — last_used = now - ttl → NOT expired (strict >).
        let boundary = Uuid::now_v7();
        {
            let rec = mk_live_instance(boundary, cid);
            rec.last_used_ns.store(now_ns - ttl_ns, Ordering::Relaxed);
            r.insert_instance(rec).expect("insert boundary");
        }
        // Expired — last_used = now - ttl - 1ns → expired.
        let expired = Uuid::now_v7();
        {
            let rec = mk_live_instance(expired, cid);
            rec.last_used_ns
                .store(now_ns - ttl_ns - 1, Ordering::Relaxed);
            r.insert_instance(rec).expect("insert expired");
        }

        let reaped = r.sweep_expired_instances(now_ns, ttl_secs);
        assert_eq!(reaped, vec![expired], "only the expired id is reaped");
        assert_eq!(r.instance_count(), 2, "fresh + boundary survive");
        assert!(r.instances(None).any(|i| i.id == fresh));
        assert!(r.instances(None).any(|i| i.id == boundary));
    }

    #[test]
    fn sweep_with_zero_ttl_is_noop() {
        // ttl_secs = 0 is the "never reap" sentinel per the task
        // brief. Even an instance whose last_used_ns is 0 (i.e. as
        // old as the epoch) must survive.
        let mut r: Registry<()> = Registry::new();
        let cid = Uuid::now_v7();
        r.insert_component(mk_component(cid, "c"));
        let iid = Uuid::now_v7();
        r.insert_instance(mk_live_instance(iid, cid)).expect("insert");
        let now_ns: u64 = 10_000_000_000_000;
        let reaped = r.sweep_expired_instances(now_ns, 0);
        assert!(reaped.is_empty(), "ttl=0 must reap nothing");
        assert_eq!(r.instance_count(), 1, "instance must survive");
    }

    #[test]
    fn sweep_drops_reaped_instance_store_arc() {
        // Regression on the drop chain: sweep-side removal must
        // release the last registry-side `Arc<Mutex<Store>>` on the
        // reaped instance, the same guarantee `remove_instance`
        // gives. Observed via a sibling clone we hold outside.
        let mut r: Registry<()> = Registry::new();
        let cid = Uuid::now_v7();
        r.insert_component(mk_component(cid, "c"));
        let iid = Uuid::now_v7();
        let record = mk_live_instance(iid, cid);
        record.last_used_ns.store(1, Ordering::Relaxed);
        // D.4.a — same as insert-then-remove: dig into the Native
        // variant to observe the Arc's strong count.
        let (store, _instance) = record
            .live
            .as_native()
            .expect("mk_live_instance produces Native variant");
        let store_witness = store.clone();
        assert_eq!(Arc::strong_count(&store_witness), 2);
        r.insert_instance(record).expect("insert");
        let reaped = r.sweep_expired_instances(1_000_000_000_000, 1);
        assert_eq!(reaped, vec![iid]);
        assert_eq!(
            Arc::strong_count(&store_witness),
            1,
            "sweep-side removal must drop the registry-side Arc",
        );
    }
}
