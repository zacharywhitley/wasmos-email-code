//! Native `host:openvino-runtime/runtime@0.1.0` satisfier —
//! Phase 2N slice 2 of the OpenVINO integration
//! (docs/spec/cognition-openvino.md §0.3).
//!
//! Mirrors `wasmos-host-primitives-w48::onnx` exactly in shape:
//!
//! - wasmtime::component::bindgen!() generates the Rust surface
//!   from `wit/deps/host-openvino-runtime/openvino-runtime.wit`.
//! - [`OpenVinoSession`] is the resource carrier — owns one
//!   `ov_core_t` / `ov_model_t` / `ov_compiled_model_t` /
//!   `ov_infer_request_t` handle set plus cached input/output
//!   names.
//! - `runtime::Host` + `runtime::HostSession` impls sit on
//!   [`wasmtime::component::ResourceTable`] directly so any
//!   consumer that owns a `ResourceTable` can satisfy the
//!   primitive with a `fn(&mut HostState) -> &mut ResourceTable`
//!   getter.
//! - [`add_openvino_runtime_to_linker`] is the public helper.
//!
//! The C API bindings come from
//! `cognition_openvino_adapter::real::ffi` — feature-gated on
//! `real-runtime` in the adapter crate.  Reusing that bindgen
//! output means only one clang traversal of `openvino/c/*` per
//! build; this crate carries no bindgen build-dep of its own.

use std::ffi::{c_char, c_void, CString};

use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

use cognition_openvino_adapter::real::ffi;

// `interfaces:` mode generates just the interface's Rust surface
// (types, `Host` + `HostSession` traits, per-interface
// `add_to_linker` fn), wrapped in a synthesized world named
// `interfaces` inside the synthesized
// `wasmtime:component-macro-synthesized` package.  No world type
// is emitted — consumers keep their own world bindgen and use
// `with:` to substitute this crate's `runtime` module for a
// re-generated copy of the interface.
//
// `imports: { default: trappable }` matches wasmtime 48's
// replacement for the older `trappable_imports: true` short-hand;
// interface functions return `wasmtime::Result<_>` so a host impl
// can trap.
//
// The `with:` clause substitutes the imported `session` resource
// with our own [`OpenVinoSession`] carrier so the generated trait
// methods take / return `Resource<OpenVinoSession>` directly.
wasmtime::component::bindgen!({
    path: "../../wit",
    interfaces: "import host:openvino-runtime/runtime@0.1.0;",
    with: {
        "host:openvino-runtime/runtime.session": crate::OpenVinoSession,
    },
    imports: { default: trappable },
});

pub use host::openvino_runtime::runtime;

/// Backing store for one imported
/// `host:openvino-runtime/runtime.session` resource.  Owns the
/// full OpenVINO handle set and cached I/O names.
///
/// Handle ownership: each field's `Drop` impl calls the matching
/// `ov_*_free`, so dropping this struct releases everything the
/// C runtime allocated.  Cache the names at load time so the
/// hot `input_names` / `output_names` calls don't hit the C API.
pub struct OpenVinoSession {
    _core: CorePtr,
    _model: ModelPtr,
    // Held for its Drop lifetime — the infer_request created from
    // it owns the executable state we actually call.  Underscored
    // to match _core / _model and silence dead_code.
    _compiled: CompiledPtr,
    request: InferRequestPtr,
    input_names: Vec<String>,
    output_names: Vec<String>,
}

// ── Handle wrappers (parallel to cognition-openvino-adapter::real) ─────

struct CorePtr(*mut ffi::ov_core_t);
unsafe impl Send for CorePtr {}
unsafe impl Sync for CorePtr {}
impl Drop for CorePtr {
    fn drop(&mut self) {
        unsafe { ffi::ov_core_free(self.0) }
    }
}

struct ModelPtr(*mut ffi::ov_model_t);
unsafe impl Send for ModelPtr {}
unsafe impl Sync for ModelPtr {}
impl Drop for ModelPtr {
    fn drop(&mut self) {
        unsafe { ffi::ov_model_free(self.0) }
    }
}

