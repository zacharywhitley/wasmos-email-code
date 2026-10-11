//! Parse `manifest.json` from a model bundle into the typed
//! [`ModelManifest`] and [`GraphSchema`] returned by
//! `model.manifest()` / `model.schema(graph)`.
//!
//! The **WIT record `model-manifest` is the authoritative shape**;
//! JSON is one on-disk encoding among several the canonical ABI would
//! accept. This module is the JSON decoder for that shape — see
//! `docs/model-manifest-schema.md` for the JSON conventions.
//!
//! Design decisions:
//!
//! - **Best-effort parsing.** Any failure — missing file, bad JSON,
//!   unknown dtype/task — returns `None`, letting the caller fall back
//!   to `input-names` / `metadata`. This matches the WIT surface's
//!   `option<...>` return types: absence isn't an error.
//! - **Shape polymorphism preserved.** The JSON `shape` field accepts
//!   four forms per entry (positive int sugar for `fixed`, the string
//!   `"batch"`, any other string as `symbolic`, or an object
//!   `{"fixed":N}`). Handled by a custom `RawDim` deserializer.
//! - **Task-tagged domain.** JSON has `task` at the top level and a
//!   flat `domain` object; the WIT variant `domain-config` is tagged
//!   by task. We read task first, then decode `domain` against the
//!   corresponding record shape.
//! - **Default values as typed tensor-data.** JSON
//!   `"default": {"float32": [0.667]}` maps to WIT
//!   `TensorData::Float32(vec![0.667])`.

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::Deserialize;

// -- On-disk shape ------------------------------------------------------
// Serde-derive structs that mirror the JSON encoding described in
// docs/model-manifest-schema.md. These aren't the WIT types — they're
// the JSON parse targets, converted to WIT types below.

#[derive(Deserialize)]
struct RawManifest {
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default = "default_task_str")]
    task: String,
    #[serde(default)]
    runtimes: Vec<String>,
    #[serde(default)]
    provenance: Option<RawProvenance>,
    #[serde(default)]
    assets: Vec<RawAsset>,
    #[serde(default)]
    graphs: alloc::collections::BTreeMap<String, RawGraph>,
    #[serde(default)]
    domain: Option<serde_json::Value>,
}

fn default_task_str() -> String {
    "generic-inference".into()
}

#[derive(Deserialize)]
struct RawProvenance {
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    citation: Option<String>,
}

#[derive(Deserialize)]
struct RawAsset {
    path: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    runtime: Option<String>,
    #[serde(default)]
    graph: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Deserialize)]
struct RawGraph {
    #[serde(default)]
    inputs: Vec<RawSlot>,
    #[serde(default)]
    outputs: Vec<RawSlot>,
}

#[derive(Deserialize)]
struct RawSlot {
    name: String,
    dtype: String,
    shape: Vec<RawDim>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    doc: Option<String>,
    #[serde(default)]
    optional: bool,
}

/// One shape axis — matches the four JSON forms in doc §5.2.
#[derive(Debug)]
enum RawDim {
    Fixed(u32),
    Batch,
    Symbolic(String),
}

impl<'de> Deserialize<'de> for RawDim {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Error as _;
        let v = serde_json::Value::deserialize(d)?;
        match v {
            serde_json::Value::Number(n) => n
                .as_u64()
                .and_then(|u| u32::try_from(u).ok())
                .map(RawDim::Fixed)
                .ok_or_else(|| D::Error::custom("shape integer out of u32 range")),
            serde_json::Value::String(s) => Ok(if s == "batch" {
                RawDim::Batch
            } else {
                RawDim::Symbolic(s)
            }),
            serde_json::Value::Object(map) => {
                let n = map
                    .get("fixed")
                    .and_then(|v| v.as_u64())
                    .and_then(|u| u32::try_from(u).ok())
                    .ok_or_else(|| D::Error::custom("shape object needs `fixed: u32`"))?;
                Ok(RawDim::Fixed(n))
            }
            _ => Err(D::Error::custom("shape entry must be int / string / object")),
        }
    }
}

