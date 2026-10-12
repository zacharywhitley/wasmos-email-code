//! `inference-provider-tvm` — WasmOS-native provider component that
//! exports the generic `tegmentum:ai/inference` seam and imports
//! `host:tvm-runtime/runtime@0.1.0`. Sibling to
//! `inference-provider-ort`; different ADR-0004 Layer-1 primitive on
//! the C++ edge, same portable capability facade on the caller side.
//!
//! ## Shape and lineage
//!
//! Milestone 9 shipped a shape-only wasm carrier that returned
//! `execution-failed` from `invoke` because TVM's native runtime
//! can't link inside a `wasm32-wasip1` component. `docs/host-tvm-runtime-plan.md`
//! (this crate's current implementation) supplies the missing native
//! primitive: the wasm provider imports it and forwards.
//!
//! Concretely, this component now:
//!
//!   - reads `encoder.so`, `decoder.so`, `config.json`, and
//!     `graph-io.json` off a WASI preopen (matching the M7 mode used
//!     by `inference-provider-ort`),
//!   - calls `session::load(bytes)` on the `host:tvm-runtime/runtime`
//!     import for each `.so`,
//!   - stores the session handles alongside the parsed graph-io metadata
//!     on the `ModelRes` resource that backs the guest-facing
//!     `tegmentum:ai/inference.model`,
//!   - routes `invoke(graph, inputs)` to `session.run(positional_tensors)`
//!     after (a) padding each input up to the compiled shape from
//!     `graph-io.json` and (b) applying the y_mask-driven output
//!     truncation that reconciles the compiled shape-generality with
//!     the caller's ORT-native shapes. Both transforms live wasm-side;
//!     the host stays generic per the plan §2.
//!
//! ## Model artifact delivery (WASI preopen for now)
//!
//! Same convention as `inference-provider-ort`: the embedder mounts a
//! directory as a WASI preopen (default `/models` in the composed
//! artifact's namespace) and the component reads the model bundle from
//! `<preopen>/<model-name>/`. Overridable via `INFLECT_MODEL_DIR`.
//!
//! ## Bundle-shape autodetect
//!
//! Mirrors `inference-provider-ort`'s autodetect (commit 2427aab) —
//! same three shapes:
//!
//!   - If `encoder.so` + `decoder.so` exist → two-graph Inflect shape
//!     (graph names `"encoder"` and `"decoder"`).
//!   - Else if `model.so` exists → single-graph shape (graph name
//!     `"default"`).
//!   - Else → `model-not-found`.
//!
//! `graph-io.json` sidecar is mandatory in every case — TVM's Relax VM
//! `main` takes positional inputs, and the sidecar is the only source
//! of truth for name↔position mapping (see
//! `docs/host-tvm-runtime-plan.md` §1). Metadata sidecars
//! (`config.json`, `labels.json`, `tokenizer.json`,
//! `1_Pooling/config.json`) are read best-effort and served via
//! `metadata(key)`.

// -- WasmOS provider-manifest custom section ---------------------------
// ADR-0001 (Decided #3): WasmOS's resolver reads a `wasmos-provider-manifest`
// blob from whichever carrier a component ships it in. For a `.wasm`
// component that carrier is a Wasm custom section of the same name.
// Gated on `target_family = "wasm"` because `link_section` on macOS /
// ELF hosts wants a segment,section pair; the custom-section semantics
// only apply on the wasm target. Same shape as
// `inference-provider-ort/src/lib.rs`.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

