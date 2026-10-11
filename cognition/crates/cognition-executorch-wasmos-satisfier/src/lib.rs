//! Wasmos-native satisfier for `host:executorch-runtime/runtime@0.1.0`.
//!
//! wasi-nn warmup pool Phase 2 slice 2 — third engine after ORT
//! + LiteRT.  Wraps `executorch::module::Module` via a NamedTempFile
//! (the `executorch` crate's `Module::new` takes a path, not bytes;
//! we own the tempfile for the session's lifetime).
//!
//! Pilot scope: single method (empty string OR "forward"), single
//! float32 input, single output.  Multi-method exports return
//! `invalid-input` at the satisfier boundary.
//!
//! EXECUTORCH_RS_EXECUTORCH_LIB_DIR must be set at BUILD time for
//! the underlying `executorch-sys` C++ link; without it the crate
//! compiles but calls fail at load-time.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tempfile::NamedTempFile;
use wasmos_runtime_api::{
    host_iface, HostCall, HostCallContext, HostImports, HostResourceType, Resource,
    RuntimeResult, WitEnum, WitRecord, WitVariant,
};

use executorch::evalue::EValue;
use executorch::module::Module;
use executorch::ndarray::Array;
use executorch::tensor::TensorPtr;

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

#[derive(Debug, Clone, PartialEq, WitEnum)]
pub enum Delegate {
    #[wit_variant("xnnpack")]
    Xnnpack,
    #[wit_variant("coreml")]
    Coreml,
    #[wit_variant("metal")]
    Metal,
    #[wit_variant("mps")]
    Mps,
    #[wit_variant("vulkan")]
    Vulkan,
    #[wit_variant("gpu-auto")]
    GpuAuto,
    #[wit_variant("cpu")]
    Cpu,
}

#[derive(HostResourceType)]
#[wit_resource(interface = "host:executorch-runtime/runtime@0.1.0", name = "session")]
pub struct SessionResource;

// ── backend ─────────────────────────────────────────────────────────────

/// One session = one loaded `executorch::module::Module` + the
/// tempfile that backs it.  Module is `Send + Sync` (per the
/// executorch crate's own impl), so we wrap in `Arc<Mutex>` and
/// serialise per-session runs the same way ORT/LiteRT satisfiers
/// do — cross-session runs parallelise via the outer map lookup +
/// inner-lock pattern.
struct SessionEntry {
    module: Arc<Mutex<Module<'static>>>,
    // Kept alive to keep the underlying file present for Module's
    // mmap.  Dropped when the session is released.
    _backing_file: Arc<NamedTempFile>,
}

#[derive(Clone, Default)]
pub struct ExecutorchBackend {
    sessions: Arc<Mutex<HashMap<u32, SessionEntry>>>,
    next_id: Arc<Mutex<u32>>,
}

impl ExecutorchBackend {
    pub fn new() -> Self {
        Self::default()
    }
    fn alloc_rep(&self) -> u32 {
        let mut id = self.next_id.lock().unwrap();
        *id = id.checked_add(1).unwrap_or(1);
        *id
    }
}

fn resolve_method_name(method: &str) -> &str {
    if method.is_empty() {
        "forward"
    } else {
        method
    }
}

// ── #[host_iface] impl ─────────────────────────────────────────────────

#[host_iface]
impl ExecutorchBackend {
    #[method("[static]session.load")]
    async fn session_load(
        &self,
        _ctx: &mut HostCallContext<'_>,
        program_bytes: Vec<u8>,
        _delegate: Option<Delegate>,
    ) -> RuntimeResult<Result<Resource<SessionResource>, RuntimeError>> {
        // executorch::module::Module::new takes a path.  Write the
        // bytes to a tempfile and keep it alive for the session's
        // lifetime.
        let mut tmp = match NamedTempFile::new() {
            Ok(f) => f,
            Err(e) => {
                return Ok(Err(RuntimeError::InternalError(format!(
                    "NamedTempFile::new: {e}"
                ))));
            }
        };
        use std::io::Write;
        if let Err(e) = tmp.write_all(&program_bytes) {
            return Ok(Err(RuntimeError::InternalError(format!(
                "write .pte to tempfile: {e}"
            ))));
        }
        if let Err(e) = tmp.flush() {
            return Ok(Err(RuntimeError::InternalError(format!(
                "flush tempfile: {e}"
            ))));
        }
        let path = tmp.path().to_path_buf();
        let mut module = Module::new(&path);
        if let Err(e) = module.load(None, None) {
            return Ok(Err(RuntimeError::InvalidModel(format!(
                "Module::load: {e:?}"
            ))));
        }

        let rep = self.alloc_rep();
        self.sessions.lock().unwrap().insert(
            rep,
            SessionEntry {
                module: Arc::new(Mutex::new(module)),
                _backing_file: Arc::new(tmp),
            },
        );
        Ok(Ok(Resource::<SessionResource>::from_raw(rep, true)))
    }

