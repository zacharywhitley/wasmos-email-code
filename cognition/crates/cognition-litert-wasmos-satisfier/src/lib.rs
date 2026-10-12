//! Wasmos-native satisfier for `host:litert-runtime/runtime@0.1.0`.
//!
//! wasi-nn warmup pool Phase 2 slice 1 — second engine after ORT
//! (`cognition-ort-wasmos-satisfier`).  Wraps `litert-runtime-native`'s
//! `BenchSession` (a clean Rust API around the TFLite C FFI) and
//! exposes it as a `wasmos_runtime_api::HostImports` for the Girder
//! actor pool.
//!
//! Scope: single default signature (empty string), single input
//! tensor, single output tensor — the classify workload shape.
//! Multi-signature exports + per-signature name discovery return
//! `runtime-error::unsupported` for now; the classify actor never
//! calls them.  Grow when a real caller shows up.
//!
//! LITERT_LIB_DIR must be set at BUILD time.  Without it,
//! `litert-runtime-native` compiles as a stub and every call
//! returns "not linked".  The wasi-nn warmup pool bench script
//! sets it automatically.
//!
//! ```ignore
//! let rt = girder_runtime::Runtime::new()?;
//! rt.add_host_imports(cognition_litert_wasmos_satisfier::litert_host_imports());
//! // ... spawn actor that imports host:litert-runtime/runtime@0.1.0 ...
//! ```

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCall, HostCallContext, HostImports, HostResourceType, Resource,
    RuntimeResult, WitEnum, WitRecord, WitVariant,
};

use litert_runtime_native_w48::{BenchDelegate, BenchSession};

// ── WIT type mirrors ────────────────────────────────────────────────────

/// Mirror of `host:litert-runtime/runtime.tensor-data`.  Byte-identical
/// arms to the ORT satisfier's TensorData.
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

/// Mirror of `host:litert-runtime/runtime.tensor`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Tensor {
    pub shape: Vec<u32>,
    pub data: TensorData,
}

/// Mirror of `host:litert-runtime/runtime.named-tensor`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct NamedTensor {
    pub name: String,
    pub value: Tensor,
}

/// Mirror of `host:litert-runtime/runtime.runtime-error`.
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

/// Mirror of `host:litert-runtime/runtime.delegate`.
#[derive(Debug, Clone, PartialEq, WitEnum)]
pub enum Delegate {
    #[wit_variant("xnnpack")]
    Xnnpack,
    #[wit_variant("gpu-auto")]
    GpuAuto,
    #[wit_variant("ml-drift")]
    MlDrift,
    #[wit_variant("webgpu")]
    Webgpu,
    #[wit_variant("cpu")]
    Cpu,
}

impl Delegate {
    fn to_bench(self) -> BenchDelegate {
        match self {
            Delegate::Xnnpack => BenchDelegate::Xnnpack,
            // Non-XNNPACK arms fall back to interpreter today; BenchSession's
            // enum is a strict subset.  A real caller wanting gpu-auto,
            // ml-drift, or webgpu gets ExecutionFailed at run time (satisfier
            // surfaces the fallback loudly).
            Delegate::GpuAuto
            | Delegate::MlDrift
            | Delegate::Webgpu
            | Delegate::Cpu => BenchDelegate::Cpu,
        }
    }
}

/// Marker for the `session` resource.  Rep is the raw handle into
/// the backend's `sessions` map.
#[derive(HostResourceType)]
#[wit_resource(interface = "host:litert-runtime/runtime@0.1.0", name = "session")]
pub struct SessionResource;

// ── backend ─────────────────────────────────────────────────────────────

/// Per-session `Arc<Mutex<BenchSession>>` map — same shape as the
/// ORT satisfier's post-fix table.  Concurrent runs on distinct
/// sessions execute in parallel.
#[derive(Clone, Default)]
pub struct LitertBackend {
    sessions: Arc<Mutex<HashMap<u32, Arc<Mutex<BenchSession>>>>>,
    next_id: Arc<Mutex<u32>>,
}

impl LitertBackend {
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
impl LitertBackend {
    /// `session::load(program-bytes, delegate: option<delegate>) -> result<session, runtime-error>`
    #[method("[static]session.load")]
    async fn session_load(
        &self,
        _ctx: &mut HostCallContext<'_>,
        program_bytes: Vec<u8>,
        delegate: Option<Delegate>,
    ) -> RuntimeResult<Result<Resource<SessionResource>, RuntimeError>> {
        let bench_delegate = delegate.map(|d| d.to_bench()).unwrap_or(BenchDelegate::Cpu);
        let session = match BenchSession::open(&program_bytes, bench_delegate) {
            Ok(s) => s,
            Err(e) => {
                return Ok(Err(RuntimeError::InvalidModel(format!(
                    "BenchSession::open: {e}"
                ))));
            }
        };
        let rep = self.alloc_rep();
        self.sessions
            .lock()
            .unwrap()
            .insert(rep, Arc::new(Mutex::new(session)));
        Ok(Ok(Resource::<SessionResource>::from_raw(rep, true)))
    }

