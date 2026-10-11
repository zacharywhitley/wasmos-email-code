// Native `host:onnx-runtime/runtime@0.1.0` implementation, wasmtime 47
// flavour. Shared across the three `-wasmos-linked` embedders (inflect,
// detect, embed); previously copy-pasted verbatim into each.

// Guard: `--features webgpu` on macOS trips a link-time error
// because the prebuilt `download-binaries` ORT for macOS lacks
// `libwebgpu_dawn` (the upstream ORT macOS build uses CoreML, not
// WebGPU).  Surface as a compile-time diagnostic with a pointer to
// the design doc + the alternative `webgpu-macos` feature which
// uses `ort/load-dynamic` against a source-built dylib produced by
// `scripts/build-ort-webgpu-macos.sh`.  See
// `docs/spec/host-onnx-runtime-execution-providers.md` §3.2.
#[cfg(all(feature = "webgpu", target_os = "macos", not(feature = "webgpu-macos")))]
compile_error!(
    "the `webgpu` feature is not supported on macOS via prebuilt ORT — libwebgpu_dawn is absent. \
     Options: (a) use CoreML EP instead, or (b) build ORT from source with \
     `scripts/build-ort-webgpu-macos.sh` and rebuild with `--features webgpu-macos`. \
     Full context: docs/spec/host-onnx-runtime-execution-providers.md §3.2."
);
//
// Design invariants inherited from the pre-extraction copies (see any
// of the removed `crates/*-wasmos-linked/src/host/onnx_runtime.rs`
// files in the git history for the original module docs):
//
//   - One `resource session` per loaded ONNX graph, matching the ORT
//     C API. Providers that compose multiple graphs into a "model
//     bundle" (e.g. inflect's encoder + decoder) hold multiple session
//     handles.
//   - Sessions live in a wasmtime [`ResourceTable`] the consumer owns
//     — this crate takes a `&mut ResourceTable` getter and pushes into
//     it. Dropping the guest handle runs `HostSession::drop`, removes
//     the entry, drops the underlying `ort::Session` (which the C++
//     side releases).
//   - Tensor conversion is `host:onnx-runtime` <-> `ort`; smaller than
//     the M5 kernel's translation because there is no `LoadedModel` /
//     bundle assembly at this layer.

use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, DynValueTypeMarker, Tensor as OrtTensor, Value};

// `interfaces:` mode generates just the interface's Rust surface (types,
// `Host` + `HostSession` traits, per-interface `add_to_linker` fn),
// wrapped in a synthesized world named `interfaces` inside the
// synthesized `wasmtime:component-macro-synthesized` package. No world
// type is emitted — consumers keep their own world bindgen and use
// `with:` to substitute this crate's `runtime` module for a re-
// generated copy of the interface.
//
// `imports: { default: trappable }` matches wasmtime 47's replacement
// for the wasmtime 34 `trappable_imports: true` short-hand; interface
// functions return `wasmtime::Result<_>` so a host impl can trap.
//
// The `with:` clause substitutes the imported `session` resource with
// our own [`OrtSession`] carrier so the generated trait methods take /
// return `Resource<OrtSession>` directly.
wasmtime::component::bindgen!({
    path: "../../wit",
    interfaces: "import host:onnx-runtime/runtime@0.1.0;",
    with: {
        "host:onnx-runtime/runtime.session": crate::onnx::OrtSession,
        "host:onnx-runtime/runtime.tensor-handle": crate::onnx::OrtCachedTensor,
    },
    imports: { default: trappable },
});

pub use host::onnx_runtime::runtime;

/// Backing store for one imported `host:onnx-runtime/runtime.session`
/// resource. Owns the underlying `ort::Session`. `Option` so `run`
/// can take `&mut Session` via `.take()`; put back before returning
/// so concurrent `input_names` / `output_names` calls still work.
pub struct OrtSession {
    inner: Option<Session>,
}

impl OrtSession {
    fn new(session: Session) -> Self {
        Self {
            inner: Some(session),
        }
    }
}

/// Backing store for one imported `host:onnx-runtime/runtime.tensor-handle`
/// resource — the host-cached tensor a guest uploads via
/// `session.upload` and later references via `session.run-borrowed`.
/// Framework §46 / §66 zero-copy pattern applied to inference inputs.
///
/// The `DynValue` sits behind an `Arc` so `run_borrowed`'s two-pass
/// implementation can bump refcounts on cached inputs before it takes
/// the session `Option` out (which turns a `&self` borrow of the
/// tensor entry into a stale one).  Bumping an `Arc` is O(1) and
/// never copies tensor data.
pub struct OrtCachedTensor {
    /// The owning session's resource-table rep. `run-borrowed`
    /// rejects a handle presented to a different session with
    /// `runtime-error::invalid-input`.
    session_rep: u32,
    /// The ORT Value backing the input.  Referenced by
    /// `SessionInputValue::from(&*value)` on each `run-borrowed`
    /// call — no data copy, no wasm-boundary copy.
    value: std::sync::Arc<DynValue>,
}

// ── tensor conversion ──────────────────────────────────────────────────

/// Extract a `tensor-schema` from one ORT `Input` / `Output`
/// entry.  Returns `None` for non-tensor inputs (sequences,
/// maps, sparse tensors) and for tensor inputs whose dtype
/// isn't representable in our 6-variant WIT `element-type`
/// enum — slice 1a of the metadata surface deliberately keeps
/// the enum minimal to cover the mainstream ONNX cases
/// (Classify / Detect / Embed / Transcribe / Generate); the
/// rare cases (Bool, Complex*, Float8E*) fall out of the
/// schema list rather than blocking the whole session lookup.
///
/// Shape: ORT reports `-1` for dynamic / symbolic dims.  Map
/// those to `Dim::Symbolic`; everything else to `Dim::Fixed(u32)`.
//
// -- Slice C.1 helpers (2026-09-25) ------------------------------
//
// Design doc `docs/spec/host-onnx-runtime-execution-providers.md`
// §2 spec's a top-level object keyed by EP name (`core-ml`,
// `web-gpu`, ...); each section is a small options object.  Empty
// input string means "use defaults" (byte-identical to the
// pre-Slice-C.1 behavior); malformed JSON degrades to defaults too
// (forward-compat over strict-parse — an operator with a typo
// still gets a working session).

