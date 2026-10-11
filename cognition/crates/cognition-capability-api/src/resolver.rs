//! Capability resolver + execution planner — spec §20 + §31
//! Phase 4.
//!
//! Combines a [`crate::registry::Registry`] and (optionally) a
//! set of [`crate::catalog::ModelCatalog`]s into a single lookup
//! surface that answers "given a capability request + policy,
//! which model + artifact + provider + device should I run?"
//!
//! The returned [`ExecutionPlan`] carries the decision.  It does
//! NOT execute anything — the resolver's job is to pick, the
//! adapter's job (phase 5 + downstream) is to run.
//!
//! # What Phase 4 covers
//!
//! * `ResolutionPolicy` — a caller-supplied constraint bundle
//!   (device family, provider hint, memory ceiling, latency
//!   budget, precision preference, quantization preference).
//! * `CapabilityResolver::resolve` — walks the registry,
//!   filters descriptors by policy, ranks matches, returns the
//!   top pick as an [`ExecutionPlan`].
//! * `ExecutionPlan` — the concrete decision: which model,
//!   which artifact index within that model's `artifacts` slice,
//!   which provider wire name, which device wire name, plus
//!   caller-supplied invocation options threaded through.
//!
//! # What's still absent
//!
//! * Zero-copy planning across pipeline stages (spec §23) — that
//!   layer lives in a phase-5 pipeline composer.
//! * Runtime cost estimation.  The resolver ranks by declared
//!   requirements + policy weights, not measured behavior.
//! * Adapter-side warmup / compilation.  Callers hand the plan
//!   to an adapter chain that actually loads bytes.

use crate::{
    descriptor::{
        ArtifactFormat, ArtifactLocation, ModelArtifact, ModelDescriptor, Precision, Quantization,
    },
    invoke::InvocationOptions,
    operation::{Modality, Operation},
    registry::{CapabilityQuery, Registry},
    result::EmbeddingSpace,
    CapabilityError, Result,
};

/// Latency budget carried in [`ResolutionPolicy`].  Values are
/// milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LatencyBudget {
    /// Ceiling on cold + warm inference time in milliseconds.
    /// Resolver rejects candidates whose declared
    /// `requirements.extra["latency-p99-ms"]` (when present)
    /// exceeds this budget.
    pub max_ms: u32,
}

/// Caller-supplied constraint bundle threaded into
/// [`CapabilityResolver::resolve`].  Every field is optional —
/// unset fields impose no constraint.
///
/// # Precedence
///
/// When multiple candidates satisfy the constraints, the resolver
/// ranks them by:
///
/// 1. Provider hint match (exact provider wire name).
/// 2. Device hint match.
/// 3. Precision preference match (`fp32` before `fp16` before
///    `int8` when no preference; otherwise the preferred
///    precision wins).
/// 4. Registry insertion order (deterministic tiebreak).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResolutionPolicy {
    /// Preferred execution-provider family wire name
    /// (`"ort"`, `"tvm"`, `"litert"`, `"executorch"`,
    /// `"llama-cpp"`, `"webgpu"`, `"coreml"`, `"wasm"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_hint: Option<String>,
    /// Preferred device family wire name (`"cpu"`, `"gpu"`,
    /// `"npu"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_hint: Option<String>,
    /// Ceiling on host memory (bytes).  Rejects artifacts whose
    /// `requirements.min_memory_bytes` exceeds this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_memory_bytes: Option<u64>,
    /// Optional latency budget.  Enforced against
    /// `requirements.extra["latency-p99-ms"]` when the artifact
    /// declares one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency: Option<LatencyBudget>,
    /// Preferred numeric precision.  Ranks match ahead of
    /// other precisions in the candidate order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precision: Option<Precision>,
    /// Preferred quantization family.  When set, artifacts that
    /// use this quantization scheme rank ahead of unquantized
    /// candidates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantization: Option<Quantization>,
    /// Explicit provider allow-list.  When set, artifacts whose
    /// declared providers don't intersect this list are rejected
    /// outright.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_providers: Vec<String>,
    /// Explicit provider deny-list.  When set, artifacts whose
    /// declared providers include ANY entry in this list are
    /// rejected outright.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub denied_providers: Vec<String>,
    /// When `true`, only artifacts whose format is directly
    /// executable by a known Cognition provider are considered —
    /// filters out `ArtifactFormat::Other(_)` and formats without
    /// a shipped adapter.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub known_formats_only: bool,
}

