//! System resolver — Phase 5 of the ADR-0006 rollout.
//!
//! The classic Layer-3 [`crate::resolve`] entry point (see `lib.rs`)
//! sits under ADR 0001 and speaks in `ProviderManifest` bytes handed to
//! the build-time CLI. This module is the boot-time counterpart: it
//! consumes the Phase-4 [`Requirement`], [`Provider`], and
//! [`ProviderRegistry`] types from `wasmos-capability` plus a
//! [`MachineGraph`] snapshot from `wasmos-machine`, and produces a
//! [`ResolvedGraph`] whose nodes carry the design §12 payload
//! (capability, provider, selection reason, provenance, trust
//! properties).
//!
//! Everything about a non-trivial pick is captured at selection time
//! (design §14). Requirement classes are handled per design §11.3:
//! `Required` → hard fail, `Preferred` → warn + skip, `Optional` →
//! silent skip, `Forbidden` → reject even when a matching provider
//! exists. Failure returns [`ResolveInitError`] whose fields mirror the
//! design §26 `InitError` shape one-to-one — `wasmos-init` (Phase 5+
//! integration) can lift them into its own error type without
//! translation.
//!
//! This module is additive: the classic algorithm keeps its call
//! surface unchanged.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fmt::Write as _;

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderRegistry, Requirement,
    RequirementClass,
};
use wasmos_machine::{MachineGraph, WasmFeature};

// ---------------------------------------------------------------------
// ResolvedGraph — design §12 (moved to wasmos-graph per Phase 6)
// ---------------------------------------------------------------------
//
// The graph vocabulary (ResolvedGraph, ResolvedNode, ResolveWarning,
// SkippedRequirement, ResolutionExplanation, render_graph) lives in
// `wasmos-graph` as of Phase 6 (ADR-0006 §31 Phase 6). The types are
// re-exported below so historic call sites — `wasmos_resolver::system::
// ResolvedGraph` etc. — continue to compile without churn. New code
// should import directly from `wasmos-graph`.

pub use wasmos_graph::{
    render_graph, ResolutionExplanation, ResolveWarning, ResolvedGraph, ResolvedNode,
    SkippedRequirement,
};

// ---------------------------------------------------------------------
// ResolveInitError — mirrors design §26 InitError shape
// ---------------------------------------------------------------------

/// Failure returned by [`SystemResolver::resolve`].
///
/// Field layout mirrors the design §26 `InitError` shape exactly:
/// `phase`, `subsystem`, `requirement`, `provider`, `cause`,
/// `explanation`. `wasmos-init` (Phase 5+ integration) wraps this
/// verbatim; there is no additional translation layer.
///
/// The `phase` here is a resolver-scoped phase — `Planning` for
/// missing-provider errors, `Validating` for policy-rejection errors.
/// Callers who need the top-level `InitState::Planning` /
/// `InitState::Validating` should map [`ResolvePhase`] onto their own
/// state enum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveInitError {
    /// Which resolver phase failed.
    pub phase: ResolvePhase,
    /// Optional narrower subsystem tag (e.g. `component-model`).
    pub subsystem: Option<String>,
    /// The requirement (capability id, as a string) that the failure
    /// attaches to.
    pub requirement: Option<String>,
    /// The provider id the failure attaches to, when it is provider
    /// specific.
    pub provider: Option<String>,
    /// Categorical cause.
    pub cause: ResolveInitErrorCause,
    /// Human-readable explanation. Never omitted.
    pub explanation: String,
}

/// Resolver-phase tag on [`ResolveInitError`], mirroring the design §25
/// state machine slots the resolver participates in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvePhase {
    /// The resolver's own planning step.
    Planning,
    /// The resolver's policy-validation step.
    Validating,
}

impl fmt::Display for ResolvePhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Planning => "PLANNING",
            Self::Validating => "VALIDATING",
        })
    }
}

/// Categorical cause of a resolver failure. Values line up one-to-one
/// with `wasmos_init::InitErrorCause` so mapping is a `match`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveInitErrorCause {
    /// Resolver could not satisfy a `Required` capability.
    UnsatisfiedRequirement,
    /// A policy hook rejected the only viable candidate.
    PolicyForbidden,
}

impl ResolveInitError {
    /// Convenience constructor.
    #[must_use]
    pub fn new(
        phase: ResolvePhase,
        cause: ResolveInitErrorCause,
        explanation: impl Into<String>,
    ) -> Self {
        Self {
            phase,
            subsystem: None,
            requirement: None,
            provider: None,
            cause,
            explanation: explanation.into(),
        }
    }

