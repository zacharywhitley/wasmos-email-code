//! In-memory registry backing the Slice A component manager.
//!
//! Two flat maps: `components` and `instances`. Both keyed by
//! [`Uuid`] (UUIDv7 handles). Records hold caller-supplied metadata
//! only — no compiled `wasmtime::component::Component`, no live
//! `wasmtime::Store`; those land with Slices B / C when the manager
//! grows real load / instantiate paths.
//!
//! A `bindings` table (per-instance capability wiring records) is
//! **deferred to Slice B** — the shape depends on how the native
//! lane surfaces its `HostComponentLinker` capability set, which is
//! Slice C work. Adding a third field to this struct is cheap when
//! that lands.

use std::collections::HashMap;
use uuid::Uuid;

/// Hint at which wasm-cm lane a component was loaded on. Recorded
/// at `load` time so `instantiate` for the same component uses the
/// same lane deterministically (per ADR-0010 §Lane selection).
///
/// Slice A never actually picks a lane — every fabricated load is
/// tagged [`LaneHint::Unresolved`]. Slice B populates
/// [`LaneHint::Native`] / [`LaneHint::WasmCm`] based on
/// `wasmos-cm-selector` output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneHint {
    /// Slice A default — lane selection deferred.
    Unresolved,
    /// Native `wasmtime::component::Component` pass-through lane.
    Native,
    /// Synthesized via the WasmCM `RuntimeGuest`.
    WasmCm,
}

/// One loaded component, as far as Slice A is concerned.
///
/// Fields mirror the row shape `wasmos.components.list()` publishes:
/// `id`, `name`, `sha256`, `size`, `loaded_at`, `principal`. Slice A
/// leaves `sha256` and `size` empty because it does not decode the
/// source envelope's bytes yet — Slice B computes them from the
/// `wasmtime::component::Component::from_binary` input.
#[derive(Debug, Clone)]
pub struct ComponentRecord {
    /// UUIDv7 handle. Also the map key; duplicated on the record so
    /// `list()` can serialize a row without a separate lookup.
    pub id: Uuid,
    /// Caller-supplied name from the `load(name, ...)` call. Not
    /// unique — two loads of the same name produce two distinct ids.
    pub name: String,
    /// Raw source envelope JSON string
    /// (`{"bytes": "<b64>"} | {"path": "<abs>"} | {"cas": "<digest>"}`).
    /// Kept as-is; parsing lands with Slice B when the loader
    /// actually needs the bytes.
    pub source_envelope: String,
    /// Raw `policy-json` provenance blob from the `load(_, _, provenance)`
    /// call. Opaque to Slice A.
    pub provenance: String,
    /// Empty string in Slice A. Slice B fills in the hex digest of the
    /// resolved bytes.
    pub sha256: String,
    /// Zero in Slice A. Slice B fills in the byte length of the
    /// resolved source.
    pub size: u64,
    /// Wall-clock nanoseconds since Unix epoch at load time. Best-
    /// effort — Slice A uses `SystemTime::now`; the boot-log
    /// timestamp source will replace it when the manager is wired in.
    pub loaded_at_ns: u64,
    /// Principal from the `InvocationContext` — records who loaded
    /// this component. Empty when the ctx principal is empty.
    pub principal: String,
    /// Lane recorded at load time (Slice A: always
    /// [`LaneHint::Unresolved`]).
    pub lane: LaneHint,
}

/// One live instance of a loaded component.
///
/// Same shape discipline as [`ComponentRecord`]: the fields mirror
/// what `wasmos.components.instances()` publishes.
#[derive(Debug, Clone)]
pub struct InstanceRecord {
    /// UUIDv7 handle.
    pub id: Uuid,
    /// The component this instance was created from. Referential
    /// integrity checked by [`Registry::insert_instance`] —
    /// instantiating against an unknown component id is rejected.
    pub component_id: Uuid,
    /// Raw `policy-json` config blob from the
    /// `instantiate(_, config)` call. Opaque to Slice A.
    pub config: String,
    /// Wall-clock nanoseconds since Unix epoch at instantiation.
    pub started_at_ns: u64,
    /// Principal that requested the instantiation.
    pub principal: String,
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
    /// component id is not currently loaded — Slice A honours the
    /// referential-integrity constraint even though the load / unload
    /// path is stubbed.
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
        }
    }

    fn mk_instance(id: Uuid, component_id: Uuid) -> InstanceRecord {
        InstanceRecord {
            id,
            component_id,
            config: "{}".into(),
            started_at_ns: 0,
            principal: "test".into(),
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
            .insert_instance(mk_instance(inst_id, missing))
            .expect_err("must reject dangling instance");
        assert_eq!(err, RegistryError::ComponentNotLoaded(missing));
    }

    #[test]
    fn remove_component_cascades_instances() {
        let mut r = Registry::new();
        let cid = Uuid::now_v7();
        let iid = Uuid::now_v7();
        r.insert_component(mk_component(cid, "c"));
        r.insert_instance(mk_instance(iid, cid)).unwrap();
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
        r.insert_instance(mk_instance(Uuid::now_v7(), c1)).unwrap();
        r.insert_instance(mk_instance(Uuid::now_v7(), c1)).unwrap();
        r.insert_instance(mk_instance(Uuid::now_v7(), c2)).unwrap();
        assert_eq!(r.instances(None).count(), 3);
        assert_eq!(r.instances(Some(c1)).count(), 2);
        assert_eq!(r.instances(Some(c2)).count(), 1);
    }
}
