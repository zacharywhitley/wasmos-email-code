//! ADR-0029 abstraction-side satisfier for
//! `wasi:nn@0.2.0-rc-2024-10-28`.
//!
//! Resolves Path A from
//! `docs/design/runtime-abstraction/wasi-nn-abstraction-satisfier-plan.md`:
//! brings wasi:nn into the ADR-0029 abstraction so Rust-side
//! consumers can wire wasi:nn uniformly through `HostImports`
//! without touching raw wasmtime.
//!
//! ## Scope
//!
//! * **ONNX only.** The handler backs `graph-encoding::onnx`
//!   via the `ort` crate directly (same ORT the sibling
//!   `wasmos-host-primitives::onnx::HostOrtRuntime` uses — one
//!   ORT dylib per process).
//! * Other encodings (`openvino`, `pytorch`, `tensorflow`, …)
//!   surface `error-code::invalid-encoding` to the guest.
//! * `tuple<string, tensor>` from the WIT lands as a plain
//!   Rust `(String, Resource<TensorResource>)` tuple via the
//!   blanket `WitBridgeCtx` impl on 2-tuples where each
//!   element is `WitBridgeCtx` (which `Resource<T>` is).
//!
//! ## Install
//!
//! ```ignore
//! use wasmos_runtime_api::HostImports;
//! use cognition_wasi_nn_abstraction_host::WasiNnHost;
//!
//! let imports = WasiNnHost::new().install_on(HostImports::new());
//! ```

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ort::session::Session;
use ort::value::{DynValue, DynValueTypeMarker, Tensor as OrtTensor, Value as OrtValue};
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitEnum,
};

pub const TENSOR_IFACE: &str = "wasi:nn/tensor@0.2.0-rc-2024-10-28";
pub const GRAPH_IFACE: &str = "wasi:nn/graph@0.2.0-rc-2024-10-28";
pub const INFERENCE_IFACE: &str = "wasi:nn/inference@0.2.0-rc-2024-10-28";
pub const ERRORS_IFACE: &str = "wasi:nn/errors@0.2.0-rc-2024-10-28";

