//! Wasmos-native satisfier for `host:openvino-runtime/runtime@0.1.0`.
//!
//! wasi-nn warmup pool Phase 2 slice 3 — fifth engine after ORT
//! + LiteRT + ExecuTorch.  Uses `cognition_openvino_adapter::
//! real::ffi` directly (the raw OV C bindings), same pattern as
//! `cognition-openvino-adapter-host` (the wasmtime-bindgen path).
//!
//! OpenVINO reads ONNX programs natively via
//! `ov_core_read_model_from_memory_buffer`, so the same
//! `mobilenetv2.onnx` fixture the ORT lane uses works here too —
//! no per-lane fixture conversion needed.
//!
//! ```ignore
//! let rt = girder_runtime::Runtime::new()?;
//! rt.add_host_imports(
//!     cognition_openvino_wasmos_satisfier::openvino_host_imports(),
//! );
//! ```

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CString};
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCall, HostCallContext, HostImports, HostResourceType, Resource,
    RuntimeResult, WitRecord, WitVariant,
};

use cognition_openvino_adapter::real::ffi;

// ── WIT type mirrors ────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TensorData {
    #[wit_case("float32")]
    Float32(Vec<f32>),
    #[wit_case("float16")]
    Float16(Vec<u16>),
    #[wit_case("int32")]
    Int32(Vec<i32>),
    #[wit_case("int64")]
    Int64(Vec<i64>),
    #[wit_case("uint8")]
    Uint8(Vec<u8>),
    #[wit_case("int8")]
    Int8(Vec<i8>),
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Tensor {
    pub shape: Vec<u32>,
    pub data: TensorData,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct NamedTensor {
    pub name: String,
    pub value: Tensor,
}

#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum RuntimeError {
    #[wit_case("invalid-model")]
    InvalidModel(String),
    #[wit_case("invalid-input")]
    InvalidInput(String),
    #[wit_case("execution-failed")]
    ExecutionFailed(String),
    #[wit_case("unsupported")]
    Unsupported(String),
    #[wit_case("internal-error")]
    InternalError(String),
}

#[derive(HostResourceType)]
#[wit_resource(interface = "host:openvino-runtime/runtime@0.1.0", name = "session")]
pub struct SessionResource;

// ── C pointer wrappers (Send/Sync/Drop) ─────────────────────────────────
//
// Verbatim from cognition-openvino-adapter-host — the C handles
// need explicit ownership so failures mid-load don't leak.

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

// ── Session state ───────────────────────────────────────────────────────

struct SessionState {
    _core: CorePtr,
    _model: ModelPtr,
    _compiled: CompiledPtr,
    request: InferRequestPtr,
    input_names: Vec<String>,
    output_names: Vec<String>,
}

// ── build_session (vendored from adapter-host) ─────────────────────────

fn build_session(bytes: &[u8], device: &str) -> Result<SessionState, RuntimeError> {
    let mut core: *mut ffi::ov_core_t = std::ptr::null_mut();
    let s = unsafe { ffi::ov_core_create(&mut core) };
    if s != 0 {
        return Err(RuntimeError::InternalError(format!("ov_core_create: {s}")));
    }
    let core = CorePtr(core);

    let mut model: *mut ffi::ov_model_t = std::ptr::null_mut();
    let s = unsafe {
        ffi::ov_core_read_model_from_memory_buffer(
            core.0,
            bytes.as_ptr() as *const c_char,
            bytes.len(),
            std::ptr::null(),
            &mut model,
        )
    };
    if s != 0 {
        return Err(RuntimeError::InvalidModel(format!(
            "ov_core_read_model_from_memory_buffer: {s}"
        )));
    }
    let model = ModelPtr(model);

    let device_c = CString::new(device).map_err(|_| {
        RuntimeError::InvalidInput(format!("device string contains NUL: {device:?}"))
    })?;
    let mut compiled: *mut ffi::ov_compiled_model_t = std::ptr::null_mut();
    let s = unsafe {
        ffi::ov_core_compile_model(core.0, model.0, device_c.as_ptr(), 0, &mut compiled)
    };
    if s != 0 {
        return Err(RuntimeError::InvalidModel(format!(
            "ov_core_compile_model[{device}]: {s}"
        )));
    }
    let compiled = CompiledPtr(compiled);

    let mut req: *mut ffi::ov_infer_request_t = std::ptr::null_mut();
    let s = unsafe { ffi::ov_compiled_model_create_infer_request(compiled.0, &mut req) };
    if s != 0 {
        return Err(RuntimeError::InternalError(format!(
            "ov_compiled_model_create_infer_request: {s}"
        )));
    }
    let request = InferRequestPtr(req);

    let input_names = enumerate_port_names(compiled.0, true)?;
    let output_names = enumerate_port_names(compiled.0, false)?;

    Ok(SessionState {
        _core: core,
        _model: model,
        _compiled: compiled,
        request,
        input_names,
        output_names,
    })
}

