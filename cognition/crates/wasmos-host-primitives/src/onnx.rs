//! Abstraction-side satisfier for `host:onnx-runtime/runtime@0.1.0`.
//!
//! Sibling to [`crate::tvm`]. Same underlying `ort::Session` calls,
//! same tensor conversion (float32 / int64 supported; other WIT
//! element types return `unsupported`), same failure taxonomy —
//! just installed via `wasmos_runtime_api::HostImports::register_sync`
//! instead of wasmtime's `Linker::instance()`.
//!
//! ## Wire shape
//!
//! Mirror types [`TensorData`], [`Tensor`], [`NamedTensor`], and
//! [`OrtRuntimeError`] carry `#[derive(WitVariant / WitRecord)]`
//! derives so the abstraction dispatch can lift/lower them. Field
//! names use Rust snake_case; the derives auto-kebab at wire time
//! (e.g. `float32` variant case, `named-tensor` record type name).
//!
//! ## Resource lifecycle
//!
//! `[static]session.load(bytes)` allocates a fresh rep, stashes the
//! `ort::Session` in a per-instance side table, hands the guest a
//! [`Resource<OrtSessionResource>`]. Guest calls
//! `[method]session.{input-names, output-names, run}` route through
//! `Resource::handle()` → rep → side-table lookup. `[resource-drop]
//! session` removes the entry and drops the `ort::Session`, which
//! releases the C++ ONNX Runtime session.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Mutex;

use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, DynValueTypeMarker, Tensor as OrtTensor, Value as OrtValue};
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitEnum, WitRecord, WitVariant,
};

/// Canonical interface name the guest imports and this handler
/// registers under. Matches ADR-0004 Layer-1 versioning.
pub const INTERFACE_NAME: &str = "host:onnx-runtime/runtime@0.1.0";

// ── WIT mirror types ────────────────────────────────────────────────

/// Mirror of the WIT `host:onnx-runtime/runtime.tensor-data` variant.
/// Six element-type arms matching the wire; the impl only handles
/// `float32` + `int64` today (mirroring the wasmtime path — the
/// remaining four return `unsupported`).
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TensorData {
    Float32(Vec<f32>),
    /// WIT: `float16(list<u16>)` — bit-repr; no native f16.
    Float16(Vec<u16>),
    Int32(Vec<i32>),
    Int64(Vec<i64>),
    Uint8(Vec<u8>),
    Int8(Vec<i8>),
}

/// Mirror of the WIT `host:onnx-runtime/runtime.tensor` record.
/// `shape` is batch-major little-endian (matches ONNX + NumPy);
/// scalar tensors have `shape: []` and a one-element `data` list.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Tensor {
    pub shape: Vec<u32>,
    pub data: TensorData,
}

/// Mirror of the WIT `host:onnx-runtime/runtime.named-tensor` record.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct NamedTensor {
    pub name: String,
    pub value: Tensor,
}

/// Mirror of the WIT `host:onnx-runtime/runtime.dim` variant.
/// One entry in `TensorSchema.shape`: either a fixed dim or a
/// symbolic/dynamic dim.  See canonical WIT for semantics.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum Dim {
    Fixed(u32),
    Symbolic,
}

/// Mirror of the WIT `host:onnx-runtime/runtime.element-type`
/// enum.  Same variants as `TensorData` (in the same order)
/// minus payload — describes dtype without allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum ElementType {
    Float32,
    Float16,
    Int32,
    Int64,
    Uint8,
    Int8,
}

/// Mirror of the WIT `host:onnx-runtime/runtime.tensor-schema`
/// record.  Declared shape + dtype for one graph input or
/// output.  See canonical WIT for the "guests adapt to model
/// shape" use case.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct TensorSchema {
    pub name: String,
    pub dtype: ElementType,
    pub shape: Vec<Dim>,
}

/// Mirror of the WIT `host:onnx-runtime/runtime.runtime-error`
/// variant. Same five arms as the wasmtime-bindgen path — kept as
/// a parallel type because bindgen-generated types can't carry
/// `#[derive(WitVariant)]`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum OrtRuntimeError {
    InvalidModel(String),
    InvalidInput(String),
    ExecutionFailed(String),
    Unsupported(String),
    InternalError(String),
}

/// Mirror of the WIT `host:onnx-runtime/runtime.execution-provider`
/// enum.  Same variants + same order as the -w48 sibling; consumers
/// call `session::load-with-options` with a list of these to select
/// the ORT SessionBuilder's EP stack.  See spec §2 for what each
/// value means at the host level; per-EP knobs go through
/// `SessionOptions::ep_options_json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum ExecutionProvider {
    Cpu,
    CoreMl,
    WebGpu,
    Directml,
    Cuda,
    TensorRt,
}

/// Mirror of the WIT `host:onnx-runtime/runtime.session-options`
/// record.  Passed to `session::load-with-options`.  `ep_options_json`
/// carries the JSON knobs schema documented in
/// `docs/spec/host-onnx-runtime-execution-providers.md` §2.2 (bucket
/// cache mode, preferred-layout, graph-capture, CoreML compute-units,
/// ...).
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct SessionOptions {
    pub execution_providers: Vec<ExecutionProvider>,
    pub ep_options_json: String,
}