// ── WIT mirror types ────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
#[allow(non_camel_case_types, clippy::upper_case_acronyms)]
pub enum TensorType {
    FP16,
    FP32,
    FP64,
    BF16,
    U8,
    I32,
    I64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum GraphEncoding {
    Openvino,
    Onnx,
    Tensorflow,
    Pytorch,
    Tensorflowlite,
    Ggml,
    Autodetect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum ExecutionTarget {
    Cpu,
    Gpu,
    Tpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum ErrorCode {
    InvalidArgument,
    InvalidEncoding,
    Timeout,
    RuntimeError,
    UnsupportedOperation,
    TooLarge,
    NotFound,
    Security,
    Unknown,
}

/// Named-tensor WIT alias: `tuple<string, tensor>`.
/// Marshalls as `Value::Tuple(vec![Value::String, Value::Resource])`
/// via the blanket `WitBridgeCtx` tuple impl on arity-2 tuples.
pub type NamedTensor = (String, Resource<TensorResource>);

// ── Resource markers ────────────────────────────────────────────

#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "wasi:nn/tensor", name = "tensor")]
pub struct TensorResource;

#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "wasi:nn/graph", name = "graph")]
pub struct GraphResource;

#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "wasi:nn/inference", name = "graph-execution-context")]
pub struct GraphExecutionContextResource;

#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "wasi:nn/errors", name = "error")]
pub struct ErrorResource;

// ── Side-table entries ──────────────────────────────────────────

struct TensorEntry {
    dimensions: Vec<u32>,
    ty: TensorType,
    data: Vec<u8>,
}

struct GraphEntry {
    session: Arc<Mutex<Option<Session>>>,
}

struct GraphExecutionContextEntry {
    session: Arc<Mutex<Option<Session>>>,
}

struct ErrorEntry {
    code: ErrorCode,
    message: String,
}

struct Inner {
    next_rep: u32,
    tensors: HashMap<u32, TensorEntry>,
    graphs: HashMap<u32, GraphEntry>,
    exec_ctxs: HashMap<u32, GraphExecutionContextEntry>,
    errors: HashMap<u32, ErrorEntry>,
}

// ── Host handler ────────────────────────────────────────────────

/// `#[host_iface(sync)]` satisfier for all four wasi:nn
/// interfaces. One handler per instance; the four side tables
/// share a single `next_rep` counter so resource handles don't
/// collide across tables.
pub struct WasiNnHost {
    inner: Mutex<Inner>,
}

impl Default for WasiNnHost {
    fn default() -> Self {
        Self::new()
    }
}

impl WasiNnHost {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_rep: 1,
                tensors: HashMap::new(),
                graphs: HashMap::new(),
                exec_ctxs: HashMap::new(),
                errors: HashMap::new(),
            }),
        }
    }

    /// Install the handler on `imports`, registering under all
    /// four wasi:nn interface names.
    pub fn install_on(self, imports: HostImports) -> HostImports {
        let arc = Arc::new(self);
        let imports = imports.register_sync(TENSOR_IFACE, TensorIface { h: arc.clone() });
        let imports = imports.register_sync(GRAPH_IFACE, GraphIface { h: arc.clone() });
        let imports = imports.register_sync(INFERENCE_IFACE, InferenceIface { h: arc.clone() });
        imports.register_sync(ERRORS_IFACE, ErrorsIface { h: arc })
    }

    fn alloc_rep(&self) -> u32 {
        let mut g = self.inner.lock().unwrap();
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        rep
    }

    fn new_error(&self, code: ErrorCode, message: impl Into<String>) -> Resource<ErrorResource> {
        let rep = self.alloc_rep();
        self.inner.lock().unwrap().errors.insert(
            rep,
            ErrorEntry {
                code,
                message: message.into(),
            },
        );
        Resource::<ErrorResource>::from_raw(rep, true)
    }

    fn new_tensor(
        &self,
        dimensions: Vec<u32>,
        ty: TensorType,
        data: Vec<u8>,
    ) -> Resource<TensorResource> {
        let rep = self.alloc_rep();
        self.inner.lock().unwrap().tensors.insert(
            rep,
            TensorEntry {
                dimensions,
                ty,
                data,
            },
        );
        Resource::<TensorResource>::from_raw(rep, true)
    }

    fn new_graph(&self, session: Session) -> Resource<GraphResource> {
        let rep = self.alloc_rep();
        self.inner.lock().unwrap().graphs.insert(
            rep,
            GraphEntry {
                session: Arc::new(Mutex::new(Some(session))),
            },
        );
        Resource::<GraphResource>::from_raw(rep, true)
    }

    fn new_exec_ctx(
        &self,
        session: Arc<Mutex<Option<Session>>>,
    ) -> Resource<GraphExecutionContextResource> {
        let rep = self.alloc_rep();
        self.inner
            .lock()
            .unwrap()
            .exec_ctxs
            .insert(rep, GraphExecutionContextEntry { session });
        Resource::<GraphExecutionContextResource>::from_raw(rep, true)
    }
}

// ── Interface wrappers ──────────────────────────────────────────

struct TensorIface {
    h: Arc<WasiNnHost>,
}

#[host_iface(sync)]
impl TensorIface {
    #[method("[constructor]tensor")]
    fn tensor_new(
        &self,
        _ctx: &mut HostCallContext<'_>,
        dimensions: Vec<u32>,
        ty: TensorType,
        data: Vec<u8>,
    ) -> RuntimeResult<Resource<TensorResource>> {
        Ok(self.h.new_tensor(dimensions, ty, data))
    }

    #[method("[method]tensor.dimensions")]
    fn tensor_dimensions(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<TensorResource>,
    ) -> RuntimeResult<Vec<u32>> {
        let g = self.h.inner.lock().unwrap();
        let Some(entry) = g.tensors.get(&self_.handle()) else {
            return Ok(Vec::new());
        };
        Ok(entry.dimensions.clone())
    }

    #[method("[method]tensor.ty")]
    fn tensor_ty(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<TensorResource>,
    ) -> RuntimeResult<TensorType> {
        let g = self.h.inner.lock().unwrap();
        let Some(entry) = g.tensors.get(&self_.handle()) else {
            return Ok(TensorType::FP32);
        };
        Ok(entry.ty)
    }

    #[method("[method]tensor.data")]
    fn tensor_data(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<TensorResource>,
    ) -> RuntimeResult<Vec<u8>> {
        let g = self.h.inner.lock().unwrap();
        let Some(entry) = g.tensors.get(&self_.handle()) else {
            return Ok(Vec::new());
        };
        Ok(entry.data.clone())
    }

    #[method("[resource-drop]tensor")]
    fn tensor_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<TensorResource>,
    ) -> RuntimeResult<()> {
        self.h.inner.lock().unwrap().tensors.remove(&rep.handle());
        Ok(())
    }
}

