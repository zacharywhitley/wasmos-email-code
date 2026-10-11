//! §9 Artifact resolution — LLM-specific candidate filtering
//! and engine ranking.
//!
//! Given a caller's requirement (`{ task, min_context, ... }`)
//! and a set of candidate [`LlmModelManifest`]s + engines, this
//! module picks the ones that can actually satisfy the request.
//! It's a *filter* on top of the base
//! `cognition-resolver::Constraint::Require(runtime)` plumbing:
//! the base resolver hands the caller every candidate whose
//! runtime this build supports, and this filter narrows further
//! by LLM-specific requirements.

use crate::llm_manifest::{LlmModelManifest, LlmTask};
use crate::planner::{rank_candidates, PlannerCandidate, PlannerConfig, PlannerRequest};

/// A caller's LLM candidate query — the LLM-shape addition on
/// top of the base `Constraint::Require(runtime)` filter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LlmCandidateQuery {
    /// Required task — every returned candidate advertises this.
    pub task: LlmTask,
    /// Minimum context length the caller needs.
    pub min_context_length: u32,
    /// Maximum artifact size the caller will accept (bytes).
    /// `None` = no cap.
    pub max_artifact_bytes: Option<u64>,
    /// Required embedding dimensionality when `task == Embed`.
    /// `None` = any dim OK.
    pub required_embed_dim: Option<u32>,
    /// Runtime requirement short names the caller will accept
    /// (`["cognition:ggml", "cognition:remote"]`). Empty =
    /// accept every runtime.
    pub allowed_runtimes: Vec<String>,
    /// License allow-list (`["apache-2.0", "mit"]`). Empty =
    /// accept every license.
    pub allowed_licenses: Vec<String>,
}

impl Default for LlmCandidateQuery {
    fn default() -> Self {
        Self {
            task: LlmTask::Chat,
            min_context_length: 0,
            max_artifact_bytes: None,
            required_embed_dim: None,
            allowed_runtimes: Vec::new(),
            allowed_licenses: Vec::new(),
        }
    }
}

/// One candidate row + its artifact-size fingerprint the filter
/// consults.
#[derive(Clone, Debug, PartialEq)]
pub struct LlmCandidate {
    pub manifest: LlmModelManifest,
    pub artifact_bytes: u64,
}

/// Filter a candidate set by the caller's LLM query. Returns
/// only manifests that pass every declared constraint, in the
/// caller's original order (planner ranking happens separately
/// via [`crate::rank_candidates`]).
pub fn filter_candidates<'a>(
    query: &LlmCandidateQuery,
    candidates: &'a [LlmCandidate],
) -> Vec<&'a LlmCandidate> {
    candidates
        .iter()
        .filter(|c| accepts(query, &c.manifest, c.artifact_bytes))
        .collect()
}

fn accepts(query: &LlmCandidateQuery, m: &LlmModelManifest, artifact_bytes: u64) -> bool {
    if !m.supports_task(query.task) {
        return false;
    }
    if m.context_length < query.min_context_length {
        return false;
    }
    if let Some(cap) = query.max_artifact_bytes {
        if artifact_bytes > cap {
            return false;
        }
    }
    if let Some(dim) = query.required_embed_dim {
        // For Embed task, `embed_dim` is the primary shape;
        // Matryoshka-trained models can also honour smaller
        // dims via truncation.
        let matches = m.embed_dim == dim || m.embed_matryoshka_dims.contains(&dim);
        if !matches {
            return false;
        }
    }
    if !query.allowed_runtimes.is_empty() {
        let ok = m
            .runtime_requirement
            .as_ref()
            .map(|r| query.allowed_runtimes.iter().any(|a| a == r))
            .unwrap_or(false);
        if !ok {
            return false;
        }
    }
    if !query.allowed_licenses.is_empty() {
        let ok = m
            .license
            .as_ref()
            .map(|l| query.allowed_licenses.iter().any(|a| a == l))
            .unwrap_or(false);
        if !ok {
            return false;
        }
    }
    true
}

