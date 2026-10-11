//! Eighth in-tree implementer of [`Cognition::retrieve`] — an
//! in-memory embedding corpus with cosine-similarity top-K
//! search.
//!
//! # Shape
//!
//! `InMemoryRetrieveAdapter` holds one or more named corpora
//! keyed by URI (the `RetrieveRequest::corpus` field).  Each
//! corpus is a `Vec<CorpusEntry { id, embedding, value }>`.
//! On retrieve, the caller-supplied `embed`-capable Cognition
//! adapter embeds the query and cosine-scores against every
//! entry; the top-K are returned as `RetrievalHit`s.
//!
//! # Scope
//!
//! Simplest substrate — linear scan.  Fine up to ~100k entries.
//! Larger callers plug their own `Cognition::retrieve` adapter
//! with a real index (FAISS-style ANN, cloud vector DB) behind
//! the same trait.
//!
//! # Options
//!
//! * `"top-k"` — u32; defaults to every corpus entry.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_adapter_core::{invariant, parse_optional_u32, runtime};
use cognition_capability_api::{
    cognition::{RetrievalHit, RetrievalResults},
    invoke::InvocationOptions,
    request::{EmbedRequest, RetrieveRequest},
    result::{EmbeddingSpace, Normalization},
    value::Value,
    CapabilityError, Cognition, Result,
};
use std::collections::HashMap;
use std::sync::Arc;

/// One pre-embedded corpus entry.
#[derive(Debug, Clone)]
pub struct CorpusEntry {
    /// Caller-defined identifier.
    pub id: String,
    /// Optional inline value hydrated into the returned
    /// [`RetrievalHit::value`] on match.  `None` = caller
    /// fetches lazily.
    pub value: Option<Value>,
    /// Pre-computed L2-friendly float embedding.  The adapter
    /// takes cosine similarity against the query's embedding; no
    /// runtime dtype conversion.
    pub embedding: Vec<f32>,
}

/// A named corpus.
pub struct InMemoryCorpus {
    /// Corpus entries.  Order defines the linear-scan order —
    /// the adapter sorts by descending score before returning
    /// top-K.
    pub entries: Vec<CorpusEntry>,
    /// The `EmbeddingSpace` these entries live in.  A retrieve
    /// call whose query embedding lives in a different space
    /// returns `CapabilityError::Invariant` per §9.
    pub space: EmbeddingSpace,
}

impl std::fmt::Debug for InMemoryCorpus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryCorpus")
            .field("entries", &self.entries.len())
            .field("space", &self.space)
            .finish()
    }
}

/// Adapter that implements [`Cognition::retrieve`] over
/// in-memory corpora.
pub struct InMemoryRetrieveAdapter {
    embedder: Arc<dyn Cognition + Send + Sync>,
    embedder_model: Option<String>,
    corpora: HashMap<String, InMemoryCorpus>,
}

impl InMemoryRetrieveAdapter {
    /// Build from an embedder + a set of pre-embedded corpora
    /// keyed by URI.
    pub fn new(
        embedder: Arc<dyn Cognition + Send + Sync>,
        corpora: HashMap<String, InMemoryCorpus>,
    ) -> Self {
        Self {
            embedder,
            embedder_model: None,
            corpora,
        }
    }

    /// Pin the embedder-side model identifier.
    #[must_use]
    pub fn with_embedder_model(mut self, model: impl Into<String>) -> Self {
        self.embedder_model = Some(model.into());
        self
    }

    /// Read-only borrow of the currently-registered corpora.
    /// Useful for tests + diagnostics.
    pub fn corpora(&self) -> &HashMap<String, InMemoryCorpus> {
        &self.corpora
    }
}

impl std::fmt::Debug for InMemoryRetrieveAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryRetrieveAdapter")
            .field("corpora", &self.corpora.keys().collect::<Vec<_>>())
            .field("embedder_model", &self.embedder_model)
            .finish_non_exhaustive()
    }
}