/// `HostResourceType` marker for the WIT `session` resource.
/// Consumers accept `Resource<OrtSessionResource>` in handler
/// signatures; the `#[host_iface]` classifier routes it through
/// the `HostCallContext` typed-resource helpers.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "host:onnx-runtime/runtime", name = "session")]
pub struct OrtSessionResource;

// ── Tensor conversion ─────────────────────────────────────────────

/// Mirror `Tensor` → `ort::SessionInputValue`. Only float32 + int64
/// are wired today — matching the wasmtime path's coverage. Other
/// element types return `Unsupported` on the WIT error side.
fn wit_to_ort_value(name: &str, tensor: Tensor) -> Result<SessionInputValue<'static>, OrtRuntimeError> {
    let shape_i64: Vec<i64> = tensor.shape.iter().map(|&d| d as i64).collect();
    match tensor.data {
        TensorData::Float32(v) => {
            let t = OrtTensor::from_array((shape_i64, v)).map_err(|e| {
                OrtRuntimeError::InvalidInput(format!(
                    "input '{name}': float32 tensor construction failed: {e}"
                ))
            })?;
            Ok(SessionInputValue::from(DynValue::from(t)))
        }
        TensorData::Int64(v) => {
            let t = OrtTensor::from_array((shape_i64, v)).map_err(|e| {
                OrtRuntimeError::InvalidInput(format!(
                    "input '{name}': int64 tensor construction failed: {e}"
                ))
            })?;
            Ok(SessionInputValue::from(DynValue::from(t)))
        }
        TensorData::Float16(_)
        | TensorData::Int32(_)
        | TensorData::Uint8(_)
        | TensorData::Int8(_) => Err(OrtRuntimeError::Unsupported(format!(
            "input '{name}': element type not implemented in the host-onnx-runtime provider"
        ))),
    }
}

/// Extract a `TensorSchema` from one ORT `Input` / `Output`
/// entry.  Returns `None` for non-tensor inputs (sequences,
/// maps, sparse tensors) and for tensor dtypes outside the
/// six-variant WIT `element-type` enum.  Mirrors the sibling
/// helper in `wasmos-host-primitives-w48/src/onnx.rs` — same
/// mapping, translated to the crate-local mirror types the
/// abstraction path uses.
///
/// Shape: ORT reports `-1` for dynamic / symbolic dims.  Map
/// those (and anything past `u32::MAX`) to `Dim::Symbolic`;
/// everything else to `Dim::Fixed(u32)`.
fn extract_schema(
    name: &str,
    value_type: &ort::value::ValueType,
) -> Option<TensorSchema> {
    use ort::value::ValueType;
    let (ty, shape) = match value_type {
        ValueType::Tensor { ty, shape, .. } => (*ty, shape.clone()),
        _ => return None,
    };
    let dtype = match ty {
        ort::tensor::TensorElementType::Float32 => ElementType::Float32,
        ort::tensor::TensorElementType::Float16 => ElementType::Float16,
        ort::tensor::TensorElementType::Int32 => ElementType::Int32,
        ort::tensor::TensorElementType::Int64 => ElementType::Int64,
        ort::tensor::TensorElementType::Uint8 => ElementType::Uint8,
        ort::tensor::TensorElementType::Int8 => ElementType::Int8,
        _ => return None,
    };
    let shape = shape
        .iter()
        .map(|&d| {
            if d < 0 || d > u32::MAX as i64 {
                Dim::Symbolic
            } else {
                Dim::Fixed(d as u32)
            }
        })
        .collect();
    Some(TensorSchema {
        name: name.to_string(),
        dtype,
        shape,
    })
}

/// `ort::Value` → mirror `Tensor`. Coverage matches
/// [`wit_to_ort_value`]: float32 + int64.
fn ort_value_to_wit(
    name: &str,
    value: &OrtValue<DynValueTypeMarker>,
) -> Result<Tensor, OrtRuntimeError> {
    if let Ok((shape, data)) = value.try_extract_tensor::<f32>() {
        return Ok(Tensor {
            shape: shape.iter().map(|&d| d as u32).collect(),
            data: TensorData::Float32(data.to_vec()),
        });
    }
    if let Ok((shape, data)) = value.try_extract_tensor::<i64>() {
        return Ok(Tensor {
            shape: shape.iter().map(|&d| d as u32).collect(),
            data: TensorData::Int64(data.to_vec()),
        });
    }
    Err(OrtRuntimeError::Unsupported(format!(
        "output '{name}': element type not implemented in the host-onnx-runtime provider"
    )))
}

// ── Session side-table state ──────────────────────────────────────

/// Per-rep session state. The `Session` is `Option<>` so `run` can
/// `.take()` it out (ort's `Session::run` needs `&mut self`), do the
/// call, then put it back — matching the wasmtime-path pattern.
struct OrtSessionState {
    session: Option<Session>,
}

struct HostOrtRuntimeInner {
    /// Monotonic rep allocator (starts at 1).
    next_rep: u32,
    sessions: HashMap<u32, OrtSessionState>,
}

// ── Handler ──────────────────────────────────────────────────────