    /// Chainable subsystem setter.
    #[must_use]
    pub fn with_subsystem(mut self, subsystem: impl Into<String>) -> Self {
        self.subsystem = Some(subsystem.into());
        self
    }

    /// Chainable requirement setter.
    #[must_use]
    pub fn with_requirement(mut self, requirement: impl Into<String>) -> Self {
        self.requirement = Some(requirement.into());
        self
    }

    /// Chainable provider setter.
    #[must_use]
    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        self.provider = Some(provider.into());
        self
    }
}

impl fmt::Display for ResolveInitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "resolve failed at {} ({:?}): {}",
            self.phase, self.cause, self.explanation
        )?;
        if let Some(sub) = &self.subsystem {
            write!(f, " [subsystem={sub}]")?;
        }
        if let Some(req) = &self.requirement {
            write!(f, " [requirement={req}]")?;
        }
        if let Some(prov) = &self.provider {
            write!(f, " [provider={prov}]")?;
        }
        Ok(())
    }
}

impl std::error::Error for ResolveInitError {}

// ---------------------------------------------------------------------
// Policy hook
// ---------------------------------------------------------------------

/// A policy hook the caller can install on a [`SystemResolver`]. The
/// hook is consulted per (requirement, candidate) pair and returns
/// [`PolicyDecision::Allow`] or [`PolicyDecision::Deny`] with a reason.
///
/// Kept as a small trait rather than a closure alias so tests and
/// production callers can implement richer state (audit trail,
/// counters) without shoehorning it into an `FnMut`.
pub trait PolicyHook {
    /// Decide whether `provider` may satisfy `req`.
    fn evaluate(&self, req: &Requirement, provider: &Provider) -> PolicyDecision;
}

/// Decision returned by a [`PolicyHook`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    /// The candidate is allowed to compete for the requirement.
    Allow,
    /// The candidate is rejected. The message becomes the resolver's
    /// explanation on downstream failure.
    Deny(String),
}

// ---------------------------------------------------------------------
// SystemResolver
// ---------------------------------------------------------------------

/// Boot-time resolver over the Phase-4 capability model.
///
/// Construction is free; state is borrowed. Call [`SystemResolver::resolve`]
/// to run.
pub struct SystemResolver<'a> {
    machine: &'a MachineGraph,
    registry: &'a ProviderRegistry,
    policy: Option<Box<dyn PolicyHook + 'a>>,
}

impl fmt::Debug for SystemResolver<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemResolver")
            .field("runtime", &self.machine.runtime_name)
            .field("registered_capabilities", &self.registry.len())
            .field("has_policy_hook", &self.policy.is_some())
            .finish()
    }
}

impl<'a> SystemResolver<'a> {
    /// Wrap a machine snapshot and a provider registry.
    #[must_use]
    pub fn new(machine: &'a MachineGraph, registry: &'a ProviderRegistry) -> Self {
        Self {
            machine,
            registry,
            policy: None,
        }
    }

    /// Attach a policy hook (chainable).
    #[must_use]
    pub fn with_policy_hook(mut self, hook: Box<dyn PolicyHook + 'a>) -> Self {
        self.policy = Some(hook);
        self
    }

    /// The capability set derived from the machine snapshot — public so
    /// tests and downstream callers can reason about what a provider's
    /// `requires` list will be checked against.
    #[must_use]
    pub fn machine_capability_set(&self) -> BTreeSet<CapabilityId> {
        machine_capability_set(self.machine)
    }