// Wasm-target guest impl — the component body.
#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "inference-provider-tvm",
            path: "../../wit",
            generate_all,
        });
    }

    // manifest.json parser used by the model.schema(graph) impl. TVM
    // has no native introspection, so the manifest is the ONLY source
    // of schema (cf. inference-provider-ort, where ONNX metadata is
    // authoritative on dtype + fixed shape once host:onnx-runtime
    // exposes it). File lives at src/component/manifest.rs.
    mod manifest;

    use std::collections::HashMap;

    // The `host:artifact-service` binding is only referenced when the
    // cargo feature is on. When off, LTO drops the module entirely so
    // the composed .wasm's WIT surface doesn't declare the import.
    #[cfg(feature = "wasmos-artifact-service")]
    use bindings::host::artifact_service::service as art;
    use bindings::exports::tegmentum::ai::inference::{
        self as inf, ExecutionProvider, ExecutionProviderConfig, GraphSchema, Guest, GuestModel,
        InferenceError, ModelManifest, NamedTensor,
    };
    use bindings::host::tvm_runtime::runtime as tvm;

    struct Component;

    /// Guest-facing model handle. Owns one `host:tvm-runtime/runtime`
    /// session per graph in the bundle (encoder + decoder, or a single
    /// `default` for single-graph workloads) plus the parsed
    /// `graph-io.json` metadata (positional input order + compiled
    /// shapes) and metadata sidecars (`config.json`, ...).
    ///
    /// Same shape as `inference-provider-ort`'s `ModelRes`, plus
    /// `graph_io` — TVM needs it wasm-side for shape reconciliation
    /// (`inference-provider-ort` doesn't because ORT's `run` is named
    /// and shape-tolerant).
    pub struct ModelRes {
        pub name: String,
        pub metadata_files: Vec<(String, Vec<u8>)>,
        /// Per-graph sessions. Kept as a Vec of (graph_name, session)
        /// rather than a HashMap so drop order is deterministic
        /// (matches insertion order — encoder first, then decoder).
        pub sessions: Vec<(String, tvm::Session)>,
        /// Per-graph IO metadata parsed from `graph-io.json`. Same key
        /// set as `sessions`. Positional input order (`inputs`) is
        /// authoritative for `session::run` calls; per-input compile
        /// shape (`inputs[i].shape`) drives the pad step; output order
        /// (`outputs`) drives the naming of return values.
        pub graph_io: HashMap<String, GraphIo>,
    }

    /// Parsed `graph-io.json` fragment for one graph. Struct copy of
    /// the kernel's private version so the wasm side owns the schema.
    #[derive(Clone)]
    pub struct GraphIo {
        pub inputs: Vec<InputSpec>,
        pub outputs: Vec<String>,
    }

    #[derive(Clone)]
    pub struct InputSpec {
        pub name: String,
        pub shape: Vec<i64>,
        /// Optional declared dtype for this input. When present, the
        /// provider coerces the caller-supplied `TensorData` payload to
        /// this dtype at `invoke` time (see `coerce_input_dtype`). Absent
        /// = no coercion (backwards-compat with older graph-io.json /
        /// runtime-input-schema.json sidecars that don't declare dtype).
        ///
        /// Populated from either graph-io.json's `dtype` field per input
        /// (when the compile script writes it) or from an override
        /// sidecar (`runtime-input-schema.json`) that carries dtypes the
        /// composed RUNTIME actually expects — needed for the
        /// full-WebGPU variant whose encoder tar was compiled with
        /// UINT32/INT32 inputs (post-patch_encoder.py Pass 2) while the
        /// caller (`inflect-component`) still emits INT64.
        pub dtype: Option<String>,
    }

    impl ModelRes {
        fn session(&self, graph: &str) -> Option<&tvm::Session> {
            self.sessions
                .iter()
                .find_map(|(n, s)| (n == graph).then_some(s))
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
    /// simply absent from the map — not errors. Matches
    /// `inference-provider-ort`'s list, plus `manifest.json` for
    /// `model.schema(graph)` and `graph-io.json` for TVM's positional-
    /// to-named mapping (already read separately, listed here so
    /// `metadata("graph-io.json")` also works).
    const METADATA_FILENAMES: &[&str] = &[
        "manifest.json",
        "graph-io.json",
        "config.json",
        "labels.json",
        "tokenizer.json",
        "1_Pooling/config.json",
    ];

    fn model_dir_for(name: &str) -> String {
        let base = std::env::var("INFLECT_MODEL_DIR").unwrap_or_else(|_| "/models".into());
        let base = base.trim_end_matches('/').to_string();
        format!("{base}/{name}")
    }

    /// See `inference-provider-ort::read_file` for the design note. Same
    /// pattern here: `model` is the bundle name (used to build the
    /// artifact-service lookup key `<model>/<filename>`); `dir` is the
    /// resolved on-disk directory used for the fs-path fallback and for
    /// error messages.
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
            std::fs::read(&path).map_err(|e| {
                InferenceError::ModelNotFound(format!(
                    "reading '{path}' failed: {e}; ensure the embedder \
                     mounted a WASI preopen exposing the model directory, \
                     or set INFLECT_MODEL_DIR"
                ))
            })
        }
    }

    fn try_read_file(model: &str, dir: &str, filename: &str) -> Option<Vec<u8>> {
        #[cfg(feature = "wasmos-artifact-service")]
        {
            let _ = dir;
            let name = format!("{model}/{filename}");
            art::lookup(&name, "").ok().and_then(|h| h.read().ok())
        }
        #[cfg(not(feature = "wasmos-artifact-service"))]
        {
            let _ = model;
            std::fs::read(format!("{dir}/{filename}")).ok()
        }
    }

    /// Cheap existence probe — returns `true` iff `path` resolves and
    /// can be opened. Used at the per-graph `.so` sites where the file
    /// has to be present under the preopen but its bytes are never
    /// consumed (the Layer-1 `host:tvm-runtime` `session::load`
    /// discards its argument — kernels enter the wasm world at link
    /// time via the system-library pattern under USE_WASI_SDK; dlopen
    /// is unavailable; see the `session::load` doc in
    /// `crates/tvm-runtime-component/src/lib.rs`). Historically the
    /// autodetect called `std::fs::read` here and paid ~40 MB per tar
    /// just to feed the sink, which dominated wall-clock in the
    /// Node+JSPI VITS run. Mirrors the fix that landed in
    /// `wasi-nn-tvm-component` (commits 0585956 + 10bfa99).
    ///
    /// Uses `File::open` rather than `std::fs::metadata` because the
    /// latter traps at `wasi_stack.wasm::stat-at` under Node+JSPI as of
    /// 2026-08-10; `File::open` routes through `path_open` (implemented
    /// by the shim without trapping) and the handle drops immediately
    /// after the `.is_ok()` check so no bytes cross the wasm boundary.
    fn path_exists(path: &str) -> bool {
        std::fs::File::open(path).is_ok()
    }

    /// Map `runtime-error` from the imported `host:tvm-runtime`
    /// interface to `inference-error` on the exported
    /// `tegmentum:ai/inference` interface. Same discipline as
    /// `inference-provider-ort`'s tvm_err_to_inference: not 1:1 —
    /// `invalid-model` collapses to `model-not-found` (the caller
    /// supplied a name, not bytes), and `internal-error` gets bucketed
    /// with `execution-failed`.
    fn tvm_err_to_inference(context: &str, e: tvm::RuntimeError) -> InferenceError {
        match e {
            tvm::RuntimeError::InvalidModel(s) => {
                InferenceError::ModelNotFound(format!("{context}: invalid model: {s}"))
            }
            tvm::RuntimeError::InvalidInput(s) => {
                InferenceError::InvalidInput(format!("{context}: {s}"))
            }
            tvm::RuntimeError::ExecutionFailed(s) => {
                InferenceError::ExecutionFailed(format!("{context}: {s}"))
            }
            tvm::RuntimeError::Unsupported(s) => {
                InferenceError::Unsupported(format!("{context}: {s}"))
            }
            tvm::RuntimeError::InternalError(s) => {
                InferenceError::ExecutionFailed(format!("{context}: host internal error: {s}"))
            }
        }
    }

    /// Translate a `tegmentum:ai/inference.tensor-data` payload down
    /// to `host:tvm-runtime.tensor-data`. Fallible because
    /// `tegmentum:ai/inference.tensor-data` declares `uint64` (for
    /// provider-parameter defaults like Inflect's `seed`) but the
    /// layer-1 TVM variant doesn't — surfaces as `unsupported` with
    /// the offending positional index in the message.
    fn inf_data_to_tvm(pos: usize, d: inf::TensorData) -> Result<tvm::TensorData, InferenceError> {
        Ok(match d {
            inf::TensorData::Float32(v) => tvm::TensorData::Float32(v),
            inf::TensorData::Float16(v) => tvm::TensorData::Float16(v),
            inf::TensorData::Int32(v) => tvm::TensorData::Int32(v),
            inf::TensorData::Int64(v) => tvm::TensorData::Int64(v),
            inf::TensorData::Uint8(v) => tvm::TensorData::Uint8(v),
            inf::TensorData::Int8(v) => tvm::TensorData::Int8(v),
            inf::TensorData::Uint64(_) => {
                return Err(InferenceError::Unsupported(format!(
                    "input at position {pos}: uint64 tensor payloads aren't supported by \
                     host:tvm-runtime; uint64 in tegmentum:ai/inference.tensor-data exists \
                     only for provider-parameter defaults (see wit/inference.wit doc-comment)"
                )));
            }
        })
    }

    fn tvm_data_to_inf(d: tvm::TensorData) -> inf::TensorData {
        // Layer-1 TVM tensor-data has no uint64, so this direction is
        // total for every variant EXCEPT uint32 (added at the M14
        // follow-on for input-side coercion — no VITS graph currently
        // returns a uint32 tensor, but if a future one does the layer-2
        // `tegmentum:ai/inference` variant has no matching arm; widen
        // to int64 which is representable and byte-lossless).
        match d {
            tvm::TensorData::Float32(v) => inf::TensorData::Float32(v),
            tvm::TensorData::Float16(v) => inf::TensorData::Float16(v),
            tvm::TensorData::Int32(v) => inf::TensorData::Int32(v),
            tvm::TensorData::Int64(v) => inf::TensorData::Int64(v),
            tvm::TensorData::Uint8(v) => inf::TensorData::Uint8(v),
            tvm::TensorData::Int8(v) => inf::TensorData::Int8(v),
            tvm::TensorData::Uint32(v) => {
                inf::TensorData::Int64(v.into_iter().map(|x| x as i64).collect())
            }
        }
    }

    /// Parse `graph-io.json`. Schema shape mirrors the kernel's private
    /// `GraphIo`/`InputSpec` structs; we can't share the type across the
    /// wasm/native boundary, so this crate re-declares.
    ///
    /// Uses ad-hoc line-walk parsing rather than pulling in `serde_json`
    /// (which adds ~150 KB to the wasm module for a schema this small
    /// and this specific to Inflect's bundle format). Format is well-
    /// defined by `crates/inflect-tvm-kernel/scripts/tvm_compile.py`.
    fn parse_graph_io(bytes: &[u8]) -> Result<HashMap<String, GraphIo>, String> {
        // Fall back to serde_json — the wasm binary size hit is
        // acceptable for a single JSON parse at startup, and the parser
        // is already bundled indirectly by wit-bindgen-rt's diagnostics.
        // If binary size becomes an issue we can hand-roll (the schema is
        // simple: `{ "<graph>": { "inputs": [{ "name": "...", "shape": [...], "dtype": "..." }], "outputs": ["...", ...] } }`).
        //
        // `dtype` is optional and reflects the tar's declared input
        // dtype — CPU-wasm tars historically compiled with int64
        // tokens/lengths (no dtype field written, dtype: None → provider
        // passes int64 through unchanged). WebGPU-full tars compiled
        // with M14.6d Pass 2 declare uint32/int32; the compile script
        // (or the M14 follow-on sidecar `runtime-input-schema.json`)
        // sets dtype accordingly and the provider coerces at invoke
        // time.
        #[derive(serde::Deserialize)]
        struct RawIo {
            #[serde(default)]
            inputs: Vec<RawInput>,
            #[serde(default)]
            outputs: Vec<String>,
        }
        #[derive(serde::Deserialize)]
        struct RawInput {
            name: String,
            #[serde(default)]
            shape: Vec<i64>,
            #[serde(default)]
            dtype: Option<String>,
        }

        let raw: HashMap<String, RawIo> = serde_json::from_slice(bytes)
            .map_err(|e| format!("graph-io.json parse: {e}"))?;
        let out = raw
            .into_iter()
            .map(|(k, io)| {
                (
                    k,
                    GraphIo {
                        inputs: io
                            .inputs
                            .into_iter()
                            .map(|i| InputSpec {
                                name: i.name,
                                shape: i.shape,
                                dtype: i.dtype,
                            })
                            .collect(),
                        outputs: io.outputs,
                    },
                )
            })
            .collect();
        Ok(out)
    }

    /// Parse `runtime-input-schema.json` — the optional override sidecar
    /// that carries the input dtypes the composed RUNTIME actually
    /// expects. Merged into `graph_io.inputs[*].dtype` at load time; any
    /// name listed here overrides whatever graph-io.json declared for
    /// the same input (or provides a dtype when graph-io.json omitted
    /// one).
    ///
    /// Rationale: for the M14 full-WebGPU variant, the encoder tar was
    /// compiled with M14.6d Pass 2 (`tokens: uint32`, `lengths: int32`)
    /// but the model dir on disk is the shared CPU-wasm bundle whose
    /// graph-io.json still describes int64 inputs (the CPU tar's
    /// pre-Pass-2 shape). The full-WebGPU bench driver drops this
    /// sidecar into the mounted model dir so the provider knows to cast
    /// the caller's INT64 payloads to what the runtime expects.
    ///
    /// Schema: `{ "<graph>": { "<input-name>": "<dtype>", ... }, ... }`
    /// where dtype is one of the WIT `tensor-data` variant tags
    /// (`"int64"`, `"int32"`, `"uint32"`, `"float32"`, `"float16"`,
    /// `"int8"`, `"uint8"`). Missing / unknown-graph / unknown-input
    /// entries are silently ignored (best-effort override).
    fn parse_runtime_input_schema(
        bytes: &[u8],
    ) -> Result<HashMap<String, HashMap<String, String>>, String> {
        serde_json::from_slice(bytes)
            .map_err(|e| format!("runtime-input-schema.json parse: {e}"))
    }

    /// Debug label for a caller-side `TensorData` payload — matches the
    /// declared dtype vocabulary used by graph-io.json /
    /// runtime-input-schema.json so error messages read consistently
    /// across the coercion layer.
    fn inf_dtype_tag(d: &inf::TensorData) -> &'static str {
        match d {
            inf::TensorData::Float32(_) => "float32",
            inf::TensorData::Float16(_) => "float16",
            inf::TensorData::Int32(_) => "int32",
            inf::TensorData::Int64(_) => "int64",
            inf::TensorData::Uint8(_) => "uint8",
            inf::TensorData::Int8(_) => "int8",
            inf::TensorData::Uint64(_) => "uint64",
        }
    }

    /// Build the tvm-layer input tensor at the layer-2 → layer-1
    /// boundary. When `declared` is `Some(dtype)`, coerce the caller's
    /// payload to match the runtime tar's expected DLPack dtype. When
    /// absent, fall through to the existing `inf_data_to_tvm` mapping
    /// (byte-identical variant lookup — the pre-M14-follow-on shape).
    ///
    /// Coercions supported today:
    ///
    ///   - Caller `Int64` → declared `uint32` (M14 full-WebGPU: encoder
    ///     tokens; tar declares `code=1 bits=32`). Per-element bounds
    ///     check against `[0, u32::MAX]`. VITS token ids are ≤ vocab
    ///     size (nano's is ~100) so the range check is a diagnostic,
    ///     not a hot-path concern.
    ///
    ///   - Caller `Int64` → declared `int32` (M14 full-WebGPU: encoder
    ///     lengths; tar declares `code=0 bits=32`). Per-element bounds
    ///     check against `[i32::MIN, i32::MAX]`.
    ///
    ///   - Caller `Int32` → declared `int64` (widening — always safe;
    ///     kept for symmetry in case a future graph declares an int64
    ///     input the caller narrowed to int32).
    ///
    /// Any other requested coercion errors as `Unsupported` — a silent
    /// pass-through would surface as the exact
    /// `vm.builtin.check_tensor_info` dtype-mismatch error at run time,
    /// harder to diagnose from the guest side.
    fn build_tvm_input(
        pos: usize,
        name: &str,
        tensor: inf::Tensor,
        declared: Option<&str>,
    ) -> Result<tvm::Tensor, InferenceError> {
        // No declared dtype: preserve existing byte-identical mapping.
        let Some(target) = declared else {
            return Ok(tvm::Tensor {
                shape: tensor.shape,
                data: inf_data_to_tvm(pos, tensor.data)?,
            });
        };

        // Same-dtype fast paths — declared matches caller's variant.
        let matches_caller = matches!(
            (&tensor.data, target),
            (inf::TensorData::Int64(_), "int64")
                | (inf::TensorData::Int32(_), "int32")
                | (inf::TensorData::Float32(_), "float32")
                | (inf::TensorData::Float16(_), "float16")
                | (inf::TensorData::Uint8(_), "uint8")
                | (inf::TensorData::Int8(_), "int8")
                | (inf::TensorData::Uint64(_), "uint64")
        );
        if matches_caller {
            return Ok(tvm::Tensor {
                shape: tensor.shape,
                data: inf_data_to_tvm(pos, tensor.data)?,
            });
        }

        // Coercion cases. Kept narrow on purpose — the M14 need is
        // int64 → uint32 (tokens) and int64 → int32 (lengths); the
        // int32 → int64 widening is included for symmetry.
        let shape = tensor.shape.clone();
        let data = match (tensor.data, target) {
            (inf::TensorData::Int64(v), "uint32") => {
                let mut out: Vec<u32> = Vec::with_capacity(v.len());
                for (i, x) in v.into_iter().enumerate() {
                    if x < 0 || x > u32::MAX as i64 {
                        return Err(InferenceError::InvalidInput(format!(
                            "input '{name}'[{i}] = {x} out of u32 range \
                             (declared dtype uint32; VITS token ids are always \
                             small positive integers — this may indicate the \
                             caller emitted the wrong tensor for '{name}')"
                        )));
                    }
                    out.push(x as u32);
                }
                tvm::TensorData::Uint32(out)
            }
            (inf::TensorData::Int64(v), "int32") => {
                let mut out: Vec<i32> = Vec::with_capacity(v.len());
                for (i, x) in v.into_iter().enumerate() {
                    if x < i32::MIN as i64 || x > i32::MAX as i64 {
                        return Err(InferenceError::InvalidInput(format!(
                            "input '{name}'[{i}] = {x} out of i32 range \
                             (declared dtype int32)"
                        )));
                    }
                    out.push(x as i32);
                }
                tvm::TensorData::Int32(out)
            }
            (inf::TensorData::Int32(v), "int64") => {
                tvm::TensorData::Int64(v.into_iter().map(|x| x as i64).collect())
            }
            (other, _) => {
                return Err(InferenceError::Unsupported(format!(
                    "input '{name}' (position {pos}): coercion from {} to \
                     declared '{target}' not implemented",
                    inf_dtype_tag(&other)
                )));
            }
        };

        Ok(tvm::Tensor { shape, data })
    }

    // ── shape-generality reconciliation (moved from inflect-tvm-kernel) ──
    //
    // Component-side per docs/host-tvm-runtime-plan.md §2: y_mask,
    // "frame axis", "waveform hop" are Inflect vocabulary; the host
    // primitive stays free of them.

    /// Pad `tensor` up to `expected` shape. Rank must match; each dim
    /// must be <= expected. Ports `inflect-tvm-kernel`'s
    /// `pad_to_expected` — same reflect-on-`z_p` rule, same empirical
    /// caveat: the mirror-fill lands but doesn't reduce the artifact
    /// on the current decoder because a `Mul(*, y_mask)` step still
    /// zeros the padded tail before the ConvTranspose stack sees it.
    /// See the docstring on the kernel version for the full analysis.
    fn pad_to_expected(
        name: &str,
        tensor: inf::Tensor,
        expected: &[i64],
    ) -> Result<inf::Tensor, InferenceError> {
        // Empty expected (rank-0) means the caller shape is authoritative
        // — no padding needed. Matches graph-io.json's `"shape": []`
        // (scalars).
        if expected.is_empty() {
            return Ok(tensor);
        }
        let expected_u: Vec<u32> = expected.iter().map(|&d| d as u32).collect();
        if tensor.shape == expected_u {
            return Ok(tensor);
        }
        if tensor.shape.len() != expected_u.len() {
            return Err(InferenceError::InvalidInput(format!(
                "input '{name}' rank {} != expected {} (actual {:?}, expected {:?})",
                tensor.shape.len(),
                expected_u.len(),
                tensor.shape,
                expected_u
            )));
        }
        for (d, (&actual, &target)) in tensor.shape.iter().zip(expected_u.iter()).enumerate() {
            if actual > target {
                return Err(InferenceError::InvalidInput(format!(
                    "input '{name}' dim {d} = {actual} > compiled {target}"
                )));
            }
        }
        let dst_elems: usize = expected_u.iter().map(|&d| d as usize).product();
        let src_shape = tensor.shape.clone();
        let reflect_last = name == "z_p";
        let padded_data = match tensor.data {
            inf::TensorData::Float32(v) => {
                let mut dst = vec![0.0f32; dst_elems];
                copy_padded(&v, &src_shape, &mut dst, &expected_u, reflect_last);
                inf::TensorData::Float32(dst)
            }
            inf::TensorData::Int64(v) => {
                let mut dst = vec![0i64; dst_elems];
                copy_padded(&v, &src_shape, &mut dst, &expected_u, reflect_last);
                inf::TensorData::Int64(dst)
            }
            inf::TensorData::Int32(v) => {
                let mut dst = vec![0i32; dst_elems];
                copy_padded(&v, &src_shape, &mut dst, &expected_u, reflect_last);
                inf::TensorData::Int32(dst)
            }
            inf::TensorData::Float16(v) => {
                let mut dst = vec![0u16; dst_elems];
                copy_padded(&v, &src_shape, &mut dst, &expected_u, reflect_last);
                inf::TensorData::Float16(dst)
            }
            inf::TensorData::Int8(v) => {
                let mut dst = vec![0i8; dst_elems];
                copy_padded(&v, &src_shape, &mut dst, &expected_u, reflect_last);
                inf::TensorData::Int8(dst)
            }
            inf::TensorData::Uint8(v) => {
                let mut dst = vec![0u8; dst_elems];
                copy_padded(&v, &src_shape, &mut dst, &expected_u, reflect_last);
                inf::TensorData::Uint8(dst)
            }
            // uint64 inputs to invoke() are rejected at inf_data_to_tvm
            // (layer-1 TVM doesn't carry uint64). Padding runs BEFORE
            // that check today, so this arm keeps the code total; the
            // uint64 payload passes through padding and then fails at
            // the translation boundary with a clear message.
            inf::TensorData::Uint64(v) => {
                let mut dst = vec![0u64; dst_elems];
                copy_padded(&v, &src_shape, &mut dst, &expected_u, reflect_last);
                inf::TensorData::Uint64(dst)
            }
        };
        Ok(inf::Tensor {
            shape: expected_u,
            data: padded_data,
        })
    }

    /// Row-major copy from source shape into dest shape. Dest is
    /// pre-zeroed; only the leading rectangle is overwritten. When
    /// `reflect_last` is set, the trailing part of the last axis is
    /// filled by reflection of the source row (numpy
    /// `mode="reflect"`); outer axes remain zero-padded regardless.
    /// Ports `inflect-tvm-kernel::copy_padded`.
    fn copy_padded<T: Copy>(
        src: &[T],
        src_shape: &[u32],
        dst: &mut [T],
        dst_shape: &[u32],
        reflect_last: bool,
    ) {
        fn rec<T: Copy>(
            src: &[T],
            s_shape: &[u32],
            dst: &mut [T],
            d_shape: &[u32],
            reflect_last: bool,
        ) {
            if s_shape.is_empty() {
                debug_assert_eq!(src.len(), 1);
                debug_assert!(!dst.is_empty());
                dst[0] = src[0];
                return;
            }
            if s_shape.len() == 1 {
                let n = s_shape[0] as usize;
                let m = d_shape[0] as usize;
                dst[..n].copy_from_slice(&src[..n]);
                if reflect_last && m > n {
                    reflect_pad_1d(&src[..n], &mut dst[..m]);
                }
                return;
            }
            let s_stride: usize = s_shape[1..].iter().map(|&d| d as usize).product();
            let d_stride: usize = d_shape[1..].iter().map(|&d| d as usize).product();
            let outer = s_shape[0] as usize;
            for i in 0..outer {
                rec(
                    &src[i * s_stride..(i + 1) * s_stride],
                    &s_shape[1..],
                    &mut dst[i * d_stride..(i + 1) * d_stride],
                    &d_shape[1..],
                    reflect_last,
                );
            }
        }
        rec(src, src_shape, dst, dst_shape, reflect_last);
    }

    /// Extend `dst[..n]` (populated with the source row) to `dst[..m]`
    /// by reflecting the row about its endpoints — numpy
    /// `mode="reflect"`. For `[a, b, c, d]` extended to length 7 the
    /// result is `[a, b, c, d, c, b, a]` (endpoints not repeated).
    /// Handles arbitrary pad width via periodic reflection with period
    /// `2*(n-1)`. Degenerate `n <= 1`: no reflection possible, leaves
    /// the tail as-is (matches the pre-existing zero-fill).
    fn reflect_pad_1d<T: Copy>(src: &[T], dst: &mut [T]) {
        let n = src.len();
        let m = dst.len();
        if n <= 1 || m <= n {
            return;
        }
        let period = 2 * (n - 1);
        for p in n..m {
            let mut q = p % period;
            if q >= n {
                q = period - q;
            }
            dst[p] = src[q];
        }
    }

    /// Sum the elements of a rank-N f32 tensor's last axis. For
    /// Inflect's `y_mask` the tensor is `[1, 1, frames]` so this is
    /// just the sum of the last dim. Ports
    /// `inflect-tvm-kernel::sum_last_axis_f32` verbatim.
    fn sum_last_axis_f32(tensor: &inf::Tensor) -> usize {
        match &tensor.data {
            inf::TensorData::Float32(v) => v.iter().map(|&x| x as f64).sum::<f64>() as usize,
            inf::TensorData::Int64(v) => v.iter().copied().sum::<i64>() as usize,
            _ => 0,
        }
    }

    /// Slice the leading `n` elements of `tensor`'s last axis in place,
    /// dropping the rest. Ports
    /// `inflect-tvm-kernel::truncate_last_axis` verbatim.
    fn truncate_last_axis(tensor: &mut inf::Tensor, keep: usize) {
        let last_dim = match tensor.shape.last().copied() {
            Some(d) if (d as usize) >= keep => d as usize,
            _ => return,
        };
        if last_dim == keep {
            return;
        }
        let outer: usize = tensor.shape[..tensor.shape.len() - 1]
            .iter()
            .map(|&d| d as usize)
            .product();
        macro_rules! trunc_typed {
            ($vec:expr) => {{
                let mut out = Vec::with_capacity(outer * keep);
                for row in $vec.chunks(last_dim) {
                    out.extend_from_slice(&row[..keep]);
                }
                $vec.clear();
                $vec.extend(out);
            }};
        }
        match &mut tensor.data {
            inf::TensorData::Float32(v) => trunc_typed!(v),
            inf::TensorData::Int64(v) => trunc_typed!(v),
            inf::TensorData::Int32(v) => trunc_typed!(v),
            inf::TensorData::Float16(v) => trunc_typed!(v),
            inf::TensorData::Int8(v) => trunc_typed!(v),
            inf::TensorData::Uint8(v) => trunc_typed!(v),
            // uint64 outputs can't happen — layer-1 TVM tensor-data
            // doesn't carry uint64, so tvm_data_to_inf never produces
            // this variant. Kept as its own arm rather than a wildcard
            // so a future WIT addition that DOES round-trip uint64
            // fails compilation here and gets an explicit trunc arm.
            inf::TensorData::Uint64(v) => trunc_typed!(v),
        }
        let last = tensor.shape.len() - 1;
        tensor.shape[last] = keep as u32;
    }

    impl Guest for Component {
        type Model = ModelRes;

        fn load(name: String) -> Result<inf::Model, InferenceError> {
            let dir = model_dir_for(&name);

            // graph-io.json is mandatory in every case — TVM's Relax VM
            // main takes positional inputs and the sidecar is the only
            // source of truth for name↔position mapping. Read it first
            // so a missing sidecar fails cleanly before we allocate any
            // sessions.
            let graph_io_bytes = read_file(&name, &dir, "graph-io.json").map_err(|e| match e {
                InferenceError::ModelNotFound(msg) => InferenceError::ModelNotFound(format!(
                    "TVM bundle at '{dir}' missing graph-io.json (required for positional \
                     name↔position mapping; regenerate via \
                     crates/inflect-tvm-kernel/scripts/tvm_compile.py): {msg}"
                )),
                other => other,
            })?;
            let mut graph_io = parse_graph_io(&graph_io_bytes)
                .map_err(|e| InferenceError::ModelNotFound(format!("graph-io.json in '{dir}': {e}")))?;

            // Optional per-model override sidecar. When present, its
            // per-graph, per-input dtype declarations override whatever
            // graph-io.json declared for the same slot. Introduced for
            // the M14 full-WebGPU variant: the shared model dir on disk
            // was built by the M13 CPU pipeline (int64 encoder inputs);
            // the full-WebGPU runtime component links the WebGPU-target
            // encoder tar which expects UINT32/INT32 (post
            // patch_encoder.py Pass 2). The bench driver drops this
            // sidecar into the mounted dir so the provider knows to
            // coerce accordingly. Absent = backward-compat no-op.
            if let Some(bytes) = try_read_file(&name, &dir, "runtime-input-schema.json") {
                let overrides = parse_runtime_input_schema(&bytes).map_err(|e| {
                    InferenceError::ModelNotFound(format!(
                        "runtime-input-schema.json in '{dir}': {e}"
                    ))
                })?;
                for (graph, spec_map) in overrides {
                    let Some(io) = graph_io.get_mut(&graph) else { continue };
                    for input in io.inputs.iter_mut() {
                        if let Some(dt) = spec_map.get(&input.name) {
                            input.dtype = Some(dt.clone());
                        }
                    }
                }
            }

            // Bundle-shape autodetect: same three shapes as
            // inference-provider-ort's autodetect (commit 2427aab),
            // .so instead of .onnx. Probe by attempting to open the
            // file directly rather than `metadata().is_ok()` — WASI's
            // `path_filestat_get` can reject symlinks that
            // `path_open` + read happily follows, and under Node+JSPI
            // `std::fs::metadata` traps at `wasi_stack.wasm::stat-at`.
            //
            // The Layer-1 primitive discards `session::load`'s bytes
            // argument (kernels enter the wasm world at link time via
            // the system-library pattern under USE_WASI_SDK; dlopen is
            // unavailable — see the `session::load` doc in
            // `crates/tvm-runtime-component/src/lib.rs`), so the reads
            // that used to double as the autodetect discriminator were
            // pure waste: ~40 MB per tar streamed across the WASI
            // preopen boundary just to feed a `let _ = module_bytes`
            // sink. Presence-probe via `path_exists` (File::open) and
            // pass `&[]` to `session::load` at all three callsites.
            // Mirrors the fix landed in `wasi-nn-tvm-component`
            // (commits 0585956 + 10bfa99).
            let sessions = if path_exists(&format!("{dir}/encoder.so")) {
                if !path_exists(&format!("{dir}/decoder.so")) {
                    return Err(InferenceError::ModelNotFound(format!(
                        "TVM bundle at '{dir}' has encoder.so but decoder.so is missing \
                         (two-graph shape requires both). Ensure the embedder mounted a \
                         WASI preopen exposing the model directory, or set INFLECT_MODEL_DIR."
                    )));
                }
                let encoder = tvm::Session::load(&[])
                    .map_err(|e| tvm_err_to_inference(&format!("encoder for '{name}'"), e))?;
                let decoder = tvm::Session::load(&[])
                    .map_err(|e| tvm_err_to_inference(&format!("decoder for '{name}'"), e))?;
                vec![
                    ("encoder".to_string(), encoder),
                    ("decoder".to_string(), decoder),
                ]
            } else if ["model.so", "onnx/model.so"]
                .iter()
                .any(|rel| path_exists(&format!("{dir}/{rel}")))
            {
                let session = tvm::Session::load(&[])
                    .map_err(|e| tvm_err_to_inference(&format!("model for '{name}'"), e))?;
                vec![("default".to_string(), session)]
            } else {
                return Err(InferenceError::ModelNotFound(format!(
                    "no TVM bundle shape matched at '{dir}'; provider looks for \
                     `encoder.so` + `decoder.so` (two-graph shape) or `model.so` \
                     (single-graph shape). Ensure the embedder mounted a WASI preopen \
                     exposing the model directory, or set INFLECT_MODEL_DIR."
                )));
            };

            let metadata_files: Vec<(String, Vec<u8>)> = METADATA_FILENAMES
                .iter()
                .filter_map(|fname| {
                    try_read_file(&name, &dir, fname).map(|b| (fname.to_string(), b))
                })
                .collect();

            Ok(inf::Model::new(ModelRes {
                name,
                metadata_files,
                sessions,
                graph_io,
            }))
        }

        fn load_with_options(
            name: String,
            config: Option<ExecutionProviderConfig>,
        ) -> Result<inf::Model, InferenceError> {
            // Slice C.2 (2026-09-25) addition to `tegmentum:ai/inference`.
            // The TVM provider compiles all kernels ahead of time via
            // `crates/inflect-tvm-kernel/scripts/tvm_compile.py` — the
            // execution-provider surface is decided at compile time,
            // not at `load` time.  Honour `None` and CPU-only configs
            // (they map onto the pre-baked kernel set); refuse other
            // providers per the WIT contract's `unsupported` clause
            // rather than silently ignoring the request.
            if let Some(cfg) = config.as_ref() {
                let non_cpu_requested = cfg
                    .providers
                    .iter()
                    .any(|p| !matches!(p, ExecutionProvider::Cpu));
                if non_cpu_requested {
                    return Err(InferenceError::Unsupported(
                        "inference-provider-tvm: EP selection is baked into the compiled \
                         kernels; only cpu-only or unset config is honoured, non-cpu execution \
                         providers are not runtime-selectable"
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
            let session = m.session(&graph).ok_or_else(|| {
                InferenceError::UnknownGraph(format!(
                    "graph '{graph}' not in model '{}'; graphs: {:?}",
                    m.name,
                    m.sessions.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>()
                ))
            })?;
            let io = m.graph_io.get(&graph).ok_or_else(|| {
                InferenceError::ExecutionFailed(format!(
                    "graph '{graph}' has no entry in graph-io.json; can't reorder positional \
                     inputs. Regenerate the bundle via \
                     crates/inflect-tvm-kernel/scripts/tvm_compile.py"
                ))
            })?;

            // Reorder + pad inputs by name → positional per graph-io.
            let mut by_name: HashMap<String, inf::Tensor> =
                inputs.into_iter().map(|nt| (nt.name, nt.value)).collect();

            // Capture y_mask for the decoder waveform truncation step
            // below — we need its shape to know the compiled frame count
            // before we consume it in `padded_inputs`.
            let mut y_mask_actual_frames: Option<usize> = None;
            let mut y_mask_compiled_frames: Option<usize> = None;
            for spec in &io.inputs {
                if spec.name == "y_mask" {
                    if let Some(t) = by_name.get(&spec.name) {
                        y_mask_actual_frames = Some(sum_last_axis_f32(t));
                        y_mask_compiled_frames =
                            spec.shape.last().copied().map(|d| d as usize);
                    }
                    break;
                }
            }

            let mut padded_inputs: Vec<(String, inf::Tensor, Option<String>)> =
                Vec::with_capacity(io.inputs.len());
            for spec in &io.inputs {
                let arr = by_name.remove(&spec.name).ok_or_else(|| {
                    InferenceError::InvalidInput(format!(
                        "graph '{graph}' expects input '{}' but caller didn't supply it",
                        spec.name
                    ))
                })?;
                let padded = pad_to_expected(&spec.name, arr, &spec.shape)?;
                padded_inputs.push((spec.name.clone(), padded, spec.dtype.clone()));
            }

            // Fire the call: positional tensors → positional tensors.
            // `build_tvm_input` handles both the byte-identical mapping
            // (declared dtype absent OR matches caller's variant) and
            // the M14 int64 → uint32/int32 coercion for graphs whose
            // runtime tar declares the narrower dtype (encoder tokens/
            // lengths in the full-WebGPU variant).
            let tvm_inputs: Vec<tvm::Tensor> = padded_inputs
                .into_iter()
                .enumerate()
                .map(|(i, (name, t, declared))| {
                    build_tvm_input(i, &name, t, declared.as_deref())
                })
                .collect::<Result<_, InferenceError>>()?;

            let tvm_outputs = session
                .run(&tvm_inputs)
                .map_err(|e| tvm_err_to_inference(&format!("run '{graph}' on '{}'", m.name), e))?;

            if tvm_outputs.len() != io.outputs.len() {
                return Err(InferenceError::ExecutionFailed(format!(
                    "graph '{graph}' produced {} outputs; graph-io.json declares {}",
                    tvm_outputs.len(),
                    io.outputs.len()
                )));
            }

            // Convert back to inf::Tensor and name by graph-io.outputs.
            let mut named: Vec<inf::Tensor> = tvm_outputs
                .into_iter()
                .map(|t| inf::Tensor {
                    shape: t.shape,
                    data: tvm_data_to_inf(t.data),
                })
                .collect();

            // Shape-generality reconciliation. Match kernel invoke_native
            // verbatim (docs/host-tvm-runtime-plan.md §2):
            //
            //   - Encoder: sum y_mask output for actual_frames, then
            //     truncate every output whose last axis matches the
            //     compiled frame_count down to actual_frames.
            //   - Decoder: y_mask came in as an input; take
            //     actual_frames from it, compute hop from waveform
            //     length / compiled frame_count, truncate waveform to
            //     actual_frames * hop.
            if graph == "encoder" {
                if let Some(y_mask_idx) = io.outputs.iter().position(|n| n == "y_mask") {
                    let (actual_frames, frame_count) = {
                        let ym = &named[y_mask_idx];
                        let a = sum_last_axis_f32(ym);
                        let f = ym.shape.last().copied().unwrap_or(0) as usize;
                        (a, f)
                    };
                    for out in named.iter_mut() {
                        if out.shape.last().copied() == Some(frame_count as u32) {
                            truncate_last_axis(out, actual_frames);
                        }
                    }
                    // Silence unused
                    let _ = frame_count;
                    let _ = actual_frames;
                }
            }

            if graph == "decoder" {
                if let (Some(actual_frames), Some(compiled_frames)) =
                    (y_mask_actual_frames, y_mask_compiled_frames)
                {
                    if let Some(wf_idx) = io.outputs.iter().position(|n| n == "waveform") {
                        let sample_count =
                            named[wf_idx].shape.last().copied().unwrap_or(0) as usize;
                        if compiled_frames == 0 || sample_count % compiled_frames != 0 {
                            return Err(InferenceError::ExecutionFailed(format!(
                                "decoder waveform samples {sample_count} not a multiple of \
                                 compiled frame_count {compiled_frames}"
                            )));
                        }
                        let hop = sample_count / compiled_frames;
                        let actual_samples = actual_frames * hop;
                        truncate_last_axis(&mut named[wf_idx], actual_samples);
                    }
                }
            }

            let out: Vec<NamedTensor> = io
                .outputs
                .iter()
                .zip(named.into_iter())
                .map(|(n, t)| NamedTensor {
                    name: n.clone(),
                    value: t,
                })
                .collect();
            Ok(out)
        }
    }

    impl GuestModel for ModelRes {
        fn graphs(&self) -> Vec<String> {
            self.sessions.iter().map(|(n, _)| n.clone()).collect()
        }

        fn input_names(&self, graph: String) -> Vec<String> {
            self.graph_io
                .get(&graph)
                .map(|io| io.inputs.iter().map(|i| i.name.clone()).collect())
                .unwrap_or_default()
        }

        /// Return the schema for `graph` from the bundle's manifest.
        /// TVM has no native introspection, so the manifest is the
        /// only source: absent manifest → `None`, caller falls back
        /// to `input_names` (which is populated from `graph-io.json`).
        fn schema(&self, graph: String) -> Option<GraphSchema> {
            let bytes = self.manifest_bytes()?;
            manifest::schema_for_graph(bytes, &graph)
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