/// Convenience: filter, then rank the survivors through the
/// planner. `pcands` supplies the planner-side rows (perf
/// history + warm cache); the returned order is the planner's
/// ranking of `filter_candidates(query, cands)`.
pub fn filter_and_rank<'a>(
    query: &LlmCandidateQuery,
    cands: &'a [LlmCandidate],
    pcands: &[PlannerCandidate],
    prequest: &PlannerRequest,
    pconfig: &PlannerConfig,
) -> Vec<&'a LlmCandidate> {
    let survivors = filter_candidates(query, cands);
    // Map filtered manifest ids into the planner's candidate
    // slots. A candidate not present in the planner input
    // sorts to the end (deterministic).
    let ranked = rank_candidates(prequest, pcands, pconfig);
    let ranked_ids: Vec<String> =
        ranked.iter().map(|(c, _)| c.id.clone()).collect();
    let mut sorted: Vec<&LlmCandidate> = survivors.clone();
    sorted.sort_by_key(|c| {
        ranked_ids
            .iter()
            .position(|r| r == &c.manifest.id)
            .unwrap_or(usize::MAX)
    });
    sorted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm_manifest::{ChatTemplateRef, TokenizerRef};

    fn manifest(id: &str, task: LlmTask, ctx: u32, dim: u32) -> LlmModelManifest {
        LlmModelManifest {
            id: id.into(),
            version: "1.0.0".into(),
            tasks: vec![task],
            context_length: ctx,
            max_output_tokens: None,
            vocab_size: 32000,
            embed_dim: dim,
            embed_matryoshka_dims: vec![],
            chat_template: ChatTemplateRef::None,
            tokenizer: TokenizerRef {
                source: "tg:tokenizer/x@sha256:0".into(),
                dialect: "hf-tokenizers".into(),
            },
            artifact_format: "gguf".into(),
            runtime_requirement: Some("cognition:ggml".into()),
            license: Some("apache-2.0".into()),
            description: None,
        }
    }

    fn candidate(id: &str, task: LlmTask, ctx: u32, bytes: u64) -> LlmCandidate {
        LlmCandidate {
            manifest: manifest(id, task, ctx, 0),
            artifact_bytes: bytes,
        }
    }

    #[test]
    fn task_filter_narrows_to_declared() {
        let cands = vec![
            candidate("a", LlmTask::Chat, 8192, 4_000_000_000),
            candidate("b", LlmTask::Embed, 512, 400_000_000),
            candidate("c", LlmTask::Chat, 32768, 8_000_000_000),
        ];
        let survivors = filter_candidates(
            &LlmCandidateQuery {
                task: LlmTask::Chat,
                ..Default::default()
            },
            &cands,
        );
        assert_eq!(survivors.len(), 2);
        assert_eq!(survivors[0].manifest.id, "a");
        assert_eq!(survivors[1].manifest.id, "c");
    }

    #[test]
    fn context_filter_rejects_short() {
        let cands = vec![
            candidate("small", LlmTask::Chat, 4096, 1_000_000),
            candidate("big", LlmTask::Chat, 32768, 1_000_000),
        ];
        let survivors = filter_candidates(
            &LlmCandidateQuery {
                task: LlmTask::Chat,
                min_context_length: 8192,
                ..Default::default()
            },
            &cands,
        );
        assert_eq!(survivors.len(), 1);
        assert_eq!(survivors[0].manifest.id, "big");
    }

    #[test]
    fn artifact_size_cap_enforced() {
        let cands = vec![
            candidate("small", LlmTask::Chat, 8192, 500_000_000),
            candidate("large", LlmTask::Chat, 8192, 8_000_000_000),
        ];
        let survivors = filter_candidates(
            &LlmCandidateQuery {
                task: LlmTask::Chat,
                max_artifact_bytes: Some(1_000_000_000),
                ..Default::default()
            },
            &cands,
        );
        assert_eq!(survivors.len(), 1);
        assert_eq!(survivors[0].manifest.id, "small");
    }

    #[test]
    fn embed_dim_filter_accepts_exact_and_matryoshka() {
        let mut base = manifest("matr", LlmTask::Embed, 512, 1024);
        base.embed_matryoshka_dims = vec![64, 128, 256, 512];
        let cands = vec![
            LlmCandidate {
                manifest: base.clone(),
                artifact_bytes: 400_000_000,
            },
            LlmCandidate {
                manifest: manifest("fixed", LlmTask::Embed, 512, 384),
                artifact_bytes: 400_000_000,
            },
        ];
        let survivors_exact = filter_candidates(
            &LlmCandidateQuery {
                task: LlmTask::Embed,
                required_embed_dim: Some(384),
                ..Default::default()
            },
            &cands,
        );
        assert_eq!(survivors_exact.len(), 1);
        assert_eq!(survivors_exact[0].manifest.id, "fixed");

        let survivors_matr = filter_candidates(
            &LlmCandidateQuery {
                task: LlmTask::Embed,
                required_embed_dim: Some(256),
                ..Default::default()
            },
            &cands,
        );
        assert_eq!(survivors_matr.len(), 1);
        assert_eq!(survivors_matr[0].manifest.id, "matr");
    }

    #[test]
    fn allowed_runtime_narrows() {
        let mut m = candidate("g", LlmTask::Chat, 8192, 1_000_000);
        m.manifest.runtime_requirement = Some("cognition:ggml".into());
        let mut r = candidate("r", LlmTask::Chat, 8192, 1_000_000);
        r.manifest.runtime_requirement = Some("cognition:remote".into());
        let cands = vec![m, r];
        let survivors = filter_candidates(
            &LlmCandidateQuery {
                task: LlmTask::Chat,
                allowed_runtimes: vec!["cognition:remote".into()],
                ..Default::default()
            },
            &cands,
        );
        assert_eq!(survivors.len(), 1);
        assert_eq!(survivors[0].manifest.id, "r");
    }

    #[test]
    fn license_allow_list_narrows() {
        let mut mit = candidate("mit", LlmTask::Chat, 8192, 1_000_000);
        mit.manifest.license = Some("mit".into());
        let mut prop = candidate("prop", LlmTask::Chat, 8192, 1_000_000);
        prop.manifest.license = Some("proprietary".into());
        let cands = vec![mit, prop];
        let survivors = filter_candidates(
            &LlmCandidateQuery {
                task: LlmTask::Chat,
                allowed_licenses: vec!["mit".into(), "apache-2.0".into()],
                ..Default::default()
            },
            &cands,
        );
        assert_eq!(survivors.len(), 1);
        assert_eq!(survivors[0].manifest.id, "mit");
    }

    #[test]
    fn empty_query_accepts_matching_task_all() {
        let cands = vec![
            candidate("a", LlmTask::Chat, 8192, 1_000_000),
            candidate("b", LlmTask::Chat, 32768, 1_000_000),
        ];
        let survivors = filter_candidates(&LlmCandidateQuery::default(), &cands);
        assert_eq!(survivors.len(), 2);
    }
}