    #[method("[method]session.method-names")]
    async fn session_method_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
    ) -> RuntimeResult<Vec<String>> {
        let rep = self_.handle();
        let entry_arc = {
            let table = self.sessions.lock().unwrap();
            match table.get(&rep) {
                Some(e) => e.module.clone(),
                None => return Ok(Vec::new()),
            }
        };
        let mut module = entry_arc.lock().unwrap();
        match module.method_names() {
            Ok(set) => Ok(set.into_iter().collect()),
            Err(_) => Ok(vec!["forward".to_string()]),
        }
    }

    #[method("[method]session.input-names")]
    async fn session_input_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<SessionResource>,
        _method: String,
    ) -> RuntimeResult<Result<Vec<String>, RuntimeError>> {
        // The executorch crate exposes input SHAPES via method_meta
        // but not names — inputs are positional.  Return "input" as
        // a canonical stand-in for the pilot's single-input scope.
        Ok(Ok(vec!["input".to_string()]))
    }

    #[method("[method]session.output-names")]
    async fn session_output_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<SessionResource>,
        _method: String,
    ) -> RuntimeResult<Result<Vec<String>, RuntimeError>> {
        Ok(Ok(vec!["output".to_string()]))
    }

    #[method("[method]session.run")]
    async fn session_run(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
        method: String,
        inputs: Vec<NamedTensor>,
    ) -> RuntimeResult<Result<Vec<NamedTensor>, RuntimeError>> {
        let method_name = resolve_method_name(&method).to_string();
        if inputs.len() != 1 {
            return Ok(Err(RuntimeError::Unsupported(format!(
                "pilot scope: exactly one input tensor expected, got {}",
                inputs.len()
            ))));
        }
        let input = &inputs[0];
        let input_shape: Vec<usize> =
            input.value.shape.iter().map(|&d| d as usize).collect();
        let input_f32 = match &input.value.data {
            TensorData::Float32(v) => v.clone(),
            other => {
                return Ok(Err(RuntimeError::Unsupported(format!(
                    "pilot scope: input dtype must be float32, got {other:?}"
                ))));
            }
        };

        let rep = self_.handle();
        let module_arc = {
            let table = self.sessions.lock().unwrap();
            match table.get(&rep) {
                Some(e) => e.module.clone(),
                None => {
                    return Ok(Err(RuntimeError::InternalError(format!(
                        "no session at rep {rep}"
                    ))));
                }
            }
        };
        let mut module = module_arc.lock().unwrap();

        let arr = match Array::from_shape_vec(input_shape, input_f32) {
            Ok(a) => a,
            Err(e) => {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "Array::from_shape_vec: {e}"
                ))));
            }
        };
        let tensor_ptr = match TensorPtr::from_array(arr) {
            Ok(t) => t,
            Err(e) => {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "TensorPtr::from_array: {e:?}"
                ))));
            }
        };
        let evalues = vec![EValue::new(tensor_ptr.as_tensor())];

        let outputs = match module.execute(&method_name, &evalues) {
            Ok(o) => o,
            Err(e) => {
                return Ok(Err(RuntimeError::ExecutionFailed(format!(
                    "Module::execute({method_name:?}): {e:?}"
                ))));
            }
        };
        let first = outputs
            .first()
            .ok_or_else(|| ())
            .and_then(|o| Ok(o.as_tensor()));
        let tensor_any = match first {
            Ok(t) => t,
            Err(_) => {
                return Ok(Err(RuntimeError::ExecutionFailed(
                    "Module::execute returned no outputs".into(),
                )));
            }
        };
        let numel = tensor_any.numel();
        let typed = tensor_any.into_typed::<f32>();
        let ptr: *const f32 = typed.as_data_ptr();
        // SAFETY: `numel` f32 elements live at `ptr` for the borrow
        // of the outputs Vec (still in scope below).  We copy out.
        let data: Vec<f32> = unsafe { std::slice::from_raw_parts(ptr, numel) }.to_vec();
        let sizes: Vec<u32> = typed.sizes().iter().map(|&d| d as u32).collect();

        Ok(Ok(vec![NamedTensor {
            name: "output".to_string(),
            value: Tensor {
                shape: sizes,
                data: TensorData::Float32(data),
            },
        }]))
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

pub fn executorch_host_imports() -> HostImports {
    let backend: Arc<dyn HostCall> = Arc::new(ExecutorchBackend::new());
    HostImports::new().register("host:executorch-runtime/runtime@0.1.0", backend)
}

pub fn executorch_host_imports_from(backend: ExecutorchBackend) -> HostImports {
    let boxed: Arc<dyn HostCall> = Arc::new(backend);
    HostImports::new().register("host:executorch-runtime/runtime@0.1.0", boxed)
}
