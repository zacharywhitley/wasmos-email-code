//! [`ImportPlan`] — the manifest-of-record that turns a
//! parsed [`HuggingfaceCard`] into an actionable pipeline
//! composition plan (Phase 2 of the importer per
//! `docs/spec/cognition-huggingface-importer.md`).
//!
//! # What a plan carries
//!
//! Enough for the Phase 3 `wasmos-compose` driver to run
//! without re-parsing the card:
//!
//! - The **model reference** (`repo`, `revision`, filename)
//!   — where the artifact came from.
//! - The **semantic capability** — which WIT world the
//!   composed pipeline satisfies.
//! - The **runtime component** — the wasm component that
//!   implements the WIT interface (piper for transcribe,
//!   embed-e5-component for embed, wasi-nn-litert-component
//!   for classify, etc.).
//! - The **artifact list** — one entry per file the
//!   pipeline needs (weights, tokenizer, preprocessor).
//! - The **preprocessor config** — for audio/vision inputs,
//!   the shape parameters (sample_rate, mel bins, image
//!   size) the pipeline's preprocessor stage bakes in.
//!
//! The plan is deliberately Rust-side; the emitted
//! manifest (`plan.to_manifest_json()`) is what leaves the
//! importer for downstream tools.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::card::{HuggingfaceCard, HuggingfacePreprocessor};
use crate::SemanticCapability;

/// Inference-provider runtime backend selection.  Picks which
/// `inference-provider-*` crate the plan's `inference-provider`
/// plug points at.  Every backend satisfies the same
/// `tegmentum:ai/inference` WIT world, so the guest doesn't care —
/// this affects only which native runtime executes the compute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Runtime {
    /// ONNX Runtime.  Default — most widely tested, doesn't need
    /// Metal/CoreML, works everywhere.
    Ort,
    /// LiteRT (TFLite v2).  For LiteRT-format bundles + WebGPU
    /// delegate workloads.  See [[litert_target]].
    Litert,
    /// Apache TVM.  For AOT-compiled graph workloads with
    /// per-shape kernel autotune.  See [[two_tvms_disambiguation]].
    Tvm,
    /// ExecuTorch.  For PyTorch-native `.pte` bundles.
    Executorch,
    /// OpenVINO.  For Intel-native NPU/GPU paths.  See
    /// [[cognition_openvino_queue]].
    Openvino,
}

impl Runtime {
    /// Parse the CLI-shaped kebab-case string (`ort`, `litert`,
    /// `tvm`, `executorch`, `openvino`).
    pub fn from_cli_str(s: &str) -> Result<Self, String> {
        match s {
            "ort" => Ok(Self::Ort),
            "litert" => Ok(Self::Litert),
            "tvm" => Ok(Self::Tvm),
            "executorch" => Ok(Self::Executorch),
            "openvino" => Ok(Self::Openvino),
            other => Err(format!(
                "unknown runtime {other:?} — expected one of \
                 ort, litert, tvm, executorch, openvino"
            )),
        }
    }

    /// Cognition-side crate name that provides
    /// `tegmentum:ai/inference` for this runtime.  Consulted by
    /// [`route_capability`] to select the inference-provider plug.
    pub fn inference_provider_crate(&self) -> &'static str {
        match self {
            Self::Ort => "inference-provider-ort",
            Self::Litert => "inference-provider-litert",
            Self::Tvm => "inference-provider-tvm",
            Self::Executorch => "inference-provider-executorch",
            Self::Openvino => "inference-provider-openvino",
        }
    }
}

impl Default for Runtime {
    fn default() -> Self {
        Self::Ort
    }
}

/// Fully-resolved import plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportPlan {
    /// Provenance — what to record in the manifest's `hf:` stanza.
    pub source: HuggingfaceSource,
    /// Which Cognition capability the model implements.
    pub capability: SemanticCapability,
    /// Runtime component name (Cognition-side) that
    /// satisfies the capability's WIT world.
    pub runtime_component: String,
    /// Cognition WIT world the composed pipeline exports.
    pub wit_world: String,
    /// Guest-side imports the composed pipeline needs closed
    /// at compose time.  Entries with a `satisfier_crate` are
    /// auto-plugged from the workspace; entries without one
    /// are per-model or host-provided and the caller closes
    /// them manually (typical for tokenizer + cancel).
    pub plugs: Vec<PlugSpec>,
    /// One entry per file the pipeline needs.
    pub artifacts: Vec<ArtifactSpec>,
    /// Preprocessor config, if the model has one.
    /// Audio + vision models populate this.
    pub preprocessor: Option<PreprocessorSpec>,
    /// Tokenizer descriptor for text-input models.
    pub tokenizer: Option<TokenizerSpec>,
}

/// One guest-side import + the crate that satisfies it.
///
/// The composed artifact's boundary carries whichever imports
/// the guest doesn't close via a plug.  For a fully-resolved
/// composition the caller supplies wasms for every plug in
/// the plan; for the D5-shape "auto-close what we can"
/// slice, `to_compose_command` emits `--plug name=path` only
/// for plugs whose `satisfier_crate` is `Some(...)`.
///
/// **Per-model plugs** (`tokenizer`, `tokenizer-source`) have
/// `satisfier_crate: None` — the vocab is model-specific, so
/// the caller supplies a stringcheese tokenizer-provider wasm
/// carrying the right BPE/Unigram data.
///
/// **Host-provided imports** (`tegmentum:ai/cancel*`,
/// `tesseract:ocr/run`) also carry `satisfier_crate: None` —
/// they resolve at runtime against the host, not via a
/// compose-time plug.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlugSpec {
    /// `wac plug` local name (the LHS of `--plug name=path`).
    pub name: String,
    /// Cognition-side crate whose release wasm satisfies the
    /// import.  `None` when the plug is per-model or
    /// host-provided (see PlugSpec docs above).
    pub satisfier_crate: Option<String>,
    /// The WIT interface the guest is importing.  Kept as an
    /// informational field for the manifest; downstream tools
    /// use it to check the composed artifact's boundary.
    pub required_interface: String,
}

/// Where the model bundle came from.  Emitted as the
/// `hf:` stanza in the produced manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HuggingfaceSource {
    pub repo: String,
    #[serde(default = "default_revision")]
    pub revision: String,
    /// The HF `pipeline_tag` field, if the card declared
    /// one (Whisper: `automatic-speech-recognition`).
    #[serde(default)]
    pub pipeline_tag: Option<String>,
}

fn default_revision() -> String {
    "main".to_string()
}

/// ONNX model quantization variant.  Xenova + HF Optimum ONNX
/// exports typically ship an `onnx/model.onnx` fp32 baseline
/// alongside a set of quantized siblings —
/// `model_q4f16.onnx`, `model_int8.onnx`, `model_q4.onnx`,
/// `model_quantized.onnx` (dynamic int8), `model_uint8.onnx`,
/// `model_bnb4.onnx`, `model_fp16.onnx`.  This enum picks
/// which sibling to stage as the bundle's `model.onnx`.
///
/// Empirical guidance (2026-09-26, nomic-embed-text-v1.5,
/// WebGPU + bucket cache): `Q4Fp16` is the browser-deployment
/// sweet spot — 7.6× warm speed-up + 51× cold-start reduction
/// vs fp32.  See spec §7.9.  Older-hardware compatibility
/// (WebGPU dialects without fp16 support) may want `Int8`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Quantization {
    /// Full fp32 (`onnx/model.onnx`) — the default when the
    /// operator hasn't picked a variant.
    #[default]
    Fp32,
    /// fp16 weights (`onnx/model_fp16.onnx`).
    Fp16,
    /// Static int8 (`onnx/model_int8.onnx`) — broadly compatible
    /// with older WebGPU / WebGL / WASM SIMD backends.
    Int8,
    /// Dynamic int8 (`onnx/model_quantized.onnx`) — Xenova's
    /// export convention for a quantize-on-load int8 variant.
    /// Slightly worse recall than static int8 but smaller wire
    /// artifact.
    Quantized,
    /// Unsigned int8 (`onnx/model_uint8.onnx`).
    Uint8,
    /// 4-bit weights, fp32 activations (`onnx/model_q4.onnx`).
    Q4,
    /// 4-bit weights + fp16 activations (`onnx/model_q4f16.onnx`) —
    /// the WebGPU browser-deployment sweet spot.  Requires fp16
    /// support in the WebGPU adapter (all M-series Apple Silicon,
    /// modern Intel/AMD/NVIDIA on Vulkan/D3D).
    Q4Fp16,
    /// bitsandbytes 4-bit (`onnx/model_bnb4.onnx`).
    Bnb4,
}

impl Quantization {
    /// Filename inside the HF repo tree for this variant, or
    /// `onnx/model.onnx` for fp32.  Xenova / HF Optimum
    /// convention.
    pub fn onnx_filename(self) -> &'static str {
        match self {
            Quantization::Fp32 => "onnx/model.onnx",
            Quantization::Fp16 => "onnx/model_fp16.onnx",
            Quantization::Int8 => "onnx/model_int8.onnx",
            Quantization::Quantized => "onnx/model_quantized.onnx",
            Quantization::Uint8 => "onnx/model_uint8.onnx",
            Quantization::Q4 => "onnx/model_q4.onnx",
            Quantization::Q4Fp16 => "onnx/model_q4f16.onnx",
            Quantization::Bnb4 => "onnx/model_bnb4.onnx",
        }
    }

    /// Precision string that goes into `ArtifactSpec::precision`.
    pub fn precision_str(self) -> Option<&'static str> {
        match self {
            Quantization::Fp32 => None,
            Quantization::Fp16 => Some("float16"),
            Quantization::Int8 => Some("int8"),
            Quantization::Quantized => Some("int8-dynamic"),
            Quantization::Uint8 => Some("uint8"),
            Quantization::Q4 => Some("q4"),
            Quantization::Q4Fp16 => Some("q4f16"),
            Quantization::Bnb4 => Some("bnb4"),
        }
    }

    /// Parse a CLI-supplied string (kebab-case matches the
    /// serde discriminant + a few informal aliases).  Returns
    /// `Err(string)` describing the acceptable set on unknown
    /// input.
    pub fn from_cli_str(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().replace('_', "-").as_str() {
            "fp32" | "float32" | "full" => Ok(Quantization::Fp32),
            "fp16" | "float16" | "half" => Ok(Quantization::Fp16),
            "int8" => Ok(Quantization::Int8),
            "quantized" | "int8-dynamic" => Ok(Quantization::Quantized),
            "uint8" => Ok(Quantization::Uint8),
            "q4" => Ok(Quantization::Q4),
            "q4f16" | "q4-fp16" => Ok(Quantization::Q4Fp16),
            "bnb4" => Ok(Quantization::Bnb4),
            other => Err(format!(
                "unknown quantization {other:?}; expected one of \
                 fp32|fp16|int8|quantized|uint8|q4|q4f16|bnb4"
            )),
        }
    }
}

