//! Seventh in-tree implementer of [`Cognition::rank`] — cosine
//! similarity over a caller-supplied `embed`-capable Cognition
//! adapter.
//!
//! # Shape
//!
//! Rank is pure math over embeddings.  This adapter wraps any
//! `Arc<dyn Cognition + Send + Sync>` that implements `embed`,
//! embeds the query + each candidate, sorts by descending
//! cosine similarity, and returns a `RankedResults` with one
//! `RankedItem { candidate_index, score }` per candidate.
//!
//! # Options
//!
//! * `"top-k"` — `u32`; when set, truncate to top-K after
//!   ranking.  Unset returns every candidate.
//! * `"normalize"` — `bool`; forwarded to the underlying
//!   embedder via
//!   `EmbedRequest.options.parameters["normalize"]`.  Not
//!   applied by this adapter directly — respects whatever the
//!   embedder returns per its declared `EmbeddingSpace`.
//!
//! # Space compatibility
//!
//! Every query and candidate embedding is expected to live in
//! the same `EmbeddingSpace`.  If the embedder returns spaces
//! that don't match across the batch, the adapter returns
//! `CapabilityError::Invariant`.  Cross-space ranking is a
//! §9 violation and this adapter refuses it rather than
//! silently producing meaningless scores.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_adapter_core::{invariant, parse_optional_u32, runtime};
use cognition_capability_api::{
    cognition::{RankedItem, RankedResults},
    invoke::InvocationOptions,
    request::{EmbedRequest, RankRequest},
    result::{EmbeddingSpace, Normalization},
    value::Value,
    CapabilityError, Cognition, Result,
};
use std::sync::Arc;

/// Adapter that implements [`Cognition::rank`] via cosine
/// similarity over a supplied embedder.
pub struct CosineRankAdapter {
    embedder: Arc<dyn Cognition + Send + Sync>,
    /// Optional pinned embedder model.  When set, threaded into
    /// each `EmbedRequest.model`.
    embedder_model: Option<String>,
}

impl CosineRankAdapter {
    /// Construct from a caller-supplied embedder Cognition
    /// impl.
    pub fn new(embedder: Arc<dyn Cognition + Send + Sync>) -> Self {
        Self {
            embedder,
            embedder_model: None,
        }
    }

    /// Pin the embedder-side model identifier.  Passed to every
    /// underlying `EmbedRequest.model`.
    #[must_use]
    pub fn with_embedder_model(mut self, model: impl Into<String>) -> Self {
        self.embedder_model = Some(model.into());
        self
    }
}

impl std::fmt::Debug for CosineRankAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CosineRankAdapter")
            .field("embedder_model", &self.embedder_model)
            .finish_non_exhaustive()
    }
}

impl Cognition for CosineRankAdapter {
    fn rank(&self, req: RankRequest) -> Result<RankedResults> {
        if req.candidates.is_empty() {
            return Ok(RankedResults::default());
        }

        // Read top-k / normalize before we start; fail fast on
        // caller-side mistakes.
        let top_k = parse_optional_u32(&req.options.parameters, "top-k")?;
        let normalize = req
            .options
            .parameters
            .get("normalize")
            .and_then(|v| v.as_bool());

        let query_embedding = self.embed_one(&req.query, normalize)?;
        let query_vec = decode_f32_tensor(&query_embedding.vector.data, &query_embedding.vector.dtype)?;
        let expected_space = &query_embedding.space;

        let mut scored: Vec<(u32, f32)> = Vec::with_capacity(req.candidates.len());
        for (idx, candidate) in req.candidates.iter().enumerate() {
            let cand = self.embed_one(candidate, normalize)?;
            if !spaces_compatible(expected_space, &cand.space) {
                return Err(invariant(format!(
                    "rank: candidate {idx} lives in a different EmbeddingSpace than the query \
                     (query={:?}/{}, candidate={:?}/{}) — cross-space ranking rejected per §9",
                    expected_space.model,
                    expected_space.dimension,
                    cand.space.model,
                    cand.space.dimension,
                )));
            }
            let cand_vec = decode_f32_tensor(&cand.vector.data, &cand.vector.dtype)?;
            if cand_vec.len() != query_vec.len() {
                return Err(invariant(format!(
                    "rank: query dim {} != candidate {idx} dim {}",
                    query_vec.len(),
                    cand_vec.len()
                )));
            }
            let sim = cosine_similarity(&query_vec, &cand_vec, expected_space.normalization);
            scored.push((idx as u32, sim));
        }

        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        if let Some(k) = top_k {
            scored.truncate(k as usize);
        }

        Ok(RankedResults {
            items: scored
                .into_iter()
                .map(|(candidate_index, score)| RankedItem {
                    candidate_index,
                    score,
                })
                .collect(),
        })
    }
}