impl ResolutionPolicy {
    /// Empty policy — no constraints, no preferences.
    pub fn new() -> Self {
        Self::default()
    }

    /// Chainable — prefer a specific execution-provider family.
    #[must_use]
    pub fn prefer_provider(mut self, name: impl Into<String>) -> Self {
        self.provider_hint = Some(name.into());
        self
    }

    /// Chainable — prefer a specific device family.
    #[must_use]
    pub fn prefer_device(mut self, name: impl Into<String>) -> Self {
        self.device_hint = Some(name.into());
        self
    }

    /// Chainable — set a memory ceiling in bytes.
    #[must_use]
    pub fn max_memory(mut self, bytes: u64) -> Self {
        self.max_memory_bytes = Some(bytes);
        self
    }

    /// Chainable — set a latency budget in milliseconds.
    #[must_use]
    pub fn max_latency_ms(mut self, ms: u32) -> Self {
        self.latency = Some(LatencyBudget { max_ms: ms });
        self
    }

    /// Chainable — prefer a specific numeric precision.
    #[must_use]
    pub fn prefer_precision(mut self, p: Precision) -> Self {
        self.precision = Some(p);
        self
    }
}

/// Concrete plan the resolver emits.  Names the model, the
/// specific artifact within that model's `artifacts` slice, the
/// chosen provider + device wire names, and the caller's
/// invocation options.
///
/// Does NOT own descriptor bytes — the descriptor lives in the
/// registry; this plan references it by `(id, revision,
/// artifact_index)`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ExecutionPlan {
    /// Model identifier.
    pub model_id: String,
    /// Model revision.
    pub model_revision: String,
    /// Index into the model descriptor's `artifacts` slice
    /// naming the chosen artifact.
    pub artifact_index: u32,
    /// Which of the 11 operations the plan runs.
    pub operation: Operation,
    /// Index into the model descriptor's `capabilities` slice
    /// naming the specific capability signature the plan matched
    /// (some models declare several capabilities for the same
    /// operation with different modalities).
    pub capability_index: u32,
    /// Chosen provider family wire name (`"ort"`, `"tvm"`,
    /// ...).  Empty when the artifact accepts any provider.
    pub provider: String,
    /// Chosen device family wire name (`"cpu"`, `"gpu"`,
    /// `"npu"`).  Empty when the artifact accepts any device.
    pub device: String,
    /// Caller-supplied options threaded through.  Preserves the
    /// stream flag + parameters so the adapter has everything
    /// it needs to compile the model.
    pub options: InvocationOptions,
}

/// A ranked candidate the resolver considered.  Callers of
/// `resolve_all` see the ranked list; `resolve` returns just the
/// top candidate.  Score is opaque — higher is better; only the
/// resolver interprets it.
#[derive(Debug, Clone)]
pub struct RankedCandidate {
    /// The plan itself.
    pub plan: ExecutionPlan,
    /// Ranking score — resolver-defined semantics.
    pub score: f32,
}

/// The capability resolver.
pub struct CapabilityResolver<'a> {
    registry: &'a Registry,
}

impl<'a> CapabilityResolver<'a> {
    /// Construct a resolver over the given registry.
    pub fn new(registry: &'a Registry) -> Self {
        CapabilityResolver { registry }
    }

    /// Resolve a request to a single execution plan.  Returns
    /// [`CapabilityError::NoMatch`] when no model + artifact
    /// combination satisfies the query + policy.
    ///
    /// `query` names the operation + optional modality
    /// constraint (see [`CapabilityQuery`]).
    ///
    /// `pinned_model` optionally forces resolution to a specific
    /// model TRI, bypassing capability-driven discovery.
    ///
    /// `pinned_space` optionally forces the resolver to pick a
    /// model whose declared embedding space matches (only
    /// meaningful for `Operation::Embed`; ignored otherwise).
    pub fn resolve(
        &self,
        query: &CapabilityQuery,
        pinned_model: Option<&str>,
        pinned_space: Option<&EmbeddingSpace>,
        policy: &ResolutionPolicy,
        options: InvocationOptions,
    ) -> Result<ExecutionPlan> {
        let mut candidates =
            self.resolve_all(query, pinned_model, pinned_space, policy, options)?;
        if candidates.is_empty() {
            return Err(CapabilityError::NoMatch(format!(
                "no model+artifact satisfies operation={} modality={:?} policy={:?}",
                query.operation, query.input_modality, policy,
            )));
        }
        Ok(candidates.remove(0).plan)
    }