/// Abstraction-side ORT satisfier. Owns the per-instance side table
/// (`Mutex<HashMap<u32, OrtSessionState>>`). `Send + Sync` because
/// [`wasmos_runtime_api::SyncHostCall`] requires it; the `Mutex`
/// scopes lock coverage tightly so parallel `input-names` /
/// `output-names` on unrelated sessions never contend.
///
/// Construct with [`Self::new`] (or `Default::default()`), then
/// register via [`Self::install_on`] in the standard chained-imports
/// style ducklink + girder use.
///
/// Consumer example (mirrors what a cognition `-wasmos-linked` crate
/// does after the ADR-0029 port lands):
///
/// ```ignore
/// use wasmos_host_primitives::onnx::HostOrtRuntime;
/// use wasmos_runtime_api::HostImports;
///
/// let imports = HostOrtRuntime::new().install_on(HostImports::new());
/// // then attach `imports` to the ExecutionContext at instantiate time
/// ```
pub struct HostOrtRuntime {
    inner: Mutex<HostOrtRuntimeInner>,
}

// ── EP-options JSON parsing ────────────────────────────────────
// Ported 2026-09-26 from the wasmtime-tied `-w48` sibling to
// unlock per-EP knobs (bucket cache mode, preferred-layout,
// graph-capture, ...) on the abstracted path.  Same JSON schema
// as the design doc §2.2 spec: top-level object keyed by EP name
// (`core-ml`, `web-gpu`); each section is a small options object.
// Empty/malformed → defaults (forward-compat over strict-parse).

/// Parse the caller-supplied JSON blob into an options object, or
/// `None` when the string is empty or fails to parse.
fn parse_ep_options_json(s: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    if s.trim().is_empty() {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(s)
        .ok()
        .and_then(|v| v.as_object().cloned())
}

fn ep_section<'a>(
    opts: Option<&'a serde_json::Map<String, serde_json::Value>>,
    key: &str,
) -> Option<&'a serde_json::Map<String, serde_json::Value>> {
    opts.and_then(|m| m.get(key)).and_then(|v| v.as_object())
}

fn ep_str<'a>(sec: &'a serde_json::Map<String, serde_json::Value>, key: &str) -> Option<&'a str> {
    sec.get(key).and_then(|v| v.as_str())
}