// -- Domain sub-shapes --------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
struct RawTtsDomain {
    #[serde(default)]
    sample_rate: u32,
    #[serde(default = "default_one_u32")]
    channels: u32,
    #[serde(default)]
    hop_length: Option<u32>,
    #[serde(default)]
    inter_channels: Option<u32>,
    #[serde(default)]
    phonemizer: Option<RawPhonemizerConfig>,
    #[serde(default)]
    voices: Option<Vec<String>>,
    #[serde(default)]
    provider_parameters: Vec<RawProviderParameter>,
}

fn default_one_u32() -> u32 {
    1
}

#[derive(Deserialize)]
struct RawPhonemizerConfig {
    language: String,
    backend: String,
}

#[derive(Deserialize)]
struct RawProviderParameter {
    name: String,
    dtype: String,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    doc: Option<String>,
    #[serde(default)]
    default: Option<RawTensorData>,
}

/// JSON shape for a tensor-data default value: an object with one key
/// (`"float32"`, `"int64"`, ...) whose value is a list of that type.
#[derive(Debug)]
enum RawTensorData {
    Float32(Vec<f32>),
    Float16(Vec<u16>),
    Int32(Vec<i32>),
    Int64(Vec<i64>),
    Uint8(Vec<u8>),
    Int8(Vec<i8>),
    /// `uint64` — used for `seed` provider-parameter defaults on
    /// Inflect. WIT `tensor-data` now carries this too, so no lossy
    /// mapping is needed.
    Uint64(Vec<u64>),
}