    /// Resolve a request to the ranked full candidate list.
    /// Empty vec if nothing matches.  Order is highest-score
    /// first; ties break by registry insertion order.
    pub fn resolve_all(
        &self,
        query: &CapabilityQuery,
        pinned_model: Option<&str>,
        pinned_space: Option<&EmbeddingSpace>,
        policy: &ResolutionPolicy,
        options: InvocationOptions,
    ) -> Result<Vec<RankedCandidate>> {
        let matches = self.registry.resolve(query);
        let mut candidates: Vec<RankedCandidate> = Vec::new();

        for m in matches {
            // Pinned-model filter.
            if let Some(id) = pinned_model {
                if m.descriptor.id != id {
                    continue;
                }
            }
            // Pinned embedding-space filter (only relevant for
            // `Operation::Embed`).
            if let Some(pin) = pinned_space {
                if !descriptor_matches_space(m.descriptor, pin) {
                    continue;
                }
            }

            // Rank each artifact independently — different
            // artifacts of the same model may satisfy different
            // policies.
            for (idx, artifact) in m.descriptor.artifacts.iter().enumerate() {
                if !artifact_passes_policy(artifact, policy) {
                    continue;
                }
                let (provider, device) = pick_provider_device(artifact, policy);
                let score = rank_score(artifact, policy, &provider, &device);
                let capability_index = m
                    .descriptor
                    .capabilities
                    .iter()
                    .position(|c| std::ptr::eq(c, m.capability))
                    .map(|i| i as u32)
                    .unwrap_or(0);
                candidates.push(RankedCandidate {
                    plan: ExecutionPlan {
                        model_id: m.descriptor.id.clone(),
                        model_revision: m.descriptor.revision.clone(),
                        artifact_index: idx as u32,
                        operation: query.operation,
                        capability_index,
                        provider,
                        device,
                        options: options.clone(),
                    },
                    score,
                });
            }
        }

        // Highest score first; stable sort preserves registry
        // insertion order for ties.
        candidates.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(core::cmp::Ordering::Equal));
        Ok(candidates)
    }
}