    /// Run the resolver.
    ///
    /// # Errors
    ///
    /// Returns [`ResolveInitError`] when any `Required` requirement has
    /// no viable candidate (`cause = UnsatisfiedRequirement`) or when a
    /// policy hook rejects every candidate for such a requirement
    /// (`cause = PolicyForbidden`). `Preferred` and `Optional`
    /// requirements never produce a failure; they land in
    /// [`ResolvedGraph::warnings`] / [`ResolvedGraph::skipped`].
    ///
    /// # Panics
    ///
    /// Never at runtime: the sole `expect` inside the body is guarded
    /// by an empty-check on the `viable` set. The panic path exists
    /// only to bubble a bug in a future edit that inverted the guard.
    #[allow(clippy::too_many_lines)]
    pub fn resolve(
        &self,
        desired_system: &[Requirement],
    ) -> Result<ResolvedGraph, ResolveInitError> {
        // Build the base availability set from the machine snapshot.
        // Nodes we resolve get their `provides` capabilities folded in
        // too — a provider that satisfies X can enable a follow-on
        // provider whose `requires` includes X. One pass, in input
        // order — Phase 5's requirement list is small; a work-list
        // rescheduling pass lands in Phase 6 with the full graph type.
        let mut available: BTreeSet<CapabilityId> = machine_capability_set(self.machine);

        // Forbidden set — capability ids the caller explicitly banned.
        // A Forbidden requirement always short-circuits candidate
        // consideration regardless of policy.
        let mut forbidden: BTreeSet<CapabilityId> = BTreeSet::new();
        for req in desired_system {
            if matches!(req.class, RequirementClass::Forbidden) {
                forbidden.insert(req.capability.clone());
            }
        }

        let mut graph = ResolvedGraph::new();

        for req in desired_system {
            // Deduplicate: a capability already resolved in this pass is
            // never resolved twice — the caller's second Requirement
            // for the same capability is treated as a request for the
            // same binding.
            if graph.has(&req.capability) {
                continue;
            }

            match req.class {
                RequirementClass::Forbidden => {
                    // Forbidden's job is to record the rejection so
                    // audit sees it even when no provider was
                    // considered. If a provider exists and some other
                    // requirement would have picked it, the check above
                    // (forbidden set consulted per-candidate) is what
                    // stops it.
                    let providers = self.registry.providers_for(&req.capability);
                    let reason = if providers.is_empty() {
                        format!(
                            "`{}` forbidden by policy; no providers registered anyway",
                            req.capability
                        )
                    } else {
                        let names: Vec<String> =
                            providers.iter().map(|p| p.id.to_string()).collect();
                        format!(
                            "`{}` forbidden by policy; providers [{}] were rejected",
                            req.capability,
                            names.join(", ")
                        )
                    };
                    graph.skipped.push(SkippedRequirement {
                        capability: req.capability.clone(),
                        class: RequirementClass::Forbidden,
                        reason,
                    });
                    continue;
                }
                RequirementClass::Required
                | RequirementClass::Preferred
                | RequirementClass::Optional => {}
            }

            // A capability another requirement forbade: even a Required
            // requirement asking for it fails. The design (§11.3) says
            // Forbidden wins ties like this — the caller has expressed
            // contradictory intent and we surface it as a hard error.
            if forbidden.contains(&req.capability) {
                match req.class {
                    RequirementClass::Required => {
                        return Err(ResolveInitError::new(
                            ResolvePhase::Validating,
                            ResolveInitErrorCause::PolicyForbidden,
                            format!(
                                "requirement `{}` is Required but the same desired-system list also declares it Forbidden",
                                req.capability
                            ),
                        )
                        .with_subsystem(req.capability.as_str())
                        .with_requirement(req.capability.as_str()));
                    }
                    RequirementClass::Preferred => {
                        graph.warnings.push(ResolveWarning {
                            capability: req.capability.clone(),
                            class: RequirementClass::Preferred,
                            message: format!(
                                "preferred `{}` skipped — also declared Forbidden in the same desired-system list",
                                req.capability
                            ),
                        });
                        continue;
                    }
                    RequirementClass::Optional => {
                        graph.skipped.push(SkippedRequirement {
                            capability: req.capability.clone(),
                            class: RequirementClass::Optional,
                            reason: format!(
                                "optional `{}` skipped — also declared Forbidden in the same desired-system list",
                                req.capability
                            ),
                        });
                        continue;
                    }
                    RequirementClass::Forbidden => unreachable!(),
                }
            }

            let candidates = self.registry.providers_for(&req.capability);

            if candidates.is_empty() {
                self.handle_no_candidate(req, None, &mut graph)?;
                continue;
            }

            // Filter by policy hook.
            let mut policy_rejections: Vec<(ProviderId, String)> = Vec::new();
            let mut viable: Vec<&Provider> = Vec::new();
            for p in candidates {
                if let Some(hook) = &self.policy {
                    match hook.evaluate(req, p) {
                        PolicyDecision::Allow => viable.push(p),
                        PolicyDecision::Deny(msg) => {
                            policy_rejections.push((p.id.clone(), msg));
                        }
                    }
                } else {
                    viable.push(p);
                }
            }

            // Filter by satisfied `requires`.
            let mut prereq_rejections: Vec<(ProviderId, Vec<CapabilityId>)> = Vec::new();
            viable.retain(|p| {
                let missing: Vec<CapabilityId> = p
                    .requires
                    .iter()
                    .filter(|c| !available.contains(*c))
                    .cloned()
                    .collect();
                if missing.is_empty() {
                    true
                } else {
                    prereq_rejections.push((p.id.clone(), missing));
                    false
                }
            });

            if viable.is_empty() {
                self.handle_no_viable(req, &policy_rejections, &prereq_rejections, &mut graph)?;
                continue;
            }

            // Rank by provenance (lower rank = more preferred), then by
            // optional-requires coverage (more matched = better),
            // finally by registry insertion order — which `viable`
            // already preserves.
            let (chosen_idx, chosen) = viable
                .iter()
                .enumerate()
                .min_by(|(a_idx, a), (b_idx, b)| {
                    let a_rank = provenance_rank(a.provenance);
                    let b_rank = provenance_rank(b.provenance);
                    a_rank.cmp(&b_rank).then_with(|| {
                        let a_opt = a
                            .optional_requires
                            .iter()
                            .filter(|c| available.contains(*c))
                            .count();
                        let b_opt = b
                            .optional_requires
                            .iter()
                            .filter(|c| available.contains(*c))
                            .count();
                        b_opt.cmp(&a_opt).then_with(|| a_idx.cmp(b_idx))
                    })
                })
                .map(|(i, p)| (i, *p))
                .expect("viable non-empty");

            let reason = build_selection_reason(
                req,
                chosen,
                viable.len(),
                chosen_idx,
                &prereq_rejections,
                &policy_rejections,
            );

            // Fold the chosen provider's `provides` into the availability
            // set so later requirements can consume its capabilities.
            for cap in &chosen.provides {
                available.insert(cap.clone());
            }

            // Phase 6 §14 — capture the structured explanation at pick
            // time. `rejected_candidates` merges every prereq-based and
            // policy-based rejection with the stringified reason each
            // was dropped for. `selection_reason` is duplicated onto
            // `explanation.reason` so an explanation is self-contained
            // when detached from its node.
            let mut rejected_candidates: Vec<(ProviderId, String)> =
                Vec::with_capacity(prereq_rejections.len() + policy_rejections.len());
            for (id, missing) in &prereq_rejections {
                let names: Vec<String> = missing.iter().map(ToString::to_string).collect();
                rejected_candidates.push((
                    id.clone(),
                    format!("unmet prerequisites: [{}]", names.join(", ")),
                ));
            }
            for (id, why) in &policy_rejections {
                rejected_candidates.push((id.clone(), format!("policy-denied: {why}")));
            }

            let explanation = ResolutionExplanation::new(
                req.capability.clone(),
                req.class,
                Some(chosen.id.clone()),
                reason.clone(),
                rejected_candidates,
            );

            graph.nodes.push(ResolvedNode {
                capability: req.capability.clone(),
                provider: chosen.clone(),
                selection_reason: reason,
                provenance: chosen.provenance,
                trust_properties: chosen.trust,
                explanation,
            });
        }

        Ok(graph)
    }