impl Cognition for InMemoryRetrieveAdapter {
    fn retrieve(&self, req: RetrieveRequest) -> Result<RetrievalResults> {
        let corpus = self.corpora.get(&req.corpus).ok_or_else(|| {
            CapabilityError::NoMatch(format!(
                "retrieve: no in-memory corpus registered at URI {:?}",
                req.corpus
            ))
        })?;

        let top_k = parse_optional_u32(&req.options.parameters, "top-k")?;

        // Embed the query.
        let mut options = InvocationOptions::default();
        if let Some(b) = req.options.parameters.get("normalize").and_then(|v| v.as_bool()) {
            options
                .parameters
                .insert("normalize".into(), serde_json::Value::Bool(b));
        }
        let query_embedding = self.embedder.embed(EmbedRequest {
            input: req.query,
            model: self.embedder_model.clone(),
            options,
            space: None,
        })?;
        if !query_embedding.space.is_compatible(&corpus.space) {
            return Err(invariant(format!(
                "retrieve: query embedding space {:?}/{} does not match corpus space \
                 {:?}/{} — cross-space retrieval rejected per §9",
                query_embedding.space.model,
                query_embedding.space.dimension,
                corpus.space.model,
                corpus.space.dimension,
            )));
        }
        let query_vec = decode_f32_tensor(&query_embedding.vector.data, &query_embedding.vector.dtype)?;

        // Score every corpus entry.
        let mut scored: Vec<(usize, f32)> = Vec::with_capacity(corpus.entries.len());
        for (i, entry) in corpus.entries.iter().enumerate() {
            if entry.embedding.len() != query_vec.len() {
                return Err(invariant(format!(
                    "retrieve: corpus entry {i} has dim {} but query has dim {}",
                    entry.embedding.len(),
                    query_vec.len()
                )));
            }
            let sim = cosine_similarity(&query_vec, &entry.embedding, corpus.space.normalization);
            scored.push((i, sim));
        }

        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        if let Some(k) = top_k {
            scored.truncate(k as usize);
        }

        Ok(RetrievalResults {
            hits: scored
                .into_iter()
                .map(|(i, score)| {
                    let entry = &corpus.entries[i];
                    RetrievalHit {
                        id: entry.id.clone(),
                        score,
                        value: entry.value.clone(),
                    }
                })
                .collect(),
        })
    }
}

