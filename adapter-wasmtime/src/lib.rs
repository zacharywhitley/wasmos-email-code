//! WASM adapter — implements `tegmentum:runtime` on top of `host:wasmtime`.
//!
//! Rust source compiled to `wasm32-unknown-unknown` via cargo-component.
//! Runs as a guest that IMPORTS host:wasmtime and EXPORTS
//! tegmentum:runtime. Native embedder composes this adapter with a
//! portable control plane so the control plane only sees the portable
//! API.
//!
//! ## Scope (MVP)
//!
//! Enough surface to prove the composition contract, no more:
//!
//! - `runtime.new(limits)` → wraps a host:wasmtime engine + store,
//!   applies memory limit. `cycle-budget` is currently ignored;
//!   would map to fuel in a future revision.
//! - `component.from-bytes(rt, bytes)` → wraps
//!   host:wasmtime component.from-binary.
//! - `instance.from-component(rt, comp, caps)` → wraps
//!   component-linker.instantiate. Capability labels are ignored
//!   for MVP — the native embedder decides the ambient linker set.
//! - `instance.invoke(name, args)` → wraps component-func.call.
//!   Supports primitives (i32/i64/f32/f64), strings, bytes. Non-
//!   primitive results return `invalid-argument`.
//!
//! Anything unsupported returns `error-kind::invalid-argument` with
//! a specific message.

#[allow(warnings)]
mod bindings;

use bindings::exports::tegmentum::runtime::control::{
    self as export_control, Guest as ControlGuest, GuestComponent, GuestInstance, GuestRuntime,
};
use bindings::exports::tegmentum::runtime::run::Guest as RunGuest;
use bindings::host::wasmtime as hw;
use bindings::exports::tegmentum::runtime::types::{
    Capability, Error, ErrorKind, ResourceLimits, Value,
};

// -----------------------------------------------------------------------------
// Runtime resource
// -----------------------------------------------------------------------------

pub struct Runtime {
    engine: hw::engine::Engine,
    store: hw::store::Store,
    #[allow(dead_code)]
    limits: ResourceLimits,
}

impl GuestRuntime for Runtime {
    fn new(limits: ResourceLimits) -> Self {
        let engine = hw::engine::Engine::new();
        let store = hw::store::Store::new(&engine);
        if let Some(max) = limits.max_memory_bytes {
            store.set_limits(hw::store::StoreLimits {
                max_memory_size: Some(max),
                max_table_elements: None,
                max_instances: None,
                max_tables: None,
                max_memories: None,
            });
        }
        Runtime { engine, store, limits }
    }
}

// -----------------------------------------------------------------------------
// Component resource
// -----------------------------------------------------------------------------

pub struct ComponentRes {
    component: hw::component::Component,
}

impl GuestComponent for ComponentRes {
    fn from_bytes(
        runtime: export_control::RuntimeBorrow<'_>,
        bytes: Vec<u8>,
    ) -> Result<export_control::Component, Error> {
        let rt: &Runtime = runtime.get();
        let component = hw::component::Component::from_binary(&rt.engine, &bytes)
            .map_err(map_host_err)?;
        Ok(export_control::Component::new(ComponentRes { component }))
    }

    fn export_names(&self) -> Vec<String> {
        // Component-level exports without instantiation aren't
        // reachable through host:wasmtime today — the ComponentInstance's
        // export_names is what shows the reified list. MVP returns empty;
        // callers who need the list can instantiate and query the
        // instance, or use the well-known convention names.
        Vec::new()
    }
}

// -----------------------------------------------------------------------------
// Instance resource
// -----------------------------------------------------------------------------

pub struct InstanceRes {
    inst: hw::component::ComponentInstance,
    /// Own a runtime handle for the instance's lifetime so `invoke`
    /// can borrow the store. Cloning `Runtime` requires a fresh
    /// engine+store, so we take ownership of a NEW runtime with the
    /// same limits. Effectively "the instance has its own store."
    /// A more elaborate design would share the runtime via reference
    /// counting; MVP takes the memory cost.
    runtime: export_control::Runtime,
}

impl GuestInstance for InstanceRes {
    fn from_component(
        runtime: export_control::RuntimeBorrow<'_>,
        component: export_control::ComponentBorrow<'_>,
        _caps: Vec<Capability>,
    ) -> Result<export_control::Instance, Error> {
        let rt: &Runtime = runtime.get();
        let comp: &ComponentRes = component.get();

        let linker = hw::component::ComponentLinker::new(&rt.engine);
        let inst = linker
            .instantiate(&rt.store, &comp.component)
            .map_err(map_host_err)?;

        // Take ownership of an equivalent runtime — see doc on InstanceRes.
        let owned_runtime = export_control::Runtime::new(Runtime::new(rt.limits.clone()));
        Ok(export_control::Instance::new(InstanceRes {
            inst,
            runtime: owned_runtime,
        }))
    }