/// One file the pipeline needs — weights, tokenizer,
/// preprocessor JSON, config.  The runtime resolves each
/// spec's `path` against the HF repo at fetch time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtifactSpec {
    /// Which runtime slot this satisfies: `weights`,
    /// `tokenizer`, `preprocessor`, `config`.
    pub runtime: String,
    /// Filename inside the HF repo tree
    /// (e.g. `model.safetensors`, `tokenizer.json`).
    pub path: String,
    /// Content precision, if the card declared one.
    pub precision: Option<String>,
}

/// Preprocessor config — audio or vision.  Kept as a
/// tagged enum so the emitted JSON is self-describing
/// (Whisper's frontend has different fields than ViT's).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PreprocessorSpec {
    /// Whisper-family mel-spectrogram frontend.
    Audio {
        sampling_rate: u32,
        n_fft: u32,
        hop_length: u32,
        feature_size: u32,
        n_samples: u32,
    },
    /// ViT / CLIP / MobileNet image frontend.
    Image {
        image_size: u32,
        image_mean: Vec<f32>,
        image_std: Vec<f32>,
    },
}

/// Tokenizer descriptor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenizerSpec {
    /// HF `tokenizer_class` (`WhisperTokenizer`,
    /// `BertTokenizer`, `LlamaTokenizer` …).
    pub class: String,
    pub model_max_length: Option<u32>,
    pub bos_token: Option<String>,
    pub eos_token: Option<String>,
    pub pad_token: Option<String>,
    pub unk_token: Option<String>,
}

/// Import-planning errors.
#[derive(Debug, Error)]
pub enum PlanError {
    #[error("card does not map to a supported semantic capability (model_type={model_type:?}, architectures={architectures:?})")]
    UnsupportedCapability {
        model_type: String,
        architectures: Vec<String>,
    },

    #[error("preprocessor for capability {0:?} malformed: {1}")]
    MalformedPreprocessor(SemanticCapability, String),

    #[error("no runtime component wired for capability {0:?}")]
    NoRuntimeComponent(SemanticCapability),
}

impl ImportPlan {
    /// Build a plan from a parsed card + the HF repo it
    /// came from.  The card carries model shape; the repo
    /// name carries provenance the card itself doesn't
    /// know about.
    pub fn from_card(
        card: &HuggingfaceCard,
        repo: impl Into<String>,
        revision: impl Into<String>,
    ) -> Result<Self, PlanError> {
        Self::from_card_with_runtime(card, repo, revision, Runtime::default())
    }

    /// Runtime-aware plan build.  Same as [`from_card`] but picks
    /// the caller-specified inference-provider variant.
    pub fn from_card_with_runtime(
        card: &HuggingfaceCard,
        repo: impl Into<String>,
        revision: impl Into<String>,
        runtime: Runtime,
    ) -> Result<Self, PlanError> {
        let capability = card.semantic_capability().ok_or_else(|| {
            PlanError::UnsupportedCapability {
                model_type: card.config.model_type.clone(),
                architectures: card.config.architectures.clone(),
            }
        })?;

        let repo_str = repo.into();
        let (runtime_component, wit_world, plugs) =
            route_capability(capability, &repo_str, runtime, card.config.hidden_size)?;

        // Emit the manifest's `hf:` stanza data.  Wired
        // pipeline_tag flows through from the parsed card
        // when the HF config declared one.
        let source = HuggingfaceSource {
            repo: repo_str,
            revision: revision.into(),
            pipeline_tag: card.config.pipeline_tag.clone(),
        };

        let artifacts = plan_artifacts(card, capability, runtime);
        let preprocessor = card
            .preprocessor
            .as_ref()
            .and_then(|p| plan_preprocessor(capability, p));
        let tokenizer = card.tokenizer.as_ref().map(|t| TokenizerSpec {
            class: t.tokenizer_class.clone(),
            model_max_length: t.model_max_length,
            bos_token: t.bos_token.clone(),
            eos_token: t.eos_token.clone(),
            pad_token: t.pad_token.clone(),
            unk_token: t.unk_token.clone(),
        });

        Ok(Self {
            source,
            capability,
            runtime_component,
            wit_world,
            plugs,
            artifacts,
            preprocessor,
            tokenizer,
        })
    }

    /// Override the ONNX weights artifact to a quantization
    /// variant (fp16 / int8 / q4 / q4f16 / etc.).  Only meaningful
    /// for `Runtime::Ort` plans — other runtimes have their own
    /// artifact-file conventions (LiteRT: `.tflite`, ExecuTorch:
    /// `.pte`, TVM / OpenVINO: `.safetensors`) that this method
    /// doesn't touch.
    ///
    /// The bundle-staging step downstream reads the new
    /// `artifacts[weights].path` (e.g. `onnx/model_q4f16.onnx`)
    /// and stages it as `model.onnx` in the runtime bundle —
    /// runners always read `model.onnx`, precision is a build-
    /// time choice.  See spec §7.9 for the empirical case.
    ///
    /// No-op when `quantization == Quantization::Fp32` (the
    /// pre-existing baseline).
    pub fn set_quantization(&mut self, quantization: Quantization) {
        if matches!(quantization, Quantization::Fp32) {
            return;
        }
        for spec in &mut self.artifacts {
            // Match on `runtime = "weights"` — the slot doc-string
            // on ArtifactSpec::runtime enumerates: weights /
            // tokenizer / preprocessor / config.  Only weights
            // gets the swap.
            if spec.runtime == "weights"
                && spec.path.ends_with(".onnx")
            {
                spec.path = quantization.onnx_filename().to_string();
                spec.precision =
                    quantization.precision_str().map(str::to_string);
            }
        }
    }

    /// Serialize the plan as a Cognition manifest JSON.
    /// The output is what a downstream `wasmos-compose`
    /// driver consumes; also what
    /// `docs/spec/cognition-model-package-format.md`
    /// documents as the on-disk shape.
    pub fn to_manifest_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|e| {
            // Serialize errors are impossible on a well-typed
            // record with all-serde-safe fields; if this ever
            // fires we've regressed the type invariants.
            panic!("ImportPlan JSON serialization failed: {e}")
        })
    }

    /// Emit a shell-runnable compose command that turns
    /// this plan into a composed wasm component.  Phase 3
    /// of the importer per
    /// `docs/spec/cognition-huggingface-importer.md`.
    ///
    /// The command shape mirrors the existing per-model
    /// compose scripts under `scripts/compose-*.sh`:
    /// `cognitionc` (a wasmos-compose wrapper) takes the
    /// runtime component + guest component + the plan's
    /// manifest and emits a satisfied `.composed.wasm`.
    ///
    /// The returned struct carries the program + argv +
    /// env — callers can either `std::process::Command`
    /// it directly or serialize for scripts.
    pub fn to_compose_command(&self, workspace_root: &str) -> ComposeCommand {
        // Component convention: guest crate for the model
        // is `{runtime_component}` (matches
        // `crates/{runtime_component}` in the workspace);
        // its release wasm builds to
        // `target/wasm32-wasip1/release/{runtime_component}.wasm`.
        //
        // Output path: `dist/{name}.composed.wasm`, mirroring
        // scripts/compose-*.sh convention.
        let name_sanitized = self.source.repo.replace('/', "-");
        let output_wasm = format!("dist/{}.composed.wasm", name_sanitized);
        let guest_wasm = format!(
            "target/wasm32-wasip1/release/{}.wasm",
            self.runtime_component.replace('-', "_")
        );

        // Environment carries the source repo + revision so
        // xet-model-fetch / native tests can resolve the
        // fixture at runtime.
        let mut env = Vec::new();
        env.push((
            "COGNITION_HF_REPO".to_string(),
            self.source.repo.clone(),
        ));
        env.push((
            "COGNITION_HF_REVISION".to_string(),
            self.source.revision.clone(),
        ));

        // Base argv — guest / output / wit-world.  Plug args
        // follow, one --plug per PlugSpec whose satisfier
        // crate is known in-tree.  Per-model + host-provided
        // plugs (satisfier_crate: None) are deliberately
        // *not* emitted — the composed artifact keeps those
        // imports open at its boundary for the caller to
        // close manually (matching `compose-whisper-ort.sh`'s
        // `WHISPER_TOKENIZER_WASM=/abs/path` idiom).
        let mut args = vec![
            "--guest".to_string(),
            guest_wasm,
            "--output".to_string(),
            output_wasm,
            "--wit-world".to_string(),
            self.wit_world.clone(),
        ];
        for plug in &self.plugs {
            if let Some(crate_name) = plug.satisfier_crate.as_deref() {
                // Plug crates target wasm32-wasip2 (Rust's built-in
                // component target).  Emits real components directly
                // — no post-componentize step needed.  compose-hf.sh
                // reads the target from the path substring and
                // builds at wasip2 when it needs to (auto-build
                // fallback for missing wasms).
                //
                // **History**: through 2026-09-23 (`69be1ddd`) plug
                // paths were emitted as `wasm32-wasip1/release/` +
                // adapter-46.0.1 componentize to sidestep the
                // wasmos-compose two-plug-wall
                // ([[compose_wasi_io_streams_026_skew]]) — that arc
                // is now CLOSED via wasmos-compose Slice E stages
                // 2-6 (anchor-first emit ordering, canonical-
                // resource alias-exports).  Empirically verified
                // 2026-09-25: composing inference_provider_ort at
                // wasip2 (@0.2.6) with the stringcheese tokenizer
                // at wasip2 (@0.2.9) — mixed methods AND mixed WASI
                // versions — produces a valid artifact that runs
                // OCR end-to-end correctly.
                //
                // The wasip1+adapter path stays as a fallback for
                // operators who want to force full-interface
                // wasi:io/streams@0.2.12 imports (e.g. for
                // debugging or downstream compat).  Setting
                // `COGNITION_HF_PLUG_TARGET=wasip1` env-var reverts
                // to the pre-2026-09-25 emission.
                let plug_target = std::env::var("COGNITION_HF_PLUG_TARGET")
                    .unwrap_or_else(|_| "wasip2".to_string());
                args.push("--plug".to_string());
                args.push(format!(
                    "{}=target/wasm32-{}/release/{}.wasm",
                    plug.name,
                    plug_target,
                    crate_name.replace('-', "_")
                ));
            }
        }

        ComposeCommand {
            // Route through the generic HF-import compose
            // wrapper.  `scripts/compose.sh` is the mode-
            // selector for the workspace's well-known recipes
            // (Inflect/Embed/Detect/Piper); imported HF
            // models route through `compose-hf.sh` which takes
            // the D3-shape --guest/--output/--wit-world args
            // and drives plan_compose_pair generically.
            program: format!("{}/scripts/compose-hf.sh", workspace_root),
            args,
            env,
            output_wasm_path: format!("dist/{}.composed.wasm", name_sanitized),
        }
    }

    /// Enumerate weight-fetch commands, one per artifact in the
    /// plan.  Each command pulls the artifact from HF at
    /// `https://huggingface.co/<repo>/resolve/<revision>/<path>`
    /// into `<into_dir>/<path>`.
    ///
    /// Symmetric to [`to_compose_command`] — the compose command
    /// runs a plug composition, the fetch commands land the
    /// weights the composed artifact will need at runtime.
    ///
    /// The `runtime_component` reads model files through
    /// wasi:filesystem / host:artifact-service (see the
    /// inference-provider's provider-manifest `requires`), so
    /// weights must be on disk under the runtime's cwd or
    /// artifact-service-visible directory before invoking the
    /// composed wasm.  This method emits the curl commands
    /// that land them there.
    pub fn to_fetch_commands(&self, into_dir: &str) -> Vec<FetchCommand> {
        self.artifacts
            .iter()
            .map(|a| FetchCommand {
                url: format!(
                    "https://huggingface.co/{}/resolve/{}/{}",
                    self.source.repo, self.source.revision, a.path
                ),
                local_path: format!("{}/{}", into_dir.trim_end_matches('/'), a.path),
                runtime_slot: a.runtime.clone(),
            })
            .collect()
    }
}

