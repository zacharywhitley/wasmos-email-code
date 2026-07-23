//! Portable adapter — provides `wasmos:runtime/component-model` on top
//! of any `wasmos:runtime/core` implementation, via wasm-cm's
//! runtime-guest embedded as a data blob.
//!
//! # Composition
//!
//! adapter-wasm-cm imports `wasmos:runtime/core` and exports
//! `wasmos:runtime/component-model`. Any adapter that provides `core`
//! (adapter-wasmtime, adapter-wamr with real core-impl, adapter-js
//! with real core-impl) can compose with this adapter via `wac plug`
//! to gain component-model support for free.
//!
//! # How it works
//!
//! `Component::from_bytes`:
//!   1. Compile runtime-guest via `core.module.from-bytes`.
//!   2. Instantiate via `core.core-instance.from-module` (empty caps).
//!   3. Alloc + `write-memory` the component bytes into runtime-guest's
//!      linear memory.
//!   4. Invoke runtime-guest's `wasmcm_parse_v2(ptr, len, err_ptr)`.
//!   5. Cache (runtime-guest CoreInstance, component handle) on the
//!      returned Component resource.
//!
//! `Instance::from_component`:
//!   Invoke runtime-guest's `wasmcm_instantiate_v2(cmp_handle, err_ptr)`,
//!   cache the resulting instance handle.
//!
//! `Instance::invoke` (MVP: empty args only):
//!   Alloc + write export name string; invoke runtime-guest's
//!   `wasmcm_call_export_v2`; return empty results. Non-empty args
//!   + real result decode = Phase 4 work.

#[allow(warnings)]
mod bindings;
mod runtime_guest;

use bindings::exports::wasmos::runtime::component_model::{
    self as export_component_model, Capability, Error, Guest as ComponentModelGuest,
    GuestComponent, GuestInstance, Value,
};
use bindings::exports::wasmos::runtime::info::{Guest as InfoGuest, RuntimeInfo};
use bindings::tegmentum::common::errors::ErrorCategory;
use bindings::wasmos::runtime::core::{CoreInstance, Module, Runtime};

use std::cell::RefCell;
use std::rc::Rc;

use runtime_guest::abi;

/// Slot size for `wasmcm_*_v2` error-out pointer, in bytes.
const ERR_SLOT_BYTES: u32 = 16;
/// Alignment for the byte buffer we allocate on runtime-guest.
const BYTE_BUF_ALIGN: u32 = 1;
/// Alignment for the err-slot.
const ERR_SLOT_ALIGN: u32 = 4;

fn err(category: ErrorCategory, message: impl Into<String>) -> Error {
    Error { category, message: message.into() }
}

fn invalid(msg: impl Into<String>) -> Error {
    err(ErrorCategory::InvalidArgument, msg)
}

fn internal(msg: impl Into<String>) -> Error {
    err(ErrorCategory::Internal, msg)
}

/// Given a shared runtime-guest CoreInstance and an ABI export name,
/// call it with a single u32 arg. Convenience for `wasmcm_alloc(size)`.
fn call_i32(rt: &CoreInstance, name: &str, args: &[Value]) -> Result<Vec<Value>, Error> {
    rt.invoke(name, args)
}

/// wasmcm_alloc(size, align) -> ptr
fn wasmcm_alloc(rt: &CoreInstance, size: u32, align: u32) -> Result<u32, Error> {
    let out = call_i32(
        rt,
        abi::ALLOC,
        &[Value::VI32(size as i32), Value::VI32(align as i32)],
    )?;
    match out.as_slice() {
        [Value::VI32(p)] if *p != 0 => Ok(*p as u32),
        [Value::VI32(_)] => Err(internal("wasmcm_alloc returned null")),
        other => Err(internal(format!(
            "wasmcm_alloc returned unexpected shape: {other:?}"
        ))),
    }
}

/// wasmcm_free(ptr, size) — best-effort; errors ignored.
fn wasmcm_free(rt: &CoreInstance, ptr: u32, size: u32) {
    let _ = call_i32(
        rt,
        abi::FREE,
        &[Value::VI32(ptr as i32), Value::VI32(size as i32)],
    );
}

/// Read the u32 stored at the runtime-guest err-slot pointer.
fn read_err_tag(rt: &CoreInstance, err_ptr: u32) -> u32 {
    match rt.read_memory(err_ptr, 4) {
        Ok(b) if b.len() >= 4 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        _ => 0,
    }
}

