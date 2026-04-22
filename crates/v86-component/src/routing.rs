//! S6.0 — Endpoint selection, pools, and routing policy.
//!
//! Once S5 established invocation, trust, and resilience, the next
//! question is: given multiple eligible endpoints for a logical
//! compute attachment, which one is selected and why?
//!
//! This module defines:
//!   - Endpoint pools (logical name → candidate set)
//!   - Selection policies (how one is chosen)
//!   - Eligibility filtering (health, trust, compatibility)
//!   - Failover integration (re-resolve chooses from pool)
//!   - Selection audit (candidate set, filtered set, chosen, rejections)
//!
//! Doctrine:
//!   - Selection is deterministic given the same inputs
//!   - Unhealthy and untrusted endpoints are excluded, not deprioritized
//!   - Rejection reasons are explicit and auditable
//!   - Failover re-resolution operates on the same pool model
//!   - Explain output shows why A was chosen over B and C

use crate::trust_compute::{
    EndpointIdentity, ComponentIntegrity, TrustPolicy, TrustDecision,
    TrustFilter, TrustEvaluation, evaluate_trust,
};
use crate::resilience::EndpointHealthState;

// ----------------------------------------------------------------
// Candidate endpoint
// ----------------------------------------------------------------

/// A single candidate in an endpoint pool.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CandidateEndpoint {
    /// Endpoint identifier (e.g., "node-a/runtime-1").
    pub endpoint_id: String,
    /// Endpoint identity (may be unverified).
    pub identity: EndpointIdentity,
    /// Component running at this endpoint.
    pub component: ComponentIntegrity,
    /// Interface contract this endpoint provides.
    pub interface: String,
    /// Current observed health state.
    pub health: EndpointHealthState,
    /// Priority (lower = preferred). 0 is highest priority.
    pub priority: u32,
    /// Weight for weighted selection (higher = more traffic).
    pub weight: u32,
    /// Whether this endpoint is local (affects trust-local policy).
    pub is_local: bool,
    /// Locality hint for future locality-aware routing.
    #[serde(default)]
    pub locality: String,
}

impl CandidateEndpoint {
    pub fn new(endpoint_id: &str, interface: &str) -> Self {
        Self {
            endpoint_id: endpoint_id.into(),
            identity: EndpointIdentity::unverified(endpoint_id),
            component: ComponentIntegrity::unverified("unknown:none"),
            interface: interface.into(),
            health: EndpointHealthState::Unknown,
            priority: 100,
            weight: 1,
            is_local: false,
            locality: String::new(),
        }
    }

    pub fn with_identity(mut self, identity: EndpointIdentity) -> Self {
        self.identity = identity;
        self
    }

    pub fn with_component(mut self, component: ComponentIntegrity) -> Self {
        self.component = component;
        self
    }

    pub fn with_health(mut self, health: EndpointHealthState) -> Self {
        self.health = health;
        self
    }

    pub fn with_priority(mut self, priority: u32) -> Self {
        self.priority = priority;
        self
    }

    pub fn with_weight(mut self, weight: u32) -> Self {
        self.weight = weight;
        self
    }

    pub fn with_local(mut self, is_local: bool) -> Self {
        self.is_local = is_local;
        self
    }

    pub fn summary(&self) -> String {
        format!(
            "{}[health={}, pri={}, wt={}, {}]",
            self.endpoint_id,
            self.health.name(),
            self.priority,
            self.weight,
            if self.identity.is_verified() { "verified" } else { "unverified" },
        )
    }
}

// ----------------------------------------------------------------
// Endpoint pool
// ----------------------------------------------------------------

/// A pool of candidate endpoints for a logical compute attachment.
///
/// One logical name (e.g., "compute.analytics") may resolve to
/// multiple endpoints. The pool holds all candidates; selection
/// policy determines which one is chosen.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EndpointPool {
    /// Logical name this pool serves.
    pub logical_name: String,
    /// Required interface contract.
    pub required_interface: String,
    /// All known candidates.
    pub candidates: Vec<CandidateEndpoint>,
}

