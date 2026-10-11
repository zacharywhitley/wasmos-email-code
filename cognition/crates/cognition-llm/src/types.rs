//! Records / enums mirroring `tegmentum:cognition-llm-engine@0.1.0`'s
//! `interface types { … }`. Each item has a one-liner pointer to
//! the WIT / spec section that defines its semantics.

use serde::{Deserialize, Serialize};

// ── Identity / references (§7, TRI spec) ─────────────────────

/// Logical model reference; `tri` carries a Cognition TRI string
/// like `tg:model/qwen/qwen3-4b@sha256:…`. Replaces the semantic-
/// model framework's canonical `model-id` until that ships.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct ModelRef {
    pub tri: String,
}

/// Tokenizer contract identity. Engines that emit tokens report
/// which tokenizer contract those ids belong to so downstream
/// [`crate::Tokenizer`] round-trips correctly.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct TokenizerRef {
    pub tri: String,
}

// ── Tasks + capabilities (§4.1, §7, §10) ─────────────────────

/// Public tasks Cognition exposes to applications. Multimodal
/// variants (`VisionLanguage`, `SpeechLanguage`) reserved from
/// day one per §16 so mixed-modality models advertise correctly.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Task {
    TextGeneration,
    #[default]
    Chat,
    Embedding,
    Reranking,
    Classification,
    VisionLanguage,
    SpeechLanguage,
}

/// Optional engine features surfaced through `LlmEngine::inspect`
/// and per-model `supports()`. Callers rank candidates by which
/// features they advertise.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EngineFeature {
    Streaming,
    Embeddings,
    StructuredOutput,
    Grammar,
    SpeculativeDecoding,
    KvCache,
    PrefixCache,
    Multimodal,
    ToolCalls,
    Cancellation,
    /// §1.7 — the engine implements
    /// [`Session::snapshot`](crate::Session::snapshot) /
    /// [`Session::restore`](crate::Session::restore). Enables
    /// disk-durable session state (resume-after-restart) and
    /// prefix-cache sharing across sessions.
    Snapshot,
}

/// §29 device kind (duplicated here for phase 0; a follow-on
/// cross-package `use` will source it from `cognition-device`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceKind {
    Cpu,
    Gpu,
    Npu,
    Remote,
}

// ── Engine metadata (§10) ─────────────────────────────────────

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EngineInfo {
    pub id: String,
    pub version: String,
    pub formats: Vec<String>,
    pub architectures: Vec<String>,
    pub devices: Vec<DeviceKind>,
    pub features: Vec<EngineFeature>,
}

/// §10 requirements the caller passes to `supports()`.
/// `device_preference` is advisory unless `require_device` is set.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExecutionRequirements {
    pub task: Task,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_preference: Option<DeviceKind>,
    #[serde(default)]
    pub require_device: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_memory: Option<u64>,
    #[serde(default)]
    pub need_structured_output: bool,
    #[serde(default)]
    pub need_streaming: bool,
}

/// §10 support decision — structured, not bool, so the planner
/// can rank and diagnose.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SupportResult {
    Supported(SupportDetail),
    Unsupported(Vec<SupportReason>),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SupportDetail {
    pub score: u32,
    pub device: DeviceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_memory: Option<u64>,
    pub features: Vec<EngineFeature>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SupportReason {
    UnsupportedArchitecture,
    UnsupportedFormat,
    UnsupportedTask,
    UnsupportedDevice,
    InsufficientMemory,
    MissingFeature,
    EngineDisabled,
}

/// §10 load options. `artifact` in the WIT is a `list<u8>` in
/// phase 0; this crate takes it as a `&[u8]` in the trait method
/// rather than a field on `LoadOptions` to keep zero-copy at the
/// callsite.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct LoadOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer: Option<TokenizerRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceKind>,
}