struct CompiledPtr(*mut ffi::ov_compiled_model_t);
unsafe impl Send for CompiledPtr {}
unsafe impl Sync for CompiledPtr {}
impl Drop for CompiledPtr {
    fn drop(&mut self) {
        unsafe { ffi::ov_compiled_model_free(self.0) }
    }
}

struct InferRequestPtr(*mut ffi::ov_infer_request_t);
unsafe impl Send for InferRequestPtr {}
unsafe impl Sync for InferRequestPtr {}
impl Drop for InferRequestPtr {
    fn drop(&mut self) {
        unsafe { ffi::ov_infer_request_free(self.0) }
    }
}

struct TensorPtr(*mut ffi::ov_tensor_t);
unsafe impl Send for TensorPtr {}
impl Drop for TensorPtr {
    fn drop(&mut self) {
        unsafe { ffi::ov_tensor_free(self.0) }
    }
}

struct ShapePtr(ffi::ov_shape_t);
unsafe impl Send for ShapePtr {}
impl Drop for ShapePtr {
    fn drop(&mut self) {
        let _ = unsafe { ffi::ov_shape_free(&mut self.0) };
    }
}

struct OutputConstPortPtr(*mut ffi::ov_output_const_port_t);
unsafe impl Send for OutputConstPortPtr {}
impl Drop for OutputConstPortPtr {
    fn drop(&mut self) {
        unsafe { ffi::ov_output_const_port_free(self.0) }
    }
}

// ── Load + introspection helpers ───────────────────────────────────────

/// Called from `session::load`.  Owns the full C-side setup:
/// core create, model parse, compile for `device`, infer-request
/// creation, name caching.  Never leaks a handle — any failure
/// mid-flight drops what's been built so far via the
/// pointer-wrapper Drops.
fn build_session(
    model_bytes: &[u8],
    device: &str,
) -> Result<OpenVinoSession, runtime::RuntimeError> {
    let mut core: *mut ffi::ov_core_t = std::ptr::null_mut();
    let s = unsafe { ffi::ov_core_create(&mut core) };
    if s != 0 {
        return Err(runtime::RuntimeError::InternalError(format!(
            "ov_core_create: {}",
            status_name(s)
        )));
    }
    let core = CorePtr(core);

    let mut model: *mut ffi::ov_model_t = std::ptr::null_mut();
    let s = unsafe {
        ffi::ov_core_read_model_from_memory_buffer(
            core.0,
            model_bytes.as_ptr() as *const c_char,
            model_bytes.len(),
            std::ptr::null(),
            &mut model,
        )
    };
    if s != 0 {
        return Err(runtime::RuntimeError::InvalidModel(format!(
            "ov_core_read_model_from_memory_buffer: {}",
            status_name(s)
        )));
    }
    let model = ModelPtr(model);

    let device_c = CString::new(device).map_err(|_| {
        runtime::RuntimeError::InvalidInput(format!(
            "device string contains NUL: {device:?}"
        ))
    })?;
    let mut compiled: *mut ffi::ov_compiled_model_t = std::ptr::null_mut();
    let s = unsafe {
        ffi::ov_core_compile_model(
            core.0,
            model.0,
            device_c.as_ptr(),
            0,
            &mut compiled,
        )
    };
    if s != 0 {
        return Err(runtime::RuntimeError::InvalidModel(format!(
            "ov_core_compile_model[{device}]: {}",
            status_name(s)
        )));
    }
    let compiled = CompiledPtr(compiled);

    let mut req: *mut ffi::ov_infer_request_t = std::ptr::null_mut();
    let s = unsafe { ffi::ov_compiled_model_create_infer_request(compiled.0, &mut req) };
    if s != 0 {
        return Err(runtime::RuntimeError::InternalError(format!(
            "ov_compiled_model_create_infer_request: {}",
            status_name(s)
        )));
    }
    let request = InferRequestPtr(req);

    let input_names = enumerate_port_names(compiled.0, PortSide::Input)?;
    let output_names = enumerate_port_names(compiled.0, PortSide::Output)?;

    Ok(OpenVinoSession {
        _core: core,
        _model: model,
        _compiled: compiled,
        request,
        input_names,
        output_names,
    })
}