fn ep_bool(sec: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<bool> {
    sec.get(key).and_then(|v| v.as_bool())
}

/// Build the CoreML EP with any recognized knobs applied.
/// Unrecognized values or absent keys leave ort defaults.
#[cfg(target_os = "macos")]
fn build_coreml_ep(
    opts: Option<&serde_json::Map<String, serde_json::Value>>,
) -> ort::execution_providers::ExecutionProviderDispatch {
    use ort::execution_providers::coreml::{
        CoreMLComputeUnits, CoreMLExecutionProvider, CoreMLModelFormat,
    };
    let mut ep = CoreMLExecutionProvider::default();
    let sec = ep_section(opts, "core-ml");
    if let Some(sec) = sec {
        if let Some(cu) = ep_str(sec, "compute-units") {
            let units = match cu.to_ascii_lowercase().replace('_', "-").as_str() {
                "cpu-only" => Some(CoreMLComputeUnits::CPUOnly),
                "cpu-and-gpu" => Some(CoreMLComputeUnits::CPUAndGPU),
                "cpu-and-ne" | "cpu-and-neural-engine" => {
                    Some(CoreMLComputeUnits::CPUAndNeuralEngine)
                }
                "all" => Some(CoreMLComputeUnits::All),
                _ => None,
            };
            if let Some(u) = units {
                ep = ep.with_compute_units(u);
            }
        }
        if let Some(mf) = ep_str(sec, "model-format") {
            let fmt = match mf.to_ascii_lowercase().replace('_', "-").as_str() {
                "neural-network" => Some(CoreMLModelFormat::NeuralNetwork),
                "ml-program" => Some(CoreMLModelFormat::MLProgram),
                _ => None,
            };
            if let Some(f) = fmt {
                ep = ep.with_model_format(f);
            }
        }
        if let Some(b) = ep_bool(sec, "require-static-input-shapes") {
            ep = ep.with_static_input_shapes(b);
        }
        if let Some(b) = ep_bool(sec, "enable-on-subgraph") {
            ep = ep.with_subgraphs(b);
        }
    }
    ep.build()
}

/// Build the WebGPU EP with any recognized knobs applied.  Slice
/// C.1 subset: cache-mode + validation-mode + preferred-layout +
/// graph-capture.
#[cfg(any(feature = "webgpu", feature = "webgpu-macos"))]
fn build_webgpu_ep(
    opts: Option<&serde_json::Map<String, serde_json::Value>>,
) -> ort::execution_providers::ExecutionProviderDispatch {
    use ort::execution_providers::webgpu::{
        WebGPUBufferCacheMode, WebGPUExecutionProvider, WebGPUPreferredLayout, WebGPUValidationMode,
    };
    let mut ep = WebGPUExecutionProvider::default();
    let sec = ep_section(opts, "web-gpu");
    if let Some(sec) = sec {
        if let Some(layout) = ep_str(sec, "preferred-layout") {
            let layout = match layout.to_ascii_uppercase().as_str() {
                "NCHW" => Some(WebGPUPreferredLayout::NCHW),
                "NHWC" => Some(WebGPUPreferredLayout::NHWC),
                _ => None,
            };
            if let Some(l) = layout {
                ep = ep.with_preferred_layout(l);
            }
        }
        if let Some(mode) = ep_str(sec, "validation-mode") {
            let m = match mode.to_ascii_lowercase().replace('_', "-").as_str() {
                "disabled" => Some(WebGPUValidationMode::Disabled),
                "wgpu-only" => Some(WebGPUValidationMode::WgpuOnly),
                "basic" => Some(WebGPUValidationMode::Basic),
                "full" => Some(WebGPUValidationMode::Full),
                _ => None,
            };
            if let Some(m) = m {
                ep = ep.with_validation_mode(m);
            }
        }
        let cache = |v: &str| match v.to_ascii_lowercase().replace('_', "-").as_str() {
            "disabled" => Some(WebGPUBufferCacheMode::Disabled),
            "lazy-release" => Some(WebGPUBufferCacheMode::LazyRelease),
            "simple" => Some(WebGPUBufferCacheMode::Simple),
            "bucket" => Some(WebGPUBufferCacheMode::Bucket),
            _ => None,
        };
        if let Some(m) = ep_str(sec, "storage-buffer-cache-mode").and_then(cache) {
            ep = ep.with_storage_buffer_cache_mode(m);
        }
        if let Some(m) = ep_str(sec, "uniform-buffer-cache-mode").and_then(cache) {
            ep = ep.with_uniform_buffer_cache_mode(m);
        }
        if let Some(m) = ep_str(sec, "query-resolve-buffer-cache-mode").and_then(cache) {
            ep = ep.with_query_resolve_buffer_cache_mode(m);
        }
        if let Some(m) = ep_str(sec, "default-buffer-cache-mode").and_then(cache) {
            ep = ep.with_default_buffer_cache_mode(m);
        }
        if let Some(b) = ep_bool(sec, "enable-graph-capture") {
            ep = ep.with_enable_graph_capture(b);
        }
    }
    ep.build()
}

impl HostOrtRuntime {
    /// Construct a fresh handler with an empty session side table.
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HostOrtRuntimeInner {
                next_rep: 1,
                sessions: HashMap::new(),
            }),
        }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    /// Returns the updated `HostImports` for chained registration.
    ///
    /// Slice B.2 macOS WebGPU (2026-09-26 port from
    /// `wasmos-host-primitives-w48`): when the `webgpu-macos` feature
    /// is on and `ORT_DYLIB_PATH` is set, point the load-dynamic ort
    /// at the source-built libonnxruntime.dylib produced by
    /// `scripts/build-ort-webgpu-macos.sh`.  Any other config leaves
    /// the pre-B.2 behavior alone.  `init_from` is idempotent —
    /// subsequent calls after the first are no-ops on the same
    /// process, so multiple `install_on` invocations from different
    /// callers don't step on each other.
    pub fn install_on(self, imports: HostImports) -> HostImports {
        #[cfg(all(feature = "webgpu-macos", target_os = "macos"))]
        {
            if let Ok(path) = std::env::var("ORT_DYLIB_PATH") {
                // Failure surfaces at Session::builder time (the ORT
                // symbol lookup will fail) rather than aborting the
                // install here — the guest may not actually need
                // WebGPU on this call.
                let _ = ort::init_from(&path).commit();
                // `ORT_LOG_LEVEL` env-var enables ORT's built-in
                // per-EP log stream (routed to stderr by the ORT C
                // API) for debugging the WebGPU EP's shader-compile
                // and buffer-pool behavior — see spec §7.7 "rare
                // outlier pattern".  Values: verbose | info | warning
                // | error | fatal (case-insensitive).  Unset or
                // unrecognized → ort defaults (Warning).  Set AFTER
                // commit — EnvironmentBuilder doesn't expose
                // with_log_level, only the committed Environment does.
                if let Ok(level) = std::env::var("ORT_LOG_LEVEL") {
                    use ort::logging::LogLevel;
                    let lvl = match level.to_ascii_lowercase().as_str() {
                        "verbose" => Some(LogLevel::Verbose),
                        "info" => Some(LogLevel::Info),
                        "warning" | "warn" => Some(LogLevel::Warning),
                        "error" => Some(LogLevel::Error),
                        "fatal" => Some(LogLevel::Fatal),
                        _ => None,
                    };
                    if let Some(lvl) = lvl {
                        if let Ok(env) = ort::environment::get_environment() {
                            env.set_log_level(lvl);
                        }
                    }
                }
            }
        }
        imports.register_sync(INTERFACE_NAME, self)
    }
}