/// A single artifact fetch: HF URL → local path, tagged with
/// which runtime slot it satisfies (weights / tokenizer /
/// preprocessor / config).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchCommand {
    pub url: String,
    pub local_path: String,
    pub runtime_slot: String,
}

impl FetchCommand {
    /// Render as a shell-runnable curl one-liner.  Uses
    /// `curl -L` (follow redirects) + `--fail` (non-zero exit
    /// on 4xx/5xx) so a shell caller sees failure.  Creates
    /// the parent directory on the fly.
    pub fn to_shell_string(&self) -> String {
        format!(
            "mkdir -p {} && curl -L --fail -o {} {}",
            shell_escape(
                std::path::Path::new(&self.local_path)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| ".".to_string())
                    .as_str()
            ),
            shell_escape(&self.local_path),
            shell_escape(&self.url),
        )
    }
}

/// Shell-runnable compose command produced by
/// [`ImportPlan::to_compose_command`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComposeCommand {
    /// Executable to invoke.
    pub program: String,
    /// Command-line arguments.
    pub args: Vec<String>,
    /// Environment overrides to set before invoking.
    pub env: Vec<(String, String)>,
    /// Path (relative to workspace root) where the composed
    /// wasm will land.  Kept as a separate field so a
    /// caller can inspect it without re-parsing args.
    pub output_wasm_path: String,
}

impl ComposeCommand {
    /// Render as a shell-runnable one-liner.  Used by the
    /// `cognition-huggingface` CLI to print a copy-paste
    /// command; also useful in tests.
    pub fn to_shell_string(&self) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        for (k, v) in &self.env {
            let _ = write!(s, "{}={} ", shell_escape(k), shell_escape(v));
        }
        s.push_str(&shell_escape(&self.program));
        for a in &self.args {
            s.push(' ');
            s.push_str(&shell_escape(a));
        }
        s
    }
}

/// Minimal shell-escape — quotes when the value contains
/// characters bash would otherwise interpret.  Not a full
/// POSIX-compliant escape; sufficient for the field values
/// we emit (HF repo names, WIT world identifiers, path
/// fragments).
fn shell_escape(s: &str) -> String {
    if s.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '.' | '=' | ':' | ',' | '@')
    }) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Which runtime-component names in the routing table refer to
/// crates that DON'T EXIST in-tree today.  The routing entry is
/// aspirational — chosen so the plan is HONEST about the
/// capability sub-branch a card falls into, rather than lying
/// by re-routing to a family-incompatible sibling.
///
/// A compose attempt against these crates will fail at the
/// guest-wasm auto-build step in `scripts/compose-hf.sh`.  The
/// CLI's pre-flight surface calls this to emit a specific
/// warning at plan time instead of letting the operator hit a
/// mystery cargo-build error later.
///
/// Update the match arm below alongside any new aspirational
/// routing sub-branch.  When one of these crates actually
/// lands in-tree, remove its name from the match and the
/// pre-flight warning stops firing automatically.
///
/// Current aspirational entries (both audited 2026-09-24):
///
///   - `detect-rtdetr-component` — RT-DETR / DETR / OWL-ViT
///     family (see the Detect route in `route_capability`).
///     Phase 1 second-dogfood established that the in-tree
///     `detect-component` is YOLOv8-specific and can't serve
///     DETR-family cards; this placeholder captures that
///     family split at the routing layer while a real crate
///     is scaffolded.
///
///   - `embed-minilm-component` — MiniLM-shape Embed cards
///     (384-dim, no task prefix).  The in-tree
///     `embed-component`'s 768-dim hidden_size assertion
///     rejects MiniLM's architecturally-correct 384-dim
///     output; second-dogfood 2026-09-23 verified this so
///     the sub-branch was added rather than lying by sending
///     MiniLM cards to the nomic-shape guest.
///
/// Retired entries (kept as reference for future re-audits):
///
///   - `trocr-recognize-component` — retired 2026-09-24 when
///     Recognize slices 1+2 landed (preprocess → encoder →
///     greedy decode → detokenize wired end-to-end).
///   - `text-detect-component` — never in this list; landed
///     via 468a2fbd for the CRAFT / DBNet Detect sub-branch.
pub fn runtime_component_is_aspirational(name: &str) -> bool {
    matches!(
        name,
        "detect-rtdetr-component" | "embed-minilm-component"
    )
}