struct GraphIface {
    h: Arc<WasiNnHost>,
}

#[host_iface(sync)]
impl GraphIface {
    #[method("load")]
    fn load(
        &self,
        _ctx: &mut HostCallContext<'_>,
        builder: Vec<Vec<u8>>,
        encoding: GraphEncoding,
        _target: ExecutionTarget,
    ) -> RuntimeResult<Result<Resource<GraphResource>, Resource<ErrorResource>>> {
        if encoding != GraphEncoding::Onnx {
            return Ok(Err(self.h.new_error(
                ErrorCode::InvalidEncoding,
                format!("backend {encoding:?} not implemented in this slice (ONNX only)"),
            )));
        }
        let Some(bytes) = builder.into_iter().next() else {
            return Ok(Err(
                self.h.new_error(ErrorCode::InvalidArgument, "empty builder list")
            ));
        };
        match Session::builder().and_then(|b| b.commit_from_memory(&bytes)) {
            Ok(session) => Ok(Ok(self.h.new_graph(session))),
            Err(e) => Ok(Err(self.h.new_error(
                ErrorCode::InvalidEncoding,
                format!("ort session load: {e}"),
            ))),
        }
    }

    #[method("load-by-name")]
    fn load_by_name(
        &self,
        _ctx: &mut HostCallContext<'_>,
        name: String,
    ) -> RuntimeResult<Result<Resource<GraphResource>, Resource<ErrorResource>>> {
        Ok(Err(self.h.new_error(
            ErrorCode::NotFound,
            format!("load-by-name('{name}') — no registry wired in this slice"),
        )))
    }

    #[method("[method]graph.init-execution-context")]
    fn graph_init_execution_context(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<GraphResource>,
    ) -> RuntimeResult<Result<Resource<GraphExecutionContextResource>, Resource<ErrorResource>>>
    {
        let session = {
            let g = self.h.inner.lock().unwrap();
            let Some(entry) = g.graphs.get(&self_.handle()) else {
                return Ok(Err(self.h.new_error(
                    ErrorCode::NotFound,
                    "init-execution-context: unknown graph rep",
                )));
            };
            entry.session.clone()
        };
        Ok(Ok(self.h.new_exec_ctx(session)))
    }

    #[method("[resource-drop]graph")]
    fn graph_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<GraphResource>,
    ) -> RuntimeResult<()> {
        self.h.inner.lock().unwrap().graphs.remove(&rep.handle());
        Ok(())
    }
}

struct InferenceIface {
    h: Arc<WasiNnHost>,
}

#[host_iface(sync)]
impl InferenceIface {
    #[method("[method]graph-execution-context.compute")]
    fn compute(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<GraphExecutionContextResource>,
        inputs: Vec<NamedTensor>,
    ) -> RuntimeResult<Result<Vec<NamedTensor>, Resource<ErrorResource>>> {
        let session_arc = {
            let g = self.h.inner.lock().unwrap();
            let Some(entry) = g.exec_ctxs.get(&self_.handle()) else {
                return Ok(Err(self.h.new_error(
                    ErrorCode::NotFound,
                    "compute: unknown exec-ctx rep",
                )));
            };
            entry.session.clone()
        };
        let mut session_slot = session_arc.lock().unwrap();
        let Some(mut session) = session_slot.take() else {
            return Ok(Err(self.h.new_error(
                ErrorCode::RuntimeError,
                "compute: session temporarily unavailable (concurrent run?)",
            )));
        };

        let mut ort_inputs: Vec<(
            std::borrow::Cow<'static, str>,
            ort::session::SessionInputValue<'static>,
        )> = Vec::with_capacity(inputs.len());
        {
            let g = self.h.inner.lock().unwrap();
            for (name, tensor_res) in &inputs {
                let Some(te) = g.tensors.get(&tensor_res.handle()) else {
                    drop(g);
                    *session_slot = Some(session);
                    return Ok(Err(self.h.new_error(
                        ErrorCode::InvalidArgument,
                        format!(
                            "compute: input tensor rep {} not found",
                            tensor_res.handle()
                        ),
                    )));
                };
                let value = match tensor_entry_to_ort_value(name, te) {
                    Ok(v) => v,
                    Err((code, msg)) => {
                        drop(g);
                        *session_slot = Some(session);
                        return Ok(Err(self.h.new_error(code, msg)));
                    }
                };
                ort_inputs.push((std::borrow::Cow::Owned(name.clone()), value));
            }
        }

        // Run + collect outputs into owned (dims, ty, data) tuples
        // so the SessionOutputs borrow drops before we put the
        // session back and allocate new tensor resources.
        let converted: Result<Vec<(String, Vec<u32>, TensorType, Vec<u8>)>, (ErrorCode, String)> =
            match session.run(ort_inputs) {
                Ok(outputs) => {
                    let mut v: Vec<(String, Vec<u32>, TensorType, Vec<u8>)> =
                        Vec::with_capacity(outputs.len());
                    let mut err: Option<(ErrorCode, String)> = None;
                    for (name, value) in outputs.iter() {
                        match ort_value_to_tensor_entry(name, &value) {
                            Ok((dims, ty, data)) => {
                                v.push((name.to_string(), dims, ty, data));
                            }
                            Err(e) => {
                                err = Some(e);
                                break;
                            }
                        }
                    }
                    match err {
                        Some(e) => Err(e),
                        None => Ok(v),
                    }
                }
                Err(e) => Err((ErrorCode::RuntimeError, format!("ort session run: {e}"))),
            };
        // Put the session back before any resource allocation
        // (new_tensor acquires self.h.inner.lock, which must not
        // overlap with session_slot's lock either).
        *session_slot = Some(session);
        drop(session_slot);

        match converted {
            Ok(entries) => {
                let mut out_vec: Vec<NamedTensor> = Vec::with_capacity(entries.len());
                for (name, dims, ty, data) in entries {
                    let tensor_res = self.h.new_tensor(dims, ty, data);
                    out_vec.push((name, tensor_res));
                }
                Ok(Ok(out_vec))
            }
            Err((code, msg)) => Ok(Err(self.h.new_error(code, msg))),
        }
    }