#[derive(Copy, Clone)]
enum PortSide {
    Input,
    Output,
}

fn enumerate_port_names(
    compiled: *mut ffi::ov_compiled_model_t,
    side: PortSide,
) -> Result<Vec<String>, runtime::RuntimeError> {
    let mut n: usize = 0;
    let s = unsafe {
        match side {
            PortSide::Input => ffi::ov_compiled_model_inputs_size(compiled, &mut n),
            PortSide::Output => ffi::ov_compiled_model_outputs_size(compiled, &mut n),
        }
    };
    if s != 0 {
        return Err(runtime::RuntimeError::InternalError(format!(
            "ov_compiled_model_{}_size: {}",
            match side {
                PortSide::Input => "inputs",
                PortSide::Output => "outputs",
            },
            status_name(s),
        )));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let mut port: *mut ffi::ov_output_const_port_t = std::ptr::null_mut();
        let s = unsafe {
            match side {
                PortSide::Input => {
                    ffi::ov_compiled_model_input_by_index(compiled, i, &mut port)
                }
                PortSide::Output => {
                    ffi::ov_compiled_model_output_by_index(compiled, i, &mut port)
                }
            }
        };
        if s != 0 {
            return Err(runtime::RuntimeError::InternalError(format!(
                "port_by_index[{i}]: {}",
                status_name(s)
            )));
        }
        let port = OutputConstPortPtr(port);
        let mut name_ptr: *mut c_char = std::ptr::null_mut();
        let s = unsafe { ffi::ov_port_get_any_name(port.0, &mut name_ptr) };
        if s != 0 {
            return Err(runtime::RuntimeError::InternalError(format!(
                "ov_port_get_any_name[{i}]: {}",
                status_name(s)
            )));
        }
        let name = unsafe { std::ffi::CStr::from_ptr(name_ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { ffi::ov_free(name_ptr as *const c_char) };
        out.push(name);
    }
    Ok(out)
}

// ── Tensor conversion (WIT <-> OpenVINO) ───────────────────────────────

fn wit_to_ov_tensor(
    named: &runtime::NamedTensor,
) -> Result<(ShapePtr, TensorPtr, Vec<u8>), runtime::RuntimeError> {
    let dims_i64: Vec<i64> = named.value.shape.iter().map(|&d| d as i64).collect();
    let mut shape = ffi::ov_shape_t {
        rank: 0,
        dims: std::ptr::null_mut(),
    };
    let s = unsafe {
        ffi::ov_shape_create(dims_i64.len() as i64, dims_i64.as_ptr(), &mut shape)
    };
    if s != 0 {
        return Err(runtime::RuntimeError::InvalidInput(format!(
            "input '{}': ov_shape_create: {}",
            named.name,
            status_name(s)
        )));
    }
    let shape_owned = ShapePtr(shape);

    // Flatten typed variant to raw bytes.  OpenVINO's C tensor
    // wants a void*; the byte layout is identical to the typed
    // slice's memory representation.
    let (etype, bytes) = match &named.value.data {
        runtime::TensorData::Float32(v) => (
            ffi::ov_element_type_e_F32,
            slice_to_bytes(v),
        ),
        runtime::TensorData::Float16(v) => (
            ffi::ov_element_type_e_F16,
            slice_to_bytes(v),
        ),
        runtime::TensorData::Int32(v) => (
            ffi::ov_element_type_e_I32,
            slice_to_bytes(v),
        ),
        runtime::TensorData::Int64(v) => (
            ffi::ov_element_type_e_I64,
            slice_to_bytes(v),
        ),
        runtime::TensorData::Uint8(v) => (
            ffi::ov_element_type_e_U8,
            v.clone(),
        ),
        runtime::TensorData::Int8(v) => (
            ffi::ov_element_type_e_I8,
            slice_to_bytes(v),
        ),
    };

    let mut tensor: *mut ffi::ov_tensor_t = std::ptr::null_mut();
    let s = unsafe {
        ffi::ov_tensor_create_from_host_ptr(
            etype,
            shape_owned.0,
            bytes.as_ptr() as *mut c_void,
            &mut tensor,
        )
    };
    if s != 0 {
        return Err(runtime::RuntimeError::InvalidInput(format!(
            "input '{}': ov_tensor_create_from_host_ptr: {}",
            named.name,
            status_name(s)
        )));
    }
    // Return the owned bytes so the caller keeps them alive
    // for the whole run — ov_tensor_create_from_host_ptr does
    // not copy.
    Ok((shape_owned, TensorPtr(tensor), bytes))
}

fn slice_to_bytes<T: Copy>(v: &[T]) -> Vec<u8> {
    let byte_len = std::mem::size_of_val(v);
    let mut out = vec![0u8; byte_len];
    // SAFETY: T is Copy + no drop; source aligned by construction;
    // dest is a fresh Vec<u8>.
    unsafe {
        std::ptr::copy_nonoverlapping(
            v.as_ptr() as *const u8,
            out.as_mut_ptr(),
            byte_len,
        );
    }
    out
}

fn ov_tensor_to_wit(
    name: &str,
    tensor: *mut ffi::ov_tensor_t,
) -> Result<runtime::NamedTensor, runtime::RuntimeError> {
    let mut etype: ffi::ov_element_type_e = 0;
    let s = unsafe { ffi::ov_tensor_get_element_type(tensor, &mut etype) };
    if s != 0 {
        return Err(runtime::RuntimeError::ExecutionFailed(format!(
            "output '{name}': ov_tensor_get_element_type: {}",
            status_name(s)
        )));
    }

    let mut shape = ffi::ov_shape_t {
        rank: 0,
        dims: std::ptr::null_mut(),
    };
    let s = unsafe { ffi::ov_tensor_get_shape(tensor, &mut shape) };
    if s != 0 {
        return Err(runtime::RuntimeError::ExecutionFailed(format!(
            "output '{name}': ov_tensor_get_shape: {}",
            status_name(s)
        )));
    }
    let shape_u32: Vec<u32> = unsafe {
        std::slice::from_raw_parts(shape.dims, shape.rank as usize)
            .iter()
            .map(|&d| d as u32)
            .collect()
    };
    let _ = unsafe { ffi::ov_shape_free(&mut shape) };

    let mut byte_size: usize = 0;
    let s = unsafe { ffi::ov_tensor_get_byte_size(tensor, &mut byte_size) };
    if s != 0 {
        return Err(runtime::RuntimeError::ExecutionFailed(format!(
            "output '{name}': ov_tensor_get_byte_size: {}",
            status_name(s)
        )));
    }

    let mut data_ptr: *mut c_void = std::ptr::null_mut();
    let s = unsafe { ffi::ov_tensor_data(tensor, &mut data_ptr) };
    if s != 0 {
        return Err(runtime::RuntimeError::ExecutionFailed(format!(
            "output '{name}': ov_tensor_data: {}",
            status_name(s)
        )));
    }
    let byte_slice = unsafe {
        std::slice::from_raw_parts(data_ptr as *const u8, byte_size)
    };

    let data = if etype == ffi::ov_element_type_e_F32 {
        runtime::TensorData::Float32(bytes_to_vec::<f32>(byte_slice))
    } else if etype == ffi::ov_element_type_e_F16 {
        runtime::TensorData::Float16(bytes_to_vec::<u16>(byte_slice))
    } else if etype == ffi::ov_element_type_e_I32 {
        runtime::TensorData::Int32(bytes_to_vec::<i32>(byte_slice))
    } else if etype == ffi::ov_element_type_e_I64 {
        runtime::TensorData::Int64(bytes_to_vec::<i64>(byte_slice))
    } else if etype == ffi::ov_element_type_e_U8 {
        runtime::TensorData::Uint8(byte_slice.to_vec())
    } else if etype == ffi::ov_element_type_e_I8 {
        runtime::TensorData::Int8(bytes_to_vec::<i8>(byte_slice))
    } else {
        return Err(runtime::RuntimeError::Unsupported(format!(
            "output '{name}': element type {etype} not in host:openvino-runtime@0.1.0",
        )));
    };

    Ok(runtime::NamedTensor {
        name: name.to_string(),
        value: runtime::Tensor {
            shape: shape_u32,
            data,
        },
    })
}

fn bytes_to_vec<T: Copy>(bytes: &[u8]) -> Vec<T> {
    let n = bytes.len() / std::mem::size_of::<T>();
    let mut out = Vec::<T>::with_capacity(n);
    // SAFETY: element size divides byte len; T is Copy + no
    // drop; source aligned by construction (OpenVINO tensor
    // memory is at least element-aligned).
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            out.as_mut_ptr() as *mut u8,
            n * std::mem::size_of::<T>(),
        );
        out.set_len(n);
    }
    out
}