/// §31 memory breakdown. `None` on a class means the engine
/// can't attribute that class separately.
///
/// Classes match the spec's §31 memory taxonomy: `weights`,
/// `kernels` (compiled), `tokenizer`, `kv_cache`, `temporary`
/// (compute buffers), `gpu_buffers`, `output_buffers`,
/// `artifact_cache`. Applications introspect via [`Self::total`]
/// for aggregate + [`Self::display`] for the spec's
/// per-class readout.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct MemoryInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weights: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernels: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kv_cache: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_buffers: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer: Option<u64>,
    /// §31 output buffers — decode-side per-request buffers
    /// (streaming chunk staging, sampled-token piece cache).
    /// Separate from `temporary` because it scales with output
    /// length rather than prompt/model size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_buffers: Option<u64>,
    /// §31 artifact cache — bytes retained for the loaded
    /// artifact (tempfile, mmap window). Distinct from
    /// `weights`: weights are the parsed tensors, the artifact
    /// cache is the on-disk / staging bytes the engine holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_cache: Option<u64>,
}

/// §31 memory taxonomy — one variant per class the engine may
/// attribute. Useful when a caller wants to iterate over
/// specific classes rather than read the whole struct.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryClass {
    Weights,
    Kernels,
    KvCache,
    Temporary,
    GpuBuffers,
    Tokenizer,
    OutputBuffers,
    ArtifactCache,
}

impl MemoryClass {
    /// Every class, in the same order the spec's example
    /// readout uses.
    pub const ALL: &'static [MemoryClass] = &[
        MemoryClass::Weights,
        MemoryClass::GpuBuffers,
        MemoryClass::KvCache,
        MemoryClass::Temporary,
        MemoryClass::Tokenizer,
        MemoryClass::Kernels,
        MemoryClass::OutputBuffers,
        MemoryClass::ArtifactCache,
    ];

    /// Human-readable label for the spec's per-class readout.
    pub fn label(self) -> &'static str {
        match self {
            MemoryClass::Weights => "model weights",
            MemoryClass::Kernels => "compiled kernels",
            MemoryClass::KvCache => "KV cache",
            MemoryClass::Temporary => "temporary",
            MemoryClass::GpuBuffers => "GPU buffers",
            MemoryClass::Tokenizer => "tokenizer",
            MemoryClass::OutputBuffers => "output buffers",
            MemoryClass::ArtifactCache => "artifact cache",
        }
    }
}

impl MemoryInfo {
    /// Pull the bytes for one specific class. `None` if the
    /// engine didn't attribute it.
    pub fn class(&self, c: MemoryClass) -> Option<u64> {
        match c {
            MemoryClass::Weights => self.weights,
            MemoryClass::Kernels => self.kernels,
            MemoryClass::KvCache => self.kv_cache,
            MemoryClass::Temporary => self.temporary,
            MemoryClass::GpuBuffers => self.gpu_buffers,
            MemoryClass::Tokenizer => self.tokenizer,
            MemoryClass::OutputBuffers => self.output_buffers,
            MemoryClass::ArtifactCache => self.artifact_cache,
        }
    }

    /// Sum every attributed class. Unattributed classes
    /// contribute 0 — the total is a lower bound when the
    /// engine has gaps.
    pub fn total(&self) -> u64 {
        MemoryClass::ALL
            .iter()
            .filter_map(|c| self.class(*c))
            .sum()
    }

    /// Render the §31-style per-class readout. Classes without
    /// attribution are omitted rather than shown as "unknown"
    /// so the output stays actionable.
    ///
    /// Example:
    ///
    /// ```text
    /// model weights       2.45 GiB
    /// GPU buffers         2.31 GiB
    /// KV cache             512 MiB
    /// ```
    pub fn display(&self) -> String {
        let mut out = String::new();
        for c in MemoryClass::ALL {
            if let Some(bytes) = self.class(*c) {
                use std::fmt::Write as _;
                writeln!(
                    &mut out,
                    "{label:<20} {size:>10}",
                    label = c.label(),
                    size = fmt_bytes(bytes),
                )
                .expect("writeln to String");
            }
        }
        out
    }
}