/// Map a semantic capability to the Cognition-side runtime
/// component + WIT world it composes with.  Static routing
/// table for the Phase-2 slice; a future extension registry
/// can subsume this when third-party components register
/// themselves.
///
/// **Provenance of these mappings**: audited 2026-09-23 against
/// each guest crate's `provider-manifest.json` and `wit/world.wit`
/// during the D4 Whisper attempt.  The `wit_world` string is the
/// interface each guest *actually exports today*, not the
/// canonical `cognition:*@1.0.0` spec name — those two coexist
/// (see `wit/spec/*.wit` vs `wit/*.wit`) and the guests still
/// point at the older `tegmentum:ai/*` seams.  A downstream spec
/// migration lifts them all to `cognition:*@1.0.0`; until then
/// the routing table reflects ground truth so a compose attempt
/// against the composed artifact's exported surface matches.
fn route_capability(
    capability: SemanticCapability,
    repo_hint: &str,
    runtime: Runtime,
    hidden_size_hint: Option<u32>,
) -> Result<(String, String, Vec<PlugSpec>), PlanError> {
    // Canonical `tegmentum:ai/inference` satisfier — picks the
    // right `inference-provider-*` crate per the caller's runtime
    // selection.  Every backend satisfies the same WIT world so
    // the guest doesn't care which runs the compute.
    let inference_provider_crate = runtime.inference_provider_crate().to_string();
    let inference_plug = || PlugSpec {
        name: "inference-provider".into(),
        satisfier_crate: Some(inference_provider_crate.clone()),
        required_interface: "tegmentum:ai/inference".into(),
    };

    match capability {
        // Transcribe: whisper-transcribe-component's wit/world.wit
        // exports `tegmentum:ai/transcribe`.  Composes with
        // inference-provider-ort + a stringcheese tokenizer via
        // `wac plug`; end-to-end target `dist/whisper-ort.wasm`.
        SemanticCapability::Transcribe => Ok((
            "whisper-transcribe-component".into(),
            "tegmentum:ai/transcribe".into(),
            vec![
                inference_plug(),
                // Per-model — vocab is Whisper-specific; caller
                // supplies a stringcheese tokenizer-provider wasm.
                PlugSpec {
                    name: "tokenizer".into(),
                    satisfier_crate: None,
                    required_interface: "tegmentum:tokenizer/tokenizer@0.1.0".into(),
                },
                // Host-provided — no wasm satisfier in-tree.
                PlugSpec {
                    name: "cancel".into(),
                    satisfier_crate: None,
                    required_interface: "tegmentum:ai/cancel".into(),
                },
            ],
        )),
        // Embed: three guest crates today.  Discriminate on
        // (a) E5 marker in repo, then (b) card's hidden_size:
        //
        //   - `embed-e5-component` — E5-family variant.  Task-
        //     prefix vocab (`passage:` / `query:`) + 384-dim
        //     output check.  Route only when the repo carries
        //     an E5 marker (`e5` in owner or name).
        //   - `embed-minilm-component` (aspirational, not built
        //     today) — MiniLM-shape: 384-dim output, NO task
        //     prefix.  Route non-E5 cards whose `hidden_size`
        //     is 384.  When plan.rs emits this today, the
        //     downstream compose blocks with a clear error
        //     against the missing crate — matching the honest
        //     "routing table doesn't lie" discipline used for
        //     Detect (RT-DETR sub-branch, Fork A this session).
        //   - `embed-component` — generic BERT path (nomic
        //     lineage), 768-dim.  Default for everything else.
        //
        // Second-dogfood 2026-09-23 verified `embed-component`'s
        // 768-dim assertion rejects MiniLM's architecturally-
        // correct 384-dim output; hence the MiniLM sub-branch.
        // Repo-name + hidden_size discrimination are coarse
        // signals but the only ones the plan-time context
        // carries.
        SemanticCapability::Embed => {
            let is_e5 = repo_hint.to_ascii_lowercase().contains("e5");
            let hidden = hidden_size_hint;
            let runtime_component = if is_e5 {
                "embed-e5-component"
            } else if hidden == Some(384) {
                // MiniLM-family shape.  Aspirational crate for
                // now — routes honestly at plan time, blocks
                // at compose time until the crate lands.
                "embed-minilm-component"
            } else {
                "embed-component"
            };
            Ok((
                runtime_component.into(),
                "tegmentum:ai/embed".into(),
                vec![
                    inference_plug(),
                    // Per-model — tokenizer vocab differs across
                    // BERT variants; caller supplies a
                    // stringcheese tokenizer-provider wasm.
                    PlugSpec {
                        name: "tokenizer-source".into(),
                        satisfier_crate: None,
                        required_interface: "tegmentum:tokenizer/tokenizer-source".into(),
                    },
                ],
            ))
        }
        // Classify: three sibling crates export
        // `tegmentum:ai/image-classification`:
        //   - `cognition-vit-component`         (slice-3 MockViTBackend,
        //                                        no real ORT — pipeline
        //                                        verifier only, no
        //                                        meaningful predictions)
        //   - `cognition-vit-component-ort`     (slice-4 real ORT via
        //                                        host:onnx-runtime@0.1.0
        //                                        direct — no
        //                                        tegmentum:ai/inference
        //                                        abstraction seam)
        //   - `cognition-vit-component-wasi-nn` (real ORT via wasi:nn
        //                                        satisfier — same
        //                                        shape as -ort but
        //                                        different backend)
        //
        // Route to `-ort` for real inference.  Second-dogfood
        // 2026-09-24 verified the base `cognition-vit-component`
        // is mock — earlier "Classify LIVE" runs were actually
        // running MockViTBackend behind the scenes; the runner
        // test's soft assertions (top-5, descending, [0,1]-bounded,
        // label_id < 1000) don't distinguish mock from real.
        //
        // `-ort` imports `host:onnx-runtime` DIRECTLY (not through
        // the `tegmentum:ai/inference` abstraction), so no
        // inference-provider plug — the host wires host:onnx-runtime
        // at instantiate time (via `wasmos-host-primitives-w48`).
        //
        // The `warm-classify-*-actor` variants (litert / executorch
        // / openvino) export `girder:actor/turn@0.1.0` and satisfy
        // a different composition shape — not the semantic seam.
        SemanticCapability::Classify => Ok((
            "cognition-vit-component-ort".into(),
            "tegmentum:ai/image-classification".into(),
            // No inference-provider plug: this variant talks
            // host:onnx-runtime directly.  Composed artifact's
            // boundary carries `host:onnx-runtime` open, host
            // wires at instantiate time.
            Vec::new(),
        )),
        // Detect: three families with structurally incompatible
        // ONNX signatures + output decoders, routed via
        // repo-name discrimination (same pattern as the Embed
        // E5-vs-generic split at c24a15a1):
        //
        //   - `detect-component` — YOLOv8 family.  Hardcodes
        //     `MODEL_NAME = "yolov8n"`, `[1,3,640,640]` input,
        //     YOLO output-decoder.  Verified during Phase 1
        //     second-dogfood.
        //   - `detect-rtdetr-component` — RT-DETR / DETR /
        //     OWL-ViT family.  Variable-shape `[1, 3, H, W]`
        //     input, DETR-style 100-queries × (num_classes + 4
        //     boxes) output.  Aspirational — no such crate in
        //     tree today (see `runtime_component_is_aspirational`);
        //     routing here makes the plan HONEST about the
        //     family split rather than lying by sending every
        //     Detect card to YOLO.
        //   - `text-detect-component` — CRAFT / DBNet family
        //     text-region detectors.  Variable-shape `[1, 3, H,
        //     W]` input, heatmap output (region + affinity pair
        //     at half resolution) → union-find postprocess →
        //     bboxes with empty labels.  In-tree at
        //     `crates/text-detect-component/` — the detector
        //     half of the OCR pipeline; composes with
        //     trocr / tesseract via ocr-pipeline-component.
        //
        // Repo-name signal: rtdetr / detr / owlvit / owlv2 in
        // the repo path routes to the RT-DETR sub-branch;
        // craft / dbnet / textdetect / text-detect routes to
        // text-detect.  Note "rtdetr" is checked as a substring
        // of "detr" and thus doesn't need explicit ordering;
        // the CRAFT / text-detect and DETR-family signal sets
        // are disjoint on real repo names, so the sub-branch
        // arms don't need explicit ordering either.
        SemanticCapability::Detect => {
            let repo_lc = repo_hint.to_ascii_lowercase();
            let is_text_detect_family = repo_lc.contains("craft")
                || repo_lc.contains("dbnet")
                || repo_lc.contains("db-net")
                || repo_lc.contains("db_net")
                || repo_lc.contains("textdetect")
                || repo_lc.contains("text-detect")
                || repo_lc.contains("text_detect");
            let is_detr_family = repo_lc.contains("rtdetr")
                || repo_lc.contains("rt-detr")
                || repo_lc.contains("rt_detr")
                || repo_lc.contains("detr")
                || repo_lc.contains("owlvit")
                || repo_lc.contains("owl-vit")
                || repo_lc.contains("owlv2")
                || repo_lc.contains("owl_v2");
            let runtime = if is_text_detect_family {
                "text-detect-component"
            } else if is_detr_family {
                "detect-rtdetr-component"
            } else {
                "detect-component"
            };
            Ok((
                runtime.into(),
                "tegmentum:ai/vision".into(),
                vec![inference_plug()],
            ))
        }
        // Ner: gliner-component's provider-manifest declares
        // `provides: tegmentum:ai/ner`.  Zero-shot NER over
        // GLiNER-family models + `ForTokenClassification`
        // architectures generally.  Two-plug shape: inference-
        // provider (ORT) + tokenizer-source (per-model vocab
        // supplied by caller via --extra-plug tokenizer-source=...).
        SemanticCapability::Ner => Ok((
            "gliner-component".into(),
            "tegmentum:ai/ner".into(),
            vec![
                inference_plug(),
                PlugSpec {
                    name: "tokenizer-source".into(),
                    satisfier_crate: None,
                    required_interface: "tegmentum:tokenizer/tokenizer-source".into(),
                },
            ],
        )),
        // Generate: cognition-text-generation-component's world.wit
        // declares `import tegmentum:ai/cancel-signal` and
        // `export tegmentum:ai/text-generation`.  In practice wit-
        // bindgen's DCE trims the cancel-signal import from the
        // built component when the Rust code doesn't call it, so
        // the composed artifact's boundary has ZERO non-wasi
        // imports today (Phase 1 dogfood surfaced this).  Emitting
        // a PlugSpec for cancel-signal makes the plan lie about
        // what needs plugging.  When the guest actually starts
        // calling cancel-signal — or wit-bindgen is invoked with
        // `generate_all` — restore the entry.
        SemanticCapability::Generate => Ok((
            "cognition-text-generation-component".into(),
            "tegmentum:ai/text-generation".into(),
            Vec::new(),
        )),
        // Recognize: two guest crates by architecture family:
        //
        //   - `ocr-tesseract-adapter` — classical OCR
        //     (tesseract-LSTM path).  Provides
        //     `tegmentum:ai/ocr` + `tegmentum:ai/read`.  Requires
        //     `tesseract:ocr/run` (host-provided at runtime) +
        //     `tegmentum:ocr-model-provider/*` (satisfied by
        //     `ocr-model-provider-static`).
        //   - `trocr-recognize-component` — VED-transformer path
        //     (TrOCR / Donut / Nougat / similar).  Same
        //     `tegmentum:ai/ocr` export surface, ONNX-native
        //     inference through `tegmentum:ai/inference` + a
        //     stringcheese tokenizer for BPE decode.
        //
        // Discriminate on card architecture: VisionEncoderDecoder
        // family routes VED; everything else routes tesseract.
        // Second-dogfood 2026-09-23 verified `microsoft/trocr-*`
        // cards land VED via card.rs's semantic-capability heuristic
        // (`VisionEncoderDecoderModel` architecture / `trocr` /
        // `vision-encoder-decoder` model_types — landed at `7868eda9`).
        //
        // For routing-time discrimination in this arm: repo-name
        // heuristic (trocr / donut / nougat markers).  A future
        // slice can peek the card's architectures list for the
        // definitive VED marker.
        SemanticCapability::Recognize => {
            let repo_low = repo_hint.to_ascii_lowercase();
            let is_ved = repo_low.contains("trocr")
                || repo_low.contains("donut")
                || repo_low.contains("nougat");
            if is_ved {
                Ok((
                    // Recognize arc slice 1+2 landed 2026-09-24 —
                    // preprocess + encoder + greedy decode + detokenize
                    // are wired end-to-end.  Trocr-composed-host is
                    // the runner; runtime validation on a real HF
                    // bundle is the next step.
                    //
                    // Wit-world advertised: the unified detection
                    // surface (`tegmentum:ai/vision`) as of the OCR
                    // migration landing 2026-09-24.  Guest still
                    // exports the deprecated `ocr` + `read`
                    // interfaces during the migration window; new
                    // composed callers should compose against
                    // `vision.detect` and derive prose by joining
                    // labels in reading order.
                    "trocr-recognize-component".into(),
                    "tegmentum:ai/vision".into(),
                    vec![
                        inference_plug(),
                        // Per-model BPE — resource-based
                        // `tegmentum:tokenizer/tokenizer-source@0.1.0`
                        // (same shape embed-component uses).  Guest
                        // pulls tokenizer.json across the inference
                        // metadata seam and hands the bytes to
                        // `TokenizerHandle::from_json`.  Satisfied by
                        // `stringcheese-tokenizer-component-hf-source`
                        // at compose time — one runtime-bytes variant
                        // covers every model family that ships an HF
                        // tokenizer.json (RoBERTa BPE for TrOCR-base,
                        // SentencePiece for Donut, ...).
                        PlugSpec {
                            name: "tokenizer-source".into(),
                            satisfier_crate: Some(
                                "stringcheese-tokenizer-component-hf-source".into(),
                            ),
                            required_interface: "tegmentum:tokenizer/tokenizer-source@0.1.0".into(),
                        },
                    ],
                ))
            } else {
                Ok((
                    // Migrated to advertise the unified detection
                    // surface 2026-09-24 alongside the TrOCR sibling.
                    // Tesseract's `mean_confidence` shows up on the
                    // returned Detection's confidence field; a v0.2
                    // slice will fan the region tree out into one
                    // Detection per WORD.
                    "ocr-tesseract-adapter".into(),
                    "tegmentum:ai/vision".into(),
                    vec![
                        PlugSpec {
                            name: "ocr-model-provider".into(),
                            satisfier_crate: Some("ocr-model-provider-static".into()),
                            required_interface: "tegmentum:ocr-model-provider/ocr-model-provider".into(),
                        },
                        // Host-provided — tesseract runs native, not as a plug.
                        PlugSpec {
                            name: "tesseract-run".into(),
                            satisfier_crate: None,
                            required_interface: "tesseract:ocr/run@0.1.0".into(),
                        },
                    ],
                ))
            }
        }
        // Segment: SAM-2 / Mask2Former / Segformer / DeepLabV3+ /
        // MaskFormer.  The composed guest imports the same ORT
        // primitive as detect, plus a runtime-artifact-service
        // (weights via HF fetch).  Runner crate:
        // `segment-component-wasmos-linked`.  Guest crate:
        // `segment-component` (aspirational — same shape as the
        // RT-DETR sub-branch here that plan.rs emits honestly
        // ahead of the crate landing).  Sub-branch discriminates
        // SAM-family (prompt-driven, `mask-generation` HF tag) vs
        // semantic-seg (Mask2Former / Segformer / DeepLabV3+).
        SemanticCapability::Segment => {
            let repo_lc = repo_hint.to_ascii_lowercase();
            let is_sam_family = repo_lc.contains("sam2")
                || repo_lc.contains("sam-2")
                || repo_lc.contains("sam_2")
                || repo_lc.contains("segment-anything")
                || repo_lc.contains("segment_anything")
                || repo_lc.contains("/sam-");
            let runtime = if is_sam_family {
                "segment-sam2-component"
            } else {
                "segment-component"
            };
            Ok((
                runtime.into(),
                "tegmentum:ai/segment".into(),
                vec![inference_plug()],
            ))
        }
        // Estimate: three sub-interfaces on the same
        // `tegmentum:ai/estimate` seam per `wit/estimate.wit` —
        // depth (Depth-Anything / DPT / MiDaS), flow (RAFT /
        // GMFlow / PWC-Net), and scalar-regression (bespoke
        // regression heads).  Sub-branch on repo-hint since HF's
        // depth-estimation pipeline tag covers depth only and
        // flow / regression have no canonical HF task.
        SemanticCapability::Estimate => {
            let repo_lc = repo_hint.to_ascii_lowercase();
            let is_flow_family = repo_lc.contains("raft")
                || repo_lc.contains("gmflow")
                || repo_lc.contains("pwcnet")
                || repo_lc.contains("pwc-net")
                || repo_lc.contains("optical-flow")
                || repo_lc.contains("optical_flow");
            let is_regression_family = repo_lc.contains("regression")
                || repo_lc.contains("regress");
            let (runtime, wit_world) = if is_flow_family {
                ("flow-estimate-component", "tegmentum:ai/flow")
            } else if is_regression_family {
                (
                    "regression-estimate-component",
                    "tegmentum:ai/scalar-regression",
                )
            } else {
                ("depth-estimate-component", "tegmentum:ai/depth")
            };
            Ok((runtime.into(), wit_world.into(), vec![inference_plug()]))
        }
        // Track: multi-object tracking with stable IDs.  The
        // track-session interface (`wit/track-session.wit`) is
        // a WIT resource — sessions hold Kalman + assignment
        // state across pushes.  ByteTrack composes with a detect
        // guest as its detector; SAM-2 video-mode composes with
        // a segment guest instead.  Sub-branch on repo-hint.
        SemanticCapability::Track => {
            let repo_lc = repo_hint.to_ascii_lowercase();
            let is_sam2_video = repo_lc.contains("sam2")
                || repo_lc.contains("sam-2")
                || repo_lc.contains("sam_2");
            let runtime = if is_sam2_video {
                "track-sam2-video-component"
            } else {
                "track-bytetrack-component"
            };
            Ok((
                runtime.into(),
                "tegmentum:ai/track-session".into(),
                vec![inference_plug()],
            ))
        }
    }
}

