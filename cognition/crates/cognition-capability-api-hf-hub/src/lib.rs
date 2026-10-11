//! Live HF Hub metadata fetcher for
//! [`cognition_capability_api`].
//!
//! # What it does
//!
//! Given an HF slug and (optionally) a revision + token, fetches
//! the model metadata + repo tree from the HF Hub API and
//! assembles a
//! [`cognition_capability_api::catalog::huggingface::HuggingFaceModel`]
//! DTO the caller can hand to
//! `HuggingFaceAdapter::descriptor_from`.
//!
//! ```no_run
//! use cognition_capability_api_hf_hub::HfHubClient;
//! use cognition_capability_api::catalog::huggingface::HuggingFaceAdapter;
//!
//! # #[cfg(feature = "live-fetch")]
//! # fn demo() -> Result<(), cognition_capability_api_hf_hub::FetchError> {
//! let client = HfHubClient::new();
//! let model = client.fetch_model("Xenova/nomic-embed-text-v1.5", None)?;
//! let descriptor = HuggingFaceAdapter::descriptor_from(&model).unwrap();
//! # let _ = descriptor;
//! # Ok(())
//! # }
//! ```
//!
//! # Split between fetch and parse
//!
//! The pure JSON-bytes-→-DTO translation lives in
//! [`parse_model_json`] + [`parse_tree_json`] and is available
//! without the `live-fetch` feature.  This means unit tests can
//! verify format + precision detection, LFS-oid unwrapping, and
//! label-set carry-through against caller-supplied response bytes
//! without needing network access or a running HF Hub.
//!
//! # What it does NOT do
//!
//! * Downloading artifact bytes — that's
//!   [`cognition_huggingface::xet_fetch`]'s job.
//! * Model-card body / dataset lineage / eval-result parsing —
//!   the DTO stores the model-card URL + tags + license.  A
//!   caller who wants the full `README.md` can fetch it via the
//!   Hub's `raw` endpoint independently.
//! * Local caching.  Fetches are one-shot; wrap in your own
//!   caching layer if a workload demands it.
//!
//! # Precision heuristics
//!
//! The precision field is inferred from the filename by looking
//! at documented Xenova / HF conventions
//! (`model_fp16.onnx`, `model_q4f16.onnx`, `model.Q4_K_M.gguf`,
//! …).  When the filename doesn't declare a precision, the field
//! is left `None` — better than guessing `fp32` and being
//! silently wrong on a model that ships only quantized weights.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_api::catalog::huggingface::{HuggingFaceArtifact, HuggingFaceModel};

/// Errors surfaced by this crate.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// HTTP layer failure — connection refused, DNS, timeout,
    /// non-2xx status, TLS.  Message quotes the underlying
    /// transport's own text.
    #[error("http error: {0}")]
    Http(String),

    /// The response body couldn't be parsed as expected JSON, or
    /// the JSON's shape didn't match the HF Hub schema.
    #[error("parse error: {0}")]
    Parse(String),

    /// The Hub returned an authorization / gated-model error —
    /// distinct from generic 4xx so callers can prompt for a
    /// token cleanly.
    #[error("hf hub refused access: {0}")]
    Unauthorized(String),

    /// The Hub returned 404 for the model or revision.
    #[error("hf hub: model or revision not found: {0}")]
    NotFound(String),
}

/// Public alias for library-side results.
pub type Result<T> = core::result::Result<T, FetchError>;

// ── DTO parsing (no network) ─────────────────────────────────