/// Format bytes using binary units (KiB / MiB / GiB) — matches
/// the spec's §31 readout style. Sub-KiB values render as raw
/// bytes with a "B" suffix.
fn fmt_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    if bytes >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{} MiB", bytes / MIB)
    } else if bytes >= KIB {
        format!("{} KiB", bytes / KIB)
    } else {
        format!("{bytes} B")
    }
}

// ── Session (§11, §36, §41) ───────────────────────────────────

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SessionOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preallocate_kv: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// §9-Phase-9 chunked prefill — split prompts longer than
    /// this many tokens into multiple decode batches. `None`
    /// means "one batch regardless of size", which is what
    /// most backends do today. Callers hit this when browser
    /// / mobile targets can't afford a single N-thousand-token
    /// batch's peak memory.
    ///
    /// Backends that can't honor chunked prefill (all today)
    /// ignore this field — no error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill_chunk_size: Option<u32>,
}

// ── Embeddings (§7 embedding task) ────────────────────────────

/// How to pool per-token hidden states into a single vector for
/// an embedding model. Different model families expect different
/// pooling — reranker models want `Rank`; sentence-transformer
/// style encoders want `Mean` or `Cls`; last-token embedding
/// models (some causal-LM-based encoders) want `Last`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PoolingKind {
    /// Average over all non-pad token positions. Sensible default
    /// for sentence encoders (BGE, e5, nomic-embed).
    Mean,
    /// Take the [CLS] token's hidden state. BERT convention.
    Cls,
    /// Take the LAST token's hidden state — for causal-LM
    /// embedding models.
    Last,
    /// Reranker pooling — returns a score not a vector; scalar
    /// output.
    Rank,
}

impl Default for PoolingKind {
    fn default() -> Self {
        Self::Mean
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct EmbedOptions {
    /// Pooling strategy. Defaults to [`PoolingKind::Mean`].
    #[serde(default)]
    pub pooling: PoolingKind,
    /// L2-normalize the output vector. Common for cosine-
    /// similarity search; leave `false` for callers doing their
    /// own downstream math.
    #[serde(default)]
    pub normalize: bool,
    /// Cap input token count (post-tokenize). None = no cap;
    /// engines may still cap based on model context length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_input_tokens: Option<u32>,
}

/// The result of an [`crate::EngineModel::embed`] call.
///
/// PartialEq only — the `Vec<f32>` makes Eq/Hash not meaningful.
/// Consumers wanting a total ordering hash the serialized bytes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Embedding {
    /// The pooled hidden-state vector. Length equals
    /// [`Self::dimensions`].
    pub vector: Vec<f32>,
    /// Vector dimensions (equal to `vector.len()`, surfaced
    /// separately so callers don't have to redundantly track it
    /// in metadata).
    pub dimensions: u32,
    /// Tokens the encoder consumed from the input text. Useful
    /// for cost / rate-limit accounting; embeddings don't have
    /// output tokens.
    pub input_tokens: u64,
}

/// §41 telemetry. Cumulative across the session; reset by
/// [`crate::Session::reset`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SessionStats {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_duration_ns: Option<u64>,
    pub prefill_duration_ns: u64,
    pub decode_duration_ns: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token_duration_ns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_memory: Option<u64>,
    /// §34 — number of speculative draft tokens the drafter
    /// proposed during this session. Zero on engines without
    /// speculative decoding, or on sessions that never opted
    /// in via [`GenerationOptions::speculative`].
    #[serde(default)]
    pub draft_proposed: u64,
    /// §34 — number of speculative draft tokens the target
    /// model ACCEPTED (matched target's own sampled token).
    /// The acceptance rate `draft_accepted / draft_proposed`
    /// is the key speculative-decoding health signal — low
    /// values mean the drafter's distribution is diverging
    /// from the target and speculation is costing more than
    /// it saves.
    #[serde(default)]
    pub draft_accepted: u64,
}

