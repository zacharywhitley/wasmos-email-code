//! `inference-provider-ort` — WasmOS-native provider component that
//! exports the generic `tegmentum:ai/inference` seam (see
//! `wit/inference.wit`) and imports `host:onnx-runtime/runtime@0.1.0`
//! (see `wit/deps/host-onnx-runtime/onnx-runtime.wit`).
//!
//! ## Shape and lineage
//!
//! Milestone 7.2 shipped a shape-only wasm carrier — `invoke` returned
//! `execution-failed` because the Rust `ort` crate links against the
//! C++ ONNX Runtime and has no `wasm32-wasip1` build (see
//! `docs/milestone-7-completion.md` §3). The `host:onnx-runtime` plan
//! (this crate's current implementation) supplies the missing native
//! primitive: the wasm provider imports it and forwards.
//!
//! Concretely, this component now:
//!
//!   - reads `encoder.onnx`, `decoder.onnx`, and `config.json` off a
//!     WASI preopen (the M7 mode; `host:artifact-fetch` optional-requires
//!     is future work — see provider-manifest.json),
//!   - calls `session::load(bytes)` on the `host:onnx-runtime/runtime`
//!     import for each of the two ONNX files,
//!   - stores the two session handles alongside the `config.json` bytes
//!     on the `ModelRes` resource that backs the guest-facing
//!     `tegmentum:ai/inference.model`,
//!   - routes `invoke("encoder" | "decoder", inputs)` to
//!     `session.run(inputs)`, translating between the two typed-variant
//!     tensor representations by a value-level copy.
//!
//! The native embedder that satisfies `host:onnx-runtime` still uses
//! the `inflect-ort-kernel` crate at the C++ edge, so the underlying
//! ORT wiring is unchanged; what moved is *where* it lives (behind the
//! Layer-1 primitive rather than behind the Layer-2 capability).
//!
//! ## Model artifact delivery (WASI preopen for now)
//!
//! Model bytes come from a filesystem path — the embedder mounts a
//! directory as a WASI preopen (default `/models` in the composed
//! artifact's namespace) and the component reads the model bundle
//! from `<preopen>/<model-name>/`. The path is overridable via the
//! `INFLECT_MODEL_DIR` environment variable (WASI env). This is the M7
//! shortcut per `docs/milestone-7-plan.md` §3.4;
//! `host:artifact-fetch@0.1.0` (content-addressed digest) is the
//! intended eventual delivery mechanism, wired as an optional-requires
//! in `provider-manifest.json` so the resolver knows it's optional today.
//!
//! ## Bundle-shape autodetect
//!
//! The provider is workload-agnostic — same one component satisfies
//! `tegmentum:ai/inference` for Inflect (encoder + decoder), Detect
//! (single YOLO graph), Embed (single BERT graph), and any future
//! workload that fits either shape. `load(name)` probes the model
//! directory:
//!
//!   - If `encoder.onnx` + `decoder.onnx` exist → two-graph Inflect
//!     shape (graph names `"encoder"` and `"decoder"`).
//!   - Else if `model.onnx` exists → single-graph shape (graph name
//!     `"default"` — matches the convention detect-component and
//!     embed-component both invoke against).
//!   - Else → `model-not-found` with a message naming the layouts.
//!
//! Metadata sidecars (`config.json`, `labels.json`, `tokenizer.json`,
//! any `1_Pooling/config.json` for sentence-transformers models) are
//! read best-effort at load time and exposed via `metadata(key)` by
//! filename. Absent sidecars are absent metadata keys, not errors.

// -- WasmOS provider-manifest custom section ---------------------------
// ADR-0001 (Decided #3): WasmOS's resolver reads a `wasmos-provider-manifest`
// blob from whichever carrier a component ships it in. For a `.wasm`
// component that carrier is a Wasm custom section named
// `wasmos-provider-manifest`. `#[link_section]` on the wasm32 target
// places `static` bytes verbatim into a Wasm custom section whose name is
// the section name; `#[used]` blocks dead-code elimination.
//
// The bytes are the byte-for-byte contents of `provider-manifest.json`
// at the crate root, which is the human-editable ground truth mirrored
// in Cargo.toml's `[package.metadata.wasmos-provider-manifest]` block.
//
// Gated on `target_family = "wasm"` because `link_section` on macOS / ELF
// hosts wants a segment,section pair; the custom-section semantics only
// apply on the wasm target. Native `cargo test` builds don't need it.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