impl<'de> Deserialize<'de> for RawTensorData {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Error as _;
        let map = serde_json::Map::<String, serde_json::Value>::deserialize(d)?;
        let (k, v) = map
            .into_iter()
            .next()
            .ok_or_else(|| D::Error::custom("tensor-data must be single-key object"))?;
        let arr = v
            .as_array()
            .ok_or_else(|| D::Error::custom("tensor-data payload must be array"))?;
        macro_rules! collect {
            ($ty:ty, $variant:ident) => {{
                let items: Result<Vec<$ty>, _> = arr
                    .iter()
                    .map(|item| {
                        serde_json::from_value::<$ty>(item.clone()).map_err(D::Error::custom)
                    })
                    .collect();
                Ok(RawTensorData::$variant(items?))
            }};
        }
        match k.as_str() {
            "float32" => collect!(f32, Float32),
            "float16" => collect!(u16, Float16),
            "int32" => collect!(i32, Int32),
            "int64" => collect!(i64, Int64),
            "uint8" => collect!(u8, Uint8),
            "int8" => collect!(i8, Int8),
            "uint64" => collect!(u64, Uint64),
            other => Err(D::Error::custom(alloc::format!(
                "unknown tensor-data key `{other}`"
            ))),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
struct RawEmbeddingDomain {
    #[serde(default)]
    dimensions: u32,
    #[serde(default)]
    matryoshka_dimensions: Vec<u32>,
    #[serde(default = "default_cosine")]
    similarity: String,
    #[serde(default)]
    max_sequence_length: u32,
    #[serde(default = "default_mean")]
    pooling: String,
    #[serde(default = "default_l2")]
    normalize: String,
    #[serde(default)]
    prefix: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    tokenizer: Option<RawTokenizerConfig>,
}

fn default_cosine() -> String {
    "cosine".into()
}
fn default_mean() -> String {
    "mean".into()
}
fn default_l2() -> String {
    "l2".into()
}
fn default_rgb() -> String {
    "rgb".into()
}

#[derive(Deserialize)]
struct RawTokenizerConfig {
    kind: String,
    asset: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
struct RawClassificationDomain {
    #[serde(default)]
    input_size: Vec<u32>,
    #[serde(default = "default_rgb")]
    colorspace: String,
    #[serde(default)]
    labels_asset: Option<String>,
    #[serde(default)]
    class_count: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
struct RawDetectionDomain {
    #[serde(default)]
    input_size: Vec<u32>,
    #[serde(default = "default_rgb")]
    colorspace: String,
    #[serde(default)]
    labels_asset: Option<String>,
    #[serde(default)]
    postprocess: String,
}

// -- Public API ---------------------------------------------------------

use super::bindings::exports::tegmentum::ai::inference::TensorData;
use super::bindings::exports::tegmentum::ai::inference::{
    Asset, ClassificationDomain, DetectionDomain, Dim, DomainConfig, ElementType, EmbeddingDomain,
    GraphSchema, ModelManifest, PhonemizerConfig, Provenance, ProviderParameter, Task, TensorSpec,
    TokenizerConfig, TtsDomain,
};

/// Parse the given `manifest.json` bytes and return the full typed
/// manifest, or `None` on any parse failure. WIT record is
/// authoritative; this function is the JSON encoder-in-reverse.
pub(crate) fn parse(bytes: &[u8]) -> Option<ModelManifest> {
    let raw: RawManifest = serde_json::from_slice(bytes).ok()?;
    let task_str = raw.task.clone();
    Some(ModelManifest {
        name: raw.name,
        version: raw.version,
        task: task_from_str(&task_str),
        runtimes: raw.runtimes,
        provenance: raw.provenance.map(provenance_to_wit),
        assets: raw.assets.into_iter().map(asset_to_wit).collect(),
        graphs: raw
            .graphs
            .into_iter()
            .map(|(k, g)| (k, graph_to_wit(g)))
            .collect(),
        domain: domain_from_json(&task_str, raw.domain.as_ref()),
    })
}

/// Return just the schema for one graph — reuses [`parse`] and picks
/// one entry. Same `None` semantics.
pub(crate) fn schema_for_graph(bytes: &[u8], graph: &str) -> Option<GraphSchema> {
    parse(bytes)?
        .graphs
        .into_iter()
        .find_map(|(k, s)| (k == graph).then_some(s))
}

// -- Mappers: JSON → WIT ------------------------------------------------

fn task_from_str(s: &str) -> Task {
    match s {
        "text-to-speech" => Task::TextToSpeech,
        "text-embedding" => Task::TextEmbedding,
        "image-classification" => Task::ImageClassification,
        "object-detection" => Task::ObjectDetection,
        _ => Task::GenericInference,
    }
}

fn provenance_to_wit(p: RawProvenance) -> Provenance {
    Provenance {
        source: p.source,
        license: p.license,
        authors: p.authors,
        citation: p.citation,
    }
}

fn asset_to_wit(a: RawAsset) -> Asset {
    Asset {
        path: a.path,
        role: a.role,
        runtime: a.runtime,
        graph: a.graph,
        sha256: a.sha256,
        size: a.size,
    }
}

fn graph_to_wit(g: RawGraph) -> GraphSchema {
    GraphSchema {
        inputs: g.inputs.iter().filter_map(slot_to_wit).collect(),
        outputs: g.outputs.iter().filter_map(slot_to_wit).collect(),
    }
}

fn slot_to_wit(s: &RawSlot) -> Option<TensorSpec> {
    Some(TensorSpec {
        name: s.name.clone(),
        dtype: dtype_from_str(&s.dtype)?,
        shape: s.shape.iter().map(dim_to_wit).collect(),
        role: s.role.clone(),
        doc: s.doc.clone(),
        optional: s.optional,
    })
}

fn dtype_from_str(s: &str) -> Option<ElementType> {
    Some(match s {
        "float32" => ElementType::Float32,
        "float16" => ElementType::Float16,
        "int32" => ElementType::Int32,
        "int64" => ElementType::Int64,
        "uint8" => ElementType::Uint8,
        "int8" => ElementType::Int8,
        "uint64" => ElementType::Uint64,
        _ => return None,
    })
}

fn dim_to_wit(d: &RawDim) -> Dim {
    match d {
        RawDim::Fixed(n) => Dim::Fixed(*n),
        RawDim::Batch => Dim::Batch,
        RawDim::Symbolic(s) => Dim::Symbolic(s.clone()),
    }
}

fn domain_from_json(task: &str, domain: Option<&serde_json::Value>) -> DomainConfig {
    let Some(d) = domain else {
        return DomainConfig::Generic;
    };
    match task {
        "text-to-speech" => {
            let tts: RawTtsDomain = serde_json::from_value(d.clone()).unwrap_or_default();
            DomainConfig::Tts(tts_to_wit(tts))
        }
        "text-embedding" => {
            let e: RawEmbeddingDomain = serde_json::from_value(d.clone()).unwrap_or_default();
            DomainConfig::Embedding(embedding_to_wit(e))
        }
        "image-classification" => {
            let c: RawClassificationDomain =
                serde_json::from_value(d.clone()).unwrap_or_default();
            DomainConfig::Classification(classification_to_wit(c))
        }
        "object-detection" => {
            let det: RawDetectionDomain = serde_json::from_value(d.clone()).unwrap_or_default();
            DomainConfig::Detection(detection_to_wit(det))
        }
        _ => DomainConfig::Generic,
    }
}

fn tts_to_wit(r: RawTtsDomain) -> TtsDomain {
    TtsDomain {
        sample_rate: r.sample_rate,
        channels: r.channels,
        hop_length: r.hop_length,
        inter_channels: r.inter_channels,
        phonemizer: r.phonemizer.map(|p| PhonemizerConfig {
            language: p.language,
            backend: p.backend,
        }),
        voices: r.voices,
        provider_parameters: r
            .provider_parameters
            .into_iter()
            .filter_map(provider_param_to_wit)
            .collect(),
    }
}

fn provider_param_to_wit(p: RawProviderParameter) -> Option<ProviderParameter> {
    Some(ProviderParameter {
        name: p.name,
        dtype: dtype_from_str(&p.dtype)?,
        role: p.role,
        doc: p.doc,
        default: p.default.and_then(tensor_data_to_wit),
    })
}

fn tensor_data_to_wit(d: RawTensorData) -> Option<TensorData> {
    Some(match d {
        RawTensorData::Float32(v) => TensorData::Float32(v),
        RawTensorData::Float16(v) => TensorData::Float16(v),
        RawTensorData::Int32(v) => TensorData::Int32(v),
        RawTensorData::Int64(v) => TensorData::Int64(v),
        RawTensorData::Uint8(v) => TensorData::Uint8(v),
        RawTensorData::Int8(v) => TensorData::Int8(v),
        RawTensorData::Uint64(v) => TensorData::Uint64(v),
    })
}

fn embedding_to_wit(r: RawEmbeddingDomain) -> EmbeddingDomain {
    EmbeddingDomain {
        dimensions: r.dimensions,
        matryoshka_dimensions: r.matryoshka_dimensions,
        similarity: r.similarity,
        max_sequence_length: r.max_sequence_length,
        pooling: r.pooling,
        normalize: r.normalize,
        prefix: r
            .prefix
            .into_iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
            .collect(),
        tokenizer: r.tokenizer.map(|t| TokenizerConfig {
            kind: t.kind,
            asset: t.asset,
        }),
    }
}

fn classification_to_wit(r: RawClassificationDomain) -> ClassificationDomain {
    let (w, h) = pair_or_zero(&r.input_size);
    ClassificationDomain {
        input_width: w,
        input_height: h,
        colorspace: r.colorspace,
        labels_asset: r.labels_asset,
        class_count: r.class_count,
    }
}

fn detection_to_wit(r: RawDetectionDomain) -> DetectionDomain {
    let (w, h) = pair_or_zero(&r.input_size);
    DetectionDomain {
        input_width: w,
        input_height: h,
        colorspace: r.colorspace,
        labels_asset: r.labels_asset,
        postprocess: r.postprocess,
    }
}

fn pair_or_zero(v: &[u32]) -> (u32, u32) {
    match v {
        [w, h, ..] => (*w, *h),
        [w] => (*w, *w),
        _ => (0, 0),
    }
}