fn enumerate_port_names(
    compiled: *mut ffi::ov_compiled_model_t,
    is_input: bool,
) -> Result<Vec<String>, RuntimeError> {
    let mut n: usize = 0;
    let s = unsafe {
        if is_input {
            ffi::ov_compiled_model_inputs_size(compiled, &mut n)
        } else {
            ffi::ov_compiled_model_outputs_size(compiled, &mut n)
        }
    };
    if s != 0 {
        return Err(RuntimeError::InternalError(format!(
            "ov_compiled_model_{}_size: {s}",
            if is_input { "inputs" } else { "outputs" }
        )));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let mut port: *mut ffi::ov_output_const_port_t = std::ptr::null_mut();
        let s = unsafe {
            if is_input {
                ffi::ov_compiled_model_input_by_index(compiled, i, &mut port)
            } else {
                ffi::ov_compiled_model_output_by_index(compiled, i, &mut port)
            }
        };
        if s != 0 {
            return Err(RuntimeError::InternalError(format!("port_by_index[{i}]: {s}")));
        }
        let port = OutputConstPortPtr(port);
        let mut name_ptr: *mut c_char = std::ptr::null_mut();
        let s = unsafe { ffi::ov_port_get_any_name(port.0, &mut name_ptr) };
        if s != 0 {
            return Err(RuntimeError::InternalError(format!(
                "ov_port_get_any_name[{i}]: {s}"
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

// ── Tensor conversion ──────────────────────────────────────────────────

fn wit_to_ov_tensor(
    named: &NamedTensor,
) -> Result<(ShapePtr, TensorPtr, Vec<u8>), RuntimeError> {
    let dims_i64: Vec<i64> = named.value.shape.iter().map(|&d| d as i64).collect();
    let mut shape = ffi::ov_shape_t { rank: 0, dims: std::ptr::null_mut() };
    let s = unsafe {
        ffi::ov_shape_create(dims_i64.len() as i64, dims_i64.as_ptr(), &mut shape)
    };
    if s != 0 {
        return Err(RuntimeError::InvalidInput(format!(
            "input '{}': ov_shape_create: {s}",
            named.name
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
        return Err(RuntimeError::InvalidInput(format!(
            "input '{}': ov_tensor_create_from_host_ptr: {s}",
            named.name
        )));
    }
    Ok((shape_owned, TensorPtr(tensor), bytes))
}

fn slice_to_bytes<T: Copy>(v: &[T]) -> Vec<u8> {
    let n = std::mem::size_of_val(v);
    let mut out = vec![0u8; n];
    unsafe { std::ptr::copy_nonoverlapping(v.as_ptr() as *const u8, out.as_mut_ptr(), n) }
    out
}

fn ov_tensor_to_wit(
    name: &str,
    tensor: *mut ffi::ov_tensor_t,
) -> Result<NamedTensor, RuntimeError> {
    let mut etype: ffi::ov_element_type_e = 0;
    let s = unsafe { ffi::ov_tensor_get_element_type(tensor, &mut etype) };
    if s != 0 {
        return Err(RuntimeError::ExecutionFailed(format!(
            "output '{name}': ov_tensor_get_element_type: {s}"
        )));
    }
    let mut shape = ffi::ov_shape_t { rank: 0, dims: std::ptr::null_mut() };
    let s = unsafe { ffi::ov_tensor_get_shape(tensor, &mut shape) };
    if s != 0 {
        return Err(RuntimeError::ExecutionFailed(format!(
            "output '{name}': ov_tensor_get_shape: {s}"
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
        return Err(RuntimeError::ExecutionFailed(format!(
            "output '{name}': ov_tensor_get_byte_size: {s}"
        )));
    }
    let mut data_ptr: *mut c_void = std::ptr::null_mut();
    let s = unsafe { ffi::ov_tensor_data(tensor, &mut data_ptr) };
    if s != 0 {
        return Err(RuntimeError::ExecutionFailed(format!(
            "output '{name}': ov_tensor_data: {s}"
        )));
    }
    let byte_slice = unsafe { std::slice::from_raw_parts(data_ptr as *const u8, byte_size) };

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
        return Err(RuntimeError::Unsupported(format!(
            "output '{name}': element type {etype} not in host:openvino-runtime@0.1.0"
        )));
    };
    Ok(NamedTensor {
        name: name.to_string(),
        value: Tensor { shape: shape_u32, data },
    })
}

fn bytes_to_vec<T: Copy>(bytes: &[u8]) -> Vec<T> {
    let n = bytes.len() / std::mem::size_of::<T>();
    let mut out = Vec::<T>::with_capacity(n);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.as_mut_ptr() as *mut u8,
            n * std::mem::size_of::<T>());
        out.set_len(n);
    }
    out
}

// ── backend ─────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
pub struct OpenVinoBackend {
    sessions: Arc<Mutex<HashMap<u32, Arc<Mutex<SessionState>>>>>,
    next_id: Arc<Mutex<u32>>,
}

impl OpenVinoBackend {
    pub fn new() -> Self {
        Self::default()
    }
    fn alloc_rep(&self) -> u32 {
        let mut id = self.next_id.lock().unwrap();
        *id = id.checked_add(1).unwrap_or(1);
        *id
    }
}

// ── #[host_iface] impl ─────────────────────────────────────────────────

#[host_iface]
impl OpenVinoBackend {
    #[method("[static]session.load")]
    async fn session_load(
        &self,
        _ctx: &mut HostCallContext<'_>,
        model_bytes: Vec<u8>,
        device: String,
    ) -> RuntimeResult<Result<Resource<SessionResource>, RuntimeError>> {
        let session = match build_session(&model_bytes, &device) {
            Ok(s) => s,
            Err(e) => return Ok(Err(e)),
        };
        let rep = self.alloc_rep();
        self.sessions
            .lock()
            .unwrap()
            .insert(rep, Arc::new(Mutex::new(session)));
        Ok(Ok(Resource::<SessionResource>::from_raw(rep, true)))
    }

    #[method("[method]session.input-names")]
    async fn session_input_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
    ) -> RuntimeResult<Vec<String>> {
        let rep = self_.handle();
        let session_arc = {
            let table = self.sessions.lock().unwrap();
            match table.get(&rep) {
                Some(a) => a.clone(),
                None => return Ok(Vec::new()),
            }
        };
        let s = session_arc.lock().unwrap();
        let names = s.input_names.clone();
        Ok(names)
    }

    #[method("[method]session.output-names")]
    async fn session_output_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
    ) -> RuntimeResult<Vec<String>> {
        let rep = self_.handle();
        let session_arc = {
            let table = self.sessions.lock().unwrap();
            match table.get(&rep) {
                Some(a) => a.clone(),
                None => return Ok(Vec::new()),
            }
        };
        let s = session_arc.lock().unwrap();
        let names = s.output_names.clone();
        Ok(names)
    }

    #[method("[method]session.run")]
    async fn session_run(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
        inputs: Vec<NamedTensor>,
    ) -> RuntimeResult<Result<Vec<NamedTensor>, RuntimeError>> {
        let rep = self_.handle();
        let session_arc = {
            let table = self.sessions.lock().unwrap();
            match table.get(&rep) {
                Some(a) => a.clone(),
                None => {
                    return Ok(Err(RuntimeError::InternalError(format!(
                        "no session at rep {rep}"
                    ))));
                }
            }
        };
        let session = session_arc.lock().unwrap();

        // Bind inputs by name.  Keep `_live_bytes` + `_live_shapes` +
        // `_live_tensors` alive for the whole infer call because
        // ov_tensor_create_from_host_ptr does NOT copy.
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
                    return Ok(Err(RuntimeError::InvalidInput(format!(
                        "input name '{}' contains NUL",
                        named.name
                    ))));
                }
            };
            let s = unsafe {
                ffi::ov_infer_request_set_tensor(session.request.0, name_c.as_ptr(), tensor.0)
            };
            if s != 0 {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "ov_infer_request_set_tensor[{}]: {s}",
                    named.name
                ))));
            }
            _live_bytes.push(bytes);
            _live_shapes.push(shape);
            _live_tensors.push(tensor);
        }

        // Infer.
        let s = unsafe { ffi::ov_infer_request_infer(session.request.0) };
        if s != 0 {
            return Ok(Err(RuntimeError::ExecutionFailed(format!(
                "ov_infer_request_infer: {s}"
            ))));
        }

        // Collect outputs by name.
        let mut out = Vec::with_capacity(session.output_names.len());
        for name in &session.output_names {
            let name_c = match CString::new(name.as_str()) {
                Ok(c) => c,
                Err(_) => {
                    return Ok(Err(RuntimeError::InternalError(format!(
                        "output name '{name}' contains NUL"
                    ))));
                }
            };
            let mut tensor: *mut ffi::ov_tensor_t = std::ptr::null_mut();
            let s = unsafe {
                ffi::ov_infer_request_get_tensor(session.request.0, name_c.as_ptr(), &mut tensor)
            };
            if s != 0 {
                return Ok(Err(RuntimeError::ExecutionFailed(format!(
                    "ov_infer_request_get_tensor[{name}]: {s}"
                ))));
            }
            let wrapped = TensorPtr(tensor);
            match ov_tensor_to_wit(name, wrapped.0) {
                Ok(nt) => out.push(nt),
                Err(e) => return Ok(Err(e)),
            }
        }
        Ok(Ok(out))
    }

    #[method("[resource-drop]session")]
    async fn session_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        session: Resource<SessionResource>,
    ) -> RuntimeResult<()> {
        self.sessions.lock().unwrap().remove(&session.handle());
        Ok(())
    }
}

// ── public factory ─────────────────────────────────────────────────────

pub fn openvino_host_imports() -> HostImports {
    let backend: Arc<dyn HostCall> = Arc::new(OpenVinoBackend::new());
    HostImports::new().register("host:openvino-runtime/runtime@0.1.0", backend)
}
