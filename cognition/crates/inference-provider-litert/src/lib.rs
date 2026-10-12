//! `inference-provider-litert` — WasmOS-native provider component
//! that exports cognition's generic `tegmentum:ai/inference` seam
//! (see `wit/inference.wit`) and imports the ADR-0004 Layer-1
//! `host:litert-runtime/runtime@0.1.0` primitive (see
//! `wit/deps/host-litert-runtime/litert-runtime.wit`).
//!
//! Fourth sibling to cognition's `inference-provider-ort` /
//! `inference-provider-tvm` and `inference-provider-executorch`.
//! Structurally mirrors the executorch crate — same wasm-gated
//! `Guest` impl idiom, same `#[link_section]` provider-manifest
//! carrier, same 5-arm error-mapping discipline. The two crates
//! differ in which Layer-1 primitive they import.
//!
//! Sibling within cognition: `crates/wasi-nn-litert-component/` —
//! same Layer-1 primitive, exports the standard wasi:nn interface
//! set instead of cognition's richer `tegmentum:ai/inference` seam.
//! That crate takes `.tflite` bytes directly via `graph::load`; this
//! one takes a model NAME and (in v0.2) resolves through the wasmos
//! artifact service. See that crate for the byte-load path today.
//!
//! ## v0.1 stub scope
//!
//! `load(name)` returns `inference-error::model-not-found`
//! unconditionally — there is no name → bytes resolver wired in
//! v0.1. `invoke` is the full forwarder to
//! `host:litert-runtime/runtime.session.run` with tegmentum ↔ host
//! `tensor-data` translation and the 5-arm error mapping, so the
//! moment the resolver lands (v0.2, wasmos artifact-service
//! integration) only `load` changes.
//!
//! ## Delegate default (no execution-target on this seam)
//!
//! `tegmentum:ai/inference` carries no execution-target parameter —
//! contrast wasi:nn's `execution-target` on `graph::load`, which the
//! sibling `wasi-nn-litert-component` translates into
//! `delegate::cpu` / `delegate::gpu-auto`. This provider therefore
//! defaults to `delegate: None` when it eventually calls
//! `host:litert-runtime.session::load` — i.e. "use LiteRT's default
//! execution (built-in CPU interpreter, no delegate)." A future
//! revision can promote a per-workload delegate hint through
//! `provider-parameter` on the model manifest.

// -- WasmOS provider-manifest custom section --------------------------
// ADR-0001 (Decided #3): see `wasi-nn-litert-component/src/lib.rs`
// for the full rationale; same shape.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