// ── Host trait impls ───────────────────────────────────────────────────

impl runtime::Host for ResourceTable {}

impl runtime::HostSession for ResourceTable {
    fn load(
        &mut self,
        model_bytes: Vec<u8>,
        device: String,
    ) -> wasmtime::Result<Result<Resource<OpenVinoSession>, runtime::RuntimeError>> {
        let session = match build_session(&model_bytes, &device) {
            Ok(s) => s,
            Err(e) => return Ok(Err(e)),
        };
        let res = self.push(session)?;
        Ok(Ok(res))
    }

    fn input_names(
        &mut self,
        self_: Resource<OpenVinoSession>,
    ) -> wasmtime::Result<Vec<String>> {
        Ok(self.get(&self_)?.input_names.clone())
    }

    fn output_names(
        &mut self,
        self_: Resource<OpenVinoSession>,
    ) -> wasmtime::Result<Vec<String>> {
        Ok(self.get(&self_)?.output_names.clone())
    }

    /// `[method]session.input-schemas() -> list<tensor-schema>` —
    /// slice-1a stub matching the ORT primitive's landing shape.
    /// Returns `[]` today; guests treat empty as "no schema info
    /// from host — assume any shape".  Slice-1b wires the real
    /// `ov_port_get_element_type` + `ov_port_get_partial_shape`
    /// extraction; it's decoupled from this landing so the WIT
    /// surface is available for guest bindgen without waiting on
    /// the FFI walkthrough.  See docs/host-onnx-runtime-plan.md
    /// slice-1a for the parallel discipline on the ORT lane.
    fn input_schemas(
        &mut self,
        _self_: Resource<OpenVinoSession>,
    ) -> wasmtime::Result<Vec<runtime::TensorSchema>> {
        Ok(Vec::new())
    }