impl EndpointPool {
    pub fn new(logical_name: &str, required_interface: &str) -> Self {
        Self {
            logical_name: logical_name.into(),
            required_interface: required_interface.into(),
            candidates: Vec::new(),
        }
    }

    pub fn add(&mut self, candidate: CandidateEndpoint) {
        self.candidates.push(candidate);
    }

    pub fn size(&self) -> usize {
        self.candidates.len()
    }

    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }

    /// Find a candidate by endpoint ID.
    pub fn find(&self, endpoint_id: &str) -> Option<&CandidateEndpoint> {
        self.candidates.iter().find(|c| c.endpoint_id == endpoint_id)
    }

    /// Find a candidate by endpoint ID (mutable).
    pub fn find_mut(&mut self, endpoint_id: &str) -> Option<&mut CandidateEndpoint> {
        self.candidates.iter_mut().find(|c| c.endpoint_id == endpoint_id)
    }

    /// Remove a candidate by endpoint ID.
    pub fn remove(&mut self, endpoint_id: &str) {
        self.candidates.retain(|c| c.endpoint_id != endpoint_id);
    }

    pub fn summary(&self) -> String {
        format!(
            "pool:{} ({} candidates, interface={})",
            self.logical_name,
            self.candidates.len(),
            self.required_interface,
        )
    }
}

// ----------------------------------------------------------------
// Selection policy
// ----------------------------------------------------------------

/// How an endpoint is chosen from the eligible set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SelectionPolicy {
    /// Choose the first healthy endpoint (ordered by priority).
    FirstHealthy,
    /// Choose strictly by priority (lowest priority value wins).
    Priority,
    /// Round-robin across eligible endpoints.
    RoundRobin,
    /// Weighted random selection (higher weight = more likely).
    Weighted,
}

impl SelectionPolicy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::FirstHealthy => "first-healthy",
            Self::Priority => "priority",
            Self::RoundRobin => "round-robin",
            Self::Weighted => "weighted",
        }
    }
}

// ----------------------------------------------------------------
// Rejection reason
// ----------------------------------------------------------------

/// Why a candidate was excluded from the eligible set.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RejectionReason {
    /// Health state does not allow dispatch.
    Unhealthy { state: EndpointHealthState },
    /// Trust evaluation denied.
    TrustDenied { reason: String },
    /// Interface mismatch.
    InterfaceMismatch { expected: String, actual: String },
    /// Component identity mismatch (e.g., wrong artifact).
    ComponentMismatch { expected: String, actual: String },
    /// Explicitly excluded (e.g., just failed, being retried away from).
    Excluded { reason: String },
}

impl RejectionReason {
    pub fn summary(&self) -> String {
        match self {
            Self::Unhealthy { state } =>
                format!("unhealthy({})", state.name()),
            Self::TrustDenied { reason } =>
                format!("trust-denied({})", reason),
            Self::InterfaceMismatch { expected, actual } =>
                format!("interface-mismatch(expected={}, actual={})", expected, actual),
            Self::ComponentMismatch { expected, actual } =>
                format!("component-mismatch(expected={}, actual={})", expected, actual),
            Self::Excluded { reason } =>
                format!("excluded({})", reason),
        }
    }
}

/// A candidate with its rejection reason (if rejected).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EvaluatedCandidate {
    pub endpoint_id: String,
    pub eligible: bool,
    pub rejection: Option<RejectionReason>,
    pub trust_evaluation: Option<TrustEvaluation>,
}

// ----------------------------------------------------------------
// Eligibility filtering
// ----------------------------------------------------------------

