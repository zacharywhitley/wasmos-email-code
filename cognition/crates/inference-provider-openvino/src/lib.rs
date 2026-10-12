//! `inference-provider-openvino` — WasmOS-native provider component
//! that exports the generic `tegmentum:ai/inference` seam (see
//! `wit/inference.wit`) and imports `host:openvino-runtime/runtime@0.1.0`.
//!
//! Fifth engine sibling to `inference-provider-{ort,tvm,executorch,
//! litert}` — same exported seam, different Layer-1 primitive on the
//! import side.  Cognition Phase 2N slice 3
//! (`docs/spec/cognition-openvino.md` §0.3).
//!
//! # This first-cut scope
//!
//! Bundle shape: **single-graph** only.  The provider probes
//! `<model-dir>/<name>/model.onnx` and `<model-dir>/<name>/onnx/
//! model.onnx` (HF-release layout — same paths inference-provider-ort
//! walks).  Two-graph encoder + decoder shape and metadata sidecars
//! land as follow-on slices — the wiring proves out with just the
//! single-graph path.
//!
//! Model directory: env-var `COGNITION_OPENVINO_MODEL_DIR` (default
//! `/models`), following the sibling providers' `INFLECT_MODEL_DIR`
//! convention.
//!
//! Compile device: env-var `COGNITION_OPENVINO_DEVICE` (default
//! `"CPU"`).  Values pass through opaque — `"CPU"`, `"GPU"`, `"NPU"`,
//! `"AUTO"`, `"HETERO:GPU,CPU"` — the Layer-1 primitive forwards
//! whatever the caller (via env) provides.
//!
//! Metadata / schema / manifest APIs return `None` in this slice.
//! `graphs()` and `input_names()` are backed by the Layer-1 primitive's
//! `session::input_names` — always accurate; no manifest needed.