fn decode_f32_tensor(
    data: &cognition_capability_api::value::Buffer,
    dtype: &str,
) -> Result<Vec<f32>> {
    if dtype != "f32" {
        return Err(runtime(format!(
            "retrieve: embedder returned dtype {dtype:?}; cosine requires f32"
        )));
    }
    let bytes = data
        .as_bytes()
        .ok_or_else(|| runtime("retrieve: embedder returned External buffer"))?;
    if bytes.len() % 4 != 0 {
        return Err(runtime(format!(
            "retrieve: embedder byte length {} not a multiple of 4",
            bytes.len()
        )));
    }
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(out)
}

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
        request::EmbedRequest,
        result::{Embedding as CapEmbedding, EmbeddingSpace, Normalization},
        value::{Buffer, Tensor, Text},
    };

    fn space(model: &str, revision: &str, dim: u32) -> EmbeddingSpace {
        EmbeddingSpace {
            model: model.into(),
            revision: revision.into(),
            dimension: dim,
            normalization: Normalization::L2,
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

    fn text(s: &str) -> Value {
        Value::Text(Text {
            content: s.into(),
            language: None,
        })
    }

    struct CannedEmbedder {
        map: Vec<(String, Vec<f32>, EmbeddingSpace)>,
    }

    impl CannedEmbedder {
        fn new(pairs: Vec<(&str, Vec<f32>, EmbeddingSpace)>) -> Arc<Self> {
            Arc::new(Self {
                map: pairs
                    .into_iter()
                    .map(|(k, v, s)| (k.to_string(), v, s))
                    .collect(),
            })
        }
    }

    impl Cognition for CannedEmbedder {
        fn embed(&self, req: EmbedRequest) -> Result<CapEmbedding> {
            let text = match &req.input {
                Value::Text(t) => t.content.clone(),
                other => {
                    return Err(runtime(format!(
                        "test embedder: got {:?}",
                        other.modality()
                    )))
                }
            };
            for (k, v, s) in &self.map {
                if k == &text {
                    return Ok(embedding(v.clone(), s.clone()));
                }
            }
            Err(runtime(format!(
                "test embedder: no canned embedding for {text:?}"
            )))
        }
    }

    fn corpus_of(sp: EmbeddingSpace, entries: Vec<(&str, Vec<f32>, Option<Value>)>) -> InMemoryCorpus {
        InMemoryCorpus {
            entries: entries
                .into_iter()
                .map(|(id, e, v)| CorpusEntry {
                    id: id.to_string(),
                    value: v,
                    embedding: e,
                })
                .collect(),
            space: sp,
        }
    }

    #[test]
    fn missing_corpus_yields_no_match() {
        let embedder: Arc<dyn Cognition + Send + Sync> = CannedEmbedder::new(vec![]);
        let adapter = InMemoryRetrieveAdapter::new(embedder, HashMap::new());
        let err = adapter
            .retrieve(RetrieveRequest {
                query: text("q"),
                corpus: "inmem://missing".into(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)), "got {err:?}");
    }

    #[test]
    fn linear_scan_returns_hits_sorted_by_score() {
        let sp = space("m", "r", 3);
        let embedder: Arc<dyn Cognition + Send + Sync> = CannedEmbedder::new(vec![(
            "q",
            vec![1.0, 0.0, 0.0],
            sp.clone(),
        )]);
        let mut corpora = HashMap::new();
        corpora.insert(
            "inmem://docs".into(),
            corpus_of(
                sp.clone(),
                vec![
                    ("doc-orth", vec![0.0, 1.0, 0.0], None),
                    ("doc-alignment", vec![1.0, 0.0, 0.0], None),
                    ("doc-half", vec![0.7071, 0.7071, 0.0], None),
                ],
            ),
        );
        let adapter = InMemoryRetrieveAdapter::new(embedder, corpora);
        let out = adapter
            .retrieve(RetrieveRequest {
                query: text("q"),
                corpus: "inmem://docs".into(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        let ids: Vec<&str> = out.hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["doc-alignment", "doc-half", "doc-orth"]);
        assert!((out.hits[0].score - 1.0).abs() < 1e-4);
    }

    #[test]
    fn top_k_truncates() {
        let sp = space("m", "r", 3);
        let embedder: Arc<dyn Cognition + Send + Sync> = CannedEmbedder::new(vec![(
            "q",
            vec![1.0, 0.0, 0.0],
            sp.clone(),
        )]);
        let mut corpora = HashMap::new();
        corpora.insert(
            "inmem://c".into(),
            corpus_of(
                sp.clone(),
                vec![
                    ("a", vec![1.0, 0.0, 0.0], None),
                    ("b", vec![0.9, 0.1, 0.0], None),
                    ("c", vec![0.0, 1.0, 0.0], None),
                    ("d", vec![-1.0, 0.0, 0.0], None),
                ],
            ),
        );
        let adapter = InMemoryRetrieveAdapter::new(embedder, corpora);
        let mut req = RetrieveRequest {
            query: text("q"),
            corpus: "inmem://c".into(),
            model: None,
            options: InvocationOptions::default(),
        };
        req.options = req.options.with_param("top-k", serde_json::Value::from(2));
        let out = adapter.retrieve(req).unwrap();
        assert_eq!(out.hits.len(), 2);
    }

    #[test]
    fn hydrates_inline_value_when_corpus_stores_it() {
        let sp = space("m", "r", 2);
        let embedder: Arc<dyn Cognition + Send + Sync> =
            CannedEmbedder::new(vec![("q", vec![1.0, 0.0], sp.clone())]);
        let mut corpora = HashMap::new();
        corpora.insert(
            "inmem://c".into(),
            corpus_of(
                sp.clone(),
                vec![(
                    "hit-1",
                    vec![1.0, 0.0],
                    Some(text("hit-1 body")),
                )],
            ),
        );
        let adapter = InMemoryRetrieveAdapter::new(embedder, corpora);
        let out = adapter
            .retrieve(RetrieveRequest {
                query: text("q"),
                corpus: "inmem://c".into(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        match &out.hits[0].value {
            Some(Value::Text(t)) => assert_eq!(t.content, "hit-1 body"),
            other => panic!("expected inline Text, got {other:?}"),
        }
    }

    #[test]
    fn rejects_cross_space_query() {
        let sp_corpus = space("m1", "r", 3);
        let sp_query = space("m2", "r", 3);
        let embedder: Arc<dyn Cognition + Send + Sync> =
            CannedEmbedder::new(vec![("q", vec![1.0, 0.0, 0.0], sp_query)]);
        let mut corpora = HashMap::new();
        corpora.insert(
            "inmem://c".into(),
            corpus_of(sp_corpus, vec![("a", vec![1.0, 0.0, 0.0], None)]),
        );
        let adapter = InMemoryRetrieveAdapter::new(embedder, corpora);
        let err = adapter
            .retrieve(RetrieveRequest {
                query: text("q"),
                corpus: "inmem://c".into(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn rejects_dim_mismatch_between_query_and_corpus_entry() {
        let sp_3 = space("m", "r", 3);
        let embedder: Arc<dyn Cognition + Send + Sync> =
            CannedEmbedder::new(vec![("q", vec![1.0, 0.0, 0.0], sp_3.clone())]);
        let mut corpora = HashMap::new();
        // Corpus space says dim 3 but entry has dim 2 (mistake
        // callers can make).
        corpora.insert(
            "inmem://c".into(),
            corpus_of(sp_3, vec![("a", vec![1.0, 0.0], None)]),
        );
        let adapter = InMemoryRetrieveAdapter::new(embedder, corpora);
        let err = adapter
            .retrieve(RetrieveRequest {
                query: text("q"),
                corpus: "inmem://c".into(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn empty_corpus_returns_empty_hits() {
        let sp = space("m", "r", 3);
        let embedder: Arc<dyn Cognition + Send + Sync> =
            CannedEmbedder::new(vec![("q", vec![1.0, 0.0, 0.0], sp.clone())]);
        let mut corpora = HashMap::new();
        corpora.insert("inmem://empty".into(), corpus_of(sp, vec![]));
        let adapter = InMemoryRetrieveAdapter::new(embedder, corpora);
        let out = adapter
            .retrieve(RetrieveRequest {
                query: text("q"),
                corpus: "inmem://empty".into(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert!(out.hits.is_empty());
    }

    #[test]
    fn other_ops_still_return_no_match() {
        use cognition_capability_api::request::ClassifyRequest;
        let embedder: Arc<dyn Cognition + Send + Sync> = CannedEmbedder::new(vec![]);
        let adapter = InMemoryRetrieveAdapter::new(embedder, HashMap::new());
        let err = adapter
            .classify(ClassifyRequest {
                input: text("x"),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)));
    }
}
