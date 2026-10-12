//! `inference-provider-executorch` — WasmOS-native provider component
//! that exports cognition's generic `tegmentum:ai/inference` seam (see
//! `wit/deps/tegmentum-ai/inference.wit`) and imports the ADR-0004
//! Layer-1 `host:executorch-runtime/runtime@0.1.0` primitive (see
//! `wit/deps/host-executorch-runtime/executorch-runtime.wit`).
//!
//! Third sibling to cognition's `inference-provider-ort` and
//! `inference-provider-tvm`. Structurally mirrors the TVM crate — same
//! wasm-gated `Guest` impl idiom, same `#[link_section]`
//! provider-manifest carrier, same 5-arm error-mapping discipline. The
//! two crates differ in which Layer-1 primitive they import, and this
//! crate is a v0.1 shape-only stub on the load-name path while
//! `inference-provider-tvm` implements a full WASI-preopen bundle
//! loader.
//!
//! Sibling within THIS repo: `crates/wasi-nn-executorch-component/` —
//! same Layer-1 primitive, exports the standard wasi:nn interface set
//! instead of cognition's richer `tegmentum:ai/inference` seam. That
//! crate takes `.pte` bytes directly via `graph::load`; this one takes
//! a model NAME and (in v0.2) resolves through the wasmos artifact
//! service. See that crate for the byte-load path today.
//!
//! ## v0.1 stub scope
//!
//! `load(name)` returns `inference-error::model-not-found`
//! unconditionally — there is no name → bytes resolver wired in v0.1.
//! `invoke` is the full forwarder to
//! `host:executorch-runtime/runtime.session.run` with tegmentum ↔ host
//! `tensor-data` translation and the 5-arm error mapping, so the
//! moment the resolver lands (v0.2, wasmos artifact-service
//! integration) only `load` changes.
//!
//! ## Delegate default (no execution-target on this seam)
//!
//! `tegmentum:ai/inference` carries no execution-target parameter —
//! contrast wasi:nn's `execution-target` on `graph::load`, which the
//! sibling `wasi-nn-executorch-component` translates into
//! `delegate::cpu` / `delegate::gpu-auto`. This provider therefore
//! defaults to `delegate: None` when it eventually calls
//! `host:executorch-runtime.session::load` — i.e. "honor whatever
//! partitioning the `.pte` was exported with." A future revision can
//! promote a per-workload delegate hint through
//! `provider-parameter` on the model manifest.
//!
//! ## Model resource stubs
//!
//! `graphs()` and `input_names(graph)` forward to the loaded ExecuTorch
//! session's own introspection when a session exists (i.e. once `load`
//! actually returns one in v0.2 — `.pte` programs carry method names
//! and per-method input/output name lists natively). `schema()`,
//! `manifest()`, and `metadata(key)` all return `None` in v0.1 with a
//! doc comment explaining why — a real implementation requires
//! model-bundle metadata (`manifest.json`, config sidecars) that is
//! not present in a raw `.pte`. Those land alongside the v0.2 bundle
//! loader.
//!
//! ## Follow-up
//!
//! The repo root `README.md` still describes only
//! `wasi-nn-executorch-component`. Update it to name this crate as the
//! second Layer-2 leg of the ExecuTorch story once this file's
//! interface stabilises.

// -- WasmOS provider-manifest custom section --------------------------
// ADR-0001 (Decided #3): WasmOS's resolver reads a
// `wasmos-provider-manifest` blob from whichever carrier a component
// ships it in. For a `.wasm` component that carrier is a Wasm custom
// section named `wasmos-provider-manifest`. `#[link_section]` on the
// wasm32 target places `static` bytes verbatim into a Wasm custom
// section whose name is the section name; `#[used]` blocks dead-code
// elimination.
//
// The bytes are the byte-for-byte contents of `provider-manifest.json`
// at the crate root, which is the human-editable ground truth mirrored
// in Cargo.toml's `[package.metadata.wasmos-provider-manifest]` block.
//
// Gated on `target_family = "wasm"` because `link_section` on macOS /
// ELF hosts wants a segment,section pair; the custom-section semantics
// only apply on the wasm target. Native `cargo test` builds don't need
// it. Same shape as `wasi-nn-executorch-component/src/lib.rs` and
// cognition's `inference-provider-tvm/src/lib.rs`.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