impl Default for HostOrtRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[host_iface(sync)]
impl HostOrtRuntime {
    /// `[static]session.load(model-bytes: list<u8>) -> result<session,
    /// runtime-error>` — load an ONNX graph from raw bytes; return a
    /// `Resource<OrtSessionResource>` handle on success.
    ///
    /// Blocking; may take seconds for large models. Matches the WIT
    /// `static func` semantics — no `self_` param, allocates a fresh
    /// rep unconditionally.
    #[method("[static]session.load")]
    fn session_load(
        &self,
        _ctx: &mut HostCallContext<'_>,
        model_bytes: Vec<u8>,
    ) -> RuntimeResult<Result<Resource<OrtSessionResource>, OrtRuntimeError>> {
        // `ORT_EP` env-var picks the execution provider stack.
        // Ported 2026-09-26 from the wasmtime-tied
        // `wasmos-host-primitives-w48` sibling so the abstracted
        // ADR-0029 path reaches EP selection at parity.  Recognized
        // values (case-insensitive):
        //
        //   * unset / cpu       → default (session-builder picks CPU)
        //   * xnnpack           → append XNNPACKExecutionProvider
        //   * coreml            → append CoreMLExecutionProvider (macOS)
        //   * webgpu / web-gpu  → append WebGPUExecutionProvider
        //                         (requires `--features webgpu` on
        //                         Linux/Windows/wasm32; on macOS
        //                         requires `--features webgpu-macos`
        //                         + source-built libonnxruntime.dylib
        //                         reachable via `ORT_DYLIB_PATH`)
        //   * others            → default (unknown ep silently CPU)
        //
        // Per-EP JSON knobs (bucket cache mode, preferred-layout,
        // etc.) reach this path via the `INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON`
        // env-var side channel — the abstracted `HostSession` WIT
        // doesn't have a `load-with-options` verb, so env-var read
        // at session-build time is the pragmatic wire.  Same JSON
        // schema as the -w48 sibling and the design doc §2.2 spec.
        let ep_opts = parse_ep_options_json(
            &std::env::var("INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON")
                .unwrap_or_default(),
        );
        let build = || -> ort::error::Result<Session> {
            let mut builder = Session::builder()?;
            if let Ok(ep) = std::env::var("ORT_EP") {
                match ep.to_lowercase().replace('_', "-").as_str() {
                    "xnnpack" => {
                        use ort::execution_providers::xnnpack::XNNPACKExecutionProvider;
                        builder = builder.with_execution_providers([
                            XNNPACKExecutionProvider::default().build(),
                        ])?;
                    }
                    #[cfg(target_os = "macos")]
                    "coreml" | "core-ml" => {
                        builder = builder.with_execution_providers([
                            build_coreml_ep(ep_opts.as_ref()),
                        ])?;
                    }
                    #[cfg(any(feature = "webgpu", feature = "webgpu-macos"))]
                    "webgpu" | "web-gpu" => {
                        builder = builder.with_execution_providers([
                            build_webgpu_ep(ep_opts.as_ref()),
                        ])?;
                    }
                    _ => {}
                }
            }
            builder.commit_from_memory(&model_bytes)
        };
        let session = match build() {
            Ok(s) => s,
            Err(e) => {
                return Ok(Err(OrtRuntimeError::InvalidModel(format!(
                    "ort session load: {e}"
                ))));
            }
        };
        let mut g = self.inner.lock().unwrap();
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.sessions.insert(
            rep,
            OrtSessionState {
                session: Some(session),
            },
        );
        Ok(Ok(Resource::<OrtSessionResource>::from_raw(rep, true)))
    }

    /// `[static]session.load-with-options(model-bytes, options)` —
    /// additive path opened 2026-09-26 PM (parity with the -w48
    /// sibling's `session_load_with_options`).  Wires the caller-
    /// supplied `session-options.execution-providers` list + JSON
    /// knobs to the ORT `SessionBuilder`.
    ///
    /// **Coverage** (this landing):
    ///   * `cpu`      → default builder (no EP registered).
    ///   * `core-ml`  → CoreMLExecutionProvider (macOS-only).
    ///   * `web-gpu`  → WebGPUExecutionProvider (requires
    ///                  `--features webgpu` or `--features
    ///                  webgpu-macos` at build time).
    ///   * others     → returns `Unsupported`.
    ///
    /// `ep_options_json` — parsed as design doc §2.2 top-level object.
    /// Empty / malformed → defaults (matches -w48 behavior).
    ///
    /// Retires the `INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON` env-var
    /// side channel used by `session_load` for callers that migrate
    /// to the typed WIT path; env-var path stays for back-compat.
    #[method("[static]session.load-with-options")]
    fn session_load_with_options(
        &self,
        _ctx: &mut HostCallContext<'_>,
        model_bytes: Vec<u8>,
        options: SessionOptions,
    ) -> RuntimeResult<Result<Resource<OrtSessionResource>, OrtRuntimeError>> {
        let ep_opts = parse_ep_options_json(&options.ep_options_json);
        // Empty list or CPU-only → fast path (same as plain `load`
        // without the env-var read).
        let has_non_cpu = options
            .execution_providers
            .iter()
            .any(|ep| !matches!(ep, ExecutionProvider::Cpu));
        let build = || -> Result<Session, OrtRuntimeError> {
            let builder = Session::builder()
                .map_err(|e| OrtRuntimeError::InvalidModel(format!("session-builder init: {e}")))?;
            let mut builder = builder;
            if has_non_cpu {
                for ep in &options.execution_providers {
                    match ep {
                        ExecutionProvider::Cpu => {}
                        #[cfg(target_os = "macos")]
                        ExecutionProvider::CoreMl => {
                            builder = builder
                                .with_execution_providers([build_coreml_ep(ep_opts.as_ref())])
                                .map_err(|e| {
                                    OrtRuntimeError::InvalidModel(format!(
                                        "with_execution_providers(coreml): {e}"
                                    ))
                                })?;
                        }
                        #[cfg(any(feature = "webgpu", feature = "webgpu-macos"))]
                        ExecutionProvider::WebGpu => {
                            builder = builder
                                .with_execution_providers([build_webgpu_ep(ep_opts.as_ref())])
                                .map_err(|e| {
                                    OrtRuntimeError::InvalidModel(format!(
                                        "with_execution_providers(webgpu): {e}"
                                    ))
                                })?;
                        }
                        other => {
                            return Err(OrtRuntimeError::Unsupported(format!(
                                "execution-provider {other:?} not built into this host"
                            )));
                        }
                    }
                }
            }
            builder
                .commit_from_memory(&model_bytes)
                .map_err(|e| OrtRuntimeError::InvalidModel(format!("ort session load: {e}")))
        };
        let session = match build() {
            Ok(s) => s,
            Err(e) => return Ok(Err(e)),
        };
        let mut g = self.inner.lock().unwrap();
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.sessions.insert(
            rep,
            OrtSessionState {
                session: Some(session),
            },
        );
        Ok(Ok(Resource::<OrtSessionResource>::from_raw(rep, true)))
    }