/// Assemble the artifact list for a card.  Weights path
/// depends on the caller's runtime backend selection —
/// ONNX-based runtimes need `.onnx`, LiteRT needs `.tflite`,
/// llama.cpp-family needs `.gguf`, etc.
///
/// The weights entry always lists ONE canonical filename per
/// runtime.  When the HF repo doesn't ship that format directly
/// (common — most HF repos ship safetensors + pytorch_model.bin
/// natively, and ONNX / TFLite / GGUF live in Xenova-community
/// mirrors), the fetch step 404's and the operator knows to
/// look for the Xenova / onnx-community / ggml-org variant.
/// The pre-flight warning in cognition_hf.rs::preflight_warnings
/// surfaces this at plan time.
fn plan_artifacts(
    card: &HuggingfaceCard,
    capability: SemanticCapability,
    runtime: Runtime,
) -> Vec<ArtifactSpec> {
    let mut out = Vec::new();

    // Weights — per-runtime canonical filename.
    //
    //   Ort         → onnx/model.onnx    (Xenova convention;
    //                 HF's own Optimum export lands at repo
    //                 root as model.onnx.  Both paths work;
    //                 the onnx/ prefix is more common.)
    //   Litert      → model.tflite
    //   Tvm         → model.safetensors  (TVM ingests raw
    //                 weights + a config, no single-file
    //                 bundle convention that fits HF's shape.)
    //   Executorch  → model.pte          (PyTorch AOT export)
    //   Openvino    → model.safetensors  (OpenVINO uses .xml +
    //                 .bin pairs — non-single-file; fall back
    //                 to safetensors so ONE artifact fetch
    //                 lands something usable, and the operator
    //                 does the .xml/.bin dance out of band.)
    let (weights_path, weights_precision) = match runtime {
        Runtime::Ort => ("onnx/model.onnx".to_string(), None),
        Runtime::Litert => ("model.tflite".to_string(), None),
        Runtime::Executorch => ("model.pte".to_string(), None),
        Runtime::Tvm | Runtime::Openvino => (
            "model.safetensors".to_string(),
            card.config.torch_dtype.clone(),
        ),
    };
    out.push(ArtifactSpec {
        runtime: "weights".to_string(),
        path: weights_path,
        precision: weights_precision,
    });

    // Tokenizer — text-input models.  Ner is text-input too;
    // Detect (image object-detect) is NOT.
    if matches!(
        capability,
        SemanticCapability::Transcribe
            | SemanticCapability::Embed
            | SemanticCapability::Ner
            | SemanticCapability::Generate
    ) {
        out.push(ArtifactSpec {
            runtime: "tokenizer".to_string(),
            path: "tokenizer.json".to_string(),
            precision: None,
        });
    }

    // Preprocessor config — audio + vision (classify, recognize,
    // segment, estimate all consume `preprocessor_config.json`).
    if matches!(
        capability,
        SemanticCapability::Transcribe
            | SemanticCapability::Classify
            | SemanticCapability::Recognize
            | SemanticCapability::Segment
            | SemanticCapability::Estimate
    ) {
        out.push(ArtifactSpec {
            runtime: "preprocessor".to_string(),
            path: "preprocessor_config.json".to_string(),
            precision: None,
        });
    }

    // Model-config JSON stays available for the runtime's
    // own consumption (chat template, generation_config,
    // etc.).
    out.push(ArtifactSpec {
        runtime: "config".to_string(),
        path: "config.json".to_string(),
        precision: None,
    });

    // Generate + Recognize: HF ships `generation_config.json`
    // alongside `config.json` for anything with a decoding loop
    // — instruct-tuned LLMs (temperature, top_p, EOS, min/max
    // tokens) AND VED-family recognize bundles (TrOCR / Donut /
    // Nougat carry decoder_start_token_id, eos_token_id,
    // pad_token_id, max_length).  Not on the architecture-config
    // side — separate file at repo root.  Phase 1 dogfood
    // surfaced its absence for Generate; Recognize follow-on
    // 2026-09-24 extended to VED.  Transcribe (whisper) also
    // reads this but ships the file per-bundle already, so it's
    // not in the top-level fetch.
    if matches!(
        capability,
        SemanticCapability::Generate | SemanticCapability::Recognize
    ) {
        out.push(ArtifactSpec {
            runtime: "generation-config".to_string(),
            path: "generation_config.json".to_string(),
            precision: None,
        });
    }

    out
}