    /// `[method]session.output-schemas() -> list<tensor-schema>`
    /// — stub sibling of `input-schemas`.
    fn output_schemas(
        &mut self,
        _self_: Resource<OpenVinoSession>,
    ) -> wasmtime::Result<Vec<runtime::TensorSchema>> {
        Ok(Vec::new())
    }

    fn run(
        &mut self,
        self_: Resource<OpenVinoSession>,
        inputs: Vec<runtime::NamedTensor>,
    ) -> wasmtime::Result<Result<Vec<runtime::NamedTensor>, runtime::RuntimeError>> {
        let session = self.get(&self_)?;

        // Validate all input names against the cached list
        // before touching the C API — cleaner error surface
        // than letting OpenVINO's set_tensor fail generically.
        for named in &inputs {
            if !session.input_names.iter().any(|n| n == &named.name) {
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "session has no input '{}' (declared: {:?})",
                    named.name, session.input_names
                ))));
            }
        }

        // Build all input tensors first, keeping their backing
        // byte buffers + shape objects alive through the whole
        // infer call.  ov_tensor_create_from_host_ptr does not
        // copy; if we drop `_live_bytes` before ov_infer_request_infer
        // returns, the tensor points into freed memory.
        let mut _live_bytes: Vec<Vec<u8>> = Vec::with_capacity(inputs.len());
        let mut _live_shapes: Vec<ShapePtr> = Vec::with_capacity(inputs.len());
        let mut _live_tensors: Vec<TensorPtr> = Vec::with_capacity(inputs.len());

        for named in &inputs {
            let (shape, tensor, bytes) = match wit_to_ov_tensor(named) {
                Ok(t) => t,
                Err(e) => return Ok(Err(e)),
            };
            let name_c = match CString::new(named.name.as_str()) {
                Ok(c) => c,
                Err(_) => {
                    return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                        "input name '{}' contains NUL",
                        named.name
                    ))));
                }
            };
            let s = unsafe {
                ffi::ov_infer_request_set_tensor(session.request.0, name_c.as_ptr(), tensor.0)
            };
            if s != 0 {
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "ov_infer_request_set_tensor '{}': {}",
                    named.name,
                    status_name(s)
                ))));
            }
            _live_shapes.push(shape);
            _live_tensors.push(tensor);
            _live_bytes.push(bytes);
        }

        let s = unsafe { ffi::ov_infer_request_infer(session.request.0) };
        if s != 0 {
            return Ok(Err(runtime::RuntimeError::ExecutionFailed(format!(
                "ov_infer_request_infer: {}",
                status_name(s)
            ))));
        }

        // Extract outputs, name-first from the cached list.
        let mut result: Vec<runtime::NamedTensor> = Vec::with_capacity(session.output_names.len());
        for (i, name) in session.output_names.iter().enumerate() {
            let mut out_tensor: *mut ffi::ov_tensor_t = std::ptr::null_mut();
            let s = unsafe {
                ffi::ov_infer_request_get_output_tensor_by_index(
                    session.request.0,
                    i,
                    &mut out_tensor,
                )
            };
            if s != 0 {
                return Ok(Err(runtime::RuntimeError::ExecutionFailed(format!(
                    "ov_infer_request_get_output_tensor_by_index[{i}]: {}",
                    status_name(s)
                ))));
            }
            let owned = TensorPtr(out_tensor);
            match ov_tensor_to_wit(name, owned.0) {
                Ok(nt) => result.push(nt),
                Err(e) => return Ok(Err(e)),
            }
        }

        Ok(Ok(result))
    }

    fn drop(&mut self, rep: Resource<OpenVinoSession>) -> wasmtime::Result<()> {
        ResourceTable::delete(self, rep)?;
        Ok(())
    }
}