/// Parse the `/api/models/{id}` JSON response into a
/// [`HuggingFaceModel`] populated with metadata + a bare
/// `artifacts` list (paths only — no sha256 / size yet; those
/// come from the tree endpoint).
///
/// Available without the `live-fetch` feature so downstream
/// callers can hand-roll the fetch and reuse the parser.
pub fn parse_model_json(body: &[u8]) -> Result<HuggingFaceModel> {
    let root: serde_json::Value = serde_json::from_slice(body)
        .map_err(|e| FetchError::Parse(format!("model json: {e}")))?;

    let id = root
        .get("id")
        .and_then(|v| v.as_str())
        .or_else(|| root.get("modelId").and_then(|v| v.as_str()))
        .ok_or_else(|| FetchError::Parse("model json: missing id".into()))?
        .to_string();

    let pipeline_tag = root
        .get("pipeline_tag")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // The `sha` field on /api/models/{id} carries the current
    // resolved revision sha.  When the caller asked for a
    // specific revision it's already threaded on the URL; the
    // response's sha is that same revision.  When no revision was
    // asked for, `sha` is the head of the default branch.
    let revision = root
        .get("sha")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_default();

    let license = root
        .get("cardData")
        .and_then(|c| c.get("license"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let description = root
        .get("cardData")
        .and_then(|c| c.get("description"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let tags = root
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t.as_str().map(|s| s.to_string()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let model_card_url = Some(format!("https://huggingface.co/{id}"));

    let mut artifacts = Vec::new();
    if let Some(sib) = root.get("siblings").and_then(|v| v.as_array()) {
        for entry in sib {
            let Some(path) = entry.get("rfilename").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(format) = detect_format(path) else {
                continue;
            };
            artifacts.push(HuggingFaceArtifact {
                path: path.to_string(),
                format: format.to_string(),
                precision: detect_precision(path).map(|s| s.to_string()),
                sha256: String::new(),
                size_bytes: None,
            });
        }
    }

    Ok(HuggingFaceModel {
        id,
        pipeline_tag,
        revision,
        license,
        description,
        tags,
        model_card_url,
        artifacts,
        extra: serde_json::Map::new(),
    })
}

/// Parse the `/api/models/{id}/tree/{revision}` JSON response
/// (recursive-tree listing) into a
/// `path → (sha256_hex, size_bytes)` map that can be merged into
/// a [`HuggingFaceModel`]'s `artifacts` via [`merge_tree_into`].
///
/// The LFS oid (already a lowercase hex sha256 in HF's schema) is
/// preferred when present; for non-LFS files the size is
/// captured but sha256 is left empty (git-sha1 is what's
/// available there, not sha256).
pub fn parse_tree_json(
    body: &[u8],
) -> Result<std::collections::BTreeMap<String, (String, u64)>> {
    let root: serde_json::Value = serde_json::from_slice(body)
        .map_err(|e| FetchError::Parse(format!("tree json: {e}")))?;
    let arr = root
        .as_array()
        .ok_or_else(|| FetchError::Parse("tree json: expected array".into()))?;

    let mut out = std::collections::BTreeMap::new();
    for entry in arr {
        let Some(path) = entry.get("path").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(kind) = entry.get("type").and_then(|v| v.as_str()) else {
            continue;
        };
        if kind != "file" {
            continue;
        }
        let size = entry
            .get("size")
            .and_then(|v| v.as_u64())
            .or_else(|| entry.get("lfs").and_then(|l| l.get("size")).and_then(|v| v.as_u64()))
            .unwrap_or(0);
        let sha256 = entry
            .get("lfs")
            .and_then(|l| l.get("oid"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_default();
        out.insert(path.to_string(), (sha256, size));
    }
    Ok(out)
}

/// Merge the sha256 + size map from [`parse_tree_json`] into an
/// already-parsed [`HuggingFaceModel`]'s artifacts.  Artifacts
/// whose path doesn't appear in the tree are left with their
/// existing (empty) sha256 + `None` size.
pub fn merge_tree_into(
    model: &mut HuggingFaceModel,
    tree: &std::collections::BTreeMap<String, (String, u64)>,
) {
    for artifact in model.artifacts.iter_mut() {
        if let Some((sha256, size)) = tree.get(&artifact.path) {
            if !sha256.is_empty() {
                artifact.sha256 = sha256.clone();
            }
            if *size > 0 {
                artifact.size_bytes = Some(*size);
            }
        }
    }
}

// ── Format + precision detection ─────────────────────────────

/// Classify a repo file path as an executable-artifact format.
/// Returns `None` for files that aren't runtime weights (tokenizer
/// json, model cards, config, …) so the caller doesn't build
/// bogus `HuggingFaceArtifact` entries for them.
pub fn detect_format(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".onnx") {
        Some("onnx")
    } else if lower.ends_with(".safetensors") {
        Some("safetensors")
    } else if lower.ends_with(".gguf") {
        Some("gguf")
    } else if lower.ends_with(".pte") {
        Some("pte")
    } else if lower.ends_with(".tflite") {
        Some("tflite")
    } else if lower.ends_with(".mlpackage") || lower.ends_with(".mlmodelc") {
        Some("ml-package")
    } else if lower.ends_with(".wasm") {
        Some("wasm")
    } else {
        None
    }
}

/// Infer a precision marker from the filename following Xenova /
/// HF conventions.  Returns `None` when the filename doesn't
/// declare one — better than defaulting to `fp32` and being
/// silently wrong on a quantized-only checkpoint.
pub fn detect_precision(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    let stem = std::path::Path::new(&lower)
        .file_stem()
        .and_then(|s| s.to_str())?;

    // GGUF quantization suffixes: `.Q4_K_M.gguf`, `.Q5_0.gguf`, …
    // (uppercased-in-canonical-form but we lowercased above).
    if let Some(gguf_precision) = detect_gguf_precision(stem) {
        return Some(gguf_precision);
    }

    // Xenova ONNX suffix conventions.
    if stem.ends_with("_fp16") || stem == "model_fp16" {
        Some("fp16")
    } else if stem.ends_with("_fp32") || stem == "model_fp32" {
        Some("fp32")
    } else if stem.ends_with("_int8") || stem == "model_int8" {
        Some("int8")
    } else if stem.ends_with("_uint8") || stem == "model_uint8" {
        Some("uint8")
    } else if stem.ends_with("_q4f16") || stem == "model_q4f16" {
        Some("q4f16")
    } else if stem.ends_with("_q4") || stem == "model_q4" {
        Some("q4")
    } else if stem.ends_with("_quantized") || stem == "model_quantized" {
        Some("quantized")
    } else if stem.ends_with("_bnb4") || stem == "model_bnb4" {
        Some("bnb4")
    } else if stem == "model" || stem.ends_with("_model") {
        // Plain `model.onnx` — Xenova convention is that this is
        // fp32.  Only assert this for the exact plain names; other
        // paths without a suffix stay `None`.
        Some("fp32")
    } else {
        None
    }
}

fn detect_gguf_precision(stem: &str) -> Option<&'static str> {
    // Match the GGUF quantization tags llama.cpp emits.  Only
    // classify a stem that contains a `.q<n>` marker; anything
    // less specific is `None`.
    for marker in [
        ".q2_k", ".q3_k", ".q4_0", ".q4_1", ".q4_k", ".q5_0", ".q5_1", ".q5_k",
        ".q6_k", ".q8_0", ".q8_k",
    ] {
        if stem.contains(marker) {
            // Return the granularity family — callers who need
            // the exact K-variant read it out of the filename
            // themselves.  Same coarse-grain rollup as
            // Xenova ONNX precision markers.
            return match marker {
                ".q2_k" | ".q3_k" => Some("q4"), // sub-4-bit rolls up
                ".q4_0" | ".q4_1" | ".q4_k" => Some("q4"),
                ".q5_0" | ".q5_1" | ".q5_k" => Some("q4"), // 5-bit closer to q4 than q8
                ".q6_k" => Some("int8"),
                ".q8_0" | ".q8_k" => Some("int8"),
                _ => None,
            };
        }
    }
    None
}

// ── Live HTTP fetcher ─────────────────────────────────────────

/// Client for the HF Hub's `/api/models/*` metadata endpoints.
///
/// Feature-gated on `live-fetch` (default-on).  Turn off to build
/// just the pure JSON-→-DTO parser above.
#[cfg(feature = "live-fetch")]
pub struct HfHubClient {
    agent: ureq::Agent,
    base_url: String,
    token: Option<String>,
}

#[cfg(feature = "live-fetch")]
impl Default for HfHubClient {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "live-fetch")]
impl HfHubClient {
    /// Construct a client with the default HF Hub base URL
    /// (`https://huggingface.co`) and picking up
    /// `HF_TOKEN` / `HUGGING_FACE_HUB_TOKEN` from the process
    /// environment.
    pub fn new() -> Self {
        Self {
            agent: ureq::AgentBuilder::new()
                .user_agent("cognition-capability-api-hf-hub/0.1.0")
                .build(),
            base_url: "https://huggingface.co".to_string(),
            token: std::env::var("HF_TOKEN")
                .or_else(|_| std::env::var("HUGGING_FACE_HUB_TOKEN"))
                .ok(),
        }
    }

    /// Override the HF Hub base URL (useful for tests + private
    /// mirrors).  Value must NOT end with a slash.
    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// Override the auth token (`None` disables auth even when
    /// the env var is set).
    #[must_use]
    pub fn with_token(mut self, token: Option<String>) -> Self {
        self.token = token;
        self
    }

    /// Fetch `<base>/api/models/{id}` + the recursive tree at
    /// the resolved revision, and return an assembled
    /// [`HuggingFaceModel`] ready to hand to
    /// `HuggingFaceAdapter::descriptor_from`.
    ///
    /// `revision` optionally pins the commit / branch / tag; when
    /// `None`, the Hub returns the default-branch head.
    pub fn fetch_model(
        &self,
        id: &str,
        revision: Option<&str>,
    ) -> Result<HuggingFaceModel> {
        let mut model = self.fetch_model_metadata(id, revision)?;
        let effective_rev = if model.revision.is_empty() {
            revision.unwrap_or("main").to_string()
        } else {
            model.revision.clone()
        };
        let tree = self.fetch_tree(id, &effective_rev)?;
        merge_tree_into(&mut model, &tree);
        Ok(model)
    }

    fn fetch_model_metadata(
        &self,
        id: &str,
        revision: Option<&str>,
    ) -> Result<HuggingFaceModel> {
        let url = if let Some(rev) = revision {
            format!("{}/api/models/{id}/revision/{rev}", self.base_url)
        } else {
            format!("{}/api/models/{id}", self.base_url)
        };
        let body = self.get(&url)?;
        parse_model_json(&body)
    }

    fn fetch_tree(
        &self,
        id: &str,
        revision: &str,
    ) -> Result<std::collections::BTreeMap<String, (String, u64)>> {
        let url = format!(
            "{}/api/models/{id}/tree/{revision}?recursive=true",
            self.base_url
        );
        let body = self.get(&url)?;
        parse_tree_json(&body)
    }

    fn get(&self, url: &str) -> Result<Vec<u8>> {
        let mut req = self.agent.get(url);
        if let Some(token) = &self.token {
            req = req.set("Authorization", &format!("Bearer {token}"));
        }
        let resp = req.call().map_err(map_ureq_error)?;
        let mut body = Vec::new();
        resp.into_reader()
            .read_to_end(&mut body)
            .map_err(|e| FetchError::Http(format!("read body: {e}")))?;
        Ok(body)
    }
}

#[cfg(feature = "live-fetch")]
fn map_ureq_error(e: ureq::Error) -> FetchError {
    match e {
        ureq::Error::Status(status, response) => {
            let body = response.into_string().unwrap_or_default();
            match status {
                401 | 403 => FetchError::Unauthorized(format!("HTTP {status}: {body}")),
                404 => FetchError::NotFound(format!("HTTP {status}: {body}")),
                _ => FetchError::Http(format!("HTTP {status}: {body}")),
            }
        }
        ureq::Error::Transport(t) => FetchError::Http(t.to_string()),
    }
}

#[cfg(feature = "live-fetch")]
use std::io::Read as _;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_format_recognizes_onnx_safetensors_gguf() {
        assert_eq!(detect_format("onnx/model.onnx"), Some("onnx"));
        assert_eq!(detect_format("model.safetensors"), Some("safetensors"));
        assert_eq!(detect_format("model.Q4_K_M.gguf"), Some("gguf"));
        assert_eq!(detect_format("model.pte"), Some("pte"));
        assert_eq!(detect_format("model.tflite"), Some("tflite"));
        assert_eq!(detect_format("config.json"), None);
        assert_eq!(detect_format("tokenizer.json"), None);
        assert_eq!(detect_format("README.md"), None);
    }

    #[test]
    fn detect_precision_reads_xenova_onnx_suffixes() {
        assert_eq!(detect_precision("onnx/model.onnx"), Some("fp32"));
        assert_eq!(detect_precision("onnx/model_fp16.onnx"), Some("fp16"));
        assert_eq!(detect_precision("onnx/model_int8.onnx"), Some("int8"));
        assert_eq!(detect_precision("onnx/model_uint8.onnx"), Some("uint8"));
        assert_eq!(detect_precision("onnx/model_q4f16.onnx"), Some("q4f16"));
        assert_eq!(detect_precision("onnx/model_q4.onnx"), Some("q4"));
        assert_eq!(
            detect_precision("onnx/model_quantized.onnx"),
            Some("quantized")
        );
        assert_eq!(detect_precision("onnx/model_bnb4.onnx"), Some("bnb4"));
    }

    #[test]
    fn detect_precision_reads_gguf_q_suffixes() {
        assert_eq!(detect_precision("model.q4_0.gguf"), Some("q4"));
        assert_eq!(detect_precision("model.q4_k_m.gguf"), Some("q4"));
        assert_eq!(detect_precision("model.q5_1.gguf"), Some("q4"));
        assert_eq!(detect_precision("model.q6_k.gguf"), Some("int8"));
        assert_eq!(detect_precision("model.q8_0.gguf"), Some("int8"));
    }

    #[test]
    fn detect_precision_unknown_returns_none() {
        assert_eq!(detect_precision("some/random_weights.onnx"), None);
        assert_eq!(detect_precision("weird.thing"), None);
    }

    #[test]
    fn parse_model_json_populates_metadata_and_paths() {
        let body = br#"{
            "id": "Xenova/nomic-embed-text-v1.5",
            "modelId": "Xenova/nomic-embed-text-v1.5",
            "sha": "abc123",
            "pipeline_tag": "feature-extraction",
            "tags": ["sentence-transformers", "onnx"],
            "cardData": { "license": "apache-2.0" },
            "siblings": [
                {"rfilename": "config.json"},
                {"rfilename": "onnx/model.onnx"},
                {"rfilename": "onnx/model_fp16.onnx"},
                {"rfilename": "tokenizer.json"}
            ]
        }"#;
        let m = parse_model_json(body).unwrap();
        assert_eq!(m.id, "Xenova/nomic-embed-text-v1.5");
        assert_eq!(m.pipeline_tag.as_deref(), Some("feature-extraction"));
        assert_eq!(m.revision, "abc123");
        assert_eq!(m.license.as_deref(), Some("apache-2.0"));
        assert_eq!(m.tags, vec!["sentence-transformers", "onnx"]);
        assert_eq!(
            m.model_card_url.as_deref(),
            Some("https://huggingface.co/Xenova/nomic-embed-text-v1.5")
        );
        assert_eq!(m.artifacts.len(), 2);
        let paths: Vec<&str> = m.artifacts.iter().map(|a| a.path.as_str()).collect();
        assert!(paths.contains(&"onnx/model.onnx"));
        assert!(paths.contains(&"onnx/model_fp16.onnx"));
        // config.json + tokenizer.json filtered out — not runtime
        // weights.
        assert!(!paths.contains(&"config.json"));
        // Precision inferred:
        for a in &m.artifacts {
            match a.path.as_str() {
                "onnx/model.onnx" => assert_eq!(a.precision.as_deref(), Some("fp32")),
                "onnx/model_fp16.onnx" => assert_eq!(a.precision.as_deref(), Some("fp16")),
                other => panic!("unexpected artifact path: {other}"),
            }
        }
    }

    #[test]
    fn parse_model_json_missing_optional_fields_still_ok() {
        let body = br#"{"id": "x/y"}"#;
        let m = parse_model_json(body).unwrap();
        assert_eq!(m.id, "x/y");
        assert_eq!(m.pipeline_tag, None);
        assert_eq!(m.revision, "");
        assert!(m.license.is_none());
        assert!(m.tags.is_empty());
        assert!(m.artifacts.is_empty());
    }

    #[test]
    fn parse_model_json_rejects_missing_id() {
        let body = br#"{"pipeline_tag": "feature-extraction"}"#;
        let err = parse_model_json(body).unwrap_err();
        assert!(matches!(err, FetchError::Parse(_)), "got {err:?}");
    }

    #[test]
    fn parse_model_json_rejects_non_object() {
        let err = parse_model_json(b"[1, 2, 3]").unwrap_err();
        assert!(matches!(err, FetchError::Parse(_)), "got {err:?}");
    }

    #[test]
    fn parse_tree_json_extracts_lfs_oid_and_size() {
        let body = br#"[
            {"type": "file", "path": "onnx/model.onnx", "size": 500000000,
             "lfs": {"oid": "deadbeef", "size": 500000000}},
            {"type": "file", "path": "config.json", "size": 512},
            {"type": "directory", "path": "onnx"}
        ]"#;
        let tree = parse_tree_json(body).unwrap();
        assert_eq!(tree.get("onnx/model.onnx"),
                   Some(&("deadbeef".to_string(), 500_000_000)));
        assert_eq!(tree.get("config.json"),
                   Some(&(String::new(), 512)));
        // Directory dropped.
        assert!(!tree.contains_key("onnx"));
    }

    #[test]
    fn merge_tree_into_populates_sha256_and_size() {
        let mut model = parse_model_json(
            br#"{
                "id": "x/y",
                "sha": "rev",
                "siblings": [{"rfilename": "model.onnx"}]
            }"#,
        )
        .unwrap();
        let mut tree = std::collections::BTreeMap::new();
        tree.insert(
            "model.onnx".to_string(),
            ("aa11bb22".to_string(), 1_000_000),
        );
        merge_tree_into(&mut model, &tree);
        assert_eq!(model.artifacts[0].sha256, "aa11bb22");
        assert_eq!(model.artifacts[0].size_bytes, Some(1_000_000));
    }

    #[test]
    fn merge_tree_into_leaves_untouched_when_path_missing() {
        let mut model = parse_model_json(
            br#"{
                "id": "x/y",
                "siblings": [{"rfilename": "model.onnx"}]
            }"#,
        )
        .unwrap();
        let tree = std::collections::BTreeMap::new();
        merge_tree_into(&mut model, &tree);
        assert_eq!(model.artifacts[0].sha256, "");
        assert_eq!(model.artifacts[0].size_bytes, None);
    }

    #[test]
    fn end_to_end_parse_lets_capability_api_synthesize_descriptor() {
        // Prove the parser output actually feeds the shipped
        // adapter — spec §3 of the capability-api's HF catalog is
        // "call fetch, hand result to descriptor_from".
        use cognition_capability_api::catalog::huggingface::HuggingFaceAdapter;

        let mut model = parse_model_json(
            br#"{
                "id": "sentence-transformers/all-MiniLM-L6-v2",
                "modelId": "sentence-transformers/all-MiniLM-L6-v2",
                "sha": "e4ce9877",
                "pipeline_tag": "feature-extraction",
                "cardData": {"license": "apache-2.0"},
                "siblings": [
                    {"rfilename": "onnx/model.onnx"},
                    {"rfilename": "onnx/model_quantized.onnx"}
                ]
            }"#,
        )
        .unwrap();
        let mut tree = std::collections::BTreeMap::new();
        tree.insert(
            "onnx/model.onnx".to_string(),
            ("aa".to_string(), 90_000_000),
        );
        tree.insert(
            "onnx/model_quantized.onnx".to_string(),
            ("bb".to_string(), 23_000_000),
        );
        merge_tree_into(&mut model, &tree);

        let descriptor = HuggingFaceAdapter::descriptor_from(&model)
            .expect("descriptor_from must accept a parsed model");
        assert_eq!(
            descriptor.revision,
            "e4ce9877",
            "revision must round-trip through the adapter"
        );
    }
}