// Wasm-target guest impl. Gated so `cargo build` on a native host
// (which doesn't run cargo-component and therefore has no generated
// `src/bindings.rs`) compiles the crate as an empty rlib. Same gate
// pattern as `wasi-nn-executorch-component` and cognition's
// `inference-provider-tvm`.
#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "inference-provider-executorch",
            path: "../../wit",
            generate_all,
        });
    }

    // The `host:artifact-service` binding is only referenced when the
    // cargo feature is on. When off, LTO drops the module entirely so
    // the composed .wasm's WIT surface doesn't declare the import.
    #[cfg(feature = "wasmos-artifact-service")]
    use bindings::host::artifact_service::service as art;
    use bindings::exports::tegmentum::ai::inference::{
        self as inf, ExecutionProvider, ExecutionProviderConfig, GraphSchema, Guest, GuestModel,
        InferenceError, ModelManifest, NamedTensor,
    };
    use bindings::host::executorch_runtime::runtime as et;

    // ────────────────────────────────────────────────────────────────
    // errors
    //
    // Adapter-owned error record. Every failure site in this crate
    // constructs one via `AdapterError::*` named constructors; the
    // wrapping `err()` helper lifts it into the `InferenceError`
    // variant the exported interface returns. Same idiom as
    // `wasi-nn-executorch-component::AdapterError` — kept nominally
    // separate from `InferenceError` because the sibling wasi:nn crate
    // has a resource-wrapped `error` type that hangs off this same
    // struct, and keeping the shape aligned means a future refactor
    // that unifies the two providers over a shared error type is a
    // rename, not a redesign.
    // ────────────────────────────────────────────────────────────────

    struct AdapterError {
        variant: ErrorVariant,
        message: String,
    }

    /// Discriminator picking which `InferenceError` arm the adapter
    /// error lifts into. Mirrors the wasi:nn sibling's `ErrorCode`
    /// field on `AdapterError` — same shape, different taxonomy
    /// (`tegmentum:ai/inference` has five arms, wasi:nn has eight).
    ///
    /// `UnknownGraph` is currently unreachable from `invoke` because
    /// ExecuTorch conflates "unknown method" with `invalid-input` at
    /// the host boundary; a v0.2 pre-check that validates
    /// `graph in graphs()` before calling `session.run` will
    /// resurrect it. Left in place so the full 5-arm mapping to
    /// `InferenceError` is present.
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
        /// Reserved for a v0.2 pre-graph-check. See the
        /// `ErrorVariant::UnknownGraph` docstring for the rationale.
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

    /// Lift an `AdapterError` into the exported-interface
    /// `InferenceError` variant. Same wrapper role as
    /// `wasi-nn-executorch-component::err`; different destination
    /// because this crate returns bare variants rather than a
    /// resource-wrapped error handle.
    fn err(e: AdapterError) -> InferenceError {
        match e.variant {
            ErrorVariant::ModelNotFound => InferenceError::ModelNotFound(e.message),
            ErrorVariant::UnknownGraph => InferenceError::UnknownGraph(e.message),
            ErrorVariant::InvalidInput => InferenceError::InvalidInput(e.message),
            ErrorVariant::ExecutionFailed => InferenceError::ExecutionFailed(e.message),
            ErrorVariant::Unsupported => InferenceError::Unsupported(e.message),
        }
    }

    /// Map a `host:executorch-runtime.runtime-error` onto the
    /// `tegmentum:ai/inference.inference-error` taxonomy. Not 1:1 —
    /// the primitive-side `invalid-model` collapses to
    /// `model-not-found` on the capability side (the caller supplied
    /// a name, not bytes, so "your bytes are bad" and "we couldn't
    /// find your bytes" surface as the same failure), and
    /// `internal-error` gets bucketed with `execution-failed`.
    ///
    /// Same discipline as `inference-provider-ort`'s
    /// `ort_err_to_inference` and `inference-provider-tvm`'s
    /// `tvm_err_to_inference`. Also aligns with the sibling wasi:nn
    /// crate's `map_et_error` — same source variant, different
    /// destination taxonomy.
    fn map_et_error(context: &str, e: et::RuntimeError) -> AdapterError {
        match e {
            et::RuntimeError::InvalidModel(s) => AdapterError::model_not_found(format!(
                "{context}: invalid ExecuTorch program: {s}"
            )),
            et::RuntimeError::InvalidInput(s) => {
                AdapterError::invalid_input(format!("{context}: {s}"))
            }
            et::RuntimeError::ExecutionFailed(s) => {
                AdapterError::execution_failed(format!("{context}: {s}"))
            }
            et::RuntimeError::Unsupported(s) => {
                AdapterError::unsupported(format!("{context}: {s}"))
            }
            et::RuntimeError::InternalError(s) => AdapterError::execution_failed(format!(
                "{context}: host:executorch-runtime internal error: {s}"
            )),
        }
    }

    // ────────────────────────────────────────────────────────────────
    // tensor-data translation
    //
    // `tegmentum:ai/inference.tensor-data` has seven arms;
    // `host:executorch-runtime.tensor-data` has six (no `uint64`).
    // The extra arm exists on the capability side only for
    // provider-parameter defaults (Inflect's `seed` is naturally
    // `u64`); passing a `uint64` payload to `invoke` surfaces as
    // `unsupported` at the provider boundary. Same shape as the ORT /
    // TVM siblings' `inf_data_to_ort` / `inf_data_to_tvm`.
    // ────────────────────────────────────────────────────────────────

    fn inf_data_to_et(name: &str, d: inf::TensorData) -> Result<et::TensorData, AdapterError> {
        Ok(match d {
            inf::TensorData::Float32(v) => et::TensorData::Float32(v),
            inf::TensorData::Float16(v) => et::TensorData::Float16(v),
            inf::TensorData::Int32(v) => et::TensorData::Int32(v),
            inf::TensorData::Int64(v) => et::TensorData::Int64(v),
            inf::TensorData::Uint8(v) => et::TensorData::Uint8(v),
            inf::TensorData::Int8(v) => et::TensorData::Int8(v),
            inf::TensorData::Uint64(_) => {
                return Err(AdapterError::unsupported(format!(
                    "input `{name}`: uint64 tensor payloads aren't supported by \
                     host:executorch-runtime; uint64 in \
                     tegmentum:ai/inference.tensor-data exists only for \
                     provider-parameter defaults (see wit/inference.wit \
                     doc-comment)"
                )));
            }
        })
    }

    fn et_data_to_inf(d: et::TensorData) -> inf::TensorData {
        // Layer-1 host:executorch-runtime tensor-data has no uint64,
        // so this direction is total — every host variant maps to an
        // inf variant. Same shape as `ort_data_to_inf`.
        match d {
            et::TensorData::Float32(v) => inf::TensorData::Float32(v),
            et::TensorData::Float16(v) => inf::TensorData::Float16(v),
            et::TensorData::Int32(v) => inf::TensorData::Int32(v),
            et::TensorData::Int64(v) => inf::TensorData::Int64(v),
            et::TensorData::Uint8(v) => inf::TensorData::Uint8(v),
            et::TensorData::Int8(v) => inf::TensorData::Int8(v),
        }
    }

    fn inf_to_et_named(nt: NamedTensor) -> Result<et::NamedTensor, AdapterError> {
        let data = inf_data_to_et(&nt.name, nt.value.data)?;
        Ok(et::NamedTensor {
            name: nt.name,
            value: et::Tensor {
                shape: nt.value.shape,
                data,
            },
        })
    }

    fn et_to_inf_named(nt: et::NamedTensor) -> NamedTensor {
        NamedTensor {
            name: nt.name,
            value: inf::Tensor {
                shape: nt.value.shape,
                data: et_data_to_inf(nt.value.data),
            },
        }
    }

    // ────────────────────────────────────────────────────────────────
    // model resource
    //
    // Guest-facing model handle. In v0.1 no instance of this struct
    // is ever constructed — `load(name)` errors before reaching
    // `inf::Model::new(...)`. The struct exists so `Guest::Model` has
    // a concrete Rust type that satisfies `GuestModel`; the v0.2
    // bundle-loader will populate `session` (and eventually
    // `metadata_files` alongside a `manifest.json`) as it does today
    // on the ORT/TVM peers.
    //
    // `graphs()` and `input_names(graph)` are wired against the
    // session's own introspection because ExecuTorch `.pte` programs
    // carry method names and per-method input/output signatures
    // natively — no external sidecar needed. That's the same reason
    // the sibling ORT provider can call `session.input_names()` while
    // the TVM provider has to parse `graph-io.json`: ExecuTorch is on
    // the ORT side of that split.
    // ────────────────────────────────────────────────────────────────

    /// Look for the presence of the four flatbuffer identifiers
    /// ExecuTorch has shipped to date at offset 4 of the `.pte`
    /// program. Same probe as `wasi-nn-executorch-component::
    /// looks_like_pte`; kept here (rather than shared through a
    /// helper crate) because there is no such crate today and the
    /// probe is nine lines.
    ///
    /// Unused in v0.1 — retained under `#[allow(dead_code)]` so it's
    /// in place for the v0.2 bundle loader.
    #[allow(dead_code)]
    fn looks_like_pte(bytes: &[u8]) -> bool {
        if bytes.len() < 8 {
            return false;
        }
        &bytes[4..8] == b"ET12" || &bytes[4..8] == b"ET11" || {
            // Fallback: any non-empty program the runtime can parse.
            // Real rejection happens in `session.load`.
            true
        }
    }

    pub struct ModelRes {
        /// Registry name the caller passed to `load`. Kept for error
        /// messages that include the model identity.
        pub name: String,
        /// The loaded ExecuTorch session. `None` in v0.1 because
        /// `load` errors before allocating one; v0.2 populates via
        /// `et::Session::load(bytes, /* delegate */ None)`.
        pub session: Option<et::Session>,
    }

    impl ModelRes {
        fn session(&self) -> Result<&et::Session, AdapterError> {
            self.session.as_ref().ok_or_else(|| {
                // Path is unreachable in v0.1 — `load` never returns
                // an `inf::Model` handle to the caller, so no
                // `invoke` call can reach here. Kept as a real error
                // rather than `unreachable!()` so a v0.2 loader that
                // half-populates a `ModelRes` fails loudly and
                // routably.
                AdapterError::execution_failed(format!(
                    "model '{}' has no loaded ExecuTorch session; \
                     inference-provider-executorch v0.1 has no name → bytes \
                     resolver (see wasi-nn-executorch-component for byte-load; \
                     host:artifact-service@0.2.0 WIT is landed per wasmos \
                     ADR-0028, wiring lands in m5.6 Steps 6-7)",
                    self.name
                ))
            })
        }
    }

    struct Component;

    impl Guest for Component {
        type Model = ModelRes;

        fn load(name: String) -> Result<inf::Model, InferenceError> {
            #[cfg(feature = "wasmos-artifact-service")]
            {
                // m5.6 Steps 6-7: fetch `.pte` bytes via
                // `host:artifact-service.lookup("<name>/model.pte").read()`
                // and construct a real ExecuTorch session. Lookup key
                // matches the ORT/TVM sibling convention (bundle-relative
                // path from the model dir) — the native satisfier
                // (FsRootBackend rooted at the model dir) and the adopt
                // satisfier (fetch backend rooted at /adopt/models) both
                // resolve `<name>/model.pte` the same way.
                let key = format!("{name}/model.pte");
                let handle = art::lookup(&key, "").map_err(|e| {
                    err(AdapterError::model_not_found(format!(
                        "host:artifact-service lookup '{key}' failed: {e:?}; ensure the \
                         embedder registered a satisfier (native: FsRootBackend at the \
                         model directory; adopt: configureAdoptPipeline({{ artifactServiceBackend }}))"
                    )))
                })?;
                let bytes = handle.read().map_err(|e| {
                    err(AdapterError::model_not_found(format!(
                        "host:artifact-service read '{key}' failed: {e:?}"
                    )))
                })?;
                let session = et::Session::load(&bytes, None).map_err(|e| {
                    err(map_et_error(&format!("session::load for '{name}'"), e))
                })?;
                Ok(inf::Model::new(ModelRes {
                    name,
                    session: Some(session),
                }))
            }
            #[cfg(not(feature = "wasmos-artifact-service"))]
            {
                let _ = name;
                // v0.1 has no name resolver. host:artifact-service@0.2.0
                // (wasmos ADR-0028) provides lookup(name) -> artifact.read();
                // enable the `wasmos-artifact-service` cargo feature to
                // route this path through it (m5.6 Steps 6-7). Callers
                // with bytes in hand today route through the sibling
                // wasi-nn-executorch-component, whose `graph::load` takes
                // a `list<graph-builder>` payload. Same shape as
                // `wasi-nn-executorch-component::GraphGuest::load_by_name`.
                Err(err(AdapterError::model_not_found(
                    "v0.1 has no name resolver — see wasi-nn-executorch-component \
                     for byte-load; enable the `wasmos-artifact-service` cargo \
                     feature to wire host:artifact-service@0.2.0 lookup(name).read() \
                     (wasmos ADR-0028, m5.6 Steps 6-7)",
                )))
            }
        }

        fn load_with_options(
            name: String,
            config: Option<ExecutionProviderConfig>,
        ) -> Result<inf::Model, InferenceError> {
            // Slice C.2 (2026-09-25) addition to `tegmentum:ai/inference`.
            // ExecuTorch's `.pte` files carry EP selection at export
            // time (partition graphs onto delegates like XNNPACK /
            // CoreML / Metal / MPS / Vulkan).  `LoadBackendOptionsMap`
            // configures already-partitioned backends but does not
            // enable a backend that wasn't compiled in.  Honour
            // `None` and CPU-only configs; refuse other providers
            // per the WIT contract's `unsupported` clause rather
            // than silently ignoring the request.  Native-side
            // (executorch-runtime-native) already carries the full
            // WGPUFeatureName → LoadBackendOptionsMap translation.
            if let Some(cfg) = config.as_ref() {
                let non_cpu_requested = cfg
                    .providers
                    .iter()
                    .any(|p| !matches!(p, ExecutionProvider::Cpu));
                if non_cpu_requested {
                    return Err(InferenceError::Unsupported(
                        "inference-provider-executorch: EP selection is baked into the .pte at \
                         export time; only cpu-only or unset config is honoured, non-cpu \
                         execution providers are not runtime-selectable via this WIT surface"
                            .into(),
                    ));
                }
            }
            <Component as Guest>::load(name)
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
            let et_inputs: Vec<et::NamedTensor> = inputs
                .into_iter()
                .map(inf_to_et_named)
                .collect::<Result<_, _>>()
                .map_err(err)?;

            // ExecuTorch's `session.run` takes the METHOD NAME as its
            // first argument. The tegmentum:ai/inference "graph" name
            // maps 1:1 to an ExecuTorch method name — for the
            // conventional `torch.export`ed program this is
            // `"forward"`; multi-method exports (encoder + decoder
            // splits, training loops) expose the method names the
            // exporter recorded. See
            // wit/deps/host-executorch-runtime/executorch-runtime.wit's
            // `session::run` doc for the underlying semantics.
            //
            // ExecuTorch does not carry a distinguishable
            // "unknown-method" error variant — a missing method
            // surfaces as `invalid-input` at the host boundary. We
            // let `map_et_error` route that through the standard
            // arm; callers that need to distinguish
            // `unknown-graph` from `invalid-input` can pre-check
            // via `model.graphs()`.
            let et_outputs = session
                .run(&graph, &et_inputs)
                .map_err(|e| err(map_et_error(&format!("run '{graph}' on '{}'", m.name), e)))?;

            Ok(et_outputs.into_iter().map(et_to_inf_named).collect())
        }
    }

    impl GuestModel for ModelRes {
        /// Names of the graphs (== ExecuTorch methods) this model
        /// exposes. Forwards to the session's own `method-names` —
        /// `.pte` programs carry this natively.
        ///
        /// In v0.1 `session` is always `None`, so this returns `[]`.
        /// Path lights up in v0.2 alongside the bundle loader.
        fn graphs(&self) -> Vec<String> {
            self.session
                .as_ref()
                .map(|s| s.method_names())
                .unwrap_or_default()
        }

        /// Names of the inputs the named method declares. Forwards to
        /// the session's `input-names`. Returns `[]` when the session
        /// is missing (v0.1) or the method is unknown (v0.2+).
        fn input_names(&self, graph: String) -> Vec<String> {
            self.session
                .as_ref()
                .and_then(|s| s.input_names(&graph).ok())
                .unwrap_or_default()
        }

        /// v0.1 returns `None` — a real schema requires either the
        /// bundle's `manifest.json` sidecar (the ORT / TVM sibling
        /// pattern) or a v0.2 primitive-side extension to
        /// `host:executorch-runtime.session` that exposes per-input
        /// shape + dtype from the `.pte`'s EValue signature. Neither
        /// exists yet. Callers fall back to `input_names` per the
        /// interface contract.
        fn schema(&self, _graph: String) -> Option<GraphSchema> {
            None
        }

        /// v0.1 returns `None` — the full model manifest is a bundle
        /// concern (`manifest.json` alongside the `.pte` in the
        /// wasmos artifact), and this crate has no bundle loader
        /// today. Wiring lands with m5.6 Steps 6-7 (host:artifact-service@0.2.0
        /// per wasmos ADR-0028).
        fn manifest(&self) -> Option<ModelManifest> {
            None
        }

        /// v0.1 returns `None` for every key — the metadata surface
        /// (config.json, labels.json, tokenizer.json, ...) is a
        /// bundle concern and this crate has no bundle. Wiring lands
        /// with m5.6 Steps 6-7 (host:artifact-service@0.2.0 per
        /// wasmos ADR-0028). Same filename-keyed convention as the
        /// ORT / TVM siblings when it does.
        fn metadata(&self, _key: String) -> Option<Vec<u8>> {
            None
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
} // mod component