/// Compile + instantiate wasm-cm's runtime-guest against `runtime`.
/// Returns a shared handle — cached per Runtime, so callers that want
/// multiple Components on the same Runtime pay compile cost once.
fn get_or_create_runtime_guest(runtime: &Runtime) -> Result<Rc<CoreInstance>, Error> {
    // Runtime is an imported resource; we can't add fields to it.
    // Cache by handle in a thread_local (adapter-wasm-cm is a
    // single-threaded wasm cdylib). Entries hold a strong Rc so the
    // CoreInstance survives across Component/Instance resource calls.
    thread_local! {
        static CACHE: RefCell<Vec<(u32, Rc<CoreInstance>)>> = const { RefCell::new(Vec::new()) };
    }

    let handle = runtime.handle();
    let cached = CACHE.with(|c| {
        c.borrow()
            .iter()
            .find(|(h, _)| *h == handle)
            .map(|(_, ci)| ci.clone())
    });
    if let Some(ci) = cached {
        return Ok(ci);
    }

    let module = Module::from_bytes(runtime, runtime_guest::RUNTIME_GUEST_WASM)
        .map_err(|e| err(e.category, format!("runtime-guest compile: {}", e.message)))?;
    let inst = CoreInstance::from_module(runtime, &module, &[])
        .map_err(|e| err(e.category, format!("runtime-guest instantiate: {}", e.message)))?;
    let rc = Rc::new(inst);
    CACHE.with(|c| c.borrow_mut().push((handle, rc.clone())));
    Ok(rc)
}

// --------------------------------------------------------------------
// Component resource
// --------------------------------------------------------------------

pub struct ComponentRes {
    /// The shared runtime-guest instance this Component lives inside.
    rt_guest: Rc<CoreInstance>,
    /// Handle returned by wasmcm_parse_v2.
    handle: u32,
}

impl GuestComponent for ComponentRes {
    fn from_bytes(
        runtime: &Runtime,
        bytes: Vec<u8>,
    ) -> Result<export_component_model::Component, Error> {
        let rt_guest = get_or_create_runtime_guest(runtime)?;

        let err_ptr = wasmcm_alloc(&rt_guest, ERR_SLOT_BYTES, ERR_SLOT_ALIGN)?;
        let byte_ptr = wasmcm_alloc(&rt_guest, bytes.len() as u32, BYTE_BUF_ALIGN)?;

        let written = rt_guest
            .write_memory(byte_ptr, &bytes)
            .map_err(|e| err(e.category, format!("write component bytes: {}", e.message)))?;
        if (written as usize) != bytes.len() {
            wasmcm_free(&rt_guest, byte_ptr, bytes.len() as u32);
            wasmcm_free(&rt_guest, err_ptr, ERR_SLOT_BYTES);
            return Err(internal(format!(
                "short write to runtime-guest memory: {written}/{}",
                bytes.len()
            )));
        }

        let result = rt_guest.invoke(
            abi::PARSE_V2,
            &[
                Value::VI32(byte_ptr as i32),
                Value::VI32(bytes.len() as i32),
                Value::VI32(err_ptr as i32),
            ],
        );

        wasmcm_free(&rt_guest, byte_ptr, bytes.len() as u32);

        let handle = match result {
            Ok(v) => match v.as_slice() {
                [Value::VI32(h)] => *h as u32,
                other => {
                    wasmcm_free(&rt_guest, err_ptr, ERR_SLOT_BYTES);
                    return Err(internal(format!(
                        "wasmcm_parse_v2 unexpected shape: {other:?}"
                    )));
                }
            },
            Err(e) => {
                wasmcm_free(&rt_guest, err_ptr, ERR_SLOT_BYTES);
                return Err(err(e.category, format!("wasmcm_parse_v2 trap: {}", e.message)));
            }
        };

        if handle == 0 {
            let tag = read_err_tag(&rt_guest, err_ptr);
            wasmcm_free(&rt_guest, err_ptr, ERR_SLOT_BYTES);
            return Err(invalid(format!(
                "wasmcm_parse_v2 failed with errTag={tag}"
            )));
        }
        wasmcm_free(&rt_guest, err_ptr, ERR_SLOT_BYTES);

        Ok(export_component_model::Component::new(ComponentRes {
            rt_guest,
            handle,
        }))
    }

    fn export_names(&self) -> Vec<String> {
        // Real introspection via runtime-guest is Phase 4 work.
        Vec::new()
    }
}

// --------------------------------------------------------------------
// Instance resource
// --------------------------------------------------------------------

pub struct InstanceRes {
    rt_guest: Rc<CoreInstance>,
    handle: u32,
}