impl CosineRankAdapter {
    fn embed_one(
        &self,
        value: &Value,
        normalize: Option<bool>,
    ) -> Result<cognition_capability_api::result::Embedding> {
        let mut options = InvocationOptions::default();
        if let Some(b) = normalize {
            options
                .parameters
                .insert("normalize".into(), serde_json::Value::Bool(b));
        }
        let req = EmbedRequest {
            input: value.clone(),
            model: self.embedder_model.clone(),
            options,
            space: None,
        };
        self.embedder.embed(req)
    }
}

fn spaces_compatible(a: &EmbeddingSpace, b: &EmbeddingSpace) -> bool {
    a.is_compatible(b)
}

fn decode_f32_tensor(
    data: &cognition_capability_api::value::Buffer,
    dtype: &str,
) -> Result<Vec<f32>> {
    if dtype != "f32" {
        return Err(runtime(format!(
            "rank: embedder returned dtype {dtype:?}; cosine requires f32"
        )));
    }
    let bytes = data
        .as_bytes()
        .ok_or_else(|| runtime("rank: embedder returned External buffer, cannot decode"))?;
    if bytes.len() % 4 != 0 {
        return Err(runtime(format!(
            "rank: embedder byte length {} not a multiple of 4",
            bytes.len()
        )));
    }
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(out)
}