    /// `[method]session.input-names() -> list<string>` — infallible;
    /// returns the ordered input names the graph declares.
    ///
    /// If the side-table entry is missing (guest holds a stale
    /// handle — shouldn't happen but hedge), returns an empty list
    /// rather than trapping. If the session was momentarily taken
    /// by a concurrent `run`, returns empty for the same reason —
    /// matches the wasmtime path's guard.
    #[method("[method]session.input-names")]
    fn session_input_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<OrtSessionResource>,
    ) -> RuntimeResult<Vec<String>> {
        let g = self.inner.lock().unwrap();
        let Some(state) = g.sessions.get(&self_.handle()) else {
            return Ok(Vec::new());
        };
        let Some(session) = state.session.as_ref() else {
            return Ok(Vec::new());
        };
        Ok(session.inputs.iter().map(|i| i.name.clone()).collect())
    }

    /// `[method]session.output-names() -> list<string>` — sibling of
    /// [`Self::session_input_names`]; same guard shape.
    #[method("[method]session.output-names")]
    fn session_output_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<OrtSessionResource>,
    ) -> RuntimeResult<Vec<String>> {
        let g = self.inner.lock().unwrap();
        let Some(state) = g.sessions.get(&self_.handle()) else {
            return Ok(Vec::new());
        };
        let Some(session) = state.session.as_ref() else {
            return Ok(Vec::new());
        };
        Ok(session.outputs.iter().map(|o| o.name.clone()).collect())
    }

    /// `[method]session.input-schemas() -> list<tensor-schema>`
    /// — extract declared shape + dtype for each input from the
    /// loaded ORT session.  Order matches `input-names`.  Same
    /// stale-handle / concurrent-`run` guards as the names-only
    /// sibling — return empty rather than trap.  Non-tensor
    /// inputs (sequence/map/sparse) and dtypes outside our WIT
    /// enum fall out of the list via `filter_map`; guests treat
    /// a partial-or-empty list as "assume any shape" for the
    /// missing entries.
    #[method("[method]session.input-schemas")]
    fn session_input_schemas(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<OrtSessionResource>,
    ) -> RuntimeResult<Vec<TensorSchema>> {
        let g = self.inner.lock().unwrap();
        let Some(state) = g.sessions.get(&self_.handle()) else {
            return Ok(Vec::new());
        };
        let Some(session) = state.session.as_ref() else {
            return Ok(Vec::new());
        };
        Ok(session
            .inputs
            .iter()
            .filter_map(|i| extract_schema(&i.name, &i.input_type))
            .collect())
    }

    /// `[method]session.output-schemas() -> list<tensor-schema>`
    /// — sibling of `input-schemas`; same guard + extraction shape.
    #[method("[method]session.output-schemas")]
    fn session_output_schemas(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<OrtSessionResource>,
    ) -> RuntimeResult<Vec<TensorSchema>> {
        let g = self.inner.lock().unwrap();
        let Some(state) = g.sessions.get(&self_.handle()) else {
            return Ok(Vec::new());
        };
        let Some(session) = state.session.as_ref() else {
            return Ok(Vec::new());
        };
        Ok(session
            .outputs
            .iter()
            .filter_map(|o| extract_schema(&o.name, &o.output_type))
            .collect())
    }

    /// `[method]session.run(inputs) -> result<list<named-tensor>,
    /// runtime-error>` — run the session with `inputs`; return the
    /// declared outputs.
    ///
    /// Takes `Session` out of the side table via `Option::take()`
    /// while the ort call runs, then puts it back. Concurrent
    /// `input-names` / `output-names` calls on the same rep during
    /// a run get the empty-vec guard above (same as the wasmtime
    /// path — matches the ort C API's non-concurrent session model).
    #[method("[method]session.run")]
    fn session_run(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<OrtSessionResource>,
        inputs: Vec<NamedTensor>,
    ) -> RuntimeResult<Result<Vec<NamedTensor>, OrtRuntimeError>> {
        let rep = self_.handle();

        // Take the session out under a short lock.
        let mut session = {
            let mut g = self.inner.lock().unwrap();
            let state = g.sessions.get_mut(&rep).ok_or_else(|| {
                RuntimeError::msg(format!(
                    "onnx-runtime: run on unknown session rep {rep}"
                ))
            })?;
            match state.session.take() {
                Some(s) => s,
                None => {
                    return Ok(Err(OrtRuntimeError::InternalError(
                        "session inner missing — invariant broken (concurrent run?)".to_string(),
                    )));
                }
            }
        };

        // Helper: put the session back before returning.
        let put_back = |session: Session| {
            let mut g = self.inner.lock().unwrap();
            if let Some(state) = g.sessions.get_mut(&rep) {
                state.session = Some(session);
            }
        };

        // Validate input names against declared inputs.
        let declared: Vec<String> = session.inputs.iter().map(|i| i.name.clone()).collect();
        for named in &inputs {
            if !declared.iter().any(|d| d == &named.name) {
                let err = OrtRuntimeError::InvalidInput(format!(
                    "session has no input '{}' (declared: {:?})",
                    named.name, declared
                ));
                put_back(session);
                return Ok(Err(err));
            }
        }

        // Convert inputs.
        let mut ort_inputs: Vec<(Cow<'static, str>, SessionInputValue<'static>)> =
            Vec::with_capacity(inputs.len());
        for nt in inputs {
            let value = match wit_to_ort_value(&nt.name, nt.value) {
                Ok(v) => v,
                Err(e) => {
                    put_back(session);
                    return Ok(Err(e));
                }
            };
            ort_inputs.push((Cow::Owned(nt.name), value));
        }

        // Run + convert outputs.
        let converted: Result<Vec<NamedTensor>, OrtRuntimeError> = match session.run(ort_inputs) {
            Ok(outputs) => {
                let mut out: Vec<NamedTensor> = Vec::with_capacity(outputs.len());
                let mut convert_err: Option<OrtRuntimeError> = None;
                for (name, value) in outputs.iter() {
                    match ort_value_to_wit(name, &value) {
                        Ok(t) => out.push(NamedTensor {
                            name: name.to_string(),
                            value: t,
                        }),
                        Err(e) => {
                            convert_err = Some(e);
                            break;
                        }
                    }
                }
                match convert_err {
                    Some(e) => Err(e),
                    None => Ok(out),
                }
            }
            Err(e) => Err(OrtRuntimeError::ExecutionFailed(format!(
                "ort session run: {e}"
            ))),
        };

        put_back(session);
        Ok(converted)
    }

    /// `[resource-drop]session(rep)` — release the side-table entry.
    /// The stashed `ort::Session` drops here, which releases the
    /// C++ ONNX Runtime session (via `ort`'s Drop impl).
    #[method("[resource-drop]session")]
    fn session_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<OrtSessionResource>,
    ) -> RuntimeResult<()> {
        let mut g = self.inner.lock().unwrap();
        g.sessions.remove(&rep.handle());
        Ok(())
    }
}