    #[method("[resource-drop]graph-execution-context")]
    fn exec_ctx_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<GraphExecutionContextResource>,
    ) -> RuntimeResult<()> {
        self.h.inner.lock().unwrap().exec_ctxs.remove(&rep.handle());
        Ok(())
    }
}

struct ErrorsIface {
    h: Arc<WasiNnHost>,
}

#[host_iface(sync)]
impl ErrorsIface {
    #[method("[method]error.code")]
    fn error_code(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ErrorResource>,
    ) -> RuntimeResult<ErrorCode> {
        let g = self.h.inner.lock().unwrap();
        let Some(entry) = g.errors.get(&self_.handle()) else {
            return Ok(ErrorCode::Unknown);
        };
        Ok(entry.code)
    }

    #[method("[method]error.data")]
    fn error_data(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ErrorResource>,
    ) -> RuntimeResult<String> {
        let g = self.h.inner.lock().unwrap();
        let Some(entry) = g.errors.get(&self_.handle()) else {
            return Ok(String::new());
        };
        Ok(entry.message.clone())
    }

    #[method("[resource-drop]error")]
    fn error_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<ErrorResource>,
    ) -> RuntimeResult<()> {
        self.h.inner.lock().unwrap().errors.remove(&rep.handle());
        Ok(())
    }
}

// ── ORT conversion helpers ──────────────────────────────────────

fn tensor_entry_to_ort_value(
    name: &str,
    te: &TensorEntry,
) -> Result<ort::session::SessionInputValue<'static>, (ErrorCode, String)> {
    let dims_i64: Vec<i64> = te.dimensions.iter().map(|&d| d as i64).collect();
    match te.ty {
        TensorType::FP32 => {
            let elem_count = te.data.len() / 4;
            if elem_count * 4 != te.data.len() {
                return Err((
                    ErrorCode::InvalidArgument,
                    format!("tensor '{name}': byte length {} not a multiple of 4", te.data.len()),
                ));
            }
            let mut v = Vec::with_capacity(elem_count);
            for chunk in te.data.chunks_exact(4) {
                v.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
            let tensor = OrtTensor::from_array((dims_i64, v)).map_err(|e| {
                (
                    ErrorCode::InvalidArgument,
                    format!("tensor '{name}': ort from_array: {e}"),
                )
            })?;
            Ok(ort::session::SessionInputValue::from(
                OrtValue::<DynValueTypeMarker>::from(tensor),
            ))
        }
        TensorType::I64 => {
            let elem_count = te.data.len() / 8;
            if elem_count * 8 != te.data.len() {
                return Err((
                    ErrorCode::InvalidArgument,
                    format!("tensor '{name}': byte length {} not a multiple of 8", te.data.len()),
                ));
            }
            let mut v = Vec::with_capacity(elem_count);
            for chunk in te.data.chunks_exact(8) {
                v.push(i64::from_le_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3],
                    chunk[4], chunk[5], chunk[6], chunk[7],
                ]));
            }
            let tensor = OrtTensor::from_array((dims_i64, v)).map_err(|e| {
                (
                    ErrorCode::InvalidArgument,
                    format!("tensor '{name}': ort from_array: {e}"),
                )
            })?;
            Ok(ort::session::SessionInputValue::from(
                OrtValue::<DynValueTypeMarker>::from(tensor),
            ))
        }
        other => Err((
            ErrorCode::UnsupportedOperation,
            format!("tensor '{name}': type {other:?} not wired in this slice"),
        )),
    }
}