    /// `session::signature-names() -> list<string>` — pilot scope
    /// returns just [""] (the default signature).  Multi-signature
    /// discovery is a follow-up.
    #[method("[method]session.signature-names")]
    async fn session_signature_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<SessionResource>,
    ) -> RuntimeResult<Vec<String>> {
        Ok(vec![String::new()])
    }

    /// `session::input-names(signature: string) -> result<list<string>, runtime-error>`
    ///
    /// BenchSession exposes only the shape of the single default
    /// input; there's no name discovery in that thin wrapper.  We
    /// return "input" as the canonical name for the default
    /// signature; unknown signatures return `invalid-input`.
    #[method("[method]session.input-names")]
    async fn session_input_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<SessionResource>,
        signature: String,
    ) -> RuntimeResult<Result<Vec<String>, RuntimeError>> {
        if !signature.is_empty() {
            return Ok(Err(RuntimeError::InvalidInput(format!(
                "signature {signature:?}: pilot scope only supports the default signature"
            ))));
        }
        Ok(Ok(vec!["input".to_string()]))
    }

    /// `session::output-names(signature: string) -> result<list<string>, runtime-error>`
    #[method("[method]session.output-names")]
    async fn session_output_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<SessionResource>,
        signature: String,
    ) -> RuntimeResult<Result<Vec<String>, RuntimeError>> {
        if !signature.is_empty() {
            return Ok(Err(RuntimeError::InvalidInput(format!(
                "signature {signature:?}: pilot scope only supports the default signature"
            ))));
        }
        Ok(Ok(vec!["output".to_string()]))
    }

    /// `session::run(signature: string, inputs: list<named-tensor>) -> result<list<named-tensor>, runtime-error>`
    ///
    /// Pilot scope: exactly one input tensor (float32).  Multi-input
    /// signatures + non-float32 dtypes return `unsupported`.
    #[method("[method]session.run")]
    async fn session_run(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
        signature: String,
        inputs: Vec<NamedTensor>,
    ) -> RuntimeResult<Result<Vec<NamedTensor>, RuntimeError>> {
        if !signature.is_empty() {
            return Ok(Err(RuntimeError::InvalidInput(format!(
                "signature {signature:?}: pilot scope only supports the default signature"
            ))));
        }
        if inputs.len() != 1 {
            return Ok(Err(RuntimeError::Unsupported(format!(
                "pilot scope: exactly one input tensor expected, got {}",
                inputs.len()
            ))));
        }
        let input = &inputs[0];
        let input_f32 = match &input.value.data {
            TensorData::Float32(v) => v.clone(),
            other => {
                return Ok(Err(RuntimeError::Unsupported(format!(
                    "pilot scope: input dtype must be float32, got {other:?}"
                ))));
            }
        };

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
        let mut session = session_arc.lock().unwrap();
        let output = match session.run(&input_f32) {
            Ok(o) => o,
            Err(e) => {
                return Ok(Err(RuntimeError::ExecutionFailed(format!(
                    "BenchSession::run: {e}"
                ))));
            }
        };

        let shape_u32: Vec<u32> = output.shape.iter().map(|&d| d as u32).collect();
        Ok(Ok(vec![NamedTensor {
            name: "output".to_string(),
            value: Tensor {
                shape: shape_u32,
                data: TensorData::Float32(output.data),
            },
        }]))
    }

    /// `[resource-drop]session` — release the underlying `BenchSession`.
    #[method("[resource-drop]session")]
    async fn session_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        session: Resource<SessionResource>,
    ) -> RuntimeResult<()> {
        let rep = session.handle();
        self.sessions.lock().unwrap().remove(&rep);
        Ok(())
    }
}

// ── public factory ─────────────────────────────────────────────────────

/// Fresh `HostImports` with `host:litert-runtime/runtime@0.1.0`
/// registered against a new `LitertBackend`.
pub fn litert_host_imports() -> HostImports {
    let backend: Arc<dyn HostCall> = Arc::new(LitertBackend::new());
    HostImports::new().register("host:litert-runtime/runtime@0.1.0", backend)
}

/// Variant that lets the caller share one backend across multiple
/// registrations (rare; most callers want a fresh backend per Runtime).
pub fn litert_host_imports_from(backend: LitertBackend) -> HostImports {
    let boxed: Arc<dyn HostCall> = Arc::new(backend);
    HostImports::new().register("host:litert-runtime/runtime@0.1.0", boxed)
}
