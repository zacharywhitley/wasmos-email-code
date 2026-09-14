//! ADR-014 — `ComponentRuntime` provider wiring for [`crate::Runtime<E>`].
//!
//! Implements [`wasmcm_runtime_api::ComponentRuntime`] for
//! [`crate::Runtime<E>`] with real bodies for the common case (no-arg,
//! primitive-arg, string-arg exports). Complex aggregates that hit
//! canonical-ABI code paths the runtime does not yet handle surface as
//! [`RuntimeError::Unsupported`] with a diagnostic that names the
//! specific arm.
//!
//! # Handle model
//!
//! The trait's associated types are opaque; consumers never inspect
//! them. Under the hood:
//!
//! - `RuntimeComponentHandle` wraps `Arc<Component>` — the parsed IR
//!   from [`wasmcm_parser::parse`], reference-counted so a caller may
//!   instantiate the same component more than once.
//! - `RuntimeInstanceHandle` wraps
//!   `Arc<spin::Mutex<RuntimeInstance>>`. Locked inside `get_export`
//!   and `call`; the shared arc lets `get_export` hand out
//!   `RuntimeFuncHandle`s that outlive the read borrow.
//! - `RuntimeFuncHandle` carries a clone of the instance's `Arc<Mutex>`
//!   plus the export name. `call(&self, ..)` locks the mutex and
//!   invokes `RuntimeInstance::call_export` with the wrapped engine.
//!
//! The trait's `call(&mut self, ..)` sees `&self` on the func handle,
//! so the handle must carry every reference it needs — the interior-
//! mutable `Arc<spin::Mutex<..>>` is what makes that possible without
//! interior lifetimes on the trait.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

// Wall 26: route through the target-conditional `nospin` shim rather
// than `spin::Mutex` directly. On `wasm32-unknown-unknown` the shim is
// a `RefCell` that panics on re-entry instead of entering the
// non-atomic spinner that would deadlock a JSPI-driven callback.
use crate::nospin::Mutex;

use wasmcm_canonical::ComponentValue as CanonicalValue;
use wasmcm_host_api::HostEngine;
use wasmcm_ir::Component;
use wasmcm_runtime_api::{
    ComponentRuntime, ComponentValue, ImportBag, ProviderInfo, ProviderKind,
    COMPONENT_RUNTIME_WIT_VERSION,
};

use crate::{Runtime, RuntimeError, RuntimeInstance};

/// Opaque handle for a parsed component. Wraps an [`Arc`]-shared
/// [`Component`] so a single compile may back multiple instantiations.
#[derive(Clone)]
pub struct RuntimeComponentHandle {
    component: Arc<Component>,
}

/// Opaque handle for an instantiated component.
///
/// Interior mutability via [`spin::Mutex`] lets [`ComponentRuntime::get_export`]
/// (which sees `&self` on the handle) hand out
/// [`RuntimeFuncHandle`]s carrying a cloned `Arc<Mutex<..>>` — those
/// handles then lock the instance inside `call` without any lifetime
/// bookkeeping leaking through the trait.
#[derive(Clone)]
pub struct RuntimeInstanceHandle {
    inner: Arc<Mutex<RuntimeInstance>>,
}

/// Opaque handle for an exported function. Carries a cloned reference
/// to the owning instance so [`ComponentRuntime::call`] can reach the
/// [`RuntimeInstance::call_export`] entry without threading the instance
/// through the trait a second time.
#[derive(Clone)]
pub struct RuntimeFuncHandle {
    instance: Arc<Mutex<RuntimeInstance>>,
    export_name: String,
}

impl<E: HostEngine> ComponentRuntime for Runtime<E> {
    type ComponentHandle = RuntimeComponentHandle;
    type InstanceHandle = RuntimeInstanceHandle;
    type FuncHandle = RuntimeFuncHandle;
    type Error = RuntimeError;

    fn describe(&self) -> ProviderInfo {
        ProviderInfo {
            name: "wasmcm-portable",
            kind: ProviderKind::Portable,
            core_runtime: Some("host-engine"),
            wit_version: COMPONENT_RUNTIME_WIT_VERSION,
        }
    }

    fn compile(&self, bytes: &[u8]) -> Result<Self::ComponentHandle, Self::Error> {
        let ir = wasmcm_parser::parse(bytes).map_err(|e| {
            RuntimeError::Unsupported(alloc::format!("component parse failed: {e}"))
        })?;
        Ok(RuntimeComponentHandle {
            component: Arc::new(ir),
        })
    }