/// Filter candidates by health, trust, and compatibility.
/// Returns (eligible, rejected) sets.
pub fn filter_eligible(
    pool: &EndpointPool,
    trust_policy: TrustPolicy,
    trust_filter: Option<&TrustFilter>,
    required_component: Option<&str>,
    exclude_endpoints: &[String],
) -> Vec<EvaluatedCandidate> {
    let mut evaluated = Vec::new();

    for candidate in &pool.candidates {
        // Check explicit exclusion
        if exclude_endpoints.contains(&candidate.endpoint_id) {
            evaluated.push(EvaluatedCandidate {
                endpoint_id: candidate.endpoint_id.clone(),
                eligible: false,
                rejection: Some(RejectionReason::Excluded {
                    reason: "explicitly excluded for this selection".into(),
                }),
                trust_evaluation: None,
            });
            continue;
        }

        // Check health
        if !candidate.health.allows_dispatch() {
            evaluated.push(EvaluatedCandidate {
                endpoint_id: candidate.endpoint_id.clone(),
                eligible: false,
                rejection: Some(RejectionReason::Unhealthy {
                    state: candidate.health,
                }),
                trust_evaluation: None,
            });
            continue;
        }

        // Check interface compatibility
        if !pool.required_interface.is_empty()
            && !candidate.interface.is_empty()
            && candidate.interface != pool.required_interface
        {
            evaluated.push(EvaluatedCandidate {
                endpoint_id: candidate.endpoint_id.clone(),
                eligible: false,
                rejection: Some(RejectionReason::InterfaceMismatch {
                    expected: pool.required_interface.clone(),
                    actual: candidate.interface.clone(),
                }),
                trust_evaluation: None,
            });
            continue;
        }

        // Check component identity compatibility
        if let Some(required) = required_component {
            if !required.is_empty()
                && !candidate.component.artifact_id.is_empty()
                && candidate.component.artifact_id != "unknown:none"
                && candidate.component.artifact_id != required
            {
                evaluated.push(EvaluatedCandidate {
                    endpoint_id: candidate.endpoint_id.clone(),
                    eligible: false,
                    rejection: Some(RejectionReason::ComponentMismatch {
                        expected: required.into(),
                        actual: candidate.component.artifact_id.clone(),
                    }),
                    trust_evaluation: None,
                });
                continue;
            }
        }

        // Check trust
        let trust_eval = evaluate_trust(
            trust_policy,
            &candidate.identity,
            &candidate.component,
            trust_filter,
            candidate.is_local,
        );

        if !trust_eval.decision.is_allowed() {
            evaluated.push(EvaluatedCandidate {
                endpoint_id: candidate.endpoint_id.clone(),
                eligible: false,
                rejection: Some(RejectionReason::TrustDenied {
                    reason: trust_eval.reason.clone(),
                }),
                trust_evaluation: Some(trust_eval),
            });
            continue;
        }

        // Passed all checks
        evaluated.push(EvaluatedCandidate {
            endpoint_id: candidate.endpoint_id.clone(),
            eligible: true,
            rejection: None,
            trust_evaluation: Some(trust_eval),
        });
    }

    evaluated
}

// ----------------------------------------------------------------
// Selection result
// ----------------------------------------------------------------

/// Full audit of an endpoint selection.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SelectionResult {
    /// Pool that was queried.
    pub pool_name: String,
    /// Selection policy used.
    pub policy: SelectionPolicy,
    /// Total candidates in pool.
    pub total_candidates: usize,
    /// Candidates that passed eligibility.
    pub eligible_count: usize,
    /// Candidates rejected with reasons.
    pub rejected: Vec<EvaluatedCandidate>,
    /// The selected endpoint (if any).
    pub selected: Option<String>,
    /// Why this endpoint was selected.
    pub selection_reason: String,
    /// Whether selection succeeded.
    pub success: bool,
}