    fn invoke(&self, export_name: String, args: Vec<Value>) -> Result<Vec<Value>, Error> {
        let rt: &Runtime = self.runtime.get();
        let func = self
            .inst
            .get_func(&rt.store, &export_name)
            .ok_or_else(|| Error {
                message: format!("no export named {export_name:?}"),
                kind: ErrorKind::NotFound,
            })?;

        let wt_args: Vec<hw::component::ComponentVal> =
            args.into_iter().map(portable_val_to_component_val).collect();
        let wt_results = func.call(&rt.store, &wt_args).map_err(map_host_err)?;
        wt_results.into_iter().map(component_val_to_portable_val).collect()
    }
}

// -----------------------------------------------------------------------------
// Top-level Guest
// -----------------------------------------------------------------------------

struct Component;

impl ControlGuest for Component {
    type Runtime = Runtime;
    type Component = ComponentRes;
    type Instance = InstanceRes;
}

// -----------------------------------------------------------------------------
// Run guest — one-shot exec.
// -----------------------------------------------------------------------------

impl RunGuest for Component {
    fn exec(component_bytes: Vec<u8>, caps: Vec<Capability>) -> Result<Value, Error> {
        // Fresh runtime with default limits — one-shot semantics means
        // no state persists after return.
        let engine = hw::engine::Engine::new();
        let store = hw::store::Store::new(&engine);
        let component = hw::component::Component::from_binary(&engine, &component_bytes)
            .map_err(map_host_err)?;
        let linker = hw::component::ComponentLinker::new(&engine);
        let _ = caps; // MVP: cap-label translation is a control-plane concern.
        let inst = linker.instantiate(&store, &component).map_err(map_host_err)?;

        // Standard entry point lookup: try bare "run" first, then
        // wasi:cli/run.run. This matches wasmtime-cli's own convention
        // (see wasmtime-cli/src/main.rs).
        let func = inst
            .get_func(&store, "run")
            .or_else(|| inst.get_func(&store, "wasi:cli/run@0.2.0#run"))
            .or_else(|| inst.get_func(&store, "wasi:cli/run@0.2.6#run"))
            .ok_or_else(|| Error {
                message: "component has no `run` or `wasi:cli/run.run` export".into(),
                kind: ErrorKind::NotFound,
            })?;

        let results = func.call(&store, &[]).map_err(map_host_err)?;
        // One-shot invocation returns the first result or v-null.
        match results.into_iter().next() {
            Some(v) => component_val_to_portable_val(v),
            None => Ok(Value::VNull),
        }
    }
}

// -----------------------------------------------------------------------------
// Value translation
// -----------------------------------------------------------------------------

fn map_host_err(e: hw::types::Error) -> Error {
    Error {
        message: e.message,
        kind: ErrorKind::Internal,
    }
}

fn portable_val_to_component_val(v: Value) -> hw::component::ComponentVal {
    match v {
        Value::VI32(x) => hw::component::ComponentVal::CvS32(x),
        Value::VI64(x) => hw::component::ComponentVal::CvS64(x),
        Value::VF32(x) => hw::component::ComponentVal::CvF32(x),
        Value::VF64(x) => hw::component::ComponentVal::CvF64(x),
        Value::VString(s) => hw::component::ComponentVal::CvString(s),
        Value::VBytes(bs) => hw::component::ComponentVal::CvListU8(bs),
        Value::VNull => hw::component::ComponentVal::CvOption(None),
    }
}

fn component_val_to_portable_val(v: hw::component::ComponentVal) -> Result<Value, Error> {
    Ok(match v {
        hw::component::ComponentVal::CvS32(x) => Value::VI32(x),
        hw::component::ComponentVal::CvS64(x) => Value::VI64(x),
        hw::component::ComponentVal::CvF32(x) => Value::VF32(x),
        hw::component::ComponentVal::CvF64(x) => Value::VF64(x),
        hw::component::ComponentVal::CvString(s) => Value::VString(s),
        hw::component::ComponentVal::CvListU8(bs) => Value::VBytes(bs),
        hw::component::ComponentVal::CvOption(None) => Value::VNull,
        other => {
            return Err(Error {
                message: format!(
                    "adapter MVP cannot translate result type: {:?}",
                    core::mem::discriminant(&other)
                ),
                kind: ErrorKind::InvalidArgument,
            });
        }
    })
}

bindings::export!(Component with_types_in bindings);
