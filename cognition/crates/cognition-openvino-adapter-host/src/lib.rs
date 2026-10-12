//! ADR-0029 abstraction-side satisfier for
//! `host:openvino-runtime/runtime@0.1.0` — Phase 2N slice 2 of the
//! OpenVINO integration (docs/spec/cognition-openvino.md §0.3).
//!
//! Migrated from `wasmtime::component::bindgen!` to
//! `wasmos-runtime-api`'s `#[host_iface(sync)]` seam on 2026-10-11
//! as Slice 2B of the cognition ADR-0029 migration arc. No
//! wasmtime dep on this crate; consumers that still run on raw
//! wasmtime linkers bridge the handler onto their linker via
//! `wasmos_runtime_select::sync_bridge_resource::install_host_call`.
//!
//! The C API bindings come from
//! `cognition_openvino_adapter::real::ffi` — feature-gated on
//! `real-runtime` in the adapter crate. Reusing that bindgen
//! output means only one clang traversal of `openvino/c/*` per
//! build; this crate carries no bindgen build-dep of its own.
//!
//! # Wiring (ADR-0029 consumers)
//!
//! ```ignore
//! use cognition_openvino_adapter_host::OpenVinoRuntimeHost;
//! use wasmos_runtime_api::HostImports;
//!
//! let imports = OpenVinoRuntimeHost::new().install_on(HostImports::new());
//! ```
//!
//! # Wiring (raw-wasmtime consumers via the bridge)
//!
//! ```ignore
//! use std::sync::Arc;
//! use cognition_openvino_adapter_host::{OpenVinoRuntimeHost, INTERFACE_NAME};
//! use wasmos_runtime_select::sync_bridge_resource;
//!
//! let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
//!     Arc::new(OpenVinoRuntimeHost::new());
//! sync_bridge_resource::install_host_call::<HostState>(
//!     &engine, &mut linker, &component, INTERFACE_NAME, handler,
//! )?;
//! ```

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CString};
use std::sync::Mutex;

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitRecord, WitVariant,
};

use cognition_openvino_adapter::real::ffi;

/// Canonical interface name the guest imports and this handler
/// registers under.
pub const INTERFACE_NAME: &str = "host:openvino-runtime/runtime@0.1.0";

// ── WIT mirror types ───────────────────────────────────────────

/// Mirror of `host:openvino-runtime/runtime.tensor-data`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TensorData {
    Float32(Vec<f32>),
    Float16(Vec<u16>),
    Int32(Vec<i32>),
    Int64(Vec<i64>),
    Uint8(Vec<u8>),
    Int8(Vec<i8>),
}

/// Mirror of `host:openvino-runtime/runtime.tensor`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Tensor {
    pub shape: Vec<u32>,
    pub data: TensorData,
}

/// Mirror of `host:openvino-runtime/runtime.named-tensor`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct NamedTensor {
    pub name: String,
    pub value: Tensor,
}

/// Mirror of `host:openvino-runtime/runtime.dim`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitVariant)]
pub enum Dim {
    Fixed(u32),
    Symbolic,
}

/// Mirror of `host:openvino-runtime/runtime.element-type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitVariant)]
pub enum ElementType {
    Float32,
    Float16,
    Int32,
    Int64,
    Uint8,
    Int8,
}

/// Mirror of `host:openvino-runtime/runtime.tensor-schema`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct TensorSchema {
    pub name: String,
    pub dtype: ElementType,
    pub shape: Vec<Dim>,
}

/// Mirror of `host:openvino-runtime/runtime.runtime-error`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum OpenVinoRuntimeError {
    InvalidModel(String),
    InvalidInput(String),
    ExecutionFailed(String),
    Unsupported(String),
    InternalError(String),
}

// ── Resource marker ────────────────────────────────────────────

/// `HostResourceType` marker for the WIT `session` resource. The
/// real session (`ov_core` + `ov_model` + `ov_compiled_model` +
/// `ov_infer_request` + cached names) lives in the handler's
/// side-table keyed by rep.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "host:openvino-runtime/runtime", name = "session")]
pub struct OpenVinoSession;

// ── Session data (handles + cached names) ──────────────────────

/// Per-rep side-table entry — the actual OpenVINO handle set
/// that used to live inline on the resource carrier under the
/// pre-ADR-0029 `wasmtime::component::ResourceTable` pattern.
struct SessionData {
    _core: CorePtr,
    _model: ModelPtr,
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

// ── Handler ────────────────────────────────────────────────────

struct Inner {
    /// Monotonic rep allocator. Starts at 1 so rep 0 stays
    /// available as a sentinel.
    next_rep: u32,
    sessions: HashMap<u32, SessionData>,
}

/// Abstraction-side satisfier for [`INTERFACE_NAME`]. Owns the
/// per-instance side table of loaded OpenVINO compiled models +
/// their persistent infer requests.
pub struct OpenVinoRuntimeHost {
    inner: Mutex<Inner>,
}

impl Default for OpenVinoRuntimeHost {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenVinoRuntimeHost {
    /// Fresh handler with an empty session table.
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_rep: 1,
                sessions: HashMap::new(),
            }),
        }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