impl SelectionResult {
    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "selection: {} (policy={}, {}/{} eligible)",
            self.pool_name, self.policy.name(),
            self.eligible_count, self.total_candidates,
        ));
        if let Some(ref ep) = self.selected {
            lines.push(format!("  selected: {} — {}", ep, self.selection_reason));
        } else {
            lines.push(format!("  selected: none — {}", self.selection_reason));
        }
        if !self.rejected.is_empty() {
            lines.push(format!("  rejected ({}):", self.rejected.len()));
            for r in &self.rejected {
                if let Some(ref reason) = r.rejection {
                    lines.push(format!("    {} — {}", r.endpoint_id, reason.summary()));
                }
            }
        }
        lines.join("\n")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Selection execution
// ----------------------------------------------------------------

/// Round-robin counter (per pool, maintained externally).
static RR_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Select an endpoint from a pool using the given policy.
pub fn select_endpoint(
    pool: &EndpointPool,
    policy: SelectionPolicy,
    trust_policy: TrustPolicy,
    trust_filter: Option<&TrustFilter>,
    required_component: Option<&str>,
    exclude_endpoints: &[String],
) -> SelectionResult {
    let evaluated = filter_eligible(
        pool, trust_policy, trust_filter, required_component, exclude_endpoints,
    );

    let eligible: Vec<&EvaluatedCandidate> = evaluated.iter()
        .filter(|e| e.eligible)
        .collect();
    let rejected: Vec<EvaluatedCandidate> = evaluated.iter()
        .filter(|e| !e.eligible)
        .cloned()
        .collect();

    let total_candidates = pool.candidates.len();
    let eligible_count = eligible.len();

    if eligible.is_empty() {
        return SelectionResult {
            pool_name: pool.logical_name.clone(),
            policy,
            total_candidates,
            eligible_count: 0,
            rejected,
            selected: None,
            selection_reason: "no eligible candidates".into(),
            success: false,
        };
    }

    // Build eligible candidate references from pool (need priority/weight)
    let eligible_candidates: Vec<&CandidateEndpoint> = eligible.iter()
        .filter_map(|e| pool.find(&e.endpoint_id))
        .collect();

    let (selected_id, reason) = match policy {
        SelectionPolicy::FirstHealthy => {
            // Sort by priority, pick first
            let mut sorted = eligible_candidates.clone();
            sorted.sort_by_key(|c| c.priority);
            let chosen = sorted[0];
            (
                chosen.endpoint_id.clone(),
                format!("first-healthy: lowest priority={}", chosen.priority),
            )
        }

        SelectionPolicy::Priority => {
            let mut sorted = eligible_candidates.clone();
            sorted.sort_by_key(|c| c.priority);
            let chosen = sorted[0];
            (
                chosen.endpoint_id.clone(),
                format!("priority: pri={}", chosen.priority),
            )
        }

        SelectionPolicy::RoundRobin => {
            let idx = RR_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let chosen = eligible_candidates[idx as usize % eligible_candidates.len()];
            (
                chosen.endpoint_id.clone(),
                format!("round-robin: index={}", idx % eligible_candidates.len() as u64),
            )
        }

        SelectionPolicy::Weighted => {
            let total_weight: u64 = eligible_candidates.iter()
                .map(|c| c.weight as u64)
                .sum();
            if total_weight == 0 {
                let chosen = &eligible_candidates[0];
                (
                    chosen.endpoint_id.clone(),
                    "weighted: all weights zero, fallback to first".into(),
                )
            } else {
                // Deterministic weighted selection using counter
                let counter = RR_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let target = counter % total_weight;
                let mut cumulative = 0u64;
                let mut chosen = &eligible_candidates[0];
                for c in &eligible_candidates {
                    cumulative += c.weight as u64;
                    if target < cumulative {
                        chosen = c;
                        break;
                    }
                }
                (
                    chosen.endpoint_id.clone(),
                    format!("weighted: wt={}/{}", chosen.weight, total_weight),
                )
            }
        }
    };

    SelectionResult {
        pool_name: pool.logical_name.clone(),
        policy,
        total_candidates,
        eligible_count,
        rejected,
        selected: Some(selected_id),
        selection_reason: reason,
        success: true,
    }
}