// ── Tests ─────────────────────────────────────────────────────────
//
// Tests here cover the type conversion + dispatch surface without
// spinning up an ort session (which needs the ORT C++ library +
// a real .onnx model). End-to-end tests against a live session
// belong in the consumer crates (detect/embed/embed-e5's own
// integration suites already do this on the wasmtime path;
// mirror tests land alongside the ADR-0029 port).

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wasmos_runtime_api::{HostCallCtxImpl, SyncHostCall, Value};

    // ── Mirror-type derive round trips ────────────────────────────

    #[test]
    fn tensor_data_all_arms_round_trip() {
        use wasmos_runtime_api::WitBridge;
        for orig in [
            TensorData::Float32(vec![1.5, -2.0, 3.25]),
            TensorData::Float16(vec![0x3c00, 0x0000]), // f16 1.0, 0.0 as u16 bits
            TensorData::Int32(vec![-1, 0, 42]),
            TensorData::Int64(vec![1, -1, i64::MAX]),
            TensorData::Uint8(vec![0, 128, 255]),
            TensorData::Int8(vec![-1, 0, 127]),
        ] {
            let v = orig.clone().to_value();
            let back = TensorData::from_value(v).expect("round trip");
            assert_eq!(back, orig);
        }
    }

    #[test]
    fn tensor_record_round_trips() {
        use wasmos_runtime_api::WitBridge;
        let orig = Tensor {
            shape: vec![1, 3, 224, 224],
            data: TensorData::Float32(vec![0.0; 12]),
        };
        let v = orig.clone().to_value();
        let back = Tensor::from_value(v).expect("round trip");
        assert_eq!(back, orig);
    }

    #[test]
    fn named_tensor_round_trips() {
        use wasmos_runtime_api::WitBridge;
        let orig = NamedTensor {
            name: "images".into(),
            value: Tensor {
                shape: vec![1, 3, 640, 640],
                data: TensorData::Float32(vec![]),
            },
        };
        let v = orig.clone().to_value();
        let back = NamedTensor::from_value(v).expect("round trip");
        assert_eq!(back, orig);
    }

    #[test]
    fn runtime_error_all_arms_round_trip() {
        use wasmos_runtime_api::WitBridge;
        for orig in [
            OrtRuntimeError::InvalidModel("bad".into()),
            OrtRuntimeError::InvalidInput("no such input".into()),
            OrtRuntimeError::ExecutionFailed("boom".into()),
            OrtRuntimeError::Unsupported("f16".into()),
            OrtRuntimeError::InternalError("oom".into()),
        ] {
            let v = orig.clone().to_value();
            let back = OrtRuntimeError::from_value(v).expect("round trip");
            assert_eq!(back, orig);
        }
    }

    #[test]
    fn runtime_error_wire_shape_uses_kebab_case() {
        use wasmos_runtime_api::WitBridge;
        // Verify that Rust snake case → WIT kebab case at the wire.
        // Every arm's discriminant must match the WIT variant case name.
        for (orig, expected_discriminant) in [
            (
                OrtRuntimeError::InvalidModel("x".into()),
                "invalid-model",
            ),
            (
                OrtRuntimeError::InvalidInput("x".into()),
                "invalid-input",
            ),
            (
                OrtRuntimeError::ExecutionFailed("x".into()),
                "execution-failed",
            ),
            (OrtRuntimeError::Unsupported("x".into()), "unsupported"),
            (
                OrtRuntimeError::InternalError("x".into()),
                "internal-error",
            ),
        ] {
            let v = orig.to_value();
            match v {
                Value::Variant {
                    discriminant,
                    payload: _,
                } => assert_eq!(discriminant, expected_discriminant),
                other => panic!("expected Variant, got {other:?}"),
            }
        }
    }

    // ── Dispatch surface (without a live ORT session) ────────────

    /// Ctx that mints synthetic (store_id, handle_id) → rep mappings,
    /// mirroring `runtime/api/tests/host_iface_resource.rs`.
    #[derive(Default)]
    struct StubCtxState {
        reps: HashMap<(u64, u64), u32>,
        next_handle: u64,
    }

    struct StubCtx {
        state: Arc<std::sync::Mutex<StubCtxState>>,
    }

    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            rep: u32,
        ) -> RuntimeResult<Value> {
            let mut s = self.state.lock().unwrap();
            let handle_id = s.next_handle;
            s.next_handle += 1;
            let store_id = 0xCAFEu64;
            s.reps.insert((store_id, handle_id), rep);
            Ok(Value::Resource {
                store_id,
                handle_id,
            })
        }
        fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
            let Value::Resource {
                store_id,
                handle_id,
            } = value
            else {
                return Err(RuntimeError::msg(format!(
                    "stub resource_rep: expected Value::Resource, got {value:?}"
                )));
            };
            let s = self.state.lock().unwrap();
            s.reps
                .get(&(*store_id, *handle_id))
                .copied()
                .ok_or_else(|| {
                    RuntimeError::msg(format!(
                        "stub resource_rep: no rep for (store_id={store_id}, handle_id={handle_id})"
                    ))
                })
        }
    }

    fn ctx<'a>(state: &Arc<std::sync::Mutex<StubCtxState>>) -> HostCallContext<'a> {
        let boxed: &'a mut StubCtx = Box::leak(Box::new(StubCtx {
            state: Arc::clone(state),
        }));
        HostCallContext::new(boxed)
    }

    #[test]
    fn install_registers_the_interface() {
        let imports = HostOrtRuntime::new().install_on(HostImports::new());
        assert!(
            imports.get(INTERFACE_NAME).is_some(),
            "abstraction handler should register under {INTERFACE_NAME}"
        );
    }

    #[test]
    fn load_with_invalid_bytes_returns_invalid_model() {
        let handler = HostOrtRuntime::new();
        let state = Arc::new(std::sync::Mutex::new(StubCtxState::default()));
        let mut c = ctx(&state);
        // Bytes that are DEFINITELY not a valid ONNX graph.
        let bytes: Vec<Value> = b"not an onnx model".iter().map(|b| Value::U8(*b)).collect();
        let out = handler
            .call(
                &mut c,
                "[static]session.load",
                vec![Value::List(bytes)],
            )
            .expect("dispatch should not trap; error surfaces on WIT error arm");
        // Result<session, runtime-error> → Value::Result(Err(Some(Variant(invalid-model, ...))))
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Variant {
                    discriminant,
                    payload: Some(inner),
                } => {
                    assert_eq!(discriminant, "invalid-model");
                    match inner.as_ref() {
                        Value::String(msg) => assert!(
                            msg.contains("ort session load"),
                            "expected 'ort session load' in msg: {msg}"
                        ),
                        other => panic!("expected String payload, got {other:?}"),
                    }
                }
                other => panic!("expected invalid-model variant, got {other:?}"),
            },
            other => panic!("expected Result(Err(Some(Variant))), got {other:?}"),
        }
    }

    #[test]
    fn on_resource_drop_removes_missing_entry_is_noop() {
        // No entries in the side table yet — dropping any rep should
        // succeed silently. Same shape as the artifact-service
        // sibling; if the guest sends a drop for a rep we never
        // allocated, we're tolerant.
        let handler = HostOrtRuntime::new();
        let state = Arc::new(std::sync::Mutex::new(StubCtxState::default()));
        let mut c = ctx(&state);
        handler
            .on_resource_drop(&mut c, "session", 999)
            .expect("drop of unknown rep should succeed");
    }
}