// ── Chat semantics (§16) ──────────────────────────────────────

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    System,
    Developer,
    User,
    Assistant,
    Tool,
}

/// Multimodal content from day one per §16. Text-only engines
/// simply reject non-text variants at generate() time.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "value")]
pub enum Content {
    Text(String),
    Image(MediaRef),
    Audio(MediaRef),
    Document(MediaRef),
    ToolResult(ToolResult),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MediaRef {
    pub tri: String,
    pub media_type: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Content>,
}

impl Message {
    /// Convenience: build a single-text message.
    pub fn text(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            content: vec![Content::Text(text.into())],
        }
    }
}

// ── Tool calling (§19) ────────────────────────────────────────

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Serialized schema bytes. `schema_dialect` names the
    /// representation (`"json-schema-2020-12"`, `"cognition-ir-v1"`,
    /// engine-specific dialects, ...).
    pub input_schema: Vec<u8>,
    pub schema_dialect: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub name: String,
    pub payload: Vec<u8>,
    pub payload_media_type: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ToolCallEvent {
    pub id: String,
    pub name: String,
    pub arguments: Vec<u8>,
    pub arguments_media_type: String,
}

// ── Structured generation (§18) ───────────────────────────────

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Grammar {
    pub dialect: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "value")]
pub enum ResponseFormat {
    Text,
    Json,
    JsonSchema(Grammar),
    GrammarBnf(Grammar),
}

// ── Generation request + events (§12, §13) ────────────────────

/// §13 engine-independent generation options. Every field is
/// optional so callers pin only what they care about.
///
/// No `Eq`/`Hash` derive because the sampler knobs are `f32`.
/// PartialEq is intentional; consumers wanting a total ordering
/// hash the serialized bytes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GenerationOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_p: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stop: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repetition_penalty: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grammar: Option<Grammar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ResponseFormat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    /// §34 opt-in to speculative decoding for this generation.
    /// Only honored by engines advertising
    /// [`EngineFeature::SpeculativeDecoding`]; other engines
    /// ignore the field (no error).
    ///
    /// A caller who sets this on an engine that supports the
    /// feature but not the current model's shape (e.g., MTP-only
    /// backends given a non-MTP model) gets a transparent
    /// fall-through to the non-speculative path — the generation
    /// still completes, just without the speedup. Check
    /// [`SessionStats::draft_proposed`] to confirm the
    /// speculative path actually engaged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speculative: Option<SpeculativeConfig>,
}

/// §34 speculative-decoding configuration.
///
/// Fields mirror llama.cpp's MTP drafter parameters directly —
/// other backends translate to their own drafter's API.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeculativeConfig {
    /// Maximum number of draft tokens the drafter may propose
    /// per iteration. Higher = potentially bigger speedup but
    /// higher wasted-work cost on rejection.
    pub n_max: u16,
    /// Minimum number of draft tokens required for the drafter
    /// to return a proposal. When the drafter has fewer
    /// high-confidence candidates than this, the target does one
    /// non-speculative decode step instead.
    #[serde(default)]
    pub n_min: u16,
    /// Minimum per-token probability the drafter must be above
    /// to include a candidate. Lower = more aggressive drafting
    /// (more proposals, potentially lower acceptance).
    #[serde(default)]
    pub p_min: f32,
}

impl Default for SpeculativeConfig {
    /// Modest defaults — 3 draft tokens per iteration, no
    /// minimum length or probability floor. Roughly what the
    /// llama.cpp examples use.
    fn default() -> Self {
        Self {
            n_max: 3,
            n_min: 0,
            p_min: 0.0,
        }
    }
}

#[cfg(test)]
mod memory_info_tests {
    use super::*;