// ----------------------------------------------------------------
// Failover re-selection
// ----------------------------------------------------------------

/// Re-select after a failure, excluding the previously failed endpoint.
///
/// This is the integration point between S5.4 failover (ReResolve)
/// and S6.0 pool selection. When failover_for_failure returns
/// ReResolve, the system calls this to pick an alternate from the
/// same pool.
pub fn failover_select(
    pool: &EndpointPool,
    policy: SelectionPolicy,
    trust_policy: TrustPolicy,
    trust_filter: Option<&TrustFilter>,
    required_component: Option<&str>,
    failed_endpoint: &str,
) -> SelectionResult {
    select_endpoint(
        pool, policy, trust_policy, trust_filter,
        required_component,
        &[failed_endpoint.into()],
    )
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust_compute::{EndpointIdentity, ComponentIntegrity};

    fn local_healthy_candidate(id: &str, interface: &str, priority: u32) -> CandidateEndpoint {
        CandidateEndpoint::new(id, interface)
            .with_health(EndpointHealthState::Healthy)
            .with_priority(priority)
            .with_local(true)
    }

    fn verified_candidate(id: &str, interface: &str, priority: u32) -> CandidateEndpoint {
        CandidateEndpoint::new(id, interface)
            .with_identity(EndpointIdentity::verified(id, &format!("fp-{}", id), "ca-root"))
            .with_component(ComponentIntegrity::fully_verified("sha256:abc", "signer", "sig"))
            .with_health(EndpointHealthState::Healthy)
            .with_priority(priority)
    }

    fn test_pool() -> EndpointPool {
        let mut pool = EndpointPool::new("compute.analytics", "wasi:http/handler");
        pool.add(local_healthy_candidate("ep-a", "wasi:http/handler", 10));
        pool.add(local_healthy_candidate("ep-b", "wasi:http/handler", 20));
        pool.add(local_healthy_candidate("ep-c", "wasi:http/handler", 30));
        pool
    }

    // -- Pool basics --

    #[test]
    fn pool_add_and_find() {
        let pool = test_pool();
        assert_eq!(pool.size(), 3);
        assert!(pool.find("ep-a").is_some());
        assert!(pool.find("ep-z").is_none());
    }

    #[test]
    fn pool_remove() {
        let mut pool = test_pool();
        pool.remove("ep-b");
        assert_eq!(pool.size(), 2);
        assert!(pool.find("ep-b").is_none());
    }

    // -- First-healthy selection --

    #[test]
    fn first_healthy_selects_lowest_priority() {
        let pool = test_pool();
        let result = select_endpoint(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Permissive, None, None, &[],
        );
        assert!(result.success);
        assert_eq!(result.selected.as_deref(), Some("ep-a"));
        assert_eq!(result.eligible_count, 3);
    }

    #[test]
    fn first_healthy_skips_unhealthy() {
        let mut pool = test_pool();
        pool.find_mut("ep-a").unwrap().health = EndpointHealthState::Unreachable;
        let result = select_endpoint(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Permissive, None, None, &[],
        );
        assert!(result.success);
        assert_eq!(result.selected.as_deref(), Some("ep-b"));
        assert_eq!(result.eligible_count, 2);
        assert_eq!(result.rejected.len(), 1);
    }

    // -- Priority selection --

    #[test]
    fn priority_selects_lowest_value() {
        let mut pool = EndpointPool::new("compute.db", "wasi:sql/query");
        pool.add(local_healthy_candidate("ep-high", "wasi:sql/query", 100));
        pool.add(local_healthy_candidate("ep-low", "wasi:sql/query", 1));
        pool.add(local_healthy_candidate("ep-mid", "wasi:sql/query", 50));

        let result = select_endpoint(
            &pool, SelectionPolicy::Priority,
            TrustPolicy::Permissive, None, None, &[],
        );
        assert_eq!(result.selected.as_deref(), Some("ep-low"));
    }

    // -- Round-robin selection --

    #[test]
    fn round_robin_cycles() {
        let pool = test_pool();
        let mut seen = Vec::new();
        for _ in 0..6 {
            let result = select_endpoint(
                &pool, SelectionPolicy::RoundRobin,
                TrustPolicy::Permissive, None, None, &[],
            );
            seen.push(result.selected.unwrap());
        }
        // Should cycle through all three
        assert!(seen.contains(&"ep-a".to_string()));
        assert!(seen.contains(&"ep-b".to_string()));
        assert!(seen.contains(&"ep-c".to_string()));
    }

    // -- Weighted selection --

    #[test]
    fn weighted_respects_weights() {
        let mut pool = EndpointPool::new("compute.ml", "wasi:ml/infer");
        let mut heavy = local_healthy_candidate("ep-heavy", "wasi:ml/infer", 10);
        heavy.weight = 90;
        let mut light = local_healthy_candidate("ep-light", "wasi:ml/infer", 10);
        light.weight = 10;
        pool.add(heavy);
        pool.add(light);

        // Run many selections and verify heavy gets more
        let mut heavy_count = 0;
        for _ in 0..100 {
            let result = select_endpoint(
                &pool, SelectionPolicy::Weighted,
                TrustPolicy::Permissive, None, None, &[],
            );
            if result.selected.as_deref() == Some("ep-heavy") {
                heavy_count += 1;
            }
        }
        // With 90/10 weight, heavy should get ~90 of 100
        assert!(heavy_count >= 80, "heavy got {} of 100", heavy_count);
    }

    // -- Eligibility filtering --

    #[test]
    fn unhealthy_excluded() {
        let mut pool = test_pool();
        pool.find_mut("ep-a").unwrap().health = EndpointHealthState::Unreachable;
        pool.find_mut("ep-b").unwrap().health = EndpointHealthState::Denied;

        let result = select_endpoint(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Permissive, None, None, &[],
        );
        assert!(result.success);
        assert_eq!(result.selected.as_deref(), Some("ep-c"));
        assert_eq!(result.rejected.len(), 2);
    }

    #[test]
    fn interface_mismatch_excluded() {
        let mut pool = EndpointPool::new("compute.db", "wasi:sql/query");
        pool.add(local_healthy_candidate("ep-right", "wasi:sql/query", 10));
        pool.add(local_healthy_candidate("ep-wrong", "wasi:http/handler", 5));

        let result = select_endpoint(
            &pool, SelectionPolicy::Priority,
            TrustPolicy::Permissive, None, None, &[],
        );
        assert!(result.success);
        assert_eq!(result.selected.as_deref(), Some("ep-right"));
        assert_eq!(result.rejected.len(), 1);
    }

    #[test]
    fn trust_denied_excluded_in_strict() {
        let mut pool = EndpointPool::new("compute.secure", "wasi:http/handler");
        // Unverified endpoint — strict will reject
        pool.add(CandidateEndpoint::new("ep-unverified", "wasi:http/handler")
            .with_health(EndpointHealthState::Healthy));
        // Verified endpoint — strict will accept
        pool.add(verified_candidate("ep-verified", "wasi:http/handler", 10));

        let result = select_endpoint(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Strict, None, None, &[],
        );
        assert!(result.success);
        assert_eq!(result.selected.as_deref(), Some("ep-verified"));
        assert_eq!(result.rejected.len(), 1);
    }

    #[test]
    fn all_rejected_returns_no_selection() {
        let mut pool = test_pool();
        for c in &mut pool.candidates {
            c.health = EndpointHealthState::Unreachable;
        }

        let result = select_endpoint(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Permissive, None, None, &[],
        );
        assert!(!result.success);
        assert!(result.selected.is_none());
        assert_eq!(result.rejected.len(), 3);
    }

    #[test]
    fn empty_pool_returns_no_selection() {
        let pool = EndpointPool::new("compute.empty", "wasi:http/handler");
        let result = select_endpoint(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Permissive, None, None, &[],
        );
        assert!(!result.success);
        assert!(result.selected.is_none());
    }

    // -- Component identity filtering --

    #[test]
    fn component_mismatch_excluded() {
        let mut pool = EndpointPool::new("compute.db", "wasi:sql/query");
        pool.add(local_healthy_candidate("ep-a", "wasi:sql/query", 10)
            .with_component(ComponentIntegrity::unverified("sha256:correct")));
        pool.add(local_healthy_candidate("ep-b", "wasi:sql/query", 5)
            .with_component(ComponentIntegrity::unverified("sha256:wrong")));

        let result = select_endpoint(
            &pool, SelectionPolicy::Priority,
            TrustPolicy::Permissive, None,
            Some("sha256:correct"), &[],
        );
        assert!(result.success);
        assert_eq!(result.selected.as_deref(), Some("ep-a"));
        assert_eq!(result.rejected.len(), 1);
    }

    // -- Explicit exclusion --

    #[test]
    fn excluded_endpoint_rejected() {
        let pool = test_pool();
        let result = select_endpoint(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Permissive, None, None,
            &["ep-a".into()],
        );
        assert!(result.success);
        assert_eq!(result.selected.as_deref(), Some("ep-b"));
    }

    // -- Failover re-selection --

    #[test]
    fn failover_excludes_failed_endpoint() {
        let pool = test_pool();
        let result = failover_select(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Permissive, None, None,
            "ep-a",
        );
        assert!(result.success);
        assert_eq!(result.selected.as_deref(), Some("ep-b"));
        // ep-a should be in rejected list
        assert!(result.rejected.iter().any(|r| r.endpoint_id == "ep-a"));
    }

    #[test]
    fn failover_with_no_alternates_fails() {
        let mut pool = EndpointPool::new("compute.solo", "wasi:http/handler");
        pool.add(local_healthy_candidate("ep-only", "wasi:http/handler", 10));

        let result = failover_select(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Permissive, None, None,
            "ep-only",
        );
        assert!(!result.success);
        assert!(result.selected.is_none());
    }

    // -- Explain output --

    #[test]
    fn explain_shows_selection_chain() {
        let mut pool = test_pool();
        pool.find_mut("ep-c").unwrap().health = EndpointHealthState::Unreachable;

        let result = select_endpoint(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Permissive, None, None, &[],
        );
        let explain = result.explain();
        assert!(explain.contains("compute.analytics"));
        assert!(explain.contains("first-healthy"));
        assert!(explain.contains("2/3 eligible"));
        assert!(explain.contains("ep-a"));
        assert!(explain.contains("rejected (1)"));
        assert!(explain.contains("ep-c"));
        assert!(explain.contains("unhealthy"));
    }

    #[test]
    fn explain_shows_trust_rejection() {
        let mut pool = EndpointPool::new("compute.secure", "wasi:http/handler");
        pool.add(CandidateEndpoint::new("ep-unverified", "wasi:http/handler")
            .with_health(EndpointHealthState::Healthy));

        let result = select_endpoint(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Strict, None, None, &[],
        );
        let explain = result.explain();
        assert!(explain.contains("trust-denied"));
        assert!(explain.contains("0/1 eligible"));
    }

    // -- Trust filter integration --

    #[test]
    fn deny_list_excludes_from_pool() {
        let mut pool = EndpointPool::new("compute.filtered", "wasi:http/handler");
        pool.add(verified_candidate("ep-a", "wasi:http/handler", 10));
        pool.add(verified_candidate("ep-b", "wasi:http/handler", 20));

        let filter = TrustFilter {
            denied_endpoints: vec!["fp-ep-a".into()],
            ..Default::default()
        };

        let result = select_endpoint(
            &pool, SelectionPolicy::FirstHealthy,
            TrustPolicy::Strict, Some(&filter), None, &[],
        );
        assert!(result.success);
        assert_eq!(result.selected.as_deref(), Some("ep-b"));
    }
}