// ── Public linker helper ───────────────────────────────────────────────

/// Private marker used to plumb `&mut ResourceTable` through
/// `bindgen!`'s [`HasData`] layer.  Not exposed to consumers —
/// they call [`add_openvino_runtime_to_linker`] which hides it.
struct OpenVinoRuntimeData;

impl HasData for OpenVinoRuntimeData {
    type Data<'a> = &'a mut ResourceTable;
}

/// Register `host:openvino-runtime/runtime@0.1.0` on `linker`.
/// `getter` returns the [`ResourceTable`] session handles are
/// stored in; consumers usually hand back a `&mut s.openvino_table`
/// field.  Any wasmtime resource type coexists with
/// [`OpenVinoSession`] in the same table, so a consumer that also
/// owns other resource types can share one table.
pub fn add_openvino_runtime_to_linker<T: 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut ResourceTable,
) -> wasmtime::Result<()> {
    runtime::add_to_linker::<T, OpenVinoRuntimeData>(linker, getter)
}

// ── Status name mapping ────────────────────────────────────────────────

fn status_name(status: ffi::ov_status_e) -> &'static str {
    match status {
        0 => "OK",
        -1 => "GENERAL_ERROR",
        -2 => "NOT_IMPLEMENTED",
        -3 => "NETWORK_NOT_LOADED",
        -4 => "PARAMETER_MISMATCH",
        -5 => "NOT_FOUND",
        -6 => "OUT_OF_BOUNDS",
        -7 => "UNEXPECTED",
        -8 => "REQUEST_BUSY",
        -9 => "RESULT_NOT_READY",
        -10 => "NOT_ALLOCATED",
        -11 => "INFER_NOT_STARTED",
        -12 => "NETWORK_NOT_READ",
        -13 => "INFER_CANCELLED",
        -14 => "INVALID_C_PARAM",
        -15 => "UNKNOWN_C_ERROR",
        -16 => "NOT_IMPLEMENT_C_METHOD",
        -17 => "UNKNOW_EXCEPTION",
        _ => "UNKNOWN",
    }
}