    fn instantiate(
        &mut self,
        component: &Self::ComponentHandle,
        imports: &ImportBag,
    ) -> Result<Self::InstanceHandle, Self::Error> {
        // ADR-014 real body: only the empty-imports case is supported at
        // this milestone. Non-empty bags land as `Unsupported` with a
        // specific diagnostic — the translation from `ImportBag` to
        // `BTreeMap<String, ImportedInstance<'_>>` needs a stable
        // `InstanceRef` → `&mut RuntimeInstance` resolution table on
        // `Runtime<E>` that this crate does not yet keep.
        if !imports.is_empty() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "wasmcm-portable ComponentRuntime::instantiate does not yet \
                 translate a non-empty ImportBag into `RefImportSource` (bag \
                 carries {} entry(ies)); callers with imports should use \
                 `Runtime::instantiate_with_imports` directly until the \
                 provider gains per-provider instance storage keyed by \
                 `InstanceRef`",
                imports.len(),
            )));
        }
        let instance = self.instantiate(component.component.clone())?;
        Ok(RuntimeInstanceHandle {
            inner: Arc::new(Mutex::new(instance)),
        })
    }

    fn get_export(
        &self,
        instance: &Self::InstanceHandle,
        name: &str,
    ) -> Result<Self::FuncHandle, Self::Error> {
        let guard = instance.inner.lock();
        if !guard.export_names().iter().any(|export| *export == name) {
            return Err(RuntimeError::MissingExport(name.into()));
        }
        drop(guard);
        Ok(RuntimeFuncHandle {
            instance: Arc::clone(&instance.inner),
            export_name: name.into(),
        })
    }

    fn call(
        &mut self,
        f: &Self::FuncHandle,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, Self::Error> {
        let mut canonical_args: Vec<CanonicalValue> = Vec::with_capacity(args.len());
        for (idx, arg) in args.iter().enumerate() {
            canonical_args.push(api_to_canonical(arg).map_err(|why| {
                RuntimeError::Unsupported(alloc::format!(
                    "arg #{idx} ({kind}) cannot be lowered through the \
                     wasmcm-portable ComponentRuntime::call path: {why}",
                    kind = arg.kind_str(),
                ))
            })?);
        }
        let results = {
            let mut instance = f.instance.lock();
            instance.call_export(&mut self.engine, &f.export_name, &canonical_args)?
        };
        let mut out: Vec<ComponentValue> = Vec::with_capacity(results.len());
        for (idx, r) in results.into_iter().enumerate() {
            out.push(canonical_to_api(&r).map_err(|why| {
                RuntimeError::Unsupported(alloc::format!(
                    "result #{idx} ({kind}) cannot be lifted through the \
                     wasmcm-portable ComponentRuntime::call path: {why}",
                    kind = r.kind_str(),
                ))
            })?);
        }
        Ok(out)
    }
}

/// Convert an API-side [`ComponentValue`] into the canonical-ABI
/// in-crate representation. The two shapes are aligned arm-for-arm, so
/// this is mechanical.
pub(crate) fn api_to_canonical(v: &ComponentValue) -> Result<CanonicalValue, &'static str> {
    Ok(match v {
        ComponentValue::Bool(x) => CanonicalValue::Bool(*x),
        ComponentValue::S8(x) => CanonicalValue::S8(*x),
        ComponentValue::U8(x) => CanonicalValue::U8(*x),
        ComponentValue::S16(x) => CanonicalValue::S16(*x),
        ComponentValue::U16(x) => CanonicalValue::U16(*x),
        ComponentValue::S32(x) => CanonicalValue::S32(*x),
        ComponentValue::U32(x) => CanonicalValue::U32(*x),
        ComponentValue::S64(x) => CanonicalValue::S64(*x),
        ComponentValue::U64(x) => CanonicalValue::U64(*x),
        ComponentValue::F32(x) => CanonicalValue::F32(*x),
        ComponentValue::F64(x) => CanonicalValue::F64(*x),
        ComponentValue::Char(x) => CanonicalValue::Char(*x),
        ComponentValue::String(x) => CanonicalValue::Str(x.clone()),
        ComponentValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(api_to_canonical(item)?);
            }
            CanonicalValue::List(out)
        }
        ComponentValue::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), api_to_canonical(val)?));
            }
            CanonicalValue::Record(out)
        }
        ComponentValue::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(api_to_canonical(item)?);
            }
            CanonicalValue::Tuple(out)
        }
        ComponentValue::Variant {
            case,
            case_index,
            payload,
        } => {
            let payload = match payload {
                Some(p) => Some(alloc::boxed::Box::new(api_to_canonical(p)?)),
                None => None,
            };
            CanonicalValue::Variant {
                case: case.clone(),
                case_index: *case_index,
                payload,
            }
        }
        ComponentValue::Enum { case, case_index } => CanonicalValue::Enum {
            case: case.clone(),
            case_index: *case_index,
        },
        ComponentValue::Option(inner) => match inner {
            Some(p) => CanonicalValue::Option(Some(alloc::boxed::Box::new(api_to_canonical(p)?))),
            None => CanonicalValue::Option(None),
        },
        ComponentValue::Result(r) => {
            let mapped = match r {
                Ok(Some(p)) => Ok(Some(alloc::boxed::Box::new(api_to_canonical(p)?))),
                Ok(None) => Ok(None),
                Err(Some(p)) => Err(Some(alloc::boxed::Box::new(api_to_canonical(p)?))),
                Err(None) => Err(None),
            };
            CanonicalValue::Result(mapped)
        }
        ComponentValue::Flags(labels) => CanonicalValue::Flags(labels.clone()),
        ComponentValue::Own(_) | ComponentValue::Borrow(_) => {
            return Err(
                "resource handles (own/borrow) can only be produced by the runtime — \
                        callers cannot mint one at the ComponentRuntime::call boundary today",
            );
        }
        _ => {
            return Err(
                "unrecognized ComponentValue arm — new non_exhaustive variants \
                        require an explicit lowering rule",
            );
        }
    })
}