/// Build the [`PreprocessorSpec`] enum arm the capability
/// implies.  Returns `None` when the card's preprocessor
/// data doesn't match the expected shape (Audio needs
/// sampling_rate; Image needs image_mean).
fn plan_preprocessor(
    capability: SemanticCapability,
    hf: &HuggingfacePreprocessor,
) -> Option<PreprocessorSpec> {
    match capability {
        SemanticCapability::Transcribe => Some(PreprocessorSpec::Audio {
            sampling_rate: hf.sampling_rate?,
            n_fft: hf.n_fft.unwrap_or(400),
            hop_length: hf.hop_length.unwrap_or(160),
            feature_size: hf.feature_size.unwrap_or(80),
            n_samples: hf.n_samples.unwrap_or(480_000),
        }),
        SemanticCapability::Classify
        | SemanticCapability::Recognize
        | SemanticCapability::Segment
        | SemanticCapability::Estimate => {
            let image_size = hf.image_size?;
            let image_mean = hf.image_mean.clone()?;
            let image_std = hf.image_std.clone()?;
            Some(PreprocessorSpec::Image {
                image_size,
                image_mean,
                image_std,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{HuggingfaceConfig, HuggingfacePreprocessor, HuggingfaceTokenizer};

    fn whisper_card() -> HuggingfaceCard {
        HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "whisper".to_string(),
                architectures: vec!["WhisperForConditionalGeneration".to_string()],
                torch_dtype: Some("float32".to_string()),
                vocab_size: Some(51864),
                d_model: Some(384),
                ..Default::default()
            },
            preprocessor: Some(HuggingfacePreprocessor {
                feature_extractor_type: "WhisperFeatureExtractor".to_string(),
                sampling_rate: Some(16000),
                n_fft: Some(400),
                hop_length: Some(160),
                feature_size: Some(80),
                n_samples: Some(480000),
                ..Default::default()
            }),
            tokenizer: Some(HuggingfaceTokenizer {
                tokenizer_class: "WhisperTokenizer".to_string(),
                model_max_length: Some(448),
                bos_token: Some("<|startoftranscript|>".to_string()),
                eos_token: Some("<|endoftext|>".to_string()),
                pad_token: Some("<|endoftext|>".to_string()),
                unk_token: Some("<|endoftext|>".to_string()),
            }),
        }
    }

    #[test]
    fn whisper_card_produces_transcribe_plan() {
        let card = whisper_card();
        let plan = ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main")
            .expect("plan builds");

        assert_eq!(plan.capability, SemanticCapability::Transcribe);
        assert_eq!(plan.runtime_component, "whisper-transcribe-component");
        assert_eq!(plan.wit_world, "tegmentum:ai/transcribe");
        assert_eq!(plan.source.repo, "openai/whisper-tiny.en");
        assert_eq!(plan.source.revision, "main");
    }

    #[test]
    fn whisper_plan_lists_weights_tokenizer_preprocessor_config() {
        let card = whisper_card();
        let plan = ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main").unwrap();

        let runtimes: Vec<&str> = plan.artifacts.iter().map(|a| a.runtime.as_str()).collect();
        assert!(runtimes.contains(&"weights"));
        assert!(runtimes.contains(&"tokenizer"));
        assert!(runtimes.contains(&"preprocessor"));
        assert!(runtimes.contains(&"config"));

        let weights = plan.artifacts.iter().find(|a| a.runtime == "weights").unwrap();
        assert_eq!(weights.path, "onnx/model.onnx");
        // Ort backend uses ONNX weights — no torch dtype (that field
        // is only carried through for safetensors-native runtimes
        // like TVM / OpenVINO).
        assert_eq!(weights.precision, None);
    }

    #[test]
    fn whisper_plan_carries_audio_preprocessor() {
        let card = whisper_card();
        let plan = ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main").unwrap();

        match plan.preprocessor {
            Some(PreprocessorSpec::Audio {
                sampling_rate,
                n_fft,
                hop_length,
                feature_size,
                n_samples,
            }) => {
                assert_eq!(sampling_rate, 16000);
                assert_eq!(n_fft, 400);
                assert_eq!(hop_length, 160);
                assert_eq!(feature_size, 80);
                assert_eq!(n_samples, 480000);
            }
            other => panic!("expected Audio preprocessor, got {other:?}"),
        }
    }

    #[test]
    fn whisper_plan_carries_tokenizer_spec() {
        let card = whisper_card();
        let plan = ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main").unwrap();
        let tok = plan.tokenizer.as_ref().expect("tokenizer plan");
        assert_eq!(tok.class, "WhisperTokenizer");
        assert_eq!(tok.model_max_length, Some(448));
        assert_eq!(tok.bos_token.as_deref(), Some("<|startoftranscript|>"));
    }

    #[test]
    fn plan_serializes_to_manifest_json() {
        let card = whisper_card();
        let plan = ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main").unwrap();
        let json = plan.to_manifest_json();
        // Shape assertions — kept loose since exact
        // formatting could shift with serde_json version.
        assert!(json.contains("\"repo\": \"openai/whisper-tiny.en\""));
        assert!(json.contains("\"capability\": \"Transcribe\""));
        assert!(json.contains("\"runtime_component\": \"whisper-transcribe-component\""));
        assert!(json.contains("\"kind\": \"audio\""));
        assert!(json.contains("\"sampling_rate\": 16000"));
    }

    #[test]
    fn unsupported_model_type_returns_error() {
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "unknown-arch".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let err = ImportPlan::from_card(&card, "some/repo", "main").unwrap_err();
        match err {
            PlanError::UnsupportedCapability { model_type, .. } => {
                assert_eq!(model_type, "unknown-arch");
            }
            other => panic!("expected UnsupportedCapability, got {other:?}"),
        }
    }

    #[test]
    fn generic_bert_card_routes_to_embed_component() {
        // MiniLM is a generic BERT embedder without E5's
        // task-prefix vocab — routing must NOT land it in
        // embed-e5-component.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "bert".to_string(),
                architectures: vec!["BertModel".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(&card, "sentence-transformers/all-MiniLM-L6-v2", "main")
            .unwrap();
        assert_eq!(plan.capability, SemanticCapability::Embed);
        assert_eq!(plan.runtime_component, "embed-component");
        // No preprocessor for text-input embed.
        assert!(plan.preprocessor.is_none());
        // Tokenizer is expected even though the card doesn't declare one — that's fine.
        assert!(plan.tokenizer.is_none());
    }

    #[test]
    fn minilm_shape_card_routes_to_embed_minilm_component() {
        // MiniLM shape — bert model_type, hidden_size=384, no E5
        // marker in repo.  Routes to the aspirational
        // embed-minilm-component (crate doesn't ship yet — plan
        // is honest about that; compose will fail against the
        // missing crate name until the crate lands).
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "bert".to_string(),
                architectures: vec!["BertModel".to_string()],
                hidden_size: Some(384),
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(
            &card,
            "sentence-transformers/all-MiniLM-L6-v2",
            "main",
        )
        .unwrap();
        assert_eq!(plan.capability, SemanticCapability::Embed);
        assert_eq!(plan.runtime_component, "embed-minilm-component");
    }

    #[test]
    fn e5_repo_routes_to_embed_e5_component() {
        // intfloat/e5-small-v2 has the E5 marker in its owner
        // name — routing must land it in the E5 variant.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "bert".to_string(),
                architectures: vec!["BertModel".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(&card, "intfloat/e5-small-v2", "main").unwrap();
        assert_eq!(plan.capability, SemanticCapability::Embed);
        assert_eq!(plan.runtime_component, "embed-e5-component");
    }

    #[test]
    fn llama_card_produces_generate_plan() {
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "llama".to_string(),
                architectures: vec!["LlamaForCausalLM".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan =
            ImportPlan::from_card(&card, "meta-llama/Llama-3.2-1B-Instruct", "main").unwrap();
        assert_eq!(plan.capability, SemanticCapability::Generate);
        assert_eq!(plan.runtime_component, "cognition-text-generation-component");
        assert_eq!(plan.wit_world, "tegmentum:ai/text-generation");
    }

    #[test]
    fn image_capability_preprocessor_needs_all_fields() {
        // sampling_rate present but image fields missing —
        // classify path should reject with None (no preprocessor).
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "vit".to_string(),
                architectures: vec!["ViTForImageClassification".to_string()],
                ..Default::default()
            },
            preprocessor: Some(HuggingfacePreprocessor {
                feature_extractor_type: "ViTImageProcessor".to_string(),
                image_size: Some(224),
                // deliberately missing image_mean / image_std
                ..Default::default()
            }),
            tokenizer: None,
        };
        let plan = ImportPlan::from_card(&card, "google/vit-base-patch16-224", "main").unwrap();
        assert!(plan.preprocessor.is_none());
    }

    #[test]
    fn whisper_plan_emits_hf_fetch_commands_per_artifact() {
        let card = whisper_card();
        let plan =
            ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main").unwrap();
        let fetches = plan.to_fetch_commands("/tmp/whisper-tiny-en");

        // One fetch per artifact (weights, tokenizer, preprocessor, config).
        assert_eq!(fetches.len(), plan.artifacts.len());

        let by_slot = |slot: &str| {
            fetches
                .iter()
                .find(|f| f.runtime_slot == slot)
                .unwrap_or_else(|| panic!("no fetch for slot {slot}"))
        };
        assert_eq!(
            by_slot("weights").url,
            "https://huggingface.co/openai/whisper-tiny.en/resolve/main/onnx/model.onnx"
        );
        assert_eq!(
            by_slot("weights").local_path,
            "/tmp/whisper-tiny-en/onnx/model.onnx"
        );

        // Shell one-liner shape: mkdir -p + curl -L --fail -o.
        let sh = by_slot("weights").to_shell_string();
        assert!(sh.starts_with("mkdir -p "));
        assert!(sh.contains("curl -L --fail -o"));
        assert!(sh.contains("onnx/model.onnx"));
    }

    #[test]
    fn fetch_commands_honor_custom_into_dir() {
        let card = whisper_card();
        let plan =
            ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main").unwrap();
        let fetches = plan.to_fetch_commands("/data/hf-cache/whisper");
        let weights = fetches
            .iter()
            .find(|f| f.runtime_slot == "weights")
            .unwrap();
        assert_eq!(
            weights.local_path,
            "/data/hf-cache/whisper/onnx/model.onnx"
        );
    }

    #[test]
    fn whisper_plan_enumerates_expected_plugs() {
        let card = whisper_card();
        let plan =
            ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main").unwrap();

        // Three plugs: inference (auto-plugged), tokenizer + cancel
        // (per-model / host-provided, left unplugged for the caller).
        let names: Vec<&str> = plan.plugs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["inference-provider", "tokenizer", "cancel"]);

        let by_name = |n: &str| plan.plugs.iter().find(|p| p.name == n).unwrap();

        assert_eq!(
            by_name("inference-provider").satisfier_crate.as_deref(),
            Some("inference-provider-ort")
        );
        assert_eq!(
            by_name("inference-provider").required_interface,
            "tegmentum:ai/inference"
        );

        // Per-model — caller supplies the wasm.
        assert_eq!(by_name("tokenizer").satisfier_crate, None);
        assert_eq!(
            by_name("tokenizer").required_interface,
            "tegmentum:tokenizer/tokenizer@0.1.0"
        );

        // Host-provided — resolves at runtime.
        assert_eq!(by_name("cancel").satisfier_crate, None);
    }

    #[test]
    fn compose_command_emits_plug_args_for_satisfier_known_plugs() {
        let card = whisper_card();
        let plan =
            ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main").unwrap();
        let cmd = plan.to_compose_command("/tmp/workspace");

        // The inference plug lands as `--plug inference-provider=<path>`
        // pointing at the ORT provider's release wasm.
        let mut i = 0;
        let mut found_inference_plug = false;
        while i + 1 < cmd.args.len() {
            if cmd.args[i] == "--plug"
                && cmd.args[i + 1]
                    == "inference-provider=target/wasm32-wasip2/release/inference_provider_ort.wasm"
            {
                found_inference_plug = true;
                break;
            }
            i += 1;
        }
        assert!(
            found_inference_plug,
            "expected --plug inference-provider=... in args: {:?}",
            cmd.args
        );

        // Per-model + host-provided plugs are deliberately not
        // emitted — no `--plug tokenizer=...` or `--plug cancel=...`.
        for w in cmd.args.windows(2) {
            if w[0] == "--plug" {
                assert!(
                    !w[1].starts_with("tokenizer=") && !w[1].starts_with("cancel="),
                    "tokenizer / cancel should not be auto-plugged: {:?}",
                    w[1]
                );
            }
        }
    }

    #[test]
    fn generate_plan_has_zero_plugs_today() {
        // Phase 1 dogfood: cognition-text-generation-component's
        // built wasm has no unresolved non-wasi imports.
        // wit-bindgen's DCE trimmed the `tegmentum:ai/cancel-signal`
        // import because the guest's Rust code doesn't call it.
        // The plan reflects this — Generate emits zero plugs
        // rather than lying about a cancel-signal import the
        // composed artifact doesn't have.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "llama".to_string(),
                architectures: vec!["LlamaForCausalLM".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan =
            ImportPlan::from_card(&card, "meta-llama/Llama-3.2-1B-Instruct", "main").unwrap();

        assert!(plan.plugs.is_empty());
        let cmd = plan.to_compose_command("/tmp/workspace");
        assert!(!cmd.args.iter().any(|a| a == "--plug"));
    }

    #[test]
    fn generate_plan_includes_generation_config_artifact() {
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "llama".to_string(),
                architectures: vec!["LlamaForCausalLM".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan =
            ImportPlan::from_card(&card, "meta-llama/Llama-3.2-1B-Instruct", "main").unwrap();
        assert!(plan
            .artifacts
            .iter()
            .any(|a| a.runtime == "generation-config"
                && a.path == "generation_config.json"));
    }

    #[test]
    fn recognize_ved_plan_includes_generation_config_artifact() {
        // TrOCR / Donut / Nougat all ship `generation_config.json`
        // at the HF repo root with decoder_start_token_id +
        // eos_token_id + pad_token_id + max_length — the four
        // fields trocr-recognize-component's `generation::parse`
        // reads for its greedy loop.  Missing this artifact means
        // the guest falls back to hardcoded family defaults and
        // may over/under-generate.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "vision-encoder-decoder".to_string(),
                architectures: vec!["VisionEncoderDecoderModel".to_string()],
                pipeline_tag: Some("image-to-text".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(&card, "microsoft/trocr-base-printed", "main").unwrap();
        assert!(plan
            .artifacts
            .iter()
            .any(|a| a.runtime == "generation-config"
                && a.path == "generation_config.json"));
    }

    #[test]
    fn runtime_selection_picks_the_right_inference_provider_crate() {
        // Default: ORT.
        let card = whisper_card();
        let plan = ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main").unwrap();
        let ip = plan
            .plugs
            .iter()
            .find(|p| p.name == "inference-provider")
            .expect("inference-provider plug");
        assert_eq!(ip.satisfier_crate.as_deref(), Some("inference-provider-ort"));

        // Explicit LiteRT.
        let plan = ImportPlan::from_card_with_runtime(
            &card,
            "openai/whisper-tiny.en",
            "main",
            Runtime::Litert,
        )
        .unwrap();
        let ip = plan
            .plugs
            .iter()
            .find(|p| p.name == "inference-provider")
            .unwrap();
        assert_eq!(ip.satisfier_crate.as_deref(), Some("inference-provider-litert"));

        // Explicit TVM.
        let plan = ImportPlan::from_card_with_runtime(
            &card,
            "openai/whisper-tiny.en",
            "main",
            Runtime::Tvm,
        )
        .unwrap();
        let ip = plan
            .plugs
            .iter()
            .find(|p| p.name == "inference-provider")
            .unwrap();
        assert_eq!(ip.satisfier_crate.as_deref(), Some("inference-provider-tvm"));

        // Emitted compose command reflects the runtime pick.
        let cmd = plan.to_compose_command("/tmp/w");
        assert!(cmd.args.iter().any(|a| a
            == "inference-provider=target/wasm32-wasip2/release/inference_provider_tvm.wasm"));
    }

    #[test]
    fn token_classification_card_produces_ner_plan() {
        // `ForTokenClassification` — the HF architecture suffix
        // for text-side NER heads.  Must route to gliner-component
        // (Ner), NOT detect-component (Detect / image object-detect).
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "bert".to_string(),
                architectures: vec!["BertForTokenClassification".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(
            &card,
            "dslim/bert-base-NER",
            "main",
        )
        .unwrap();
        assert_eq!(plan.capability, SemanticCapability::Ner);
        assert_eq!(plan.runtime_component, "gliner-component");
        assert_eq!(plan.wit_world, "tegmentum:ai/ner");
    }

    #[test]
    fn rtdetr_card_produces_detect_plan() {
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "rt_detr".to_string(),
                architectures: vec!["RTDetrForObjectDetection".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(&card, "PekingU/rtdetr_r50vd", "main").unwrap();
        assert_eq!(plan.capability, SemanticCapability::Detect);
        // Repo signals RT-DETR family — routes to the aspirational
        // detect-rtdetr-component, NOT yolov8-hardcoded detect-component.
        assert_eq!(plan.runtime_component, "detect-rtdetr-component");
        assert!(super::runtime_component_is_aspirational(
            &plan.runtime_component
        ));
    }

    #[test]
    fn craft_repo_routes_to_text_detect_component() {
        // Xenova/craft-mlt-25k is the canonical HF export of
        // CRAFT (Character Region Awareness For Text detection).
        // Config typically declares `model_type: "craft"` and
        // `architectures: ["CRAFT"]` — either signal alone must
        // be enough for the card to land on Detect and the plan
        // to route to text-detect-component.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "craft".to_string(),
                architectures: vec!["CRAFT".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan =
            ImportPlan::from_card(&card, "Xenova/craft-mlt-25k", "main").unwrap();
        assert_eq!(plan.capability, SemanticCapability::Detect);
        assert_eq!(plan.runtime_component, "text-detect-component");
        assert!(!super::runtime_component_is_aspirational(
            &plan.runtime_component
        ));
        // Plug shape matches detect-component's — single inference-
        // plug.  Cancel is host-provided (not enumerated in the
        // plug list).  No tokenizer — CRAFT is image-in, boxes-out.
        assert_eq!(plan.plugs.len(), 1);
        assert_eq!(plan.plugs[0].name, "inference-provider");
        assert_eq!(
            plan.plugs[0].required_interface,
            "tegmentum:ai/inference"
        );
        // Exported world matches the shape ocr-pipeline-component
        // imports for its detector role.
        assert_eq!(plan.wit_world, "tegmentum:ai/vision");
    }

    #[test]
    fn dbnet_repo_routes_to_text_detect_component() {
        // DBNet is CRAFT's sibling text-region detector — same
        // heatmap-based runtime path, different training recipe.
        // Route lands the same sub-branch as CRAFT.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "dbnet".to_string(),
                architectures: vec!["DBNet".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan =
            ImportPlan::from_card(&card, "onnx-community/dbnet-en", "main").unwrap();
        assert_eq!(plan.runtime_component, "text-detect-component");
    }

    #[test]
    fn yolo_repo_routes_to_yolo_detect_component() {
        // Repo carries no DETR-family marker — routes to the
        // in-tree yolov8-hardcoded detect-component, NOT the
        // aspirational RT-DETR placeholder.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "yolov8".to_string(),
                architectures: vec!["YolosForObjectDetection".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        // Any non-DETR-family repo — yolo bundle from cognition-models.
        let plan = ImportPlan::from_card(&card, "cognition-models/yolov8n", "main").unwrap();
        assert_eq!(plan.capability, SemanticCapability::Detect);
        assert_eq!(plan.runtime_component, "detect-component");
        assert!(!super::runtime_component_is_aspirational(
            &plan.runtime_component
        ));
    }

    #[test]
    fn detr_repo_routes_to_rtdetr_sub_branch() {
        // Facebook's original DETR — non-RT variant.  Repo name
        // carries `detr` marker (without `rt`).  Also routes to
        // the DETR-family sub-branch since the same output-decoder
        // shape applies.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "detr".to_string(),
                architectures: vec!["DetrForObjectDetection".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(&card, "facebook/detr-resnet-50", "main").unwrap();
        assert_eq!(plan.runtime_component, "detect-rtdetr-component");
    }

    #[test]
    fn owlvit_repo_routes_to_rtdetr_sub_branch() {
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "owlvit".to_string(),
                architectures: vec!["OwlViTForObjectDetection".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(&card, "google/owlvit-base-patch32", "main").unwrap();
        assert_eq!(plan.runtime_component, "detect-rtdetr-component");
    }

    #[test]
    fn aspirational_marker_is_stable() {
        // Guardrail: the aspirational marker is a public API that
        // preflight-warning callers consult.  Rename would break
        // downstream + we want tests to catch it.
        assert!(super::runtime_component_is_aspirational(
            "detect-rtdetr-component"
        ));
        assert!(!super::runtime_component_is_aspirational(
            "detect-component"
        ));
        assert!(!super::runtime_component_is_aspirational(
            "cognition-vit-component"
        ));
    }

    #[test]
    fn trocr_card_produces_recognize_plan_ved_sub_branch() {
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "vision-encoder-decoder".to_string(),
                architectures: vec!["VisionEncoderDecoderModel".to_string()],
                pipeline_tag: Some("image-to-text".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(&card, "microsoft/trocr-base-printed", "main").unwrap();
        assert_eq!(plan.capability, SemanticCapability::Recognize);
        assert_eq!(plan.runtime_component, "trocr-recognize-component");
        // Retired from the aspirational set 2026-09-24 when the
        // Recognize arc's slice 1+2 (preprocess + encoder/decoder
        // wiring) landed.  Runtime validation on a real TrOCR
        // bundle is the follow-on.
        assert!(!runtime_component_is_aspirational(&plan.runtime_component));
        // Slice-4 correctness (2026-09-24): the guest was retrofitted
        // to import the resource-based
        // `tegmentum:tokenizer/tokenizer-source@0.1.0` — same shape
        // embed-component uses — so hf-source can satisfy the plug
        // without a per-model stringcheese variant.  Getting this
        // wrong at the routing layer means the composed artifact's
        // tokenizer plug never resolves and the runtime call fails
        // at compose time with an unclear error.
        let tokenizer_plug = plan
            .plugs
            .iter()
            .find(|p| p.name == "tokenizer-source")
            .expect("VED Recognize plan must carry a `tokenizer-source` plug");
        assert_eq!(
            tokenizer_plug.required_interface,
            "tegmentum:tokenizer/tokenizer-source@0.1.0"
        );
        assert_eq!(
            tokenizer_plug.satisfier_crate.as_deref(),
            Some("stringcheese-tokenizer-component-hf-source"),
        );
    }

    #[test]
    fn tesseract_style_recognize_still_routes_to_ocr_tesseract_adapter() {
        // A non-VED OCR-adjacent card (say a hypothetical
        // `image-classification`-of-glyphs bundle) shouldn't
        // sneak past the sub-branch discriminator.  Repo name
        // without trocr/donut/nougat markers → tesseract path.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "vision-encoder-decoder".to_string(),
                architectures: vec!["VisionEncoderDecoderModel".to_string()],
                pipeline_tag: Some("image-to-text".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(&card, "some-org/classic-ocr-model", "main").unwrap();
        assert_eq!(plan.capability, SemanticCapability::Recognize);
        assert_eq!(plan.runtime_component, "ocr-tesseract-adapter");
    }

    #[test]
    fn trocr_plan_auto_emits_inference_and_tokenizer_source_plugs() {
        // Symmetric to the whisper compose-command test — the VED
        // sub-branch of Recognize routes with a satisfier-known
        // tokenizer-source plug (stringcheese-tokenizer-component-hf-source
        // since 39f06398 / f082e34c), so `cognition-hf plan` auto-emits
        // both plugs without an --extra-plug flag from the operator.
        // Whisper's tokenizer plug intentionally has no satisfier hint
        // (per-model baked variant); the two shapes coexist.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "vision-encoder-decoder".to_string(),
                architectures: vec!["VisionEncoderDecoderModel".to_string()],
                pipeline_tag: Some("image-to-text".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let plan =
            ImportPlan::from_card(&card, "microsoft/trocr-base-printed", "main").unwrap();
        let cmd = plan.to_compose_command("/tmp/workspace");

        // Program is the compose wrapper under workspace scripts.
        assert_eq!(cmd.program, "/tmp/workspace/scripts/compose-hf.sh");

        // Wit-world reflects the unified vision surface (migrated
        // 2026-09-24 — the guest still exports the deprecated `ocr`
        // + `read` interfaces during the migration window, but the
        // plan advertises the target).
        assert!(cmd.args.iter().any(|a| a == "--wit-world"));
        assert!(cmd.args.iter().any(|a| a == "tegmentum:ai/vision"));

        // Guest wasm is trocr-recognize-component's build path.
        assert!(cmd
            .args
            .iter()
            .any(|a| a.contains("trocr_recognize_component.wasm")));

        // Both plugs land as `--plug K=target/wasm32-wasip2/release/<crate>.wasm`.
        let inference_wanted = "inference-provider=target/wasm32-wasip2/release/inference_provider_ort.wasm";
        let tokenizer_wanted = "tokenizer-source=target/wasm32-wasip2/release/stringcheese_tokenizer_component_hf_source.wasm";
        let mut saw_inference = false;
        let mut saw_tokenizer = false;
        let mut i = 0;
        while i + 1 < cmd.args.len() {
            if cmd.args[i] == "--plug" {
                if cmd.args[i + 1] == inference_wanted {
                    saw_inference = true;
                }
                if cmd.args[i + 1] == tokenizer_wanted {
                    saw_tokenizer = true;
                }
            }
            i += 1;
        }
        assert!(
            saw_inference,
            "expected {:?} in args; got {:?}",
            inference_wanted, cmd.args
        );
        assert!(
            saw_tokenizer,
            "expected {:?} in args; got {:?}",
            tokenizer_wanted, cmd.args
        );

        // Output wasm lands under dist/ with the sanitized repo name.
        assert_eq!(
            cmd.output_wasm_path,
            "dist/microsoft-trocr-base-printed.composed.wasm"
        );

        // HF provenance in the env map (drives downstream resolvers).
        let env_map: std::collections::HashMap<_, _> = cmd.env.iter().cloned().collect();
        assert_eq!(
            env_map.get("COGNITION_HF_REPO").map(String::as_str),
            Some("microsoft/trocr-base-printed")
        );
    }

    #[test]
    fn whisper_plan_emits_shell_runnable_compose_command() {
        let card = whisper_card();
        let plan =
            ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main").unwrap();
        let cmd = plan.to_compose_command("/tmp/workspace");

        // Program is the compose wrapper under workspace scripts.
        assert!(cmd.program.ends_with("/scripts/compose-hf.sh"));
        assert_eq!(cmd.program, "/tmp/workspace/scripts/compose-hf.sh");

        // Args include the guest wasm + output path + WIT world.
        assert!(cmd.args.iter().any(|a| a.contains("whisper_transcribe_component.wasm")));
        assert!(cmd.args.iter().any(|a| a == "--wit-world"));
        assert!(cmd.args.iter().any(|a| a == "tegmentum:ai/transcribe"));

        // Output wasm lands at dist/<repo-sanitized>.composed.wasm.
        assert_eq!(
            cmd.output_wasm_path,
            "dist/openai-whisper-tiny.en.composed.wasm"
        );

        // Env carries the HF provenance for downstream resolvers.
        let env_map: std::collections::HashMap<_, _> = cmd.env.iter().cloned().collect();
        assert_eq!(env_map.get("COGNITION_HF_REPO").map(String::as_str), Some("openai/whisper-tiny.en"));
        assert_eq!(env_map.get("COGNITION_HF_REVISION").map(String::as_str), Some("main"));

        // Shell-string form is a valid one-liner.
        let sh = cmd.to_shell_string();
        assert!(sh.starts_with("COGNITION_HF_REPO="));
        assert!(sh.contains("compose-hf.sh"));
        assert!(sh.contains("--wit-world"));
        // Bash-safe characters (colon, slash, alnum) don't need quoting.
        assert!(sh.contains("tegmentum:ai/transcribe"));
    }

    #[test]
    fn plan_carries_pipeline_tag_when_card_declares_one() {
        let mut card = whisper_card();
        card.config.pipeline_tag = Some("automatic-speech-recognition".to_string());
        let plan = ImportPlan::from_card(&card, "openai/whisper-tiny.en", "main").unwrap();
        assert_eq!(
            plan.source.pipeline_tag.as_deref(),
            Some("automatic-speech-recognition")
        );
    }

    #[test]
    fn shell_escape_quotes_values_with_specials() {
        // Verified via the exported command's shell string.
        // Whitespace or shell metacharacters trigger single-
        // quoting; alphanumerics + a small safe-set pass
        // through unquoted.
        let card = whisper_card();
        let plan = ImportPlan::from_card(&card, "user/repo with spaces", "main").unwrap();
        let cmd = plan.to_compose_command("/tmp/w");
        let sh = cmd.to_shell_string();
        assert!(sh.contains("'user/repo with spaces'"));
    }

    #[test]
    fn vit_card_with_full_preprocessor_produces_image_spec() {
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "vit".to_string(),
                architectures: vec!["ViTForImageClassification".to_string()],
                ..Default::default()
            },
            preprocessor: Some(HuggingfacePreprocessor {
                feature_extractor_type: "ViTImageProcessor".to_string(),
                image_size: Some(224),
                image_mean: Some(vec![0.485, 0.456, 0.406]),
                image_std: Some(vec![0.229, 0.224, 0.225]),
                ..Default::default()
            }),
            tokenizer: None,
        };
        let plan = ImportPlan::from_card(&card, "google/vit-base-patch16-224", "main").unwrap();
        match plan.preprocessor {
            Some(PreprocessorSpec::Image {
                image_size,
                image_mean,
                image_std,
            }) => {
                assert_eq!(image_size, 224);
                assert_eq!(image_mean.len(), 3);
                assert_eq!(image_std.len(), 3);
            }
            other => panic!("expected Image preprocessor, got {other:?}"),
        }
    }

    #[test]
    fn sam2_repo_routes_to_sam2_segment_component() {
        // facebook/sam2-hiera-large: SAM-2 marker in repo, prompt-
        // driven segmentation.  Routes to the SAM-2 sub-branch,
        // which as of 2026-09-27 lands the in-tree
        // `segment-sam2-component` guest (two-graph encoder +
        // decoder + prompt encoding).
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "sam2".to_string(),
                architectures: vec!["Sam2Model".to_string()],
                pipeline_tag: Some("mask-generation".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(&card, "facebook/sam2-hiera-large", "main").unwrap();
        assert_eq!(plan.capability, SemanticCapability::Segment);
        assert_eq!(plan.runtime_component, "segment-sam2-component");
        assert_eq!(plan.wit_world, "tegmentum:ai/segment");
        // Retired from the aspirational set 2026-09-27 alongside
        // the guest landing.
        assert!(!super::runtime_component_is_aspirational(
            &plan.runtime_component
        ));
        // Same single-plug shape as detect — segment's WIT declares
        // only the inference-provider seam; prompts + mask-format
        // ride on `segment-options`, not a separate plug.
        assert_eq!(plan.plugs.len(), 1);
        assert_eq!(plan.plugs[0].name, "inference-provider");
    }

    #[test]
    fn mask2former_repo_routes_to_semantic_segment_component() {
        // Non-SAM segmentation → the semantic-seg default branch.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "mask2former".to_string(),
                architectures: vec!["Mask2FormerForUniversalSegmentation".to_string()],
                pipeline_tag: Some("image-segmentation".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(
            &card,
            "facebook/mask2former-swin-base-coco-instance",
            "main",
        )
        .unwrap();
        assert_eq!(plan.capability, SemanticCapability::Segment);
        assert_eq!(plan.runtime_component, "segment-component");
        assert_eq!(plan.wit_world, "tegmentum:ai/segment");
    }

    #[test]
    fn depth_anything_repo_routes_to_depth_estimate_component() {
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "depth_anything".to_string(),
                architectures: vec!["DepthAnythingForDepthEstimation".to_string()],
                pipeline_tag: Some("depth-estimation".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = ImportPlan::from_card(
            &card,
            "depth-anything/Depth-Anything-V2-Small",
            "main",
        )
        .unwrap();
        assert_eq!(plan.capability, SemanticCapability::Estimate);
        assert_eq!(plan.runtime_component, "depth-estimate-component");
        assert_eq!(plan.wit_world, "tegmentum:ai/depth");
        // depth-estimate-component landed 2026-09-27 — no longer
        // aspirational.  Only regression-estimate-component + the
        // SAM-2 sub-branches remain in the aspirational set.
        assert!(!super::runtime_component_is_aspirational(
            &plan.runtime_component
        ));
    }

    #[test]
    fn raft_repo_routes_to_flow_estimate_sub_branch() {
        // RAFT / GMFlow / PWCNet don't have canonical HF task tags
        // or model_types; the plan detects them by repo-name.
        // Card shape here is a synthetic "no task" export; the
        // Estimate capability arrives via `pipeline_tag:
        // depth-estimation` (a lie, but the sub-branch inside
        // Estimate corrects it back to flow).
        //
        // The realistic path is a card with pipeline_tag set to
        // `image-to-image` or nothing; that lands SemanticCapability
        // as None and never reaches the sub-branch.  For
        // routing-layer coverage we drive it from a card that DID
        // land Estimate.
        let card = HuggingfaceCard {
            config: HuggingfaceConfig {
                model_type: "raft".to_string(),
                architectures: vec![],
                pipeline_tag: Some("depth-estimation".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let plan =
            ImportPlan::from_card(&card, "princeton-vl/RAFT", "main").unwrap();
        assert_eq!(plan.capability, SemanticCapability::Estimate);
        assert_eq!(plan.runtime_component, "flow-estimate-component");
        assert_eq!(plan.wit_world, "tegmentum:ai/flow");
    }

    #[test]
    fn track_repo_routes_to_bytetrack_component() {
        // Track has no HF pipeline tag; capability arrives via a
        // synthetic card whose `pipeline_tag` was tagged Track by
        // an operator (`--capability track`).  Routing table sends
        // it to ByteTrack by default; sub-branch on SAM-2 marker.
        //
        // For coverage here we build a card with pipeline_tag None
        // and drive the routing table with an explicit capability
        // via the internal helper.  (`ImportPlan::from_card` can't
        // reach Track from a real card yet — the operator-driven
        // capability path is the follow-on.)
        let repo = "some-org/bytetrack-yolov8";
        let (runtime, world, _plugs) = super::route_capability(
            SemanticCapability::Track,
            repo,
            Runtime::Ort,
            None,
        )
        .unwrap();
        assert_eq!(runtime, "track-bytetrack-component");
        assert_eq!(world, "tegmentum:ai/track-session");
        // Retired from the aspirational set 2026-09-27 alongside
        // the composed track-bytetrack guest landing.
        assert!(!super::runtime_component_is_aspirational(&runtime));

        let (runtime2, _, _) = super::route_capability(
            SemanticCapability::Track,
            "facebook/sam2-video-tracker",
            Runtime::Ort,
            None,
        )
        .unwrap();
        assert_eq!(runtime2, "track-sam2-video-component");
        // Retired from the aspirational set 2026-09-27 alongside
        // the composed SAM-2 video track guest landing.  Full
        // memory-attention propagation across frames is a
        // follow-on; the bbox-from-mask handoff shipped here is
        // the substrate.
        assert!(!super::runtime_component_is_aspirational(&runtime2));
    }
}
