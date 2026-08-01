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
//! `Arc<Mutex<Store<CmStoreState>>>` so the record stays Send+Sync)
//! and the resulting `wasmtime::component::Instance` handle;
//! [`Registry::remove_instance`] drops the last `Arc` and the store
//! goes with it, freeing the wasmtime resources.
//!
//! A `bindings` table (per-instance capability wiring records) is
//! **still deferred** — the shape depends on how the native
//! lane surfaces its `HostComponentLinker` capability set. Slice C
//! ships the mechanism against an empty linker (see
//! [`crate::loader::instantiate_component`]); the capability set
//! lives on [`CmStoreState`] once Slice C.2 wires it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uuid::Uuid;
use wasmtime::component::{Component, Instance};
use wasmtime::Store;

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

/// Store-data type parametrising [`Store<CmStoreState>`]. Slice C
/// ships this as an empty unit struct — a named placeholder so
/// Slice C.2 can grow real fields (host-state pointers, capability
/// set, `wasmos:host/*` binding table) as additive changes without
/// churning every `Store` construction site.
///
/// Kept `pub` (not `pub(crate)`) because it flows through
/// [`crate::loader::InstantiateResult::store`] and
/// [`InstanceRecord::store`], both of which are `pub`. Deriving
/// `Debug + Default + Clone + Copy` is safe on a unit struct and
/// keeps `Store<CmStoreState>: Debug` (which the derives on
/// [`InstanceRecord`] rely on transitively).
#[derive(Debug, Default, Clone, Copy)]
pub struct CmStoreState;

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
pub struct InstanceRecord {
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
    /// Principal that requested the instantiation.
    pub principal: String,
    /// Live wasmtime sub-store owning this instance's state. The
    /// `Arc<Mutex<...>>` wrapper keeps the record Send+Sync and
    /// lets Slice-D+ export calls acquire `&mut Store`. Dropping
    /// the last `Arc` releases the store — that happens when
    /// [`Registry::remove_instance`] removes the record.
    pub store: Arc<Mutex<Store<CmStoreState>>>,
    /// The instantiated component handle. `Copy` handle into the
    /// backing `store`; only meaningful while `store` is alive.
    pub instance: Instance,
}

impl std::fmt::Debug for InstanceRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Custom Debug: `Store<CmStoreState>: Debug` (because
        // `CmStoreState: Debug`) but the Mutex/Arc wrapping renders
        // as `Mutex { data: Store { .. } }` which is noisy in test
        // failure messages. An opaque placeholder is friendlier
        // and matches the [`Compiled`] convention above.
        f.debug_struct("InstanceRecord")
            .field("id", &self.id)
            .field("component_id", &self.component_id)
            .field("config", &self.config)
            .field("started_at_ns", &self.started_at_ns)
            .field("principal", &self.principal)
            .field("store", &"<Arc<Mutex<Store<CmStoreState>>>>")
            .field("instance", &self.instance)
            .finish()
    }
}

/// The in-memory registry. Bare `HashMap`s under `&mut self` — the
/// enclosing [`crate::ComponentManager`] wraps the whole registry in a
/// single `Mutex` for the interior-mutability the `ProcedureProvider`
/// trait's `&self` signature requires.
#[derive(Debug, Default)]
pub struct Registry {
    components: HashMap<Uuid, ComponentRecord>,
    instances: HashMap<Uuid, InstanceRecord>,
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

impl Registry {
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
        record: InstanceRecord,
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
        live: crate::loader::InstantiateResult,
    ) -> Result<(), RegistryError> {
        let record = InstanceRecord {
            id: instance_id,
            component_id,
            config,
            started_at_ns: wall_clock_ns(),
            principal,
            store: live.store,
            instance: live.instance,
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
    ) -> impl Iterator<Item = &'a InstanceRecord> + 'a {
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
        let live = crate::loader::instantiate_component(&engine, &component)
            .expect("empty-import component instantiates against empty linker");
        InstanceRecord {
            id,
            component_id,
            config: "{}".into(),
            started_at_ns: 0,
            principal: "test".into(),
            store: live.store,
            instance: live.instance,
        }
    }

    #[test]
    fn insert_then_list_components() {
        let mut r = Registry::new();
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
        let mut r = Registry::new();
        let missing = Uuid::now_v7();
        let inst_id = Uuid::now_v7();
        let err = r
            .insert_instance(mk_live_instance(inst_id, missing))
            .expect_err("must reject dangling instance");
        assert_eq!(err, RegistryError::ComponentNotLoaded(missing));
    }

    #[test]
    fn remove_component_cascades_instances() {
        let mut r = Registry::new();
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
        let mut r = Registry::new();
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
        let mut r = Registry::new();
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
        let mut r = Registry::new();
        let cid = Uuid::now_v7();
        r.insert_component(mk_component(cid, "c"));

        let engine = test_engine();
        let bytes = wat::parse_str("(component)").expect("wat");
        let component = Component::from_binary(&engine, &bytes).expect("compile");
        let live = crate::loader::instantiate_component(&engine, &component)
            .expect("instantiate");

        let iid = Uuid::now_v7();
        r.register_instance(cid, iid, "p".into(), "{}".into(), live)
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
        let mut r = Registry::new();
        let cid = Uuid::now_v7();
        let iid = Uuid::now_v7();
        let engine = test_engine();
        let bytes = wat::parse_str("(component)").expect("wat");
        let component = Component::from_binary(&engine, &bytes).expect("compile");
        let live = crate::loader::instantiate_component(&engine, &component)
            .expect("instantiate");
        let err = r
            .register_instance(cid, iid, "p".into(), "{}".into(), live)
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
        let mut r = Registry::new();
        let cid = Uuid::now_v7();
        r.insert_component(mk_component(cid, "c"));
        let iid = Uuid::now_v7();
        let record = mk_live_instance(iid, cid);
        let store_witness = record.store.clone();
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
        let mut r = Registry::new();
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
        let mut r = Registry::new();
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
}