// -- WasmOS provider-manifest custom section ---------------------------
// ADR-0001 (Decided #3): WasmOS's resolver reads a
// `wasmos-provider-manifest` blob from a Wasm custom section by that
// name.  `#[link_section]` on wasm32 places `static` bytes into a
// custom section; `#[used]` blocks dead-code elimination.
//
// Native `cargo test` builds skip this because `link_section` on
// macOS / ELF wants a segment,section pair; the custom-section
// semantics only apply on the wasm target.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "inference-provider-openvino",
            path: "../../wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::ai::inference::{
        self as inf, ExecutionProviderConfig, GraphSchema, Guest, GuestModel, InferenceError,
        ModelManifest, NamedTensor,
    };
    use bindings::host::openvino_runtime::runtime as ov;

    struct Component;

    /// Guest-facing model handle.  Owns one
    /// `host:openvino-runtime/runtime.session` per graph in the
    /// bundle (single-graph shape in this first cut).  Dropping
    /// the `ModelRes` on the guest side runs each `Session`'s
    /// Drop impl, releasing the host-side OpenVINO compiled model
    /// + infer request.
    pub struct ModelRes {
        pub name: String,
        pub sessions: Vec<(String, ov::Session)>,
    }

    impl ModelRes {
        fn session(&self, graph: &str) -> Option<&ov::Session> {
            self.sessions
                .iter()
                .find_map(|(n, s)| (n == graph).then_some(s))
        }
    }

    fn model_dir_for(name: &str) -> String {
        let base =
            std::env::var("COGNITION_OPENVINO_MODEL_DIR").unwrap_or_else(|_| "/models".into());
        let base = base.trim_end_matches('/').to_string();
        format!("{base}/{name}")
    }

    fn device_string() -> String {
        std::env::var("COGNITION_OPENVINO_DEVICE").unwrap_or_else(|_| "CPU".into())
    }

    fn try_read_file(dir: &str, filename: &str) -> Option<Vec<u8>> {
        std::fs::read(format!("{dir}/{filename}")).ok()
    }

    /// Map a `runtime-error` from the imported `host:openvino-runtime`
    /// interface to the `inference-error` exposed on our exported
    /// `tegmentum:ai/inference` interface.  Same mapping the ORT
    /// sibling uses (byte-identical variant sets on both sides).
    fn ov_err_to_inference(context: &str, e: ov::RuntimeError) -> InferenceError {
        match e {
            ov::RuntimeError::InvalidModel(s) => {
                InferenceError::ModelNotFound(format!("{context}: invalid model: {s}"))
            }
            ov::RuntimeError::InvalidInput(s) => {
                InferenceError::InvalidInput(format!("{context}: {s}"))
            }
            ov::RuntimeError::ExecutionFailed(s) => {
                InferenceError::ExecutionFailed(format!("{context}: {s}"))
            }
            ov::RuntimeError::Unsupported(s) => {
                InferenceError::Unsupported(format!("{context}: {s}"))
            }
            ov::RuntimeError::InternalError(s) => {
                InferenceError::ExecutionFailed(format!("{context}: host internal error: {s}"))
            }
        }
    }

    /// Translate a `tegmentum:ai/inference.tensor-data` payload down
    /// to `host:openvino-runtime.tensor-data`.  Fallible because
    /// `tegmentum:ai/inference.tensor-data` declares `uint64`
    /// (provider-parameter defaults) but the Layer-1 OpenVINO variant
    /// doesn't — matches the sibling ORT provider's contract exactly.
    fn inf_data_to_ov(
        name: &str,
        d: inf::TensorData,
    ) -> Result<ov::TensorData, InferenceError> {
        Ok(match d {
            inf::TensorData::Float32(v) => ov::TensorData::Float32(v),
            inf::TensorData::Float16(v) => ov::TensorData::Float16(v),
            inf::TensorData::Int32(v) => ov::TensorData::Int32(v),
            inf::TensorData::Int64(v) => ov::TensorData::Int64(v),
            inf::TensorData::Uint8(v) => ov::TensorData::Uint8(v),
            inf::TensorData::Int8(v) => ov::TensorData::Int8(v),
            inf::TensorData::Uint64(_) => {
                return Err(InferenceError::Unsupported(format!(
                    "input `{name}`: uint64 tensor payloads aren't supported by \
                     host:openvino-runtime; uint64 in tegmentum:ai/inference.tensor-data \
                     exists only for provider-parameter defaults (see wit/inference.wit)"
                )));
            }
        })
    }

    fn ov_data_to_inf(d: ov::TensorData) -> inf::TensorData {
        match d {
            ov::TensorData::Float32(v) => inf::TensorData::Float32(v),
            ov::TensorData::Float16(v) => inf::TensorData::Float16(v),
            ov::TensorData::Int32(v) => inf::TensorData::Int32(v),
            ov::TensorData::Int64(v) => inf::TensorData::Int64(v),
            ov::TensorData::Uint8(v) => inf::TensorData::Uint8(v),
            ov::TensorData::Int8(v) => inf::TensorData::Int8(v),
        }
    }

    fn inf_to_ov_named(nt: NamedTensor) -> Result<ov::NamedTensor, InferenceError> {
        let data = inf_data_to_ov(&nt.name, nt.value.data)?;
        Ok(ov::NamedTensor {
            name: nt.name,
            value: ov::Tensor {
                shape: nt.value.shape,
                data,
            },
        })
    }

    fn ov_to_inf_named(nt: ov::NamedTensor) -> NamedTensor {
        NamedTensor {
            name: nt.name,
            value: inf::Tensor {
                shape: nt.value.shape,
                data: ov_data_to_inf(nt.value.data),
            },
        }
    }

    impl Guest for Component {
        type Model = ModelRes;

        fn load(name: String) -> Result<inf::Model, InferenceError> {
            let dir = model_dir_for(&name);
            let device = device_string();

            // Single-graph shape only in this first cut.  HF ONNX-
            // release convention: try `model.onnx` at the bundle
            // root first, then `onnx/model.onnx` (nomic-embed and
            // similar).  Two-graph encoder+decoder shape is a
            // follow-on slice.
            let model_bytes = ["model.onnx", "onnx/model.onnx"]
                .iter()
                .find_map(|rel| try_read_file(&dir, rel))
                .ok_or_else(|| {
                    InferenceError::ModelNotFound(format!(
                        "no `model.onnx` or `onnx/model.onnx` at '{dir}'.  Ensure the \
                         embedder mounted a WASI preopen exposing the model directory, \
                         or set COGNITION_OPENVINO_MODEL_DIR."
                    ))
                })?;

            let session = ov::Session::load(&model_bytes, &device).map_err(|e| {
                ov_err_to_inference(&format!("model for '{name}' on device '{device}'"), e)
            })?;

            Ok(inf::Model::new(ModelRes {
                name,
                sessions: vec![("default".to_string(), session)],
            }))
        }

        fn load_with_options(
            name: String,
            _config: Option<ExecutionProviderConfig>,
        ) -> Result<inf::Model, InferenceError> {
            // OpenVINO's device selection is env-driven
            // (COGNITION_OPENVINO_DEVICE, see crate doc-comment);
            // the inference-level execution-provider vocabulary is
            // ONNX-oriented and doesn't currently map to OpenVINO
            // plugin names. For now `load_with_options` is a
            // straight alias — a follow-on slice can thread
            // specific config values through.
            Self::load(name)
        }

        fn invoke(
            model: inf::ModelBorrow<'_>,
            graph: String,
            inputs: Vec<NamedTensor>,
        ) -> Result<Vec<NamedTensor>, InferenceError> {
            let m: &ModelRes = model.get();
            let session = m.session(&graph).ok_or_else(|| {
                InferenceError::UnknownGraph(format!(
                    "graph '{graph}' not in model '{}'; graphs: {:?}",
                    m.name,
                    m.sessions.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>()
                ))
            })?;

            let ov_inputs: Vec<ov::NamedTensor> = inputs
                .into_iter()
                .map(inf_to_ov_named)
                .collect::<Result<_, _>>()?;

            let outputs = session
                .run(&ov_inputs)
                .map_err(|e| ov_err_to_inference(&format!("run '{graph}' on '{}'", m.name), e))?;

            Ok(outputs.into_iter().map(ov_to_inf_named).collect())
        }
    }

    impl GuestModel for ModelRes {
        fn graphs(&self) -> Vec<String> {
            self.sessions.iter().map(|(n, _)| n.clone()).collect()
        }

        fn input_names(&self, graph: String) -> Vec<String> {
            self.session(&graph)
                .map(|s| s.input_names())
                .unwrap_or_default()
        }

        /// Schema returns `None` in the first cut — see the crate
        /// doc-comment.  Callers fall back to `input_names()`.  A
        /// follow-on slice can add manifest.json parsing paralleling
        /// the ORT provider.
        fn schema(&self, _graph: String) -> Option<GraphSchema> {
            None
        }

        fn manifest(&self) -> Option<ModelManifest> {
            None
        }

        fn metadata(&self, _key: String) -> Option<Vec<u8>> {
            None
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