// Wasm-target guest impl — the component body.
#[cfg(target_family = "wasm")]
mod component {
    // manifest.json parser used by the model.schema(graph) impl.
    // Nested inside mod component so it can see `bindings::`
    // directly — the generated bindings module is private to this
    // module. File lives at src/component/manifest.rs (matches the
    // default lookup for `mod X;` inside inline `mod component`).
    mod manifest;
    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it picks
        // up src/bindings.rs even though we're nested inside
        // `mod component`.
        wit_bindgen::generate!({
            world: "inference-provider",
            path: "../../wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::ai::inference::{
        self as inf, Dim, ElementType, ExecutionProvider as InfExecutionProvider,
        ExecutionProviderConfig, GraphSchema, Guest, GuestModel, InferenceError,
        ModelManifest, NamedTensor, TensorSpec,
    };
    use bindings::host::onnx_runtime::runtime as ort;
    // The `host:artifact-service` binding is only referenced when the
    // cargo feature is on. When off, LTO drops the module entirely so
    // the composed .wasm's WIT surface doesn't declare the import.
    #[cfg(feature = "wasmos-artifact-service")]
    use bindings::host::artifact_service::service as art;

    struct Component;

    /// Guest-facing model handle. Owns one `host:onnx-runtime/runtime`
    /// session per graph in Inflect's bundle (encoder + decoder) plus
    /// the raw `config.json` bytes served by `metadata("config.json")`.
    ///
    /// Design note: the sessions are stored as `ort::Session` resource
    /// handles from the imported interface. Dropping the `ModelRes` on
    /// the guest side runs each `Session`'s Drop impl (which the
    /// wit-bindgen-generated code implements via the host's
    /// `session-drop` intrinsic), so the host-side ORT sessions are
    /// released alongside the model. Ordering is well-defined by Rust:
    /// fields drop in declaration order, so `sessions` (the vector of
    /// `ort::Session`) drops before `config_bytes`, and each session
    /// drops in vec order.
    pub struct ModelRes {
        pub name: String,
        /// Metadata sidecars (JSON) discovered at load time. Keyed by
        /// filename; served through `metadata(key)`. Populated with
        /// whichever of `config.json`, `labels.json`, `tokenizer.json`,
        /// `1_Pooling/config.json` actually exist in the bundle dir.
        pub metadata_files: Vec<(String, Vec<u8>)>,
        /// Per-graph sessions. Kept as a Vec of (graph_name, session)
        /// rather than a HashMap so the drop order is deterministic
        /// (matches insertion order — encoder first, then decoder).
        pub sessions: Vec<(String, ort::Session)>,
    }

    impl ModelRes {
        fn session(&self, graph: &str) -> Option<&ort::Session> {
            // Exact match first.
            if let Some(s) = self.sessions.iter().find_map(|(n, s)| (n == graph).then_some(s)) {
                return Some(s);
            }
            // Generic-name fallback: whisper-transcribe-component
            // (and every future guest that follows the same
            // convention) calls `inf::invoke(model, "main", ...)`
            // as its "run this model's main graph" verb, without
            // knowing whether the bundle underneath is single-
            // graph (Detect / Embed) or two-graph (Inflect).  For
            // a single-graph bundle the loaded session is stored
            // under the name "default"; alias "main" to it so the
            // generic verb resolves.
            //
            // For a two-graph bundle "main" is ambiguous — we
            // don't alias it; the caller is expected to pick
            // "encoder" or "decoder" explicitly, and a Whisper-
            // style caller wouldn't be loading a two-graph bundle
            // in the first place (each of whisper's two calls
            // targets a single-graph bundle by design).
            if graph == "main" && self.sessions.len() == 1 {
                return Some(&self.sessions[0].1);
            }
            None
        }

        fn manifest_bytes(&self) -> Option<&[u8]> {
            self.metadata_files
                .iter()
                .find(|(k, _)| k == "manifest.json")
                .map(|(_, v)| v.as_slice())
        }
    }

    /// Known metadata sidecar filenames the provider will surface via
    /// `metadata(key)` when present in the bundle dir. Absent files are
    /// simply absent from the map — not errors.
    ///
    /// `manifest.json` is included so `metadata("manifest.json")` and
    /// `schema(graph)` both work off the same bytes read once at load.
    const METADATA_FILENAMES: &[&str] = &[
        "manifest.json",
        "config.json",
        "labels.json",
        "tokenizer.json",
        "1_Pooling/config.json",
        // whisper-transcribe-component reads this via
        // `model.metadata("preprocessor_config.json")` for its
        // mel-spectrogram frontend (sample rate, n_fft, hop_length,
        // feature_size, n_samples).  Added 2026-09-23 during the
        // first live whisper transcription end-to-end run — the
        // metadata read miss was the last blocker after the
        // wasip1+adapter compose fix.
        "preprocessor_config.json",
        // Same class — HF instruct-tuned LLMs (Generate capability)
        // ship this alongside config.json with decoding defaults.
        "generation_config.json",
        // MONAI Bundle convention — the bundle manifest lives at
        // `configs/metadata.json` (num_classes, output_channel_def,
        // network_data_format) and the postprocess/preprocess
        // description at `configs/inference.json`. Cognition consumers
        // downstream of monai-wasm's `MedicalPipeline` read both to
        // build a multi-class pipeline; without the read here they
        // see `None` on every lookup and fall back to defaults.
        "configs/metadata.json",
        "configs/inference.json",
    ];

    /// Resolve the on-disk directory for a given model name. Follows
    /// `docs/milestone-7-plan.md` §3.4 — WASI preopen with
    /// `INFLECT_MODEL_DIR` override.
    ///
    /// The wasm-target env-var read uses `std::env::var`, which resolves
    /// against WASI env when the component is instantiated with one.
    /// Unset → the conventional `/models/<name>` preopen path.
    fn model_dir_for(name: &str) -> String {
        let base = std::env::var("INFLECT_MODEL_DIR").unwrap_or_else(|_| "/models".into());
        let base = base.trim_end_matches('/').to_string();
        format!("{base}/{name}")
    }

    /// Read one of the model's files. Off the WASI preopen by default;
    /// through `host:artifact-service.lookup("<model>/<file>").read()` when
    /// the `wasmos-artifact-service` cargo feature is on (m5.6 Step 6/7
    /// pattern). `model` is the bundle name (`load()`'s `name`); `dir` is
    /// the resolved on-disk directory used for the fs path and for the
    /// error message. Any I/O failure surfaces as
    /// `inference-error::model-not-found` per the interface contract.
    fn read_file(model: &str, dir: &str, filename: &str) -> Result<Vec<u8>, InferenceError> {
        #[cfg(feature = "wasmos-artifact-service")]
        {
            let _ = dir;
            let name = format!("{model}/{filename}");
            let handle = art::lookup(&name, "").map_err(|e| {
                InferenceError::ModelNotFound(format!(
                    "host:artifact-service lookup '{name}' failed: {e:?}; ensure the \
                     embedder registered a satisfier (native: FsRootBackend at the \
                     model directory; adopt: configureAdoptPipeline({{ artifactServiceBackend }}))"
                ))
            })?;
            handle.read().map_err(|e| {
                InferenceError::ModelNotFound(format!(
                    "host:artifact-service read '{name}' failed: {e:?}"
                ))
            })
        }
        #[cfg(not(feature = "wasmos-artifact-service"))]
        {
            let _ = model;
            let path = format!("{dir}/{filename}");
            // `std::fs::read` goes through `read_to_end`'s doubling-growth
            // Vec pattern.  For large models (100 MB+) through a wasip2 →
            // wasmos:browser/opfs chain where `metadata()` may not report
            // the real file size, the Vec can grow past the wasm32
            // signed-pointer boundary and trip `cabi_realloc`'s "beyond end
            // of memory" trap.  Pre-size exactly from `metadata().len()`
            // (which hits `wasi:filesystem/types.File.stat` → opfs
            // `file-handle.stat`, both of which DO report length) and read
            // chunks straight into the sized buffer so peak memory is 1×
            // file size, not 2×.
            use std::io::Read;
            let mut file = std::fs::File::open(&path).map_err(|e| {
                InferenceError::ModelNotFound(format!(
                    "opening '{path}' failed: {e}; ensure the embedder \
                     mounted a WASI preopen exposing the model directory, \
                     or set INFLECT_MODEL_DIR"
                ))
            })?;
            let size = file
                .metadata()
                .map(|m| m.len() as usize)
                .unwrap_or(0);
            // ALWAYS read in a fixed 1 MiB block regardless of the
            // target buffer size.  Rationale: when the preopen is a
            // wasi-browser-fs component (second-stage browser-composed
            // artifact), each `fs::File::read(buf)` lowers to
            // `wasi:io/streams.input-stream.blocking-read(max_bytes)`,
            // and the serving component (`wasi_browser_io.wasm`) has to
            // allocate `max_bytes` in ITS linear memory to return the
            // list<u8>.  Passing the full remaining tail (hundreds of
            // MB) trips `wasi_browser_io`'s own `cabi_realloc` with
            // "realloc return: beyond end of memory".  A 1 MiB cap
            // forces N small WIT-level returns and keeps every
            // provider component's peak allocation bounded.
            let mut buf: Vec<u8> = Vec::new();
            if size > 0 {
                buf.try_reserve_exact(size).map_err(|e| {
                    InferenceError::ModelNotFound(format!(
                        "reserving {size} bytes for '{path}' failed: {e}"
                    ))
                })?;
                buf.resize(size, 0);
                let mut off = 0usize;
                while off < size {
                    let end = core::cmp::min(off + (1 << 20), size);
                    let n = file.read(&mut buf[off..end]).map_err(|e| {
                        InferenceError::ModelNotFound(format!(
                            "chunked read of '{path}' at offset {off} failed: {e}"
                        ))
                    })?;
                    if n == 0 {
                        return Err(InferenceError::ModelNotFound(format!(
                            "chunked read of '{path}' hit EOF at {off} \
                             (expected {size} bytes)"
                        )));
                    }
                    off += n;
                }
            } else {
                let mut chunk = vec![0u8; 1 << 20];
                loop {
                    let n = file.read(&mut chunk).map_err(|e| {
                        InferenceError::ModelNotFound(format!(
                            "chunked read of '{path}' failed: {e}"
                        ))
                    })?;
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
            Ok(buf)
        }
    }

    /// Best-effort probe/read of an optional file — returns `None` on any
    /// I/O error rather than propagating. Used both for metadata sidecars
    /// where absence is a signal, and for bundle-shape autodetect where
    /// each candidate is tried in turn. Under `wasmos-artifact-service`,
    /// `not-found` from the satisfier maps to `None`; other errors also
    /// map to `None` so the caller falls through to the next candidate
    /// (the fs path swallows all errors identically today).
    fn try_read_file(model: &str, dir: &str, filename: &str) -> Option<Vec<u8>> {
        #[cfg(feature = "wasmos-artifact-service")]
        {
            let _ = dir;
            let name = format!("{model}/{filename}");
            art::lookup(&name, "").ok().and_then(|h| h.read().ok())
        }
        #[cfg(not(feature = "wasmos-artifact-service"))]
        {
            // Delegate to `read_file` so the pre-sized / chunked read
            // path (which avoids wasm32's realloc-wraparound trap on
            // 100 MB+ files through wasi-browser-fs → opfs) applies
            // here too.
            read_file(model, dir, filename).ok()
        }
    }

    /// Map a `runtime-error` from the imported `host:onnx-runtime`
    /// interface to the `inference-error` exposed on our exported
    /// `tegmentum:ai/inference` interface. Not 1:1 — the primitive-side
    /// `invalid-model` collapses to `model-not-found` on the capability
    /// side (the caller supplied a name, not bytes, so
    /// "your bytes are bad" and "we couldn't find your bytes" surface
    /// as the same failure), and `internal-error` gets bucketed with
    /// `execution-failed`.
    fn ort_err_to_inference(context: &str, e: ort::RuntimeError) -> InferenceError {
        match e {
            ort::RuntimeError::InvalidModel(s) => {
                InferenceError::ModelNotFound(format!("{context}: invalid model: {s}"))
            }
            ort::RuntimeError::InvalidInput(s) => {
                InferenceError::InvalidInput(format!("{context}: {s}"))
            }
            ort::RuntimeError::ExecutionFailed(s) => {
                InferenceError::ExecutionFailed(format!("{context}: {s}"))
            }
            ort::RuntimeError::Unsupported(s) => {
                InferenceError::Unsupported(format!("{context}: {s}"))
            }
            ort::RuntimeError::InternalError(s) => {
                InferenceError::ExecutionFailed(format!("{context}: host internal error: {s}"))
            }
        }
    }

    /// Slice 2 of the metadata surface: derive a
    /// `tegmentum:ai/inference.graph-schema` from a loaded ORT
    /// session's `input-schemas` / `output-schemas` calls.  Called
    /// by `Model::schema(graph)` when no `manifest.json` sidecar
    /// declares the graph — the ORT-side declaration is a strictly
    /// less-informative source (no role, no doc, symbolic dims are
    /// unnamed), but it's authoritative on shape + dtype and lets
    /// guests adapt to model shape without carrying a manifest.
    ///
    /// Returns `None` if the host produces empty schema lists (older
    /// hosts, or non-tensor-only graphs whose entries all fell out
    /// of the schema filter — see the L1 `extract_schema` doc).
    /// Callers then fall back to `input_names` for the discoverability-
    /// only path.
    fn schema_from_session(session: &ort::Session) -> Option<GraphSchema> {
        let inputs: Vec<TensorSpec> = session
            .input_schemas()
            .into_iter()
            .map(ort_schema_to_tensor_spec)
            .collect();
        let outputs: Vec<TensorSpec> = session
            .output_schemas()
            .into_iter()
            .map(ort_schema_to_tensor_spec)
            .collect();
        if inputs.is_empty() && outputs.is_empty() {
            return None;
        }
        Some(GraphSchema { inputs, outputs })
    }

    /// Lift one L1 `tensor-schema` to the L2 `tensor-spec`.  L2 has
    /// three fields L1 doesn't carry (role, doc, optional): each
    /// defaults to the "no manifest info" value.
    fn ort_schema_to_tensor_spec(s: ort::TensorSchema) -> TensorSpec {
        TensorSpec {
            name: s.name,
            dtype: ort_element_type_to_inf(s.dtype),
            shape: s.shape.into_iter().map(ort_dim_to_inf).collect(),
            role: None,
            doc: None,
            optional: false,
        }
    }

    /// L1 `element-type` → L2 `element-type` — identity on the six
    /// shared variants.  L2's `uint64` is unreachable here (the L1
    /// enum doesn't have it, so ORT can never surface it via this
    /// path).
    fn ort_element_type_to_inf(e: ort::ElementType) -> ElementType {
        match e {
            ort::ElementType::Float32 => ElementType::Float32,
            ort::ElementType::Float16 => ElementType::Float16,
            ort::ElementType::Int32 => ElementType::Int32,
            ort::ElementType::Int64 => ElementType::Int64,
            ort::ElementType::Uint8 => ElementType::Uint8,
            ort::ElementType::Int8 => ElementType::Int8,
        }
    }

    /// L1 `dim` → L2 `dim`.  L1 only has `fixed(N) | symbolic`;
    /// L2's `batch` and named `symbolic(name)` are manifest-only —
    /// unnamed symbolic dims from ORT map to `symbolic("dyn")`
    /// uniformly.  Callers that want batch semantics fall back to
    /// the "outermost axis is batch" convention (or read the
    /// manifest for a richer answer).
    fn ort_dim_to_inf(d: ort::Dim) -> Dim {
        match d {
            ort::Dim::Fixed(n) => Dim::Fixed(n),
            ort::Dim::Symbolic => Dim::Symbolic("dyn".into()),
        }
    }

    /// Translate a `tegmentum:ai/inference.tensor-data` payload down
    /// to `host:onnx-runtime.tensor-data`. Fallible because
    /// `tegmentum:ai/inference.tensor-data` declares `uint64`
    /// (used for `provider-parameter.default` on Inflect's `seed`)
    /// but the layer-1 ORT variant doesn't — the failure surfaces as
    /// `unsupported` with the offending slot name to the caller.
    fn inf_data_to_ort(name: &str, d: inf::TensorData) -> Result<ort::TensorData, InferenceError> {
        Ok(match d {
            inf::TensorData::Float32(v) => ort::TensorData::Float32(v),
            inf::TensorData::Float16(v) => ort::TensorData::Float16(v),
            inf::TensorData::Int32(v) => ort::TensorData::Int32(v),
            inf::TensorData::Int64(v) => ort::TensorData::Int64(v),
            inf::TensorData::Uint8(v) => ort::TensorData::Uint8(v),
            inf::TensorData::Int8(v) => ort::TensorData::Int8(v),
            inf::TensorData::Uint64(_) => {
                return Err(InferenceError::Unsupported(format!(
                    "input `{name}`: uint64 tensor payloads aren't supported by host:onnx-runtime; \
                     uint64 in tegmentum:ai/inference.tensor-data exists only for \
                     provider-parameter defaults (see wit/inference.wit doc-comment)"
                )));
            }
        })
    }

    fn ort_data_to_inf(d: ort::TensorData) -> inf::TensorData {
        // Layer-1 ORT tensor-data has no uint64, so this direction is
        // total — every ort variant maps to an inf variant.
        match d {
            ort::TensorData::Float32(v) => inf::TensorData::Float32(v),
            ort::TensorData::Float16(v) => inf::TensorData::Float16(v),
            ort::TensorData::Int32(v) => inf::TensorData::Int32(v),
            ort::TensorData::Int64(v) => inf::TensorData::Int64(v),
            ort::TensorData::Uint8(v) => inf::TensorData::Uint8(v),
            ort::TensorData::Int8(v) => inf::TensorData::Int8(v),
        }
    }

    fn inf_to_ort_named(nt: NamedTensor) -> Result<ort::NamedTensor, InferenceError> {
        let data = inf_data_to_ort(&nt.name, nt.value.data)?;
        Ok(ort::NamedTensor {
            name: nt.name,
            value: ort::Tensor {
                shape: nt.value.shape,
                data,
            },
        })
    }

    fn ort_to_inf_named(nt: ort::NamedTensor) -> NamedTensor {
        NamedTensor {
            name: nt.name,
            value: inf::Tensor {
                shape: nt.value.shape,
                data: ort_data_to_inf(nt.value.data),
            },
        }
    }

    /// Parse the caller's execution-provider preference from the WASI
    /// env-var `INFERENCE_PROVIDER_ORT_EP` (Slice C, 2026-09-25).  A
    /// comma-separated fallback list, matching
    /// `host:onnx-runtime.session-options.execution-providers` order
    /// semantics.  Recognized tokens (case-insensitive, `_`/`-`
    /// interchangeable):
    ///
    ///   * `cpu` | `default` — default builder (host picks CPU).
    ///   * `coreml` | `core-ml` — macOS Neural Engine + Metal GPU.
    ///   * `webgpu` | `web-gpu` — WebGPU EP (Linux/Windows/wasm32 when
    ///     the host was built `--features webgpu`; otherwise the host
    ///     returns `runtime-error::unsupported` and the caller falls
    ///     through to the next entry).
    ///   * `directml`, `cuda`, `tensorrt` | `tensor-rt` — reserved,
    ///     forwarded as-is; unsupported by the host today.
    ///
    /// Unset / empty / a pure `cpu` list returns `None`, keeping the
    /// pre-Slice-C `session::load` fast path unchanged.  Unknown tokens
    /// are ignored (forward-compat with future EP enum additions).
    ///
    /// See `docs/spec/host-onnx-runtime-execution-providers.md` §3.3
    /// for the design rationale (env-var shim ahead of a semantic
    /// `tegmentum:ai/inference` extension).
    fn ep_config_from_env() -> Option<ort::SessionOptions> {
        let raw = std::env::var("INFERENCE_PROVIDER_ORT_EP").ok()?;
        let eps: Vec<ort::ExecutionProvider> = raw
            .split(',')
            .filter_map(|tok| {
                match tok.trim().to_ascii_lowercase().replace('_', "-").as_str() {
                    "" | "cpu" | "default" => Some(ort::ExecutionProvider::Cpu),
                    "coreml" | "core-ml" => Some(ort::ExecutionProvider::CoreMl),
                    "webgpu" | "web-gpu" => Some(ort::ExecutionProvider::WebGpu),
                    "directml" => Some(ort::ExecutionProvider::Directml),
                    "cuda" => Some(ort::ExecutionProvider::Cuda),
                    "tensorrt" | "tensor-rt" => Some(ort::ExecutionProvider::TensorRt),
                    _ => None,
                }
            })
            .collect();
        // A pure `cpu`-only list is functionally identical to `load`;
        // return None so the caller hits the fast path.
        if eps.is_empty() || eps.iter().all(|ep| matches!(ep, ort::ExecutionProvider::Cpu)) {
            return None;
        }
        // Slice C.1 (2026-09-25): per-EP JSON options.  Design doc
        // `docs/spec/host-onnx-runtime-execution-providers.md` §2 spec's
        // the schema — a top-level object keyed by EP name.  Passed
        // through unchanged; the host parses + applies.  Absent env
        // var == empty JSON == host defaults.
        let ep_options_json =
            std::env::var("INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON").unwrap_or_default();
        Some(ort::SessionOptions {
            execution_providers: eps,
            ep_options_json,
        })
    }

    /// Slice C.2 (2026-09-25): dispatch to `ort::Session::load` or
    /// `ort::Session::load_with_options` based on the caller-supplied
    /// `SessionOptions` (from `Guest::load-with-options`) or, on
    /// `None`, the env-var shim (`ep_config_from_env`) so pre-C.2
    /// callers keep working unchanged.  A caller-supplied `Some(opts)`
    /// takes precedence over the env-var — the WIT surface is the
    /// primary caller-facing knob.
    fn load_session_with(
        model_bytes: &[u8],
        ctx: &str,
        options: Option<&ort::SessionOptions>,
    ) -> Result<ort::Session, InferenceError> {
        let resolved = options.cloned().or_else(ep_config_from_env);
        match resolved {
            Some(opts) => ort::Session::load_with_options(model_bytes, &opts)
                .map_err(|e| ort_err_to_inference(ctx, e)),
            None => ort::Session::load(model_bytes)
                .map_err(|e| ort_err_to_inference(ctx, e)),
        }
    }

    /// Translate the semantic WIT `execution-provider-config`
    /// (Slice C.2) into the layer-1 `host:onnx-runtime.session-options`
    /// shape.  Interface-side EP variant maps directly to the L1
    /// variant (both were designed to match); XNNPACK is the one
    /// enum entry the L1 side doesn't declare (host takes it via the
    /// env-var shim), so it's silently dropped from the config here
    /// — the fallthrough EPs behind it still apply.  Empty
    /// `providers` list produces `None` (the fast path picks up the
    /// env-var shim if set, else CPU-default).
    fn wit_ep_config_to_ort(
        config: &ExecutionProviderConfig,
    ) -> Option<ort::SessionOptions> {
        let providers: Vec<ort::ExecutionProvider> = config
            .providers
            .iter()
            .filter_map(|ep| match ep {
                InfExecutionProvider::Cpu => Some(ort::ExecutionProvider::Cpu),
                InfExecutionProvider::CoreMl => Some(ort::ExecutionProvider::CoreMl),
                InfExecutionProvider::WebGpu => Some(ort::ExecutionProvider::WebGpu),
                InfExecutionProvider::Directml => Some(ort::ExecutionProvider::Directml),
                InfExecutionProvider::Cuda => Some(ort::ExecutionProvider::Cuda),
                InfExecutionProvider::TensorRt => Some(ort::ExecutionProvider::TensorRt),
                // XNNPACK isn't in the L1 host WIT.  Drop silently
                // rather than fail — callers may include it as a
                // fallback that only matters when the host build
                // picks it up via the env-var shim.
                InfExecutionProvider::Xnnpack => None,
            })
            .collect();
        // Empty or CPU-only maps to None so the caller hits the
        // pre-Slice-C fast path (byte-identical to `session::load`).
        if providers.is_empty()
            || providers.iter().all(|ep| matches!(ep, ort::ExecutionProvider::Cpu))
        {
            return None;
        }
        Some(ort::SessionOptions {
            execution_providers: providers,
            ep_options_json: config.options_json.clone(),
        })
    }

    /// Shared bundle-shape autodetect body.  Used by both `load`
    /// (config=None → env-var fallback) and `load-with-options`
    /// (config=Some(caller-provided)).
    fn load_bundle(
        name: &str,
        options: Option<&ort::SessionOptions>,
    ) -> Result<inf::Model, InferenceError> {
        let dir = model_dir_for(name);
        let sessions = if let Some(encoder_bytes) =
            try_read_file(name, &dir, "encoder.onnx")
        {
            let decoder_bytes = read_file(name, &dir, "decoder.onnx")?;
            let encoder = load_session_with(
                &encoder_bytes,
                &format!("encoder for '{name}'"),
                options,
            )?;
            let decoder = load_session_with(
                &decoder_bytes,
                &format!("decoder for '{name}'"),
                options,
            )?;
            vec![
                ("encoder".to_string(), encoder),
                ("decoder".to_string(), decoder),
            ]
        } else if let Some(model_bytes) =
            ["model.onnx", "onnx/model.onnx", "models/model.onnx"]
                .iter()
                .find_map(|rel| try_read_file(name, &dir, rel))
        {
            let session = load_session_with(
                &model_bytes,
                &format!("model for '{name}'"),
                options,
            )?;
            vec![("default".to_string(), session)]
        } else {
            return Err(InferenceError::ModelNotFound(format!(
                "no bundle shape matched at '{dir}'; provider looks for \
                 `encoder.onnx` + `decoder.onnx` (two-graph shape) or \
                 `model.onnx` (single-graph shape). Ensure the embedder \
                 mounted a WASI preopen exposing the model directory, \
                 or set INFLECT_MODEL_DIR."
            )));
        };
        let metadata_files: Vec<(String, Vec<u8>)> = METADATA_FILENAMES
            .iter()
            .filter_map(|fname| {
                try_read_file(name, &dir, fname).map(|b| (fname.to_string(), b))
            })
            .collect();
        Ok(inf::Model::new(ModelRes {
            name: name.to_string(),
            metadata_files,
            sessions,
        }))
    }

    impl Guest for Component {
        type Model = ModelRes;

        fn load(name: String) -> Result<inf::Model, InferenceError> {
            // Slice C.2 refactor: bundle-shape autodetect body now
            // lives in `load_bundle` which both this verb and
            // `load-with-options` share.  `None` picks up the
            // pre-Slice-C.2 env-var shim in `load_session_with`.
            load_bundle(&name, None)
        }

        fn load_with_options(
            name: String,
            config: Option<ExecutionProviderConfig>,
        ) -> Result<inf::Model, InferenceError> {
            // Slice C.2 (2026-09-25): semantic EP-config surface.
            // Translate the caller's WIT config to ort's typed
            // `SessionOptions` and thread through to the same
            // `load_bundle` body `load` uses.  `None` config is
            // functionally identical to `load(name)`; `Some({})`
            // with an empty providers list also falls back
            // (via `wit_ep_config_to_ort`'s CPU-only shortcut).
            let opts = config.as_ref().and_then(wit_ep_config_to_ort);
            load_bundle(&name, opts.as_ref())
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

            let ort_inputs: Vec<ort::NamedTensor> = inputs
                .into_iter()
                .map(inf_to_ort_named)
                .collect::<Result<_, _>>()?;

            let outputs = session
                .run(&ort_inputs)
                .map_err(|e| ort_err_to_inference(&format!("run '{graph}' on '{}'", m.name), e))?;

            Ok(outputs.into_iter().map(ort_to_inf_named).collect())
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

        /// Return the schema for `graph`.
        ///
        /// Two-source merge (see docs/model-manifest-schema.md):
        ///
        ///   1. If the bundle carries `manifest.json` AND it declares
        ///      `graph`, use it — the manifest is authoritative (roles,
        ///      docs, named symbolic dims, per-slot `optional` flag).
        ///   2. Otherwise fall back to the native ORT introspection
        ///      exposed by `host:onnx-runtime@0.1.0` slice 1a/1b:
        ///      `session.input-schemas()` + `output-schemas()` yield
        ///      declared dtype + shape.  Roles, docs, and `optional`
        ///      default to empty/false — those live in the manifest.
        ///
        /// Returns `None` only when neither source has anything to say:
        /// the graph isn't loaded AND no manifest declares it.
        fn schema(&self, graph: String) -> Option<GraphSchema> {
            if let Some(bytes) = self.manifest_bytes() {
                if let Some(schema) = manifest::schema_for_graph(bytes, &graph) {
                    return Some(schema);
                }
            }
            let session = self.session(&graph)?;
            schema_from_session(session)
        }

        /// Return the full model manifest — same manifest.json bytes,
        /// full record instead of just one graph's schema.
        fn manifest(&self) -> Option<ModelManifest> {
            let bytes = self.manifest_bytes()?;
            manifest::parse(bytes)
        }

        fn metadata(&self, key: String) -> Option<Vec<u8>> {
            self.metadata_files
                .iter()
                .find(|(k, _)| k == &key)
                .map(|(_, v)| v.clone())
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
} // mod component