/// Parse the caller-supplied `ep_options_json` into a JSON object,
/// or `None` when the string is empty or fails to parse.
fn parse_ep_options_json(s: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    if s.trim().is_empty() {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(s)
        .ok()
        .and_then(|v| v.as_object().cloned())
}

/// Extract a section by its design-doc key (`core-ml`, `web-gpu`, ...)
/// from the top-level options object.
fn ep_section<'a>(
    opts: Option<&'a serde_json::Map<String, serde_json::Value>>,
    key: &str,
) -> Option<&'a serde_json::Map<String, serde_json::Value>> {
    opts.and_then(|m| m.get(key)).and_then(|v| v.as_object())
}

/// Look up a string field in an EP section, matching against a
/// design-doc-spelled key.
fn ep_str<'a>(sec: &'a serde_json::Map<String, serde_json::Value>, key: &str) -> Option<&'a str> {
    sec.get(key).and_then(|v| v.as_str())
}

/// Look up a boolean field.
fn ep_bool(sec: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<bool> {
    sec.get(key).and_then(|v| v.as_bool())
}

/// Build the CoreML EP with any recognized knobs from the JSON
/// section applied.  Unrecognized values or absent keys leave the
/// underlying ort builder default in place.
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

/// Build the WebGPU EP with any recognized knobs from the JSON
/// section applied.  Slice C.1 covers a subset of the ort crate's
/// exposed knobs matching the design doc §2.2 spec — cache-mode +
/// validation-mode + preferred-layout + graph-capture.
#[cfg(any(feature = "webgpu", feature = "webgpu-macos"))]
fn build_webgpu_ep(
    opts: Option<&serde_json::Map<String, serde_json::Value>>,
) -> ort::execution_providers::ExecutionProviderDispatch {
    use ort::execution_providers::webgpu::{
        WebGPUBufferCacheMode, WebGPUExecutionProvider, WebGPUPreferredLayout,
        WebGPUValidationMode,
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
        // Buffer-cache-mode knobs share a common vocabulary
        // ("disabled" | "lazy-release" | "simple" | "bucket").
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

fn extract_schema(
    name: &str,
    value_type: &ort::value::ValueType,
) -> Option<runtime::TensorSchema> {
    use ort::value::ValueType;
    let (ty, shape) = match value_type {
        ValueType::Tensor { ty, shape, .. } => (*ty, shape.clone()),
        _ => return None, // sequence / map / sparse-tensor / opaque
    };
    let dtype = match ty {
        ort::tensor::TensorElementType::Float32 => runtime::ElementType::Float32,
        ort::tensor::TensorElementType::Float16 => runtime::ElementType::Float16,
        ort::tensor::TensorElementType::Int32 => runtime::ElementType::Int32,
        ort::tensor::TensorElementType::Int64 => runtime::ElementType::Int64,
        ort::tensor::TensorElementType::Uint8 => runtime::ElementType::Uint8,
        ort::tensor::TensorElementType::Int8 => runtime::ElementType::Int8,
        _ => return None, // dtype outside our WIT enum
    };
    let shape = shape
        .iter()
        .map(|&d| {
            if d < 0 || d > u32::MAX as i64 {
                // Negative → ORT's symbolic-dim marker.
                // Past u32::MAX → ONNX-legal but slice 2 guests
                // would panic anyway; report as symbolic.
                runtime::Dim::Symbolic
            } else {
                runtime::Dim::Fixed(d as u32)
            }
        })
        .collect();
    Some(runtime::TensorSchema {
        name: name.to_string(),
        dtype,
        shape,
    })
}

/// Owned-Value variant of [`wit_to_ort_value`] — returns the
/// underlying `DynValue` so callers that want to stash the value
/// (`session::upload`) can hold it and later feed the same session
/// via `SessionInputValue::from(&value)` on every `run-borrowed`
/// call.  Same element-type coverage as the sibling.
fn wit_to_ort_dyn_value(
    name: &str,
    tensor: runtime::Tensor,
    expected: Option<ort::tensor::TensorElementType>,
) -> Result<DynValue, runtime::RuntimeError> {
    use ort::tensor::TensorElementType;
    let shape_i64: Vec<i64> = tensor.shape.iter().map(|&d| d as i64).collect();
    match tensor.data {
        runtime::TensorData::Float32(v) => {
            let t = OrtTensor::from_array((shape_i64, v)).map_err(|e| {
                runtime::RuntimeError::InvalidInput(format!(
                    "input '{name}': float32 tensor construction failed: {e}"
                ))
            })?;
            Ok(DynValue::from(t))
        }
        runtime::TensorData::Int64(v) => {
            if matches!(expected, Some(TensorElementType::Bool)) {
                let bools: Vec<bool> = v.iter().map(|&x| x != 0).collect();
                let t = OrtTensor::from_array((shape_i64, bools)).map_err(|e| {
                    runtime::RuntimeError::InvalidInput(format!(
                        "input '{name}': int64→bool coerced tensor construction failed: {e}"
                    ))
                })?;
                return Ok(DynValue::from(t));
            }
            let t = OrtTensor::from_array((shape_i64, v)).map_err(|e| {
                runtime::RuntimeError::InvalidInput(format!(
                    "input '{name}': int64 tensor construction failed: {e}"
                ))
            })?;
            Ok(DynValue::from(t))
        }
        runtime::TensorData::Float16(_)
        | runtime::TensorData::Int32(_)
        | runtime::TensorData::Uint8(_)
        | runtime::TensorData::Int8(_) => Err(runtime::RuntimeError::Unsupported(format!(
            "input '{name}': element type not implemented in the host-onnx-runtime provider"
        ))),
    }
}

fn wit_to_ort_value(
    name: &str,
    tensor: runtime::Tensor,
    expected: Option<ort::tensor::TensorElementType>,
) -> Result<SessionInputValue<'static>, runtime::RuntimeError> {
    use ort::tensor::TensorElementType;
    let shape_i64: Vec<i64> = tensor.shape.iter().map(|&d| d as i64).collect();
    match tensor.data {
        runtime::TensorData::Float32(v) => {
            let t = OrtTensor::from_array((shape_i64, v)).map_err(|e| {
                runtime::RuntimeError::InvalidInput(format!(
                    "input '{name}': float32 tensor construction failed: {e}"
                ))
            })?;
            Ok(SessionInputValue::from(DynValue::from(t)))
        }
        runtime::TensorData::Int64(v) => {
            // Coerce Int64 → Bool when the graph's declared input
            // type is Bool.  Gliner's span_mask is the load-bearing
            // case: the guest ships it as Int64 because the wasm-cm
            // browser marshal path drops Uint8 payloads inside
            // variant arms (see the gliner-component/src/wasm.rs
            // span_mask comment).  Every nonzero element becomes
            // `true`; the caller decides the semantic in-guest.
            if matches!(expected, Some(TensorElementType::Bool)) {
                let bools: Vec<bool> = v.iter().map(|&x| x != 0).collect();
                let t = OrtTensor::from_array((shape_i64, bools)).map_err(|e| {
                    runtime::RuntimeError::InvalidInput(format!(
                        "input '{name}': int64→bool coerced tensor construction failed: {e}"
                    ))
                })?;
                return Ok(SessionInputValue::from(DynValue::from(t)));
            }
            let t = OrtTensor::from_array((shape_i64, v)).map_err(|e| {
                runtime::RuntimeError::InvalidInput(format!(
                    "input '{name}': int64 tensor construction failed: {e}"
                ))
            })?;
            Ok(SessionInputValue::from(DynValue::from(t)))
        }
        runtime::TensorData::Float16(_)
        | runtime::TensorData::Int32(_)
        | runtime::TensorData::Uint8(_)
        | runtime::TensorData::Int8(_) => Err(runtime::RuntimeError::Unsupported(format!(
            "input '{name}': element type not implemented in the host-onnx-runtime provider"
        ))),
    }
}

fn ort_value_to_wit(
    name: &str,
    value: &Value<DynValueTypeMarker>,
) -> Result<runtime::Tensor, runtime::RuntimeError> {
    if let Ok((shape, data)) = value.try_extract_tensor::<f32>() {
        let shape_u32: Vec<u32> = shape.iter().map(|&d| d as u32).collect();
        return Ok(runtime::Tensor {
            shape: shape_u32,
            data: runtime::TensorData::Float32(data.to_vec()),
        });
    }
    if let Ok((shape, data)) = value.try_extract_tensor::<i64>() {
        let shape_u32: Vec<u32> = shape.iter().map(|&d| d as u32).collect();
        return Ok(runtime::Tensor {
            shape: shape_u32,
            data: runtime::TensorData::Int64(data.to_vec()),
        });
    }
    Err(runtime::RuntimeError::Unsupported(format!(
        "output '{name}': element type not implemented in the host-onnx-runtime provider"
    )))
}

// ── host trait impls, keyed to `ResourceTable` ─────────────────────────
//
// Trait impls sit on `ResourceTable` directly rather than a wrapper
// struct. That means any consumer HostState that owns a
// `ResourceTable` (whether flat like `inflect-component-wasmos-host`
// or a nested `ort_table` field like the `-wasmos-linked` trio) can
// satisfy the primitive with a `fn(&mut HostState) -> &mut
// ResourceTable` getter — no new wrapper type needed.

impl runtime::Host for ResourceTable {}

impl runtime::HostSession for ResourceTable {
    fn load(
        &mut self,
        model_bytes: Vec<u8>,
    ) -> wasmtime::Result<Result<Resource<OrtSession>, runtime::RuntimeError>> {
        // `ORT_EP` env-var picks the execution provider stack (env-var
        // symmetry with `LITERT_DELEGATE` on the LiteRT satisfier).
        // Unrecognized / unset values fall through to the default CPU EP.
        //   * unset / cpu   → default (session-builder picks CPU)
        //   * xnnpack       → append XnnpackExecutionProvider (ARM/x86/wasm)
        //   * coreml        → append CoreML EP (macOS/iOS)
        //   * webgpu        → append WebGPU EP (Linux/Windows/wasm32 —
        //                     requires host built with `--features webgpu`;
        //                     silently falls through to CPU otherwise
        //                     since env-var selection is best-effort)
        let session = {
            let build = || -> ort::error::Result<ort::session::Session> {
                let mut builder = Session::builder()?;
                if let Ok(ep) = std::env::var("ORT_EP") {
                    match ep.to_lowercase().as_str() {
                        "xnnpack" => {
                            use ort::execution_providers::xnnpack::XNNPACKExecutionProvider;
                            builder = builder
                                .with_execution_providers([XNNPACKExecutionProvider::default().build()])?;
                        }
                        "coreml" => {
                            use ort::execution_providers::coreml::CoreMLExecutionProvider;
                            builder = builder
                                .with_execution_providers([CoreMLExecutionProvider::default().build()])?;
                        }
                        #[cfg(any(feature = "webgpu", feature = "webgpu-macos"))]
                        "webgpu" => {
                            use ort::execution_providers::webgpu::WebGPUExecutionProvider;
                            builder = builder
                                .with_execution_providers([WebGPUExecutionProvider::default().build()])?;
                        }
                        _ => {}
                    }
                }
                builder.commit_from_memory(&model_bytes)
            };
            match build() {
                Ok(s) => s,
                Err(e) => {
                    return Ok(Err(runtime::RuntimeError::InvalidModel(format!(
                        "ort session load: {e}"
                    ))));
                }
            }
        };

        // `ResourceTable::push` returns `ResourceTableError`; wasmtime
        // 47's `wasmtime::Error` has a blanket `From<E: StdError>` impl,
        // so `?` converts and forwards the error verbatim.
        let res = self.push(OrtSession::new(session))?;
        Ok(Ok(res))
    }

    /// Load-with-options — additive path opened 2026-09-25 (WIT
    /// v0.1 extension).  Wires the caller-supplied
    /// `session-options.execution_providers` list to the ORT
    /// `SessionBuilder` per the design at
    /// `docs/spec/host-onnx-runtime-execution-providers.md`.
    ///
    /// **Today's coverage** (this landing):
    ///   * `cpu`      → default builder (no EP registered).
    ///   * `core-ml`  → CoreMLExecutionProvider (macOS Neural
    ///                  Engine + Metal); requires the ort crate's
    ///                  `coreml` feature.  See design doc §3.1.
    ///   * `web-gpu`  → returns `unsupported`; wiring is Slice B
    ///                  of the design doc (native binding via the
    ///                  ORT WebGPU fork; browser path already
    ///                  works via the fork's JSPI adapter).
    ///   * others     → returns `unsupported`; the enum reserves
    ///                  the space for a future host build.
    ///
    /// `ep_options_json` — Slice C.1 (2026-09-25): per-EP knobs.
    /// Design doc `docs/spec/host-onnx-runtime-execution-providers.md`
    /// §2 spec's the schema.  Top-level object keyed by EP name
    /// (`core-ml`, `web-gpu`, ...); each section is an object of
    /// snake-or-kebab-case keys.  Empty string = defaults (matches
    /// the pre-Slice-C.1 behavior byte-for-byte).  Unknown keys are
    /// silently ignored — forward-compat with future EP crate
    /// options.  Malformed JSON also degrades gracefully to defaults.
    fn load_with_options(
        &mut self,
        model_bytes: Vec<u8>,
        options: runtime::SessionOptions,
    ) -> wasmtime::Result<Result<Resource<OrtSession>, runtime::RuntimeError>> {
        // Empty EP list or [cpu] means "use the default builder"
        // — same shape as the pre-existing `load` path.  Delegate.
        let requires_ep_wiring = options
            .execution_providers
            .iter()
            .any(|ep| !matches!(ep, runtime::ExecutionProvider::Cpu));
        if !requires_ep_wiring {
            return self.load(model_bytes);
        }
        let ep_opts = parse_ep_options_json(&options.ep_options_json);
        let session = {
            let build = || -> ort::error::Result<ort::session::Session> {
                let mut builder = Session::builder()?;
                for ep in &options.execution_providers {
                    match ep {
                        runtime::ExecutionProvider::Cpu => {}
                        runtime::ExecutionProvider::CoreMl => {
                            #[cfg(target_os = "macos")]
                            {
                                let ep = build_coreml_ep(ep_opts.as_ref());
                                builder = builder.with_execution_providers([ep])?;
                            }
                            #[cfg(not(target_os = "macos"))]
                            {
                                let _ = &ep_opts;
                                return Err(ort::Error::new(
                                    "execution provider core-ml not supported by this host build; \
                                     CoreML is macOS-only.  See \
                                     docs/spec/host-onnx-runtime-execution-providers.md §3.1.",
                                ));
                            }
                        }
                        // WebGPU EP — Slice B (2026-09-25).  Gated on
                        // the crate-level `webgpu` feature which turns
                        // on `ort/webgpu`; without it the register call
                        // in ORT short-circuits to MissingFeature.  On
                        // macOS the prebuilt ORT binary from
                        // `download-binaries` doesn't ship WebGPU (the
                        // upstream build uses CoreML for that platform),
                        // so the register call fails at runtime — we
                        // let ort's error path surface up and bucket it
                        // as `unsupported` below.
                        runtime::ExecutionProvider::WebGpu => {
                            #[cfg(any(feature = "webgpu", feature = "webgpu-macos"))]
                            {
                                let ep = build_webgpu_ep(ep_opts.as_ref());
                                builder = builder.with_execution_providers([ep])?;
                            }
                            #[cfg(not(any(feature = "webgpu", feature = "webgpu-macos")))]
                            {
                                let _ = &ep_opts;
                                return Err(ort::Error::new(
                                    "execution provider web-gpu not supported by this host build; \
                                     rebuild `wasmos-host-primitives-w48` with `--features webgpu` \
                                     (Linux/Windows/wasm32 only — macOS prebuilt ORT lacks WebGPU).  \
                                     See docs/spec/host-onnx-runtime-execution-providers.md §3.2.",
                                ));
                            }
                        }
                        // Everything else is out of scope for this
                        // landing — see design doc §3.  Return
                        // Unsupported so the caller can retry with a
                        // narrower list.
                        _ => {
                            return Err(ort::Error::new(format!(
                                "execution provider {:?} not supported by this host build; \
                                 see docs/spec/host-onnx-runtime-execution-providers.md",
                                ep
                            )));
                        }
                    }
                }
                builder.commit_from_memory(&model_bytes)
            };
            match build() {
                Ok(s) => s,
                Err(e) => {
                    let msg = format!("{e}");
                    // Bucket the error: an EP-unsupported build failure
                    // maps to `unsupported`; anything else to
                    // `invalid-model`.
                    if msg.contains("not supported by this host build") {
                        return Ok(Err(runtime::RuntimeError::Unsupported(msg)));
                    }
                    return Ok(Err(runtime::RuntimeError::InvalidModel(format!(
                        "ort session load-with-options: {msg}"
                    ))));
                }
            }
        };
        let res = self.push(OrtSession::new(session))?;
        Ok(Ok(res))
    }

    fn input_names(&mut self, self_: Resource<OrtSession>) -> wasmtime::Result<Vec<String>> {
        let entry = self.get(&self_)?;
        let Some(session) = entry.inner.as_ref() else {
            return Ok(Vec::new());
        };
        Ok(session.inputs.iter().map(|i| i.name.clone()).collect())
    }

    fn output_names(&mut self, self_: Resource<OrtSession>) -> wasmtime::Result<Vec<String>> {
        let entry = self.get(&self_)?;
        let Some(session) = entry.inner.as_ref() else {
            return Ok(Vec::new());
        };
        Ok(session.outputs.iter().map(|o| o.name.clone()).collect())
    }

    /// Slice 1b of the metadata surface (2026-09-24):
    /// walks `session.inputs` extracting name + dtype + shape
    /// from the ONNX-loaded declaration.  Tensor inputs whose
    /// dtype isn't in our 6-variant WIT enum (Bool, Bfloat16,
    /// Complex*, Float8E*, etc.) get their SCHEMA skipped —
    /// they still show up in `input-names` unchanged, so a
    /// guest that doesn't need shape info sees the same data.
    /// Non-tensor inputs (sequences, maps, sparse tensors) also
    /// skip since the schema record is tensor-shaped by design.
    fn input_schemas(
        &mut self,
        self_: Resource<OrtSession>,
    ) -> wasmtime::Result<Vec<runtime::TensorSchema>> {
        let entry = self.get(&self_)?;
        let Some(session) = entry.inner.as_ref() else {
            return Ok(Vec::new());
        };
        Ok(session
            .inputs
            .iter()
            .filter_map(|i| extract_schema(&i.name, &i.input_type))
            .collect())
    }

    fn output_schemas(
        &mut self,
        self_: Resource<OrtSession>,
    ) -> wasmtime::Result<Vec<runtime::TensorSchema>> {
        let entry = self.get(&self_)?;
        let Some(session) = entry.inner.as_ref() else {
            return Ok(Vec::new());
        };
        Ok(session
            .outputs
            .iter()
            .filter_map(|o| extract_schema(&o.name, &o.output_type))
            .collect())
    }

    fn run(
        &mut self,
        self_: Resource<OrtSession>,
        inputs: Vec<runtime::NamedTensor>,
    ) -> wasmtime::Result<Result<Vec<runtime::NamedTensor>, runtime::RuntimeError>> {
        let entry = self.get_mut(&self_)?;
        let Some(mut session) = entry.inner.take() else {
            return Ok(Err(runtime::RuntimeError::InternalError(
                "session inner missing — invariant broken".to_string(),
            )));
        };

        let declared: Vec<String> = session.inputs.iter().map(|i| i.name.clone()).collect();
        // Per-input expected `TensorElementType`, keyed by declared
        // name.  Used by wit_to_ort_value to decide whether an
        // Int64 payload should be coerced to Bool (span_mask on
        // gliner, and any future graph whose bool inputs the guest
        // ships as Int64 for wasm-cm marshal reasons).
        let expected_types: std::collections::HashMap<String, ort::tensor::TensorElementType> =
            session
                .inputs
                .iter()
                .filter_map(|i| i.input_type.tensor_type().map(|t| (i.name.clone(), t)))
                .collect();
        for named in &inputs {
            if !declared.iter().any(|d| d == &named.name) {
                self.get_mut(&self_)?.inner = Some(session);
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "session has no input '{}' (declared: {:?})",
                    named.name, declared
                ))));
            }
        }

        let mut ort_inputs: Vec<(std::borrow::Cow<'static, str>, SessionInputValue<'static>)> =
            Vec::with_capacity(inputs.len());
        for nt in inputs {
            let expected = expected_types.get(&nt.name).copied();
            let value = match wit_to_ort_value(&nt.name, nt.value, expected) {
                Ok(v) => v,
                Err(e) => {
                    self.get_mut(&self_)?.inner = Some(session);
                    return Ok(Err(e));
                }
            };
            ort_inputs.push((std::borrow::Cow::Owned(nt.name), value));
        }

        let converted: Result<Vec<runtime::NamedTensor>, runtime::RuntimeError> = {
            let outputs = session.run(ort_inputs);
            match outputs {
                Ok(outputs) => {
                    let mut result: Vec<runtime::NamedTensor> = Vec::with_capacity(outputs.len());
                    let mut convert_err: Option<runtime::RuntimeError> = None;
                    for (name, value) in outputs.iter() {
                        match ort_value_to_wit(name, &value) {
                            Ok(t) => result.push(runtime::NamedTensor {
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
                        None => Ok(result),
                    }
                }
                Err(e) => Err(runtime::RuntimeError::ExecutionFailed(format!(
                    "ort session run: {e}"
                ))),
            }
        };

        self.get_mut(&self_)?.inner = Some(session);
        Ok(converted)
    }

    fn drop(&mut self, rep: Resource<OrtSession>) -> wasmtime::Result<()> {
        ResourceTable::delete(self, rep)?;
        Ok(())
    }

    fn run_borrowed_into_handles(
        &mut self,
        self_: Resource<OrtSession>,
        upload_names: Vec<String>,
        upload_handles: Vec<Resource<OrtCachedTensor>>,
        fresh: Vec<runtime::NamedTensor>,
        handle_outputs: Vec<String>,
    ) -> wasmtime::Result<
        Result<(Vec<runtime::NamedTensor>, Vec<Resource<OrtCachedTensor>>), runtime::RuntimeError>,
    > {
        if upload_names.len() != upload_handles.len() {
            return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                "run-borrowed-into-handles: upload-names.len()={} != upload-handles.len()={}",
                upload_names.len(),
                upload_handles.len()
            ))));
        }
        let session_rep = self_.rep();

        // Duplicate-name detection across the two input buckets.
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for name in &upload_names {
            if !seen.insert(name.as_str()) {
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "run-borrowed-into-handles: duplicate uploaded input name '{name}'"
                ))));
            }
        }
        for nt in &fresh {
            if !seen.insert(nt.name.as_str()) {
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "run-borrowed-into-handles: input '{}' appears in both uploaded and fresh",
                    nt.name
                ))));
            }
        }

        // Bump refcounts on cached inputs before we take
        // ResourceTable's mutable borrow.
        let mut cached_values: Vec<std::sync::Arc<DynValue>> =
            Vec::with_capacity(upload_handles.len());
        for (i, handle) in upload_handles.iter().enumerate() {
            let entry = self.get(handle)?;
            if entry.session_rep != session_rep {
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "run-borrowed-into-handles: tensor handle #{i} belongs to session {}, not {}",
                    entry.session_rep, session_rep
                ))));
            }
            cached_values.push(std::sync::Arc::clone(&entry.value));
        }

        let entry = self.get_mut(&self_)?;
        let Some(mut session) = entry.inner.take() else {
            return Ok(Err(runtime::RuntimeError::InternalError(
                "session inner missing — invariant broken".to_string(),
            )));
        };

        let declared_inputs: Vec<String> =
            session.inputs.iter().map(|i| i.name.clone()).collect();
        let declared_outputs: Vec<String> =
            session.outputs.iter().map(|o| o.name.clone()).collect();

        // Validate input + output names.
        for name in &upload_names {
            if !declared_inputs.iter().any(|d| d == name) {
                self.get_mut(&self_)?.inner = Some(session);
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "session has no input '{name}' (declared: {declared_inputs:?})"
                ))));
            }
        }
        for nt in &fresh {
            if !declared_inputs.iter().any(|d| d == &nt.name) {
                self.get_mut(&self_)?.inner = Some(session);
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "session has no input '{}' (declared: {declared_inputs:?})",
                    nt.name
                ))));
            }
        }
        let mut seen_out: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for name in &handle_outputs {
            if !declared_outputs.iter().any(|d| d == name) {
                self.get_mut(&self_)?.inner = Some(session);
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "session has no output '{name}' (declared: {declared_outputs:?})"
                ))));
            }
            if !seen_out.insert(name.as_str()) {
                self.get_mut(&self_)?.inner = Some(session);
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "run-borrowed-into-handles: duplicate handle-output name '{name}'"
                ))));
            }
        }

        let expected_types: std::collections::HashMap<String, ort::tensor::TensorElementType> =
            session
                .inputs
                .iter()
                .filter_map(|i| i.input_type.tensor_type().map(|t| (i.name.clone(), t)))
                .collect();

        let mut ort_inputs: Vec<(std::borrow::Cow<'static, str>, SessionInputValue<'_>)> =
            Vec::with_capacity(upload_names.len() + fresh.len());
        for (name, value) in upload_names.iter().zip(cached_values.iter()) {
            ort_inputs.push((
                std::borrow::Cow::Owned(name.clone()),
                SessionInputValue::from(&**value),
            ));
        }
        for nt in fresh {
            let expected = expected_types.get(&nt.name).copied();
            let value = match wit_to_ort_value(&nt.name, nt.value, expected) {
                Ok(v) => v,
                Err(e) => {
                    self.get_mut(&self_)?.inner = Some(session);
                    return Ok(Err(e));
                }
            };
            ort_inputs.push((std::borrow::Cow::Owned(nt.name), value));
        }

        // Run + partition outputs.  SessionOutputs<'_> borrows into
        // `session`, so consume both captured DynValues and
        // value-mode conversions inside this inner block before
        // returning the session to the ResourceTable.
        let converted: Result<
            (Vec<runtime::NamedTensor>, Vec<DynValue>),
            runtime::RuntimeError,
        > = match session.run(ort_inputs) {
            Ok(mut outputs) => {
                let mut captured: Vec<DynValue> =
                    Vec::with_capacity(handle_outputs.len());
                let mut extract_err: Option<runtime::RuntimeError> = None;
                for name in &handle_outputs {
                    match outputs.remove(name) {
                        Some(value) => captured.push(value),
                        None => {
                            extract_err = Some(runtime::RuntimeError::InvalidInput(format!(
                                "handle-output '{name}' not produced by session.run"
                            )));
                            break;
                        }
                    }
                }
                match extract_err {
                    Some(e) => Err(e),
                    None => {
                        let mut fresh_out: Vec<runtime::NamedTensor> =
                            Vec::with_capacity(outputs.len());
                        let mut convert_err: Option<runtime::RuntimeError> = None;
                        for (name, value) in outputs.iter() {
                            match ort_value_to_wit(name, &value) {
                                Ok(t) => fresh_out.push(runtime::NamedTensor {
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
                            None => Ok((fresh_out, captured)),
                        }
                    }
                }
            }
            Err(e) => Err(runtime::RuntimeError::ExecutionFailed(format!(
                "ort session run-borrowed-into-handles: {e}"
            ))),
        };

        self.get_mut(&self_)?.inner = Some(session);

        let (fresh_out, captured) = match converted {
            Ok(v) => v,
            Err(e) => return Ok(Err(e)),
        };

        // Register captured outputs as tensor-handle resources.
        let mut handles: Vec<Resource<OrtCachedTensor>> = Vec::with_capacity(captured.len());
        for value in captured {
            let handle = self.push(OrtCachedTensor {
                session_rep,
                value: std::sync::Arc::new(value),
            })?;
            handles.push(handle);
        }

        Ok(Ok((fresh_out, handles)))
    }

    fn upload(
        &mut self,
        self_: Resource<OrtSession>,
        named: runtime::NamedTensor,
    ) -> wasmtime::Result<Result<Resource<OrtCachedTensor>, runtime::RuntimeError>> {
        // Confirm the session exists.  Match the shape `run` uses —
        // reject an unknown session rep with an internal-error.
        {
            let _ = self.get(&self_)?;
        }
        let session_rep = self_.rep();
        // Per-input expected type lookup mirrors `run`'s coercion
        // path (int64→bool for span_mask etc.).
        let expected = {
            let entry = self.get(&self_)?;
            entry.inner.as_ref().and_then(|s| {
                s.inputs
                    .iter()
                    .find(|i| i.name == named.name)
                    .and_then(|i| i.input_type.tensor_type())
            })
        };
        let value = match wit_to_ort_dyn_value(&named.name, named.value, expected) {
            Ok(v) => std::sync::Arc::new(v),
            Err(e) => return Ok(Err(e)),
        };
        let handle = self.push(OrtCachedTensor { session_rep, value })?;
        Ok(Ok(handle))
    }

    fn run_borrowed(
        &mut self,
        self_: Resource<OrtSession>,
        upload_names: Vec<String>,
        upload_handles: Vec<Resource<OrtCachedTensor>>,
        fresh: Vec<runtime::NamedTensor>,
    ) -> wasmtime::Result<Result<Vec<runtime::NamedTensor>, runtime::RuntimeError>> {
        if upload_names.len() != upload_handles.len() {
            return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                "run-borrowed: upload-names.len()={} != upload-handles.len()={}",
                upload_names.len(),
                upload_handles.len()
            ))));
        }
        let session_rep = self_.rep();

        // Duplicate-name detection across uploaded + fresh.
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for name in &upload_names {
            if !seen.insert(name.as_str()) {
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "run-borrowed: duplicate uploaded input name '{name}'"
                ))));
            }
        }
        for nt in &fresh {
            if !seen.insert(nt.name.as_str()) {
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "run-borrowed: input '{}' appears in both uploaded and fresh",
                    nt.name
                ))));
            }
        }

        // Resolve every uploaded handle up front so a broken handle
        // aborts before we touch the session.
        //
        // Note: `get` returns `&OrtCachedTensor`; we hold that
        // reference through the ORT run so `SessionInputValue::from(&value)`
        // stays valid for the entire call.  ResourceTable::get takes
        // `&self`, so it doesn't conflict with `session.run` which
        // needs `&mut` on the OrtSession entry — but we can't hold
        // both borrows at once through the same `ResourceTable`.
        //
        // Two-pass: first pass validates handles + sniffs the
        // owning-session rep; second pass builds ORT inputs after
        // taking the session out via `.take()`.
        let mut cached_values: Vec<std::sync::Arc<DynValue>> =
            Vec::with_capacity(upload_handles.len());
        for (i, handle) in upload_handles.iter().enumerate() {
            let entry = self.get(handle)?;
            if entry.session_rep != session_rep {
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "run-borrowed: tensor handle #{i} belongs to session {}, not {}",
                    entry.session_rep, session_rep
                ))));
            }
            // Arc bump — O(1), no data copy.  Releases the &self
            // borrow on ResourceTable so we can take &mut for
            // `session.run`.
            cached_values.push(std::sync::Arc::clone(&entry.value));
        }

        let entry = self.get_mut(&self_)?;
        let Some(mut session) = entry.inner.take() else {
            return Ok(Err(runtime::RuntimeError::InternalError(
                "session inner missing — invariant broken".to_string(),
            )));
        };

        let declared: Vec<String> = session.inputs.iter().map(|i| i.name.clone()).collect();
        for name in &upload_names {
            if !declared.iter().any(|d| d == name) {
                self.get_mut(&self_)?.inner = Some(session);
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "session has no input '{name}' (declared: {declared:?})"
                ))));
            }
        }
        for nt in &fresh {
            if !declared.iter().any(|d| d == &nt.name) {
                self.get_mut(&self_)?.inner = Some(session);
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "session has no input '{}' (declared: {declared:?})",
                    nt.name
                ))));
            }
        }

        let expected_types: std::collections::HashMap<String, ort::tensor::TensorElementType> =
            session
                .inputs
                .iter()
                .filter_map(|i| i.input_type.tensor_type().map(|t| (i.name.clone(), t)))
                .collect();

        let mut ort_inputs: Vec<(std::borrow::Cow<'static, str>, SessionInputValue<'_>)> =
            Vec::with_capacity(upload_names.len() + fresh.len());
        for (name, value) in upload_names.iter().zip(cached_values.iter()) {
            ort_inputs.push((
                std::borrow::Cow::Owned(name.clone()),
                SessionInputValue::from(&**value),
            ));
        }
        for nt in fresh {
            let expected = expected_types.get(&nt.name).copied();
            let value = match wit_to_ort_value(&nt.name, nt.value, expected) {
                Ok(v) => v,
                Err(e) => {
                    self.get_mut(&self_)?.inner = Some(session);
                    return Ok(Err(e));
                }
            };
            ort_inputs.push((std::borrow::Cow::Owned(nt.name), value));
        }

        let converted: Result<Vec<runtime::NamedTensor>, runtime::RuntimeError> = match session
            .run(ort_inputs)
        {
            Ok(outputs) => {
                let mut result: Vec<runtime::NamedTensor> = Vec::with_capacity(outputs.len());
                let mut convert_err: Option<runtime::RuntimeError> = None;
                for (name, value) in outputs.iter() {
                    match ort_value_to_wit(name, &value) {
                        Ok(t) => result.push(runtime::NamedTensor {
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
                    None => Ok(result),
                }
            }
            Err(e) => Err(runtime::RuntimeError::ExecutionFailed(format!(
                "ort session run-borrowed: {e}"
            ))),
        };

        self.get_mut(&self_)?.inner = Some(session);
        Ok(converted)
    }
}

impl runtime::HostTensorHandle for ResourceTable {
    fn drop(&mut self, rep: Resource<OrtCachedTensor>) -> wasmtime::Result<()> {
        ResourceTable::delete(self, rep)?;
        Ok(())
    }
}

// Extension methods on `HostSession` that need to appear inside
// the trait impl block above are added via this separate function
// on a wrapper module.  Wasmtime generates the trait as one item;
// Rust requires all methods in a single `impl runtime::HostSession
// for ResourceTable` block — we can't split.  So the
// implementation actually lives inside the original `impl` block;
// this comment marks where it would otherwise be documented.

// ── public linker helper ───────────────────────────────────────────────

/// Private marker used to plumb `&mut ResourceTable` through
/// `bindgen!`'s [`HasData`] layer. Not exposed to consumers — they call
/// [`add_onnx_runtime_to_linker`] which hides the marker.
struct OnnxRuntimeData;

impl HasData for OnnxRuntimeData {
    type Data<'a> = &'a mut ResourceTable;
}

/// Register `host:onnx-runtime/runtime@0.1.0` on `linker`. `getter`
/// returns the [`ResourceTable`] session handles are stored in;
/// consumers usually hand back a `&mut s.ort_table` field. Any wasmtime
/// resource-type coexists with `OrtSession` in the same table, so a
/// consumer that also owns other resource types can share one table.
pub fn add_onnx_runtime_to_linker<T: 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut ResourceTable,
) -> wasmtime::Result<()> {
    // Slice B.2 (2026-09-25): when the `webgpu-macos` feature is on
    // and `ORT_DYLIB_PATH` is set, point the load-dynamic ort at the
    // source-built libonnxruntime.dylib (produced by
    // `scripts/build-ort-webgpu-macos.sh`).  Any other config leaves
    // the pre-B.2 behavior alone.  `init_from` is idempotent —
    // subsequent calls after the first are no-ops.
    #[cfg(all(feature = "webgpu-macos", target_os = "macos"))]
    {
        if let Ok(path) = std::env::var("ORT_DYLIB_PATH") {
            if let Err(e) = ort::init_from(&path).commit() {
                return Err(wasmtime::Error::msg(format!(
                    "ort::init_from({path}): {e}"
                )));
            }
            // `ORT_LOG_LEVEL` env-var enables ORT's built-in
            // per-EP log stream (routed to stderr by the ORT C
            // API) for debugging the WebGPU EP's shader-compile
            // and buffer-pool behavior — see spec §7.7 "rare
            // outlier pattern".  Values: verbose | info | warning
            // | error | fatal (case-insensitive).  Unset or
            // unrecognized → ort defaults (Warning).  Same shape
            // added to `wasmos-host-primitives::install_on`.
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
    runtime::add_to_linker::<T, OnnxRuntimeData>(linker, getter)
}

#[cfg(test)]
mod ep_options_tests {
    // Slice C.1 unit tests for the JSON parsing surface.  Kept in a
    // separate mod so they don't need ORT link-time symbols — pure
    // string-in, decision-out helpers.  The per-EP builders
    // (`build_coreml_ep` / `build_webgpu_ep`) return an
    // `ExecutionProviderDispatch` which the ORT dylib swallows; those
    // are exercised by the composed-host integration tests in
    // `crates/ocr-pipeline-composed-host/` rather than here.
    use super::{ep_bool, ep_section, ep_str, parse_ep_options_json};

    #[test]
    fn parse_empty_string_returns_none() {
        assert!(parse_ep_options_json("").is_none());
        assert!(parse_ep_options_json("   ").is_none());
    }

    #[test]
    fn parse_malformed_json_returns_none() {
        // Design decision: malformed JSON degrades to defaults
        // rather than erroring the whole load.
        assert!(parse_ep_options_json("not-json").is_none());
        assert!(parse_ep_options_json("{").is_none());
    }

    #[test]
    fn parse_top_level_non_object_returns_none() {
        // Array or scalar at top level — no sections available.
        assert!(parse_ep_options_json("[]").is_none());
        assert!(parse_ep_options_json("42").is_none());
    }

    #[test]
    fn section_lookup_reads_named_ep() {
        let opts = parse_ep_options_json(r#"{"core-ml":{"compute-units":"cpu-and-gpu"}}"#);
        assert!(opts.is_some());
        let sec = ep_section(opts.as_ref(), "core-ml");
        assert!(sec.is_some());
        assert_eq!(ep_str(sec.unwrap(), "compute-units"), Some("cpu-and-gpu"));
    }

    #[test]
    fn section_lookup_missing_ep_returns_none() {
        let opts = parse_ep_options_json(r#"{"core-ml":{"a":"b"}}"#);
        assert!(ep_section(opts.as_ref(), "web-gpu").is_none());
    }

    #[test]
    fn ep_bool_returns_typed_bool() {
        let opts =
            parse_ep_options_json(r#"{"core-ml":{"enable-on-subgraph":true,"quoted":"true"}}"#);
        let sec = ep_section(opts.as_ref(), "core-ml").unwrap();
        assert_eq!(ep_bool(sec, "enable-on-subgraph"), Some(true));
        // A stringified boolean is NOT a JSON boolean — return None
        // rather than parse the string, so operators find their typo
        // quickly.
        assert_eq!(ep_bool(sec, "quoted"), None);
    }

    #[test]
    fn unknown_keys_are_silently_ignored() {
        // Design decision: unknown keys don't fail the parse; they
        // just don't get applied — forward-compat with future
        // ort-crate builder additions.
        let opts = parse_ep_options_json(
            r#"{"core-ml":{"compute-units":"cpu-and-gpu","future-flag":"whatever"}}"#,
        );
        let sec = ep_section(opts.as_ref(), "core-ml").unwrap();
        assert_eq!(ep_str(sec, "compute-units"), Some("cpu-and-gpu"));
        assert_eq!(ep_str(sec, "future-flag"), Some("whatever"));
    }
}