fn ort_value_to_tensor_entry(
    name: &str,
    value: &DynValue,
) -> Result<(Vec<u32>, TensorType, Vec<u8>), (ErrorCode, String)> {
    if let Ok(view) = value.try_extract_array::<f32>() {
        let dims: Vec<u32> = view.shape().iter().map(|&d| d as u32).collect();
        let slice = view.as_slice().ok_or_else(|| {
            (
                ErrorCode::RuntimeError,
                format!("output '{name}': non-contiguous view"),
            )
        })?;
        let data: Vec<u8> = slice.iter().flat_map(|&f| f.to_le_bytes()).collect();
        return Ok((dims, TensorType::FP32, data));
    }
    if let Ok(view) = value.try_extract_array::<i64>() {
        let dims: Vec<u32> = view.shape().iter().map(|&d| d as u32).collect();
        let slice = view.as_slice().ok_or_else(|| {
            (
                ErrorCode::RuntimeError,
                format!("output '{name}': non-contiguous view"),
            )
        })?;
        let data: Vec<u8> = slice.iter().flat_map(|&i| i.to_le_bytes()).collect();
        return Ok((dims, TensorType::I64, data));
    }
    Err((
        ErrorCode::UnsupportedOperation,
        format!("output '{name}': dtype not FP32 or I64 (other dtypes deferred)"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_on_registers_four_interfaces() {
        let imports = WasiNnHost::new().install_on(HostImports::new());
        assert!(imports.get(TENSOR_IFACE).is_some(), "tensor iface");
        assert!(imports.get(GRAPH_IFACE).is_some(), "graph iface");
        assert!(imports.get(INFERENCE_IFACE).is_some(), "inference iface");
        assert!(imports.get(ERRORS_IFACE).is_some(), "errors iface");
    }

    #[test]
    fn new_host_starts_with_empty_tables() {
        let h = WasiNnHost::new();
        let g = h.inner.lock().unwrap();
        assert!(g.tensors.is_empty());
        assert!(g.graphs.is_empty());
        assert!(g.exec_ctxs.is_empty());
        assert!(g.errors.is_empty());
        assert_eq!(g.next_rep, 1);
    }

    #[test]
    fn new_error_allocates_fresh_rep_and_stores_payload() {
        let h = WasiNnHost::new();
        let err = h.new_error(ErrorCode::NotFound, "missing");
        assert_eq!(err.handle(), 1);
        let g = h.inner.lock().unwrap();
        let entry = g.errors.get(&1).expect("error stashed");
        assert_eq!(entry.code, ErrorCode::NotFound);
        assert_eq!(entry.message, "missing");
    }

    #[test]
    fn new_tensor_allocates_fresh_rep_and_stores_data() {
        let h = WasiNnHost::new();
        let t = h.new_tensor(vec![1, 3, 224, 224], TensorType::FP32, vec![0u8; 12]);
        assert_eq!(t.handle(), 1);
        let g = h.inner.lock().unwrap();
        let entry = g.tensors.get(&1).expect("tensor stashed");
        assert_eq!(entry.dimensions, vec![1, 3, 224, 224]);
        assert_eq!(entry.ty, TensorType::FP32);
        assert_eq!(entry.data.len(), 12);
    }

    #[test]
    fn resource_handles_do_not_collide_across_tables() {
        let h = WasiNnHost::new();
        let e = h.new_error(ErrorCode::Unknown, "e");
        let t = h.new_tensor(vec![1], TensorType::U8, vec![1]);
        assert_ne!(
            e.handle(),
            t.handle(),
            "rep counter must be shared so tensor/error handles don't collide"
        );
    }
}