/// Does the descriptor declare an [`EmbeddingSpace`] compatible
/// with `pin`?  Semantics per spec §9: model + revision +
/// dimension + normalization all must match.  Adapters declare
/// their space via output metadata; the resolver reads
/// `outputs[0].metadata["embedding-space"]` looking for the
/// pinned space's JSON form.
fn descriptor_matches_space(d: &ModelDescriptor, pin: &EmbeddingSpace) -> bool {
    for cap in &d.capabilities {
        for out in &cap.outputs {
            if let Some(space_json) = out.metadata.get("embedding-space") {
                if let Ok(space) =
                    serde_json::from_value::<EmbeddingSpace>(space_json.clone())
                {
                    if space.is_compatible(pin) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Reject artifacts that violate the caller's constraints.
fn artifact_passes_policy(artifact: &ModelArtifact, policy: &ResolutionPolicy) -> bool {
    // Memory ceiling.
    if let (Some(max), Some(need)) = (policy.max_memory_bytes, artifact.requirements.min_memory_bytes) {
        if need > max {
            return false;
        }
    }
    // Latency budget — checked against a declared p99 hint
    // (opt-in per artifact).
    if let Some(budget) = &policy.latency {
        if let Some(declared) = artifact.requirements.extra.get("latency-p99-ms") {
            if let Some(v) = declared.as_u64() {
                if v as u32 > budget.max_ms {
                    return false;
                }
            }
        }
    }
    // Allowed / denied provider lists.
    if !policy.allowed_providers.is_empty()
        && !artifact.requirements.providers.is_empty()
        && !artifact
            .requirements
            .providers
            .iter()
            .any(|p| policy.allowed_providers.iter().any(|a| a == p))
    {
        return false;
    }
    if !policy.denied_providers.is_empty()
        && artifact
            .requirements
            .providers
            .iter()
            .any(|p| policy.denied_providers.iter().any(|d| d == p))
    {
        return false;
    }
    // Known-formats gate.
    if policy.known_formats_only {
        if matches!(artifact.format, ArtifactFormat::Other(_)) {
            return false;
        }
    }
    true
}

/// Pick a provider + device wire name for the artifact.  Prefers
/// the policy hints when the artifact declares matching support;
/// otherwise takes the artifact's first-declared entry; otherwise
/// leaves empty (any-provider / any-device).
fn pick_provider_device(artifact: &ModelArtifact, policy: &ResolutionPolicy) -> (String, String) {
    let provider = policy
        .provider_hint
        .as_ref()
        .filter(|hint| {
            artifact.requirements.providers.is_empty()
                || artifact.requirements.providers.iter().any(|p| p == *hint)
        })
        .cloned()
        .or_else(|| artifact.requirements.providers.first().cloned())
        .unwrap_or_default();

    let device = policy
        .device_hint
        .as_ref()
        .filter(|hint| {
            artifact.requirements.devices.is_empty()
                || artifact.requirements.devices.iter().any(|d| d == *hint)
        })
        .cloned()
        .or_else(|| artifact.requirements.devices.first().cloned())
        .unwrap_or_default();

    (provider, device)
}

/// Rank an artifact given the resolved provider + device.
/// Weights are heuristic; the goal is deterministic order that
/// reflects the [precedence order] documented on
/// [`ResolutionPolicy`].
fn rank_score(
    artifact: &ModelArtifact,
    policy: &ResolutionPolicy,
    provider: &str,
    device: &str,
) -> f32 {
    let mut score: f32 = 0.0;
    if let Some(hint) = policy.provider_hint.as_deref() {
        if !provider.is_empty() && provider == hint {
            score += 1_000.0;
        }
    }
    if let Some(hint) = policy.device_hint.as_deref() {
        if !device.is_empty() && device == hint {
            score += 100.0;
        }
    }
    if let Some(pref) = policy.precision {
        if artifact.precision == pref {
            score += 50.0;
        }
    } else {
        // Default precision preference: fp32 > fp16 > bf16 > int8 > int4 > mixed.
        score += match artifact.precision {
            Precision::Fp32 => 20.0,
            Precision::Fp16 => 15.0,
            Precision::Bf16 => 12.0,
            Precision::Int8 => 8.0,
            Precision::Int4 => 4.0,
            Precision::Mixed => 2.0,
        };
    }
    if let Some(pref) = &policy.quantization {
        if artifact.quantization.as_ref() == Some(pref) {
            score += 25.0;
        }
    }
    // Prefer content-addressed locations (implies digest
    // verification) over bare filesystem paths.  Small nudge.
    if matches!(artifact.location, ArtifactLocation::ContentAddressed { .. }) {
        score += 1.0;
    }
    score
}

// ── Convenience: pull an `EmbeddingSpace` out of a `Modality`
// argument for `Operation::Embed` resolution ────────────────
impl<'a> CapabilityResolver<'a> {
    /// Convenience wrapper for `Embed` — dispatches to
    /// [`Self::resolve`] with the modality + space pin.
    pub fn resolve_embed(
        &self,
        input_modality: Modality,
        pinned_space: Option<&EmbeddingSpace>,
        pinned_model: Option<&str>,
        policy: &ResolutionPolicy,
        options: InvocationOptions,
    ) -> Result<ExecutionPlan> {
        let query = CapabilityQuery::for_op(Operation::Embed).with_modality(input_modality);
        self.resolve(&query, pinned_model, pinned_space, policy, options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        descriptor::{
            ArtifactFormat, ArtifactLocation, CapabilityDescriptor, Digest, InputDescriptor,
            ModelArtifact, ModelDescriptor, OutputDescriptor, Precision, Requirements,
        },
        registry::Registry,
    };

    fn fixture(id: &str, rev: &str, format: ArtifactFormat, precision: Precision) -> ModelDescriptor {
        ModelDescriptor {
            id: id.into(),
            revision: rev.into(),
            capabilities: vec![CapabilityDescriptor {
                operation: Operation::Detect,
                inputs: vec![InputDescriptor {
                    name: "input".into(),
                    modality: Modality::Image,
                    formats: Vec::new(),
                    optional: false,
                }],
                outputs: vec![OutputDescriptor {
                    name: "detections".into(),
                    kind: "detection".into(),
                    metadata: serde_json::Map::new(),
                }],
                parameters: Default::default(),
                semantics: Default::default(),
            }],
            artifacts: vec![ModelArtifact {
                format,
                location: ArtifactLocation::File {
                    path: format!("/models/{id}.bin"),
                },
                precision,
                quantization: None,
                requirements: Requirements::default(),
                checksum: Digest {
                    algorithm: "sha256".into(),
                    value: "deadbeef".into(),
                },
            }],
            metadata: Default::default(),
            requirements: Default::default(),
            provenance: Default::default(),
        }
    }

    #[test]
    fn empty_registry_returns_no_match() {
        let reg = Registry::new();
        let resolver = CapabilityResolver::new(&reg);
        let err = resolver
            .resolve(
                &CapabilityQuery::for_op(Operation::Detect),
                None,
                None,
                &ResolutionPolicy::new(),
                InvocationOptions::default(),
            )
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)));
    }

    #[test]
    fn single_match_returns_the_only_plan() {
        let mut reg = Registry::new();
        reg.register(fixture("model-a", "1", ArtifactFormat::Onnx, Precision::Fp32));
        let resolver = CapabilityResolver::new(&reg);
        let plan = resolver
            .resolve(
                &CapabilityQuery::for_op(Operation::Detect),
                None,
                None,
                &ResolutionPolicy::new(),
                InvocationOptions::default(),
            )
            .unwrap();
        assert_eq!(plan.model_id, "model-a");
        assert_eq!(plan.artifact_index, 0);
    }

    #[test]
    fn provider_hint_wins_ranking() {
        let mut reg = Registry::new();
        let mut a = fixture("model-a", "1", ArtifactFormat::Onnx, Precision::Fp32);
        a.artifacts[0].requirements.providers = vec!["tvm".into()];
        reg.register(a);
        let mut b = fixture("model-b", "1", ArtifactFormat::Onnx, Precision::Fp32);
        b.artifacts[0].requirements.providers = vec!["ort".into()];
        reg.register(b);
        let resolver = CapabilityResolver::new(&reg);
        let plan = resolver
            .resolve(
                &CapabilityQuery::for_op(Operation::Detect),
                None,
                None,
                &ResolutionPolicy::new().prefer_provider("ort"),
                InvocationOptions::default(),
            )
            .unwrap();
        assert_eq!(plan.model_id, "model-b");
        assert_eq!(plan.provider, "ort");
    }

    #[test]
    fn memory_ceiling_rejects_over_budget_artifacts() {
        let mut reg = Registry::new();
        let mut big = fixture("big-model", "1", ArtifactFormat::Onnx, Precision::Fp32);
        big.artifacts[0].requirements.min_memory_bytes = Some(4 * 1024 * 1024 * 1024);
        reg.register(big);
        let mut small = fixture("small-model", "1", ArtifactFormat::Onnx, Precision::Fp32);
        small.artifacts[0].requirements.min_memory_bytes = Some(500_000_000);
        reg.register(small);
        let resolver = CapabilityResolver::new(&reg);
        let plan = resolver
            .resolve(
                &CapabilityQuery::for_op(Operation::Detect),
                None,
                None,
                &ResolutionPolicy::new().max_memory(1024 * 1024 * 1024),
                InvocationOptions::default(),
            )
            .unwrap();
        assert_eq!(plan.model_id, "small-model");
    }

    #[test]
    fn latency_budget_rejects_over_budget_artifacts() {
        let mut reg = Registry::new();
        let mut slow = fixture("slow", "1", ArtifactFormat::Onnx, Precision::Fp32);
        slow.artifacts[0]
            .requirements
            .extra
            .insert("latency-p99-ms".into(), serde_json::json!(500));
        reg.register(slow);
        let mut fast = fixture("fast", "1", ArtifactFormat::Onnx, Precision::Fp32);
        fast.artifacts[0]
            .requirements
            .extra
            .insert("latency-p99-ms".into(), serde_json::json!(20));
        reg.register(fast);
        let resolver = CapabilityResolver::new(&reg);
        let plan = resolver
            .resolve(
                &CapabilityQuery::for_op(Operation::Detect),
                None,
                None,
                &ResolutionPolicy::new().max_latency_ms(50),
                InvocationOptions::default(),
            )
            .unwrap();
        assert_eq!(plan.model_id, "fast");
    }

    #[test]
    fn precision_preference_ranks_matching_artifacts_first() {
        let mut reg = Registry::new();
        reg.register(fixture("fp32-model", "1", ArtifactFormat::Onnx, Precision::Fp32));
        reg.register(fixture("int8-model", "1", ArtifactFormat::Onnx, Precision::Int8));
        let resolver = CapabilityResolver::new(&reg);
        let plan = resolver
            .resolve(
                &CapabilityQuery::for_op(Operation::Detect),
                None,
                None,
                &ResolutionPolicy::new().prefer_precision(Precision::Int8),
                InvocationOptions::default(),
            )
            .unwrap();
        assert_eq!(plan.model_id, "int8-model");
    }

    #[test]
    fn pinned_model_forces_specific_selection() {
        let mut reg = Registry::new();
        reg.register(fixture("model-a", "1", ArtifactFormat::Onnx, Precision::Fp32));
        reg.register(fixture("model-b", "1", ArtifactFormat::Onnx, Precision::Fp32));
        let resolver = CapabilityResolver::new(&reg);
        let plan = resolver
            .resolve(
                &CapabilityQuery::for_op(Operation::Detect),
                Some("model-b"),
                None,
                &ResolutionPolicy::new(),
                InvocationOptions::default(),
            )
            .unwrap();
        assert_eq!(plan.model_id, "model-b");
    }

    #[test]
    fn known_formats_only_rejects_other_arm() {
        let mut reg = Registry::new();
        reg.register(fixture(
            "custom",
            "1",
            ArtifactFormat::Other("mystery-format".into()),
            Precision::Fp32,
        ));
        reg.register(fixture(
            "standard",
            "1",
            ArtifactFormat::Onnx,
            Precision::Fp32,
        ));
        let resolver = CapabilityResolver::new(&reg);
        let plan = resolver
            .resolve(
                &CapabilityQuery::for_op(Operation::Detect),
                None,
                None,
                &ResolutionPolicy {
                    known_formats_only: true,
                    ..Default::default()
                },
                InvocationOptions::default(),
            )
            .unwrap();
        assert_eq!(plan.model_id, "standard");
    }

    #[test]
    fn allowed_providers_filters_candidates() {
        let mut reg = Registry::new();
        let mut a = fixture("model-a", "1", ArtifactFormat::Onnx, Precision::Fp32);
        a.artifacts[0].requirements.providers = vec!["tvm".into()];
        reg.register(a);
        let mut b = fixture("model-b", "1", ArtifactFormat::Onnx, Precision::Fp32);
        b.artifacts[0].requirements.providers = vec!["ort".into()];
        reg.register(b);
        let resolver = CapabilityResolver::new(&reg);
        let plan = resolver
            .resolve(
                &CapabilityQuery::for_op(Operation::Detect),
                None,
                None,
                &ResolutionPolicy {
                    allowed_providers: vec!["ort".into()],
                    ..Default::default()
                },
                InvocationOptions::default(),
            )
            .unwrap();
        assert_eq!(plan.model_id, "model-b");
    }

    #[test]
    fn resolve_all_returns_ranked_list() {
        let mut reg = Registry::new();
        let mut a = fixture("a", "1", ArtifactFormat::Onnx, Precision::Fp32);
        a.artifacts[0].requirements.providers = vec!["ort".into()];
        reg.register(a);
        let mut b = fixture("b", "1", ArtifactFormat::Onnx, Precision::Fp32);
        b.artifacts[0].requirements.providers = vec!["tvm".into()];
        reg.register(b);
        let resolver = CapabilityResolver::new(&reg);
        let candidates = resolver
            .resolve_all(
                &CapabilityQuery::for_op(Operation::Detect),
                None,
                None,
                &ResolutionPolicy::new().prefer_provider("tvm"),
                InvocationOptions::default(),
            )
            .unwrap();
        assert_eq!(candidates.len(), 2);
        // TVM candidate wins; ORT candidate follows.
        assert_eq!(candidates[0].plan.model_id, "b");
        assert_eq!(candidates[1].plan.model_id, "a");
    }
}