    #[allow(clippy::unused_self)]
    fn handle_no_candidate(
        &self,
        req: &Requirement,
        _detail: Option<&str>,
        graph: &mut ResolvedGraph,
    ) -> Result<(), ResolveInitError> {
        match req.class {
            RequirementClass::Required => Err(ResolveInitError::new(
                ResolvePhase::Planning,
                ResolveInitErrorCause::UnsatisfiedRequirement,
                format!(
                    "required capability `{}` has no registered provider",
                    req.capability
                ),
            )
            .with_subsystem(req.capability.as_str())
            .with_requirement(req.capability.as_str())),
            RequirementClass::Preferred => {
                graph.warnings.push(ResolveWarning {
                    capability: req.capability.clone(),
                    class: RequirementClass::Preferred,
                    message: format!(
                        "preferred `{}` unsatisfied — no registered provider",
                        req.capability
                    ),
                });
                Ok(())
            }
            RequirementClass::Optional => {
                graph.skipped.push(SkippedRequirement {
                    capability: req.capability.clone(),
                    class: RequirementClass::Optional,
                    reason: format!(
                        "optional `{}` skipped — no registered provider",
                        req.capability
                    ),
                });
                Ok(())
            }
            RequirementClass::Forbidden => unreachable!("handled earlier"),
        }
    }