// Wasm-target guest impl. Gated so `cargo build` on a native host
// (which doesn't run cargo-component and therefore has no generated
// `src/bindings.rs`) compiles the crate as an empty rlib.
#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "inference-provider-litert",
            path: "../../wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::ai::inference::{
        self as inf, GraphSchema, Guest, GuestModel, InferenceError, ModelManifest, NamedTensor,
    };
    use bindings::host::litert_runtime::runtime as lrt;

    // ────────────────────────────────────────────────────────────────
    // errors
    // ────────────────────────────────────────────────────────────────

    struct AdapterError {
        variant: ErrorVariant,
        message: String,
    }

    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    enum ErrorVariant {
        ModelNotFound,
        UnknownGraph,
        InvalidInput,
        ExecutionFailed,
        Unsupported,
    }

    impl AdapterError {
        fn model_not_found(msg: impl Into<String>) -> Self {
            Self { variant: ErrorVariant::ModelNotFound, message: msg.into() }
        }
        #[allow(dead_code)]
        fn unknown_graph(msg: impl Into<String>) -> Self {
            Self { variant: ErrorVariant::UnknownGraph, message: msg.into() }
        }
        fn invalid_input(msg: impl Into<String>) -> Self {
            Self { variant: ErrorVariant::InvalidInput, message: msg.into() }
        }
        fn execution_failed(msg: impl Into<String>) -> Self {
            Self { variant: ErrorVariant::ExecutionFailed, message: msg.into() }
        }
        fn unsupported(msg: impl Into<String>) -> Self {
            Self { variant: ErrorVariant::Unsupported, message: msg.into() }
        }
    }

    fn err(e: AdapterError) -> InferenceError {
        match e.variant {
            ErrorVariant::ModelNotFound => InferenceError::ModelNotFound(e.message),
            ErrorVariant::UnknownGraph => InferenceError::UnknownGraph(e.message),
            ErrorVariant::InvalidInput => InferenceError::InvalidInput(e.message),
            ErrorVariant::ExecutionFailed => InferenceError::ExecutionFailed(e.message),
            ErrorVariant::Unsupported => InferenceError::Unsupported(e.message),
        }
    }

    /// Map a `host:litert-runtime.runtime-error` onto the
    /// `tegmentum:ai/inference.inference-error` taxonomy. Same
    /// discipline as `inference-provider-executorch`'s
    /// `map_et_error`; different destination-side collapse rule for
    /// invalid-model (see docstring inside).
    fn map_lrt_error(context: &str, e: lrt::RuntimeError) -> AdapterError {
        match e {
            // The caller supplied a NAME (not bytes), so "your bytes
            // are bad" and "we couldn't find your bytes" both surface
            // as model-not-found on the capability side.
            lrt::RuntimeError::InvalidModel(s) => AdapterError::model_not_found(format!(
                "{context}: invalid LiteRT program: {s}"
            )),
            lrt::RuntimeError::InvalidInput(s) => {
                AdapterError::invalid_input(format!("{context}: {s}"))
            }
            lrt::RuntimeError::ExecutionFailed(s) => {
                AdapterError::execution_failed(format!("{context}: {s}"))
            }
            lrt::RuntimeError::Unsupported(s) => {
                AdapterError::unsupported(format!("{context}: {s}"))
            }
            lrt::RuntimeError::InternalError(s) => AdapterError::execution_failed(format!(
                "{context}: host:litert-runtime internal error: {s}"
            )),
        }
    }

    // ────────────────────────────────────────────────────────────────
    // tensor-data translation
    //
    // `tegmentum:ai/inference.tensor-data` has seven arms;
    // `host:litert-runtime.tensor-data` has six (no `uint64`). The
    // extra arm exists on the capability side only for
    // provider-parameter defaults (Inflect's `seed` is naturally
    // `u64`); passing a `uint64` payload to `invoke` surfaces as
    // `unsupported` at the provider boundary. Same shape as the
    // ORT / TVM / ExecuTorch siblings.
    // ────────────────────────────────────────────────────────────────

    fn inf_data_to_lrt(name: &str, d: inf::TensorData) -> Result<lrt::TensorData, AdapterError> {
        Ok(match d {
            inf::TensorData::Float32(v) => lrt::TensorData::Float32(v),
            inf::TensorData::Float16(v) => lrt::TensorData::Float16(v),
            inf::TensorData::Int32(v) => lrt::TensorData::Int32(v),
            inf::TensorData::Int64(v) => lrt::TensorData::Int64(v),
            inf::TensorData::Uint8(v) => lrt::TensorData::Uint8(v),
            inf::TensorData::Int8(v) => lrt::TensorData::Int8(v),
            inf::TensorData::Uint64(_) => {
                return Err(AdapterError::unsupported(format!(
                    "input `{name}`: uint64 tensor payloads aren't supported by \
                     host:litert-runtime; uint64 in \
                     tegmentum:ai/inference.tensor-data exists only for \
                     provider-parameter defaults (see wit/inference.wit \
                     doc-comment)"
                )));
            }
        })
    }

    fn lrt_data_to_inf(d: lrt::TensorData) -> inf::TensorData {
        match d {
            lrt::TensorData::Float32(v) => inf::TensorData::Float32(v),
            lrt::TensorData::Float16(v) => inf::TensorData::Float16(v),
            lrt::TensorData::Int32(v) => inf::TensorData::Int32(v),
            lrt::TensorData::Int64(v) => inf::TensorData::Int64(v),
            lrt::TensorData::Uint8(v) => inf::TensorData::Uint8(v),
            lrt::TensorData::Int8(v) => inf::TensorData::Int8(v),
        }
    }

    fn inf_to_lrt_named(nt: NamedTensor) -> Result<lrt::NamedTensor, AdapterError> {
        let data = inf_data_to_lrt(&nt.name, nt.value.data)?;
        Ok(lrt::NamedTensor {
            name: nt.name,
            value: lrt::Tensor {
                shape: nt.value.shape,
                data,
            },
        })
    }

    fn lrt_to_inf_named(nt: lrt::NamedTensor) -> NamedTensor {
        NamedTensor {
            name: nt.name,
            value: inf::Tensor {
                shape: nt.value.shape,
                data: lrt_data_to_inf(nt.value.data),
            },
        }
    }

    // ────────────────────────────────────────────────────────────────
    // model resource
    //
    // Guest-facing model handle. In v0.1 no instance of this struct
    // is ever constructed — `load(name)` errors before reaching
    // `inf::Model::new(...)`. The struct exists so `Guest::Model`
    // has a concrete Rust type that satisfies `GuestModel`; the v0.2
    // bundle-loader will populate `session` (and eventually
    // `metadata_files` alongside a `manifest.json`) as it does today
    // on the ORT/TVM peers.
    //
    // LiteRT `.tflite` programs carry SignatureDef names and per-
    // signature input/output name lists natively — no external
    // sidecar needed for `graphs()` / `input_names()`. That's the
    // same reason the sibling ORT/ExecuTorch providers can call
    // `session.input_names()` while the TVM provider has to parse
    // `graph-io.json`.
    // ────────────────────────────────────────────────────────────────

    /// Look for the TFLite flatbuffer identifier `TFL3` at offset 4
    /// of the `.tflite` program. Same probe as
    /// `wasi-nn-litert-component::looks_like_tflite`; kept here
    /// (rather than shared through a helper crate) because there is
    /// no such crate today and the probe is nine lines. Unused in
    /// v0.1 — retained under `#[allow(dead_code)]` so it's in place
    /// for the v0.2 bundle loader.
    #[allow(dead_code)]
    fn looks_like_tflite(bytes: &[u8]) -> bool {
        if bytes.len() < 8 {
            return false;
        }
        &bytes[4..8] == b"TFL3"
    }

    pub struct ModelRes {
        /// Registry name the caller passed to `load`. Kept for error
        /// messages that include the model identity.
        pub name: String,
        /// The loaded LiteRT session. `None` in v0.1 because `load`
        /// errors before allocating one; v0.2 populates via
        /// `lrt::Session::load(bytes, /* delegate */ None)`.
        pub session: Option<lrt::Session>,
    }

    impl ModelRes {
        fn session(&self) -> Result<&lrt::Session, AdapterError> {
            self.session.as_ref().ok_or_else(|| {
                AdapterError::execution_failed(format!(
                    "model '{}' has no loaded LiteRT session; \
                     inference-provider-litert v0.1 has no name → bytes \
                     resolver (see wasi-nn-litert-component for byte-load, \
                     or wait for the wasmos artifact-service integration in \
                     v0.2)",
                    self.name
                ))
            })
        }
    }

    struct Component;

    impl Guest for Component {
        type Model = ModelRes;

        fn load(_name: String) -> Result<inf::Model, InferenceError> {
            // v0.1 has no name resolver — the wasmos artifact-service
            // integration that will turn a registry name into `.tflite`
            // bytes lands in v0.2. Callers with bytes in hand today
            // route through the sibling wasi-nn-litert-component,
            // whose `graph::load` takes a `list<graph-builder>`
            // payload.
            Err(err(AdapterError::model_not_found(
                "v0.1 has no name resolver — see wasi-nn-litert-component \
                 for byte-load, or wait for the wasmos artifact-service \
                 integration in v0.2",
            )))
        }

        fn invoke(
            model: inf::ModelBorrow<'_>,
            graph: String,
            inputs: Vec<NamedTensor>,
        ) -> Result<Vec<NamedTensor>, InferenceError> {
            let m: &ModelRes = model.get();
            let session = m.session().map_err(err)?;

            // Marshal caller inputs into host named-tensors. Fails on
            // `uint64` payloads with `unsupported`.
            let lrt_inputs: Vec<lrt::NamedTensor> = inputs
                .into_iter()
                .map(inf_to_lrt_named)
                .collect::<Result<_, _>>()
                .map_err(err)?;

            // LiteRT's `session.run` takes the SIGNATURE NAME as its
            // first argument. The tegmentum:ai/inference "graph"
            // name maps 1:1 to a LiteRT signature name — for the
            // conventional single-signature program this is the
            // empty string; multi-signature exports expose the
            // signature names the exporter recorded.
            let lrt_outputs = session
                .run(&graph, &lrt_inputs)
                .map_err(|e| err(map_lrt_error(&format!("run '{graph}' on '{}'", m.name), e)))?;

            Ok(lrt_outputs.into_iter().map(lrt_to_inf_named).collect())
        }
    }

    impl GuestModel for ModelRes {
        /// Names of the graphs (== LiteRT signatures) this model
        /// exposes. Forwards to the session's own `signature-names`
        /// — `.tflite` programs carry SignatureDef natively. In v0.1
        /// `session` is always `None`, so this returns `[]`. Path
        /// lights up in v0.2 alongside the bundle loader.
        fn graphs(&self) -> Vec<String> {
            self.session
                .as_ref()
                .map(|s| s.signature_names())
                .unwrap_or_default()
        }

        /// Names of the inputs the named signature declares. Returns
        /// `[]` when the session is missing (v0.1) or the signature
        /// is unknown (v0.2+).
        fn input_names(&self, graph: String) -> Vec<String> {
            self.session
                .as_ref()
                .and_then(|s| s.input_names(&graph).ok())
                .unwrap_or_default()
        }

        /// v0.1 returns `None` — a real schema requires either the
        /// bundle's `manifest.json` sidecar (the ORT / TVM sibling
        /// pattern) or a v0.2 primitive-side extension to
        /// `host:litert-runtime.session` that exposes per-input
        /// shape + dtype from the `.tflite`'s SignatureDef. Neither
        /// exists yet. Callers fall back to `input_names` per the
        /// interface contract.
        fn schema(&self, _graph: String) -> Option<GraphSchema> {
            None
        }

        /// v0.1 returns `None` — the full model manifest is a bundle
        /// concern (`manifest.json` alongside the `.tflite` in the
        /// wasmos artifact), and this crate has no bundle loader
        /// today. Lands with the v0.2 artifact-service integration.
        fn manifest(&self) -> Option<ModelManifest> {
            None
        }

        /// v0.1 returns `None` for every key — the metadata surface
        /// is a bundle concern and this crate has no bundle. Lands
        /// with the v0.2 artifact-service integration. Same
        /// filename-keyed convention as the ORT / TVM / ExecuTorch
        /// siblings when it does.
        fn metadata(&self, _key: String) -> Option<Vec<u8>> {
            None
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
} // mod component