    #[test]
    fn total_sums_only_attributed_classes() {
        let m = MemoryInfo {
            weights: Some(1024 * 1024 * 1024),
            kv_cache: Some(256 * 1024 * 1024),
            gpu_buffers: None,
            ..MemoryInfo::default()
        };
        assert_eq!(m.total(), 1024 * 1024 * 1024 + 256 * 1024 * 1024);
    }

    #[test]
    fn class_accessor_returns_none_for_missing() {
        let m = MemoryInfo {
            weights: Some(42),
            ..MemoryInfo::default()
        };
        assert_eq!(m.class(MemoryClass::Weights), Some(42));
        assert_eq!(m.class(MemoryClass::KvCache), None);
    }

    #[test]
    fn display_omits_unattributed_classes() {
        let m = MemoryInfo {
            weights: Some(2 * 1024 * 1024 * 1024 + 500 * 1024 * 1024),
            kv_cache: Some(512 * 1024 * 1024),
            ..MemoryInfo::default()
        };
        let s = m.display();
        assert!(s.contains("model weights"));
        assert!(s.contains("GiB"));
        assert!(s.contains("KV cache"));
        assert!(!s.contains("compiled kernels"), "unattributed classes must be silent");
    }

    #[test]
    fn all_classes_can_round_trip_through_json() {
        for c in MemoryClass::ALL {
            let s = serde_json::to_string(c).unwrap();
            let back: MemoryClass = serde_json::from_str(&s).unwrap();
            assert_eq!(*c, back);
        }
    }

    #[test]
    fn spec_31_new_classes_land_on_the_struct() {
        // Spec §31 lists output-buffers + artifact-cache. They
        // must exist as fields AND be reachable via the class
        // enum.
        let m = MemoryInfo {
            output_buffers: Some(10),
            artifact_cache: Some(20),
            ..MemoryInfo::default()
        };
        assert_eq!(m.class(MemoryClass::OutputBuffers), Some(10));
        assert_eq!(m.class(MemoryClass::ArtifactCache), Some(20));
        assert_eq!(m.total(), 30);
    }
}

#[cfg(test)]
mod speculative_config_tests {
    use super::*;

    #[test]
    fn defaults_match_llama_cpp_examples() {
        let d = SpeculativeConfig::default();
        assert_eq!(d.n_max, 3);
        assert_eq!(d.n_min, 0);
        assert_eq!(d.p_min, 0.0);
    }

    #[test]
    fn generation_options_speculative_is_none_by_default() {
        let g = GenerationOptions::default();
        assert!(g.speculative.is_none());
    }

    #[test]
    fn session_stats_draft_counters_zero_by_default() {
        let s = SessionStats::default();
        assert_eq!(s.draft_proposed, 0);
        assert_eq!(s.draft_accepted, 0);
    }

    #[test]
    fn speculative_config_roundtrips_through_json() {
        let c = SpeculativeConfig {
            n_max: 8,
            n_min: 2,
            p_min: 0.15,
        };
        let s = serde_json::to_string(&c).unwrap();
        let back: SpeculativeConfig = serde_json::from_str(&s).unwrap();
        assert_eq!(back.n_max, 8);
        assert_eq!(back.n_min, 2);
        assert!((back.p_min - 0.15).abs() < 1e-6);
    }