/// Convert a canonical-ABI value back to the API-side representation.
pub(crate) fn canonical_to_api(v: &CanonicalValue) -> Result<ComponentValue, &'static str> {
    Ok(match v {
        CanonicalValue::Bool(x) => ComponentValue::Bool(*x),
        CanonicalValue::S8(x) => ComponentValue::S8(*x),
        CanonicalValue::U8(x) => ComponentValue::U8(*x),
        CanonicalValue::S16(x) => ComponentValue::S16(*x),
        CanonicalValue::U16(x) => ComponentValue::U16(*x),
        CanonicalValue::S32(x) => ComponentValue::S32(*x),
        CanonicalValue::U32(x) => ComponentValue::U32(*x),
        CanonicalValue::S64(x) => ComponentValue::S64(*x),
        CanonicalValue::U64(x) => ComponentValue::U64(*x),
        CanonicalValue::F32(x) => ComponentValue::F32(*x),
        CanonicalValue::F64(x) => ComponentValue::F64(*x),
        CanonicalValue::Char(x) => ComponentValue::Char(*x),
        CanonicalValue::Str(x) => ComponentValue::String(x.clone()),
        CanonicalValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(canonical_to_api(item)?);
            }
            ComponentValue::List(out)
        }
        // ADR-018 Option B: canonical `Bytes(Vec<u8>)` is a flat
        // `list<u8>` representation. The API-facing `ComponentValue`
        // does not have a mirror arm (its wire is fixed by
        // `wit/component-runtime.wit@0.2.0`), so materialise back to
        // `List(Vec<U8>)` for the API boundary. Off the hot path — the
        // ORT-adopt bench does not cross the ADR-014 provider trait.
        CanonicalValue::Bytes(bytes) => {
            let mut out = Vec::with_capacity(bytes.len());
            for b in bytes.iter() {
                out.push(ComponentValue::U8(*b));
            }
            ComponentValue::List(out)
        }
        CanonicalValue::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), canonical_to_api(val)?));
            }
            ComponentValue::Record(out)
        }
        CanonicalValue::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(canonical_to_api(item)?);
            }
            ComponentValue::Tuple(out)
        }
        CanonicalValue::Variant {
            case,
            case_index,
            payload,
        } => {
            let payload = match payload {
                Some(p) => Some(alloc::boxed::Box::new(canonical_to_api(p)?)),
                None => None,
            };
            ComponentValue::Variant {
                case: case.clone(),
                case_index: *case_index,
                payload,
            }
        }
        CanonicalValue::Enum { case, case_index } => ComponentValue::Enum {
            case: case.clone(),
            case_index: *case_index,
        },
        CanonicalValue::Option(inner) => match inner {
            Some(p) => ComponentValue::Option(Some(alloc::boxed::Box::new(canonical_to_api(p)?))),
            None => ComponentValue::Option(None),
        },
        CanonicalValue::Result(r) => {
            let mapped = match r {
                Ok(Some(p)) => Ok(Some(alloc::boxed::Box::new(canonical_to_api(p)?))),
                Ok(None) => Ok(None),
                Err(Some(p)) => Err(Some(alloc::boxed::Box::new(canonical_to_api(p)?))),
                Err(None) => Err(None),
            };
            ComponentValue::Result(mapped)
        }
        CanonicalValue::Flags(labels) => ComponentValue::Flags(labels.clone()),
        CanonicalValue::Own(h) => ComponentValue::Own(h.0),
        CanonicalValue::Borrow(h) => ComponentValue::Borrow(h.0),
        _ => {
            return Err(
                "unrecognized canonical ComponentValue arm — new non_exhaustive \
                        variants require an explicit lifting rule",
            );
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-time guard: `Runtime<E>` implements `ComponentRuntime`
    // for every valid `E: HostEngine`.
    #[allow(dead_code)]
    fn _assert_runtime_impls_component_runtime<E: HostEngine>() {
        fn requires_component_runtime<T: ComponentRuntime>() {}
        requires_component_runtime::<Runtime<E>>();
    }

    #[test]
    fn api_canonical_scalar_round_trip() {
        for v in [
            ComponentValue::Bool(true),
            ComponentValue::U32(0xDEAD_BEEF),
            ComponentValue::S64(-42),
            ComponentValue::F64(3.14),
            ComponentValue::Char('β'),
            ComponentValue::String("wasmcm".into()),
        ] {
            let c = api_to_canonical(&v).expect("api → canonical");
            let back = canonical_to_api(&c).expect("canonical → api");
            assert_eq!(v, back, "round-trip diverges for {}", v.kind_str());
        }
    }

    #[test]
    fn own_borrow_reject_at_lower_boundary() {
        assert!(api_to_canonical(&ComponentValue::Own(3)).is_err());
        assert!(api_to_canonical(&ComponentValue::Borrow(9)).is_err());
    }
}