/// Cosine similarity.  When the declared space is `L2`, the
/// vectors are already unit-length and dot product == cosine —
/// we skip the norm-divide.  Any other normalization: compute
/// the norms defensively to keep the result correct.
fn cosine_similarity(a: &[f32], b: &[f32], normalization: Normalization) -> f32 {
    debug_assert_eq!(a.len(), b.len());
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    if matches!(normalization, Normalization::L2) {
        return dot;
    }
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    let denom = (na * nb).max(1e-12);
    dot / denom
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        request::{ClassifyRequest, EmbedRequest},
        result::{Classification, ClassPrediction, Embedding as CapEmbedding, EmbeddingSpace, Normalization},
        value::{Buffer, Tensor, Text},
    };
    use std::sync::Mutex;

    fn space(model: &str, revision: &str, dim: u32, normalization: Normalization) -> EmbeddingSpace {
        EmbeddingSpace {
            model: model.into(),
            revision: revision.into(),
            dimension: dim,
            normalization,
        }
    }

    fn embedding(vector: Vec<f32>, sp: EmbeddingSpace) -> CapEmbedding {
        let mut bytes = Vec::with_capacity(vector.len() * 4);
        for f in &vector {
            bytes.extend_from_slice(&f.to_le_bytes());
        }
        CapEmbedding {
            vector: Tensor {
                data: Buffer::from_vec(bytes),
                dtype: "f32".into(),
                shape: vec![vector.len() as u64],
            },
            space: sp,
        }
    }

    /// A test-only embedder that hands back caller-canned
    /// vectors indexed by the input text.
    struct CannedEmbedder {
        map: Vec<(String, Vec<f32>, EmbeddingSpace)>,
        calls: Mutex<Vec<String>>,
    }

    impl CannedEmbedder {
        fn new(pairs: Vec<(&str, Vec<f32>, EmbeddingSpace)>) -> Arc<Self> {
            Arc::new(Self {
                map: pairs
                    .into_iter()
                    .map(|(k, v, s)| (k.to_string(), v, s))
                    .collect(),
                calls: Mutex::new(Vec::new()),
            })
        }
    }

    impl Cognition for CannedEmbedder {
        fn embed(&self, req: EmbedRequest) -> Result<CapEmbedding> {
            let text = match &req.input {
                Value::Text(t) => t.content.clone(),
                other => return Err(runtime(format!("test embedder: got {:?}", other.modality()))),
            };
            self.calls.lock().unwrap().push(text.clone());
            for (k, v, s) in &self.map {
                if k == &text {
                    return Ok(embedding(v.clone(), s.clone()));
                }
            }
            Err(runtime(format!("test embedder: no canned embedding for {text:?}")))
        }
    }

    fn text(s: &str) -> Value {
        Value::Text(Text {
            content: s.into(),
            language: None,
        })
    }

    #[test]
    fn empty_candidates_returns_empty_ranked_results() {
        let embedder: Arc<dyn Cognition + Send + Sync> = CannedEmbedder::new(vec![]);
        let adapter = CosineRankAdapter::new(embedder);
        let out = adapter
            .rank(RankRequest {
                query: text("q"),
                candidates: vec![],
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert!(out.items.is_empty());
    }

    #[test]
    fn ranks_l2_normalized_vectors_by_dot_product() {
        // Query = (1, 0, 0); candidates aligned differently.
        let sp = space("m", "r", 3, Normalization::L2);
        let embedder: Arc<dyn Cognition + Send + Sync> = CannedEmbedder::new(vec![
            ("query", vec![1.0, 0.0, 0.0], sp.clone()),
            ("aligned", vec![1.0, 0.0, 0.0], sp.clone()),
            ("half", vec![0.7071, 0.7071, 0.0], sp.clone()),
            ("orthogonal", vec![0.0, 1.0, 0.0], sp.clone()),
            ("opposite", vec![-1.0, 0.0, 0.0], sp.clone()),
        ]);
        let adapter = CosineRankAdapter::new(embedder);
        let out = adapter
            .rank(RankRequest {
                query: text("query"),
                candidates: vec![
                    text("orthogonal"),
                    text("aligned"),
                    text("half"),
                    text("opposite"),
                ],
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        // Order should be aligned (1.0), half (~0.7), orthogonal (0.0),
        // opposite (-1.0) — indexes 1, 2, 0, 3.
        let idxs: Vec<u32> = out.items.iter().map(|i| i.candidate_index).collect();
        assert_eq!(idxs, vec![1, 2, 0, 3]);
        assert!((out.items[0].score - 1.0).abs() < 1e-4);
        assert!((out.items[1].score - 0.7071).abs() < 1e-3);
        assert!((out.items[2].score - 0.0).abs() < 1e-4);
        assert!((out.items[3].score - -1.0).abs() < 1e-4);
    }

    #[test]
    fn ranks_none_normalized_vectors_defensively() {
        // Non-L2 space triggers the defensive norm-divide path.
        let sp = space("m", "r", 2, Normalization::None);
        let embedder: Arc<dyn Cognition + Send + Sync> = CannedEmbedder::new(vec![
            ("q", vec![2.0, 0.0], sp.clone()),
            ("a", vec![4.0, 0.0], sp.clone()),
            ("b", vec![0.0, 3.0], sp.clone()),
        ]);
        let adapter = CosineRankAdapter::new(embedder);
        let out = adapter
            .rank(RankRequest {
                query: text("q"),
                candidates: vec![text("a"), text("b")],
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        // Cosine: a with q = 1.0, b with q = 0.0.
        assert!((out.items[0].score - 1.0).abs() < 1e-4);
        assert!((out.items[1].score - 0.0).abs() < 1e-4);
    }

    #[test]
    fn top_k_truncates_result() {
        let sp = space("m", "r", 3, Normalization::L2);
        let embedder: Arc<dyn Cognition + Send + Sync> = CannedEmbedder::new(vec![
            ("q", vec![1.0, 0.0, 0.0], sp.clone()),
            ("c0", vec![1.0, 0.0, 0.0], sp.clone()),
            ("c1", vec![0.9, 0.1, 0.0], sp.clone()),
            ("c2", vec![0.5, 0.5, 0.0], sp.clone()),
        ]);
        let adapter = CosineRankAdapter::new(embedder);
        let mut req = RankRequest {
            query: text("q"),
            candidates: vec![text("c0"), text("c1"), text("c2")],
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param("top-k", serde_json::Value::from(2));
        let out = adapter.rank(req).unwrap();
        assert_eq!(out.items.len(), 2);
    }

    #[test]
    fn rejects_cross_space_candidate() {
        let sp_a = space("m1", "r", 3, Normalization::L2);
        let sp_b = space("m2", "r", 3, Normalization::L2);
        let embedder: Arc<dyn Cognition + Send + Sync> = CannedEmbedder::new(vec![
            ("q", vec![1.0, 0.0, 0.0], sp_a),
            ("c", vec![1.0, 0.0, 0.0], sp_b),
        ]);
        let adapter = CosineRankAdapter::new(embedder);
        let err = adapter
            .rank(RankRequest {
                query: text("q"),
                candidates: vec![text("c")],
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn forwards_embedder_model_pin() {
        struct CaptureModel {
            models: Mutex<Vec<Option<String>>>,
        }
        impl Cognition for CaptureModel {
            fn embed(&self, req: EmbedRequest) -> Result<CapEmbedding> {
                self.models.lock().unwrap().push(req.model);
                Ok(embedding(
                    vec![1.0, 0.0],
                    space("m", "r", 2, Normalization::L2),
                ))
            }
        }
        let capture = Arc::new(CaptureModel {
            models: Mutex::new(Vec::new()),
        });
        let adapter = CosineRankAdapter::new(capture.clone() as Arc<dyn Cognition + Send + Sync>)
            .with_embedder_model("nomic-v1");
        adapter
            .rank(RankRequest {
                query: text("q"),
                candidates: vec![text("a")],
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        let models = capture.models.lock().unwrap();
        assert_eq!(models.len(), 2); // query + one candidate
        for m in models.iter() {
            assert_eq!(m.as_deref(), Some("nomic-v1"));
        }
    }

    #[test]
    fn top_k_rejects_bad_type() {
        let sp = space("m", "r", 3, Normalization::L2);
        let embedder: Arc<dyn Cognition + Send + Sync> = CannedEmbedder::new(vec![
            ("q", vec![1.0, 0.0, 0.0], sp.clone()),
            ("c", vec![1.0, 0.0, 0.0], sp.clone()),
        ]);
        let adapter = CosineRankAdapter::new(embedder);
        let mut req = RankRequest {
            query: text("q"),
            candidates: vec![text("c")],
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("top-k", serde_json::Value::String("many".into()));
        let err = adapter.rank(req).unwrap_err();
        assert!(matches!(err, CapabilityError::InputMismatch(_)), "got {err:?}");
    }

    #[test]
    fn normalize_flag_forwarded_to_embedder() {
        struct CaptureNorm {
            flags: Mutex<Vec<Option<bool>>>,
        }
        impl Cognition for CaptureNorm {
            fn embed(&self, req: EmbedRequest) -> Result<CapEmbedding> {
                let flag = req
                    .options
                    .parameters
                    .get("normalize")
                    .and_then(|v| v.as_bool());
                self.flags.lock().unwrap().push(flag);
                Ok(embedding(
                    vec![1.0, 0.0],
                    space("m", "r", 2, Normalization::L2),
                ))
            }
        }
        let capture = Arc::new(CaptureNorm {
            flags: Mutex::new(Vec::new()),
        });
        let adapter = CosineRankAdapter::new(capture.clone() as Arc<dyn Cognition + Send + Sync>);
        let mut req = RankRequest {
            query: text("q"),
            candidates: vec![text("a")],
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req
            .options
            .with_param("normalize", serde_json::Value::Bool(true));
        adapter.rank(req).unwrap();
        let flags = capture.flags.lock().unwrap();
        for f in flags.iter() {
            assert_eq!(*f, Some(true));
        }
    }

    #[test]
    fn embedder_error_propagates_as_runtime() {
        struct Fail;
        impl Cognition for Fail {
            fn embed(&self, _req: EmbedRequest) -> Result<CapEmbedding> {
                Err(CapabilityError::Runtime("boom".into()))
            }
        }
        let adapter = CosineRankAdapter::new(Arc::new(Fail));
        let err = adapter
            .rank(RankRequest {
                query: text("q"),
                candidates: vec![text("c")],
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Runtime(_)), "got {err:?}");
    }

    #[test]
    fn other_ops_still_return_no_match() {
        let embedder: Arc<dyn Cognition + Send + Sync> = CannedEmbedder::new(vec![]);
        let adapter = CosineRankAdapter::new(embedder);
        let err = adapter
            .classify(ClassifyRequest {
                input: text("x"),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)));
        let _: Classification = Classification::default();
        let _: ClassPrediction = ClassPrediction {
            label: "x".into(),
            score: 0.0,
        };
    }
}