    #[test]
    fn engine_feature_speculative_decoding_variant_exists() {
        // Compile-time check — variant must be nameable so
        // engines advertising it can round-trip through JSON.
        let f = EngineFeature::SpeculativeDecoding;
        let s = serde_json::to_string(&f).unwrap();
        assert_eq!(s, "\"speculative-decoding\"");
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TokenEvent {
    pub token: u32,
    /// Rendered bytes for this specific token; may sit mid-UTF-8.
    /// Consumers concatenate before decoding.
    pub piece: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TextEvent {
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UsageEvent {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolCall,
    ContentFilter,
    Cancelled,
    Error,
}

/// Fragment of a streaming tool call. Engines that can emit
/// per-token function-call arguments (OpenAI's function-call
/// streaming, some local models with structured-output
/// grammars) emit a sequence of `ToolCallDelta` events per
/// call: the first carries `name` + optional partial
/// `arguments_delta`; each subsequent carries more
/// `arguments_delta`; the last is flagged `is_last = true`
/// (arguments_delta may be empty on the terminator).
///
/// Consumers that only need the fully-formed call accumulate
/// fragments by `index` + `id`, join the `arguments_delta`
/// byte streams, and either synthesize a matching
/// [`ToolCallEvent`] internally or emit fragment events to the
/// wire directly (the realtime driver does the latter for
/// `response.function_call_arguments.delta`). Engines that
/// only support fully-formed calls keep emitting
/// [`ToolCallEvent`] — the two paths are additive.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ToolCallDeltaEvent {
    /// Provider-stable call id — matches the id the
    /// terminating [`ToolCallEvent`] would carry (when the
    /// engine also emits one). Consumers key per-call state
    /// on this.
    pub id: String,
    /// Position within a multi-call response (0 for the first
    /// call, 1 for the second, ...). Some providers emit
    /// interleaved deltas across parallel tool calls; the
    /// index lets consumers demultiplex.
    pub index: u32,
    /// Function name — populated on the FIRST delta of a
    /// call, `None` on continuation fragments to save bytes.
    pub name: Option<String>,
    /// Raw argument bytes for this fragment. Concatenated
    /// with prior deltas yields the same bytes as a
    /// fully-formed [`ToolCallEvent::arguments`]. Media type
    /// is determined by the first delta's
    /// `arguments_media_type` (or the eventual `ToolCallEvent`).
    pub arguments_delta: Vec<u8>,
    /// Media type of the ongoing `arguments` stream —
    /// populated on the FIRST delta, `None` on continuations.
    /// Common value: `"application/json"`.
    pub arguments_media_type: Option<String>,
    /// True on the terminating fragment for this call. On the
    /// final delta the consumer can emit its `.done` event
    /// even without seeing a subsequent [`ToolCallEvent`].
    pub is_last: bool,
}

/// Accumulator that folds a stream of [`ToolCallDeltaEvent`]
/// fragments into fully-formed [`ToolCallEvent`] values.
/// Consumers that only need completed calls (chat completions
/// buffered path, agent loops) route deltas through this
/// helper; consumers that want live fragment events (realtime
/// wire) handle deltas directly.
///
/// Usage:
/// ```
/// use cognition_llm::{ToolCallAccumulator, ToolCallDeltaEvent};
/// let mut acc = ToolCallAccumulator::new();
/// acc.apply(&ToolCallDeltaEvent {
///     id: "call_1".into(), index: 0,
///     name: Some("get_weather".into()),
///     arguments_delta: br#"{"loc""#.to_vec(),
///     arguments_media_type: Some("application/json".into()),
///     is_last: false,
/// });
/// acc.apply(&ToolCallDeltaEvent {
///     id: "call_1".into(), index: 0, name: None,
///     arguments_delta: br#":"SF"}"#.to_vec(),
///     arguments_media_type: None,
///     is_last: true,
/// });
/// let completed = acc.drain_completed();
/// assert_eq!(completed.len(), 1);
/// assert_eq!(completed[0].name, "get_weather");
/// ```
#[derive(Debug, Default)]
pub struct ToolCallAccumulator {
    // key: (index, id) so parallel calls with the same id are
    // treated as distinct — provider policy varies.
    partial: std::collections::HashMap<(u32, String), PartialToolCall>,
    completed_order: Vec<(u32, String)>,
}

#[derive(Debug, Default)]
struct PartialToolCall {
    name: String,
    arguments: Vec<u8>,
    arguments_media_type: String,
    done: bool,
}

impl ToolCallAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply one delta. Populates or extends the per-call
    /// buffer; if `is_last` fires, marks the call as done so
    /// [`Self::drain_completed`] returns it.
    pub fn apply(&mut self, delta: &ToolCallDeltaEvent) {
        let key = (delta.index, delta.id.clone());
        let entry = self.partial.entry(key.clone()).or_insert_with(|| {
            self.completed_order.push(key.clone());
            PartialToolCall::default()
        });
        if let Some(n) = &delta.name {
            entry.name = n.clone();
        }
        if let Some(mt) = &delta.arguments_media_type {
            entry.arguments_media_type = mt.clone();
        }
        entry.arguments.extend_from_slice(&delta.arguments_delta);
        if delta.is_last {
            entry.done = true;
        }
    }

    /// Drain and return all fully-terminated calls in the
    /// order their first delta arrived. Leaves in-flight
    /// (not-yet-terminated) calls in the buffer so a follow-up
    /// delta stream can complete them.
    pub fn drain_completed(&mut self) -> Vec<ToolCallEvent> {
        let mut out: Vec<ToolCallEvent> = Vec::new();
        let mut keep: Vec<(u32, String)> = Vec::new();
        for key in std::mem::take(&mut self.completed_order) {
            let partial = self.partial.remove(&key).expect("key in order but not map");
            if partial.done {
                out.push(ToolCallEvent {
                    id: key.1,
                    name: partial.name,
                    arguments: partial.arguments,
                    arguments_media_type: partial.arguments_media_type,
                });
            } else {
                // Leave in-flight state in place for later.
                self.partial.insert(key.clone(), partial);
                keep.push(key);
            }
        }
        self.completed_order = keep;
        out
    }
}

#[cfg(test)]
mod tool_call_accumulator_tests {
    use super::*;

    fn d(id: &str, name: Option<&str>, args: &[u8], is_last: bool) -> ToolCallDeltaEvent {
        ToolCallDeltaEvent {
            id: id.into(),
            index: 0,
            name: name.map(String::from),
            arguments_delta: args.to_vec(),
            arguments_media_type: name.map(|_| "application/json".to_string()),
            is_last,
        }
    }

    #[test]
    fn single_call_multiple_fragments_terminates_correctly() {
        let mut acc = ToolCallAccumulator::new();
        acc.apply(&d("c1", Some("f"), br#"{"a""#, false));
        acc.apply(&d("c1", None, br#":1}"#, true));
        let calls = acc.drain_completed();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "c1");
        assert_eq!(calls[0].name, "f");
        assert_eq!(calls[0].arguments, br#"{"a":1}"#);
        assert_eq!(calls[0].arguments_media_type, "application/json");
    }

    #[test]
    fn drain_leaves_in_flight_calls_in_place() {
        let mut acc = ToolCallAccumulator::new();
        acc.apply(&d("c1", Some("f"), br#"{}"#, true));
        acc.apply(&d("c2", Some("g"), br#"{"#, false));
        let first = acc.drain_completed();
        assert_eq!(first.len(), 1, "only c1 done");
        assert_eq!(first[0].id, "c1");
        // Now finish c2 and drain again.
        acc.apply(&d("c2", None, br#"}"#, true));
        let second = acc.drain_completed();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].id, "c2");
        assert_eq!(second[0].arguments, br#"{}"#);
    }
}

/// §12 generation event variants. Engines may emit `Token` OR
/// `Text` (or both interleaved) — consumers pick the shape they
/// need. Tool calls come in two shapes: `ToolCall` for engines
/// that emit fully-formed calls in one event, or a stream of
/// `ToolCallDelta` fragments for engines that stream arguments
/// token-by-token. Both are additive — consumers pick the one
/// the engine provides.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "value")]
pub enum GenerationEvent {
    Token(TokenEvent),
    Text(TextEvent),
    ToolCall(ToolCallEvent),
    ToolCallDelta(ToolCallDeltaEvent),
    Usage(UsageEvent),
    Finish(FinishReason),
}
