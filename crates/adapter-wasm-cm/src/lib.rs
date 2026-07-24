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

// -- provider-manifest custom-section carrier ---------------------------
// ADR 0001 (Decided #3): the resolver reads `wasmos-provider-manifest`
// bytes from whichever carrier the adapter ships them in. For a .wasm
// adapter that carrier is a custom section on the produced module.
// Rust's `#[link_section]` on the wasm32 target places `static` bytes
// verbatim into a Wasm custom section whose name is the section name
// (`wasmos-provider-manifest`); `#[used]` blocks dead-code elimination.
// The bytes are the byte-for-byte contents of `provider-manifest.json`
// at the crate root, which is the human-editable ground truth mirrored
// in Cargo.toml's `[package.metadata.wasmos-provider-manifest]` block.
#[used]
#[unsafe(link_section = "wasmos-provider-manifest")]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

#[allow(warnings)]
mod bindings;
mod marshal;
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

pub(crate) fn err(category: ErrorCategory, message: impl Into<String>) -> Error {
    Error { category, message: message.into() }
}

pub(crate) fn invalid(msg: impl Into<String>) -> Error {
    err(ErrorCategory::InvalidArgument, msg)
}

pub(crate) fn internal(msg: impl Into<String>) -> Error {
    err(ErrorCategory::Internal, msg)
}

/// wasmcm_alloc(size, align) -> ptr
pub(crate) fn wasmcm_alloc(rt: &CoreInstance, size: u32, align: u32) -> Result<u32, Error> {
    let out = rt.invoke(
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
pub(crate) fn wasmcm_free(rt: &CoreInstance, ptr: u32, size: u32) {
    let _ = rt.invoke(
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
        let name_bytes = export_name.as_bytes();
        let name_len = name_bytes.len() as u32;
        let err_ptr = wasmcm_alloc(&self.rt_guest, ERR_SLOT_BYTES, ERR_SLOT_ALIGN)?;
        let name_ptr = wasmcm_alloc(&self.rt_guest, name_len, BYTE_BUF_ALIGN)?;

        let name_written = self
            .rt_guest
            .write_memory(name_ptr, name_bytes)
            .map_err(|e| err(e.category, format!("write export name: {}", e.message)));
        if let Err(e) = name_written {
            wasmcm_free(&self.rt_guest, name_ptr, name_len);
            wasmcm_free(&self.rt_guest, err_ptr, ERR_SLOT_BYTES);
            return Err(e);
        }

        let (args_ptr, args_len) = match marshal::encode_args(&self.rt_guest, &args) {
            Ok(t) => t,
            Err(e) => {
                wasmcm_free(&self.rt_guest, name_ptr, name_len);
                wasmcm_free(&self.rt_guest, err_ptr, ERR_SLOT_BYTES);
                return Err(e);
            }
        };

        // wasmcm_call_export_v2(instance, name_ptr, name_len,
        //   arg_frame_ptr, arg_frame_len, out_err_ptr) -> u32 (result frame ptr)
        let call_result = self.rt_guest.invoke(
            abi::CALL_EXPORT_V2,
            &[
                Value::VI32(self.handle as i32),
                Value::VI32(name_ptr as i32),
                Value::VI32(name_len as i32),
                Value::VI32(args_ptr as i32),
                Value::VI32(args_len as i32),
                Value::VI32(err_ptr as i32),
            ],
        );

        wasmcm_free(&self.rt_guest, name_ptr, name_len);
        if args_len > 0 {
            wasmcm_free(&self.rt_guest, args_ptr, args_len);
        }

        match call_result {
            Ok(v) => {
                let result_frame_ptr = match v.as_slice() {
                    [Value::VI32(p)] => *p as u32,
                    other => {
                        wasmcm_free(&self.rt_guest, err_ptr, ERR_SLOT_BYTES);
                        return Err(internal(format!(
                            "wasmcm_call_export_v2 unexpected return shape: {other:?}"
                        )));
                    }
                };
                let tag = read_err_tag(&self.rt_guest, err_ptr);
                wasmcm_free(&self.rt_guest, err_ptr, ERR_SLOT_BYTES);
                // ptr == 0 && tag != 0 → error. ptr == 0 && tag == 0 → no results.
                // ptr != 0 → success with results (frame at ptr, self-freed by decode).
                if tag != 0 {
                    if result_frame_ptr != 0 {
                        // Defensive: free the frame even though the doc says
                        // it shouldn't exist alongside an error.
                        let _ = marshal::decode_results(&self.rt_guest, result_frame_ptr);
                    }
                    return Err(invalid(format!(
                        "wasmcm_call_export_v2 failed with errTag={tag}"
                    )));
                }
                marshal::decode_results(&self.rt_guest, result_frame_ptr)
            }
            Err(e) => {
                wasmcm_free(&self.rt_guest, err_ptr, ERR_SLOT_BYTES);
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