    #[allow(clippy::unused_self)]
    fn handle_no_viable(
        &self,
        req: &Requirement,
        policy_rejections: &[(ProviderId, String)],
        prereq_rejections: &[(ProviderId, Vec<CapabilityId>)],
        graph: &mut ResolvedGraph,
    ) -> Result<(), ResolveInitError> {
        let policy_summary = render_policy_rejections(policy_rejections);
        let prereq_summary = render_prereq_rejections(prereq_rejections);

        match req.class {
            RequirementClass::Required => {
                let (cause, phase) = if policy_rejections.is_empty() {
                    (
                        ResolveInitErrorCause::UnsatisfiedRequirement,
                        ResolvePhase::Planning,
                    )
                } else if prereq_rejections.is_empty() {
                    (
                        ResolveInitErrorCause::PolicyForbidden,
                        ResolvePhase::Validating,
                    )
                } else {
                    (
                        ResolveInitErrorCause::UnsatisfiedRequirement,
                        ResolvePhase::Planning,
                    )
                };
                let mut msg = format!("required `{}` has no viable provider", req.capability);
                if !prereq_summary.is_empty() {
                    let _ = write!(msg, "; unmet prerequisites: {prereq_summary}");
                }
                if !policy_summary.is_empty() {
                    let _ = write!(msg, "; policy denied: {policy_summary}");
                }
                let mut err = ResolveInitError::new(phase, cause, msg)
                    .with_subsystem(req.capability.as_str())
                    .with_requirement(req.capability.as_str());
                let first_provider: Option<&ProviderId> = prereq_rejections
                    .first()
                    .map(|(id, _)| id)
                    .or_else(|| policy_rejections.first().map(|(id, _)| id));
                if let Some(first) = first_provider {
                    err = err.with_provider(first.as_str());
                }
                Err(err)
            }
            RequirementClass::Preferred => {
                let mut msg = format!(
                    "preferred `{}` unsatisfied — no viable provider",
                    req.capability
                );
                if !prereq_summary.is_empty() {
                    let _ = write!(msg, "; unmet prerequisites: {prereq_summary}");
                }
                if !policy_summary.is_empty() {
                    let _ = write!(msg, "; policy denied: {policy_summary}");
                }
                graph.warnings.push(ResolveWarning {
                    capability: req.capability.clone(),
                    class: RequirementClass::Preferred,
                    message: msg,
                });
                Ok(())
            }
            RequirementClass::Optional => {
                graph.skipped.push(SkippedRequirement {
                    capability: req.capability.clone(),
                    class: RequirementClass::Optional,
                    reason: format!("optional `{}` skipped — no viable provider", req.capability),
                });
                Ok(())
            }
            RequirementClass::Forbidden => unreachable!("handled earlier"),
        }
    }
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

/// Derive the availability set the resolver checks provider `requires`
/// against. Public so downstream callers can rehydrate it in isolation
/// (e.g. tests, dry-run diagnostics).
///
/// Mapping — every axis becomes a namespaced `CapabilityId`:
///
/// * `WasmFeature::CoreWasm`             → `wasm.core`
/// * `WasmFeature::BulkMemory`           → `wasm.bulk-memory`
/// * `WasmFeature::MultiValue`           → `wasm.multi-value`
/// * `WasmFeature::ReferenceTypes`       → `wasm.reference-types`
/// * `WasmFeature::Simd`                 → `wasm.simd`
/// * `WasmFeature::Threads`              → `wasm.threads`
/// * `WasmFeature::Memory64`             → `wasm.memory64`
/// * `WasmFeature::Gc`                   → `wasm.gc`
/// * `WasmFeature::Exceptions`           → `wasm.exceptions`
/// * `WasmFeature::TailCalls`            → `wasm.tail-calls`
/// * `WasmFeature::NativeComponentModel` → `wasm.native-component-model`
/// * `WasmFeature::Other(s)`             → `wasm.<s>`
/// * `host_features` entry `h`           → `host.<h>`
/// * `native_interfaces` entry `i`       → `<i>` (kept verbatim; the
///   caller has already namespaced it in WIT conventions)
///
/// The `Other` and `host.*` branches skip entries containing whitespace
/// — `CapabilityId::new` would reject them and this path is not
/// allowed to fail.
#[must_use]
pub fn machine_capability_set(machine: &MachineGraph) -> BTreeSet<CapabilityId> {
    let mut set = BTreeSet::new();
    for f in &machine.features_present {
        if let Some(id) = feature_to_capability(f) {
            set.insert(id);
        }
    }
    for h in &machine.host_features {
        if h.chars().any(char::is_whitespace) || h.is_empty() {
            continue;
        }
        if let Ok(id) = CapabilityId::new(format!("host.{h}")) {
            set.insert(id);
        }
    }
    for i in &machine.native_interfaces {
        if let Ok(id) = CapabilityId::new(i.clone()) {
            set.insert(id);
        }
    }
    // `component_model_native` is a hoisted axis on MachineGraph — mirror
    // the `NativeComponentModel` feature id so both paths converge on
    // the same capability id.
    if machine.component_model_native {
        if let Ok(id) = CapabilityId::new("wasm.native-component-model") {
            set.insert(id);
        }
    }
    set
}

fn feature_to_capability(f: &WasmFeature) -> Option<CapabilityId> {
    let s = match f {
        WasmFeature::CoreWasm => "wasm.core",
        WasmFeature::BulkMemory => "wasm.bulk-memory",
        WasmFeature::MultiValue => "wasm.multi-value",
        WasmFeature::ReferenceTypes => "wasm.reference-types",
        WasmFeature::Simd => "wasm.simd",
        WasmFeature::Threads => "wasm.threads",
        WasmFeature::Memory64 => "wasm.memory64",
        WasmFeature::Gc => "wasm.gc",
        WasmFeature::Exceptions => "wasm.exceptions",
        WasmFeature::TailCalls => "wasm.tail-calls",
        WasmFeature::NativeComponentModel => "wasm.native-component-model",
        WasmFeature::Other(name) => {
            if name.is_empty() || name.chars().any(char::is_whitespace) {
                return None;
            }
            return CapabilityId::new(format!("wasm.{name}")).ok();
        }
    };
    CapabilityId::new(s).ok()
}

/// Provenance ranking used by [`SystemResolver::resolve`]. Lower is
/// preferred. See design §10 / §20 — native and hardware-backed
/// providers win over synthesized fallbacks; software fallback is the
/// last resort.
#[must_use]
pub fn provenance_rank(p: ProviderProvenance) -> u8 {
    match p {
        ProviderProvenance::RuntimeNative => 0,
        ProviderProvenance::HardwareBacked => 1,
        ProviderProvenance::HostNative => 2,
        ProviderProvenance::HostInterface => 3,
        ProviderProvenance::Provisioned => 4,
        ProviderProvenance::WasmosService => 5,
        ProviderProvenance::Synthesized => 6,
        ProviderProvenance::SoftwareFallback => 7,
    }
}

fn build_selection_reason(
    req: &Requirement,
    chosen: &Provider,
    viable_count: usize,
    chosen_idx: usize,
    prereq_rejections: &[(ProviderId, Vec<CapabilityId>)],
    policy_rejections: &[(ProviderId, String)],
) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(format!(
        "picked `{}` for `{}` (provenance={})",
        chosen.id, req.capability, chosen.provenance
    ));
    if viable_count == 1 {
        parts.push("sole viable candidate".to_string());
    } else {
        parts.push(format!(
            "won provenance rank ({}) among {viable_count} viable, insertion index {chosen_idx}",
            chosen.provenance
        ));
    }
    if !prereq_rejections.is_empty() {
        parts.push(format!(
            "rejected on prerequisites: {}",
            render_prereq_rejections(prereq_rejections)
        ));
    }
    if !policy_rejections.is_empty() {
        parts.push(format!(
            "rejected by policy: {}",
            render_policy_rejections(policy_rejections)
        ));
    }
    parts.join("; ")
}

fn render_prereq_rejections(rejections: &[(ProviderId, Vec<CapabilityId>)]) -> String {
    if rejections.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::with_capacity(rejections.len());
    for (id, missing) in rejections {
        let names: Vec<String> = missing.iter().map(ToString::to_string).collect();
        parts.push(format!("{id} needs [{}]", names.join(", ")));
    }
    parts.join(", ")
}

fn render_policy_rejections(rejections: &[(ProviderId, String)]) -> String {
    if rejections.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::with_capacity(rejections.len());
    for (id, why) in rejections {
        parts.push(format!("{id}: {why}"));
    }
    parts.join(", ")
}

// `render_graph` moved to `wasmos-graph` alongside `ResolvedGraph`; the
// public re-export at the top of this file preserves the old
// `wasmos_resolver::system::render_graph` path.

// Suppress an accidental "unused" if downstream stops using BTreeMap;
// kept in scope because Phase 6+ will grow the graph with edges.
#[allow(dead_code)]
fn _keep_btreemap_alive() -> BTreeMap<CapabilityId, ProviderId> {
    BTreeMap::new()
}