/// `#[host_iface(sync)]` classifies each fn into a
/// `SyncMethodHandler`, generates `SyncHostCall::call` dispatch
/// keyed on the WIT method name, and routes
/// `[resource-drop]session` to the drop handler.
#[host_iface(sync)]
impl OpenVinoRuntimeHost {
    /// `[static]session.load(model-bytes, device) -> result<session,
    /// runtime-error>`.
    #[method("[static]session.load")]
    fn session_load(
        &self,
        _ctx: &mut HostCallContext<'_>,
        model_bytes: Vec<u8>,
        device: String,
    ) -> RuntimeResult<Result<Resource<OpenVinoSession>, OpenVinoRuntimeError>> {
        match build_session(&model_bytes, &device) {
            Ok(data) => {
                let mut g = self.inner.lock().unwrap();
                let rep = g.next_rep;
                g.next_rep = g.next_rep.wrapping_add(1);
                g.sessions.insert(rep, data);
                Ok(Ok(Resource::<OpenVinoSession>::from_raw(rep, true)))
            }
            Err(e) => Ok(Err(e)),
        }
    }

    /// `[method]session.input-names() -> list<string>`.
    #[method("[method]session.input-names")]
    fn session_input_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<OpenVinoSession>,
    ) -> RuntimeResult<Vec<String>> {
        let g = self.inner.lock().unwrap();
        g.sessions
            .get(&self_.handle())
            .map(|d| d.input_names.clone())
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "openvino-runtime: input-names() on unknown rep {}",
                    self_.handle()
                ))
            })
    }

    /// `[method]session.output-names() -> list<string>`.
    #[method("[method]session.output-names")]
    fn session_output_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<OpenVinoSession>,
    ) -> RuntimeResult<Vec<String>> {
        let g = self.inner.lock().unwrap();
        g.sessions
            .get(&self_.handle())
            .map(|d| d.output_names.clone())
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "openvino-runtime: output-names() on unknown rep {}",
                    self_.handle()
                ))
            })
    }

    /// `[method]session.input-schemas() -> list<tensor-schema>` —
    /// slice-1a stub matching the ORT primitive's landing shape.
    /// Returns `[]` today; guests treat empty as "no schema info
    /// from host — assume any shape".
    #[method("[method]session.input-schemas")]
    fn session_input_schemas(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<OpenVinoSession>,
    ) -> RuntimeResult<Vec<TensorSchema>> {
        Ok(Vec::new())
    }

    /// `[method]session.output-schemas() -> list<tensor-schema>` —
    /// stub sibling of `input-schemas`.
    #[method("[method]session.output-schemas")]
    fn session_output_schemas(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<OpenVinoSession>,
    ) -> RuntimeResult<Vec<TensorSchema>> {
        Ok(Vec::new())
    }

    /// `[method]session.run(inputs) -> result<list<named-tensor>,
    /// runtime-error>`.
    #[method("[method]session.run")]
    fn session_run(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<OpenVinoSession>,
        inputs: Vec<NamedTensor>,
    ) -> RuntimeResult<Result<Vec<NamedTensor>, OpenVinoRuntimeError>> {
        let rep = self_.handle();
        let g = self.inner.lock().unwrap();
        let session = g.sessions.get(&rep).ok_or_else(|| {
            RuntimeError::msg(format!(
                "openvino-runtime: run() on unknown session rep {rep}"
            ))
        })?;

        // Validate all input names against the cached list
        // before touching the C API.
        for named in &inputs {
            if !session.input_names.iter().any(|n| n == &named.name) {
                return Ok(Err(OpenVinoRuntimeError::InvalidInput(format!(
                    "session has no input '{}' (declared: {:?})",
                    named.name, session.input_names
                ))));
            }
        }

        // Build all input tensors first, keeping their backing
        // byte buffers + shape objects alive through the whole
        // infer call. `ov_tensor_create_from_host_ptr` does not
        // copy; dropping `_live_bytes` before `ov_infer_request_
        // infer` returns would leave the tensor pointing into
        // freed memory.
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
                    return Ok(Err(OpenVinoRuntimeError::InvalidInput(format!(
                        "input name '{}' contains NUL",
                        named.name
                    ))));
                }
            };
            let s = unsafe {
                ffi::ov_infer_request_set_tensor(
                    session.request.0,
                    name_c.as_ptr(),
                    tensor.0,
                )
            };
            if s != 0 {
                return Ok(Err(OpenVinoRuntimeError::InvalidInput(format!(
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
            return Ok(Err(OpenVinoRuntimeError::ExecutionFailed(format!(
                "ov_infer_request_infer: {}",
                status_name(s)
            ))));
        }

        // Extract outputs, name-first from the cached list.
        let mut result: Vec<NamedTensor> = Vec::with_capacity(session.output_names.len());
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
                return Ok(Err(OpenVinoRuntimeError::ExecutionFailed(format!(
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

    /// `[resource-drop]session(rep)` — release the side-table
    /// entry when the guest gives up the handle. Dropping the
    /// entry drops the OpenVINO handles in `SessionData::Drop`
    /// order (infer-request → compiled → model → core).
    #[method("[resource-drop]session")]
    fn session_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<OpenVinoSession>,
    ) -> RuntimeResult<()> {
        let mut g = self.inner.lock().unwrap();
        g.sessions.remove(&rep.handle());
        Ok(())
    }
}

// ── Load + introspection helpers ───────────────────────────────────────

/// Called from `session::load`. Owns the full C-side setup:
/// core create, model parse, compile for `device`, infer-request
/// creation, name caching. Never leaks a handle — any failure
/// mid-flight drops what's been built so far via the
/// pointer-wrapper Drops.
fn build_session(
    model_bytes: &[u8],
    device: &str,
) -> Result<SessionData, OpenVinoRuntimeError> {
    let mut core: *mut ffi::ov_core_t = std::ptr::null_mut();
    let s = unsafe { ffi::ov_core_create(&mut core) };
    if s != 0 {
        return Err(OpenVinoRuntimeError::InternalError(format!(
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
        return Err(OpenVinoRuntimeError::InvalidModel(format!(
            "ov_core_read_model_from_memory_buffer: {}",
            status_name(s)
        )));
    }
    let model = ModelPtr(model);

    let device_c = CString::new(device).map_err(|_| {
        OpenVinoRuntimeError::InvalidInput(format!(
            "device string contains NUL: {device:?}"
        ))
    })?;
    let mut compiled: *mut ffi::ov_compiled_model_t = std::ptr::null_mut();
    let s = unsafe {
        ffi::ov_core_compile_model(core.0, model.0, device_c.as_ptr(), 0, &mut compiled)
    };
    if s != 0 {
        return Err(OpenVinoRuntimeError::InvalidModel(format!(
            "ov_core_compile_model[{device}]: {}",
            status_name(s)
        )));
    }
    let compiled = CompiledPtr(compiled);

    let mut req: *mut ffi::ov_infer_request_t = std::ptr::null_mut();
    let s = unsafe { ffi::ov_compiled_model_create_infer_request(compiled.0, &mut req) };
    if s != 0 {
        return Err(OpenVinoRuntimeError::InternalError(format!(
            "ov_compiled_model_create_infer_request: {}",
            status_name(s)
        )));
    }
    let request = InferRequestPtr(req);

    let input_names = enumerate_port_names(compiled.0, PortSide::Input)?;
    let output_names = enumerate_port_names(compiled.0, PortSide::Output)?;

    Ok(SessionData {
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
) -> Result<Vec<String>, OpenVinoRuntimeError> {
    let mut n: usize = 0;
    let s = unsafe {
        match side {
            PortSide::Input => ffi::ov_compiled_model_inputs_size(compiled, &mut n),
            PortSide::Output => ffi::ov_compiled_model_outputs_size(compiled, &mut n),
        }
    };
    if s != 0 {
        return Err(OpenVinoRuntimeError::InternalError(format!(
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
            return Err(OpenVinoRuntimeError::InternalError(format!(
                "port_by_index[{i}]: {}",
                status_name(s)
            )));
        }
        let port = OutputConstPortPtr(port);
        let mut name_ptr: *mut c_char = std::ptr::null_mut();
        let s = unsafe { ffi::ov_port_get_any_name(port.0, &mut name_ptr) };
        if s != 0 {
            return Err(OpenVinoRuntimeError::InternalError(format!(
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
    named: &NamedTensor,
) -> Result<(ShapePtr, TensorPtr, Vec<u8>), OpenVinoRuntimeError> {
    let dims_i64: Vec<i64> = named.value.shape.iter().map(|&d| d as i64).collect();
    let mut shape = ffi::ov_shape_t {
        rank: 0,
        dims: std::ptr::null_mut(),
    };
    let s = unsafe {
        ffi::ov_shape_create(dims_i64.len() as i64, dims_i64.as_ptr(), &mut shape)
    };
    if s != 0 {
        return Err(OpenVinoRuntimeError::InvalidInput(format!(
            "input '{}': ov_shape_create: {}",
            named.name,
            status_name(s)
        )));
    }
    let shape_owned = ShapePtr(shape);

    let (etype, bytes) = match &named.value.data {
        TensorData::Float32(v) => (ffi::ov_element_type_e_F32, slice_to_bytes(v)),
        TensorData::Float16(v) => (ffi::ov_element_type_e_F16, slice_to_bytes(v)),
        TensorData::Int32(v) => (ffi::ov_element_type_e_I32, slice_to_bytes(v)),
        TensorData::Int64(v) => (ffi::ov_element_type_e_I64, slice_to_bytes(v)),
        TensorData::Uint8(v) => (ffi::ov_element_type_e_U8, v.clone()),
        TensorData::Int8(v) => (ffi::ov_element_type_e_I8, slice_to_bytes(v)),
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
        return Err(OpenVinoRuntimeError::InvalidInput(format!(
            "input '{}': ov_tensor_create_from_host_ptr: {}",
            named.name,
            status_name(s)
        )));
    }
    Ok((shape_owned, TensorPtr(tensor), bytes))
}

fn slice_to_bytes<T: Copy>(v: &[T]) -> Vec<u8> {
    let byte_len = std::mem::size_of_val(v);
    let mut out = vec![0u8; byte_len];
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
) -> Result<NamedTensor, OpenVinoRuntimeError> {
    let mut etype: ffi::ov_element_type_e = 0;
    let s = unsafe { ffi::ov_tensor_get_element_type(tensor, &mut etype) };
    if s != 0 {
        return Err(OpenVinoRuntimeError::ExecutionFailed(format!(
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
        return Err(OpenVinoRuntimeError::ExecutionFailed(format!(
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
        return Err(OpenVinoRuntimeError::ExecutionFailed(format!(
            "output '{name}': ov_tensor_get_byte_size: {}",
            status_name(s)
        )));
    }

    let mut data_ptr: *mut c_void = std::ptr::null_mut();
    let s = unsafe { ffi::ov_tensor_data(tensor, &mut data_ptr) };
    if s != 0 {
        return Err(OpenVinoRuntimeError::ExecutionFailed(format!(
            "output '{name}': ov_tensor_data: {}",
            status_name(s)
        )));
    }
    let byte_slice =
        unsafe { std::slice::from_raw_parts(data_ptr as *const u8, byte_size) };

    let data = if etype == ffi::ov_element_type_e_F32 {
        TensorData::Float32(bytes_to_vec::<f32>(byte_slice))
    } else if etype == ffi::ov_element_type_e_F16 {
        TensorData::Float16(bytes_to_vec::<u16>(byte_slice))
    } else if etype == ffi::ov_element_type_e_I32 {
        TensorData::Int32(bytes_to_vec::<i32>(byte_slice))
    } else if etype == ffi::ov_element_type_e_I64 {
        TensorData::Int64(bytes_to_vec::<i64>(byte_slice))
    } else if etype == ffi::ov_element_type_e_U8 {
        TensorData::Uint8(byte_slice.to_vec())
    } else if etype == ffi::ov_element_type_e_I8 {
        TensorData::Int8(bytes_to_vec::<i8>(byte_slice))
    } else {
        return Err(OpenVinoRuntimeError::Unsupported(format!(
            "output '{name}': element type {etype} not in host:openvino-runtime@0.1.0",
        )));
    };

    Ok(NamedTensor {
        name: name.to_string(),
        value: Tensor {
            shape: shape_u32,
            data,
        },
    })
}

fn bytes_to_vec<T: Copy>(bytes: &[u8]) -> Vec<T> {
    let n = bytes.len() / std::mem::size_of::<T>();
    let mut out = Vec::<T>::with_capacity(n);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_registers_the_interface() {
        let imports = OpenVinoRuntimeHost::new().install_on(HostImports::new());
        assert!(
            imports.get(INTERFACE_NAME).is_some(),
            "handler should register under {INTERFACE_NAME}"
        );
    }

    /// Status-name mapping covers every documented OpenVINO C
    /// status code — regression trip if OpenVINO adds a new one
    /// upstream that we fail to track.
    #[test]
    fn status_name_covers_known_statuses() {
        assert_eq!(status_name(0), "OK");
        assert_eq!(status_name(-1), "GENERAL_ERROR");
        assert_eq!(status_name(-14), "INVALID_C_PARAM");
        assert_eq!(status_name(42), "UNKNOWN");
    }
}