impl GuestInstance for InstanceRes {
    fn from_component(
        _runtime: &Runtime,
        component: export_component_model::ComponentBorrow<'_>,
        caps: Vec<Capability>,
    ) -> Result<export_component_model::Instance, Error> {
        if !caps.is_empty() {
            return Err(err(
                ErrorCategory::Unsupported,
                "adapter-wasm-cm: capability list not yet wired — Phase 4",
            ));
        }

        let cmp: &ComponentRes = component.get();
        let rt_guest = cmp.rt_guest.clone();

        let err_ptr = wasmcm_alloc(&rt_guest, ERR_SLOT_BYTES, ERR_SLOT_ALIGN)?;
        let result = rt_guest.invoke(
            abi::INSTANTIATE_V2,
            &[Value::VI32(cmp.handle as i32), Value::VI32(err_ptr as i32)],
        );

        let handle = match result {
            Ok(v) => match v.as_slice() {
                [Value::VI32(h)] => *h as u32,
                other => {
                    wasmcm_free(&rt_guest, err_ptr, ERR_SLOT_BYTES);
                    return Err(internal(format!(
                        "wasmcm_instantiate_v2 unexpected shape: {other:?}"
                    )));
                }
            },
            Err(e) => {
                wasmcm_free(&rt_guest, err_ptr, ERR_SLOT_BYTES);
                return Err(err(
                    e.category,
                    format!("wasmcm_instantiate_v2 trap: {}", e.message),
                ));
            }
        };

        if handle == 0 {
            let tag = read_err_tag(&rt_guest, err_ptr);
            wasmcm_free(&rt_guest, err_ptr, ERR_SLOT_BYTES);
            return Err(invalid(format!(
                "wasmcm_instantiate_v2 failed with errTag={tag}"
            )));
        }
        wasmcm_free(&rt_guest, err_ptr, ERR_SLOT_BYTES);

        Ok(export_component_model::Instance::new(InstanceRes {
            rt_guest,
            handle,
        }))
    }

    fn invoke(&self, export_name: String, args: Vec<Value>) -> Result<Vec<Value>, Error> {
        if !args.is_empty() {
            return Err(err(
                ErrorCategory::Unsupported,
                "adapter-wasm-cm: non-empty invoke args not yet wired — Phase 4 \
                 (ComponentValue codec)",
            ));
        }

        let name_bytes = export_name.as_bytes();
        let err_ptr = wasmcm_alloc(&self.rt_guest, ERR_SLOT_BYTES, ERR_SLOT_ALIGN)?;
        let result_slot = wasmcm_alloc(&self.rt_guest, ERR_SLOT_BYTES, ERR_SLOT_ALIGN)?;
        let name_ptr = wasmcm_alloc(&self.rt_guest, name_bytes.len() as u32, BYTE_BUF_ALIGN)?;

        let written = self
            .rt_guest
            .write_memory(name_ptr, name_bytes)
            .map_err(|e| err(e.category, format!("write export name: {}", e.message)));

        let call_result = match written {
            Err(e) => Err(e),
            Ok(_) => self.rt_guest.invoke(
                abi::CALL_EXPORT_V2,
                &[
                    Value::VI32(self.handle as i32),
                    Value::VI32(name_ptr as i32),
                    Value::VI32(name_bytes.len() as i32),
                    Value::VI32(0),
                    Value::VI32(0),
                    Value::VI32(result_slot as i32),
                    Value::VI32(err_ptr as i32),
                ],
            ),
        };

        wasmcm_free(&self.rt_guest, name_ptr, name_bytes.len() as u32);

        match call_result {
            Ok(_) => {
                let tag = read_err_tag(&self.rt_guest, err_ptr);
                wasmcm_free(&self.rt_guest, err_ptr, ERR_SLOT_BYTES);
                wasmcm_free(&self.rt_guest, result_slot, ERR_SLOT_BYTES);
                if tag != 0 {
                    Err(invalid(format!(
                        "wasmcm_call_export_v2 failed with errTag={tag}"
                    )))
                } else {
                    // MVP: real result decode is Phase 4.
                    Ok(Vec::new())
                }
            }
            Err(e) => {
                wasmcm_free(&self.rt_guest, err_ptr, ERR_SLOT_BYTES);
                wasmcm_free(&self.rt_guest, result_slot, ERR_SLOT_BYTES);
                Err(err(
                    e.category,
                    format!("wasmcm_call_export_v2 trap: {}", e.message),
                ))
            }
        }
    }
}

// --------------------------------------------------------------------
// Top-level Guest
// --------------------------------------------------------------------

struct Adapter;

impl ComponentModelGuest for Adapter {
    type Component = ComponentRes;
    type Instance = InstanceRes;
}

const FEATURES: &[&str] = &[
    "component-model",
];

impl InfoGuest for Adapter {
    fn get_info() -> RuntimeInfo {
        RuntimeInfo {
            name: "wasm-cm".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            features: FEATURES.iter().map(|s| (*s).into()).collect(),
        }
    }

    fn supports(feature: String) -> bool {
        FEATURES.contains(&feature.as_str())
    }
}

bindings::export!(Adapter with_types_in bindings);
