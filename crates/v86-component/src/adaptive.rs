//! S6.3 — Adaptive control and policy reactions.
//!
//! S6.2 detects conditions. This module defines what the system
//! may do in response — bounded, auditable, reversible reactions.
//!
//! Doctrine:
//!   - No silent self-healing magic
//!   - All reactions are policy-enabled (opt-in, not default)
//!   - Every reaction is reversible
//!   - Every reaction is explainable and auditable
//!   - Trust violations remain conservative
//!   - PoolExhausted gets no automatic magic — only explicit policy
//!   - The action set is narrow and explicit

use crate::observability::AlertCondition;

// ----------------------------------------------------------------
// Reaction types
// ----------------------------------------------------------------

/// The narrow set of permissible automatic reactions.
///
/// Each reaction modifies routing or scheduling behavior in a
/// bounded, reversible way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReactionType {
    /// Remove endpoint from eligible set for a cooldown period.
    QuarantineEndpoint,
    /// Reduce endpoint weight in weighted selection.
    LowerWeight,
    /// Reduce concurrency limits for the affected pool.
    TightenConcurrency,
    /// Reject new requests at the pool boundary (load shedding).
    ShedLoad,
    /// Escalate trust policy or harden deny lists.
    HardenTrust,
    /// Reduce endpoint priority (de-preference without quarantine).
    DepreferEndpoint,
}

impl ReactionType {
    pub fn name(&self) -> &'static str {
        match self {
            Self::QuarantineEndpoint => "quarantine-endpoint",
            Self::LowerWeight => "lower-weight",
            Self::TightenConcurrency => "tighten-concurrency",
            Self::ShedLoad => "shed-load",
            Self::HardenTrust => "harden-trust",
            Self::DepreferEndpoint => "deprefer-endpoint",
        }
    }

    /// Whether this reaction affects a single endpoint or the whole pool.
    pub fn scope(&self) -> ReactionScope {
        match self {
            Self::QuarantineEndpoint
            | Self::LowerWeight
            | Self::DepreferEndpoint => ReactionScope::Endpoint,
            Self::TightenConcurrency
            | Self::ShedLoad
            | Self::HardenTrust => ReactionScope::Pool,
        }
    }
}

/// Scope of a reaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReactionScope {
    Endpoint,
    Pool,
}

// ----------------------------------------------------------------
// Trigger-to-reaction mapping
// ----------------------------------------------------------------

/// Default mapping from alert condition to permissible reaction.
///
/// This is the doctrine: each condition has a prescribed reaction
/// type. The policy decides whether that reaction is enabled.
pub fn default_reaction_for(condition: AlertCondition) -> Option<ReactionType> {
    match condition {
        AlertCondition::EndpointFlapping => Some(ReactionType::QuarantineEndpoint),
        AlertCondition::SustainedSaturation => Some(ReactionType::ShedLoad),
        AlertCondition::RepeatedTrustDenials => Some(ReactionType::HardenTrust),
        AlertCondition::QueueStarvation => Some(ReactionType::TightenConcurrency),
        AlertCondition::FailoverChurn => Some(ReactionType::DepreferEndpoint),
        // PoolExhausted: no automatic magic — critical state requires
        // explicit operator or higher-level policy intervention.
        AlertCondition::PoolExhausted => None,
    }
}

// ----------------------------------------------------------------
// Reaction policy
// ----------------------------------------------------------------

/// Policy governing which automatic reactions are permitted.
///
/// All reactions are opt-in. Nothing fires unless explicitly enabled.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReactionPolicy {
    /// Which reaction types are enabled.
    pub enabled: Vec<ReactionType>,
    /// Cooldown before the same reaction can fire again on the
    /// same target (ms).
    pub cooldown_ms: u64,
    /// Maximum number of active reactions per pool.
    pub max_active_per_pool: u32,
    /// Whether operator override can force-clear reactions.
    pub allow_operator_override: bool,
}

impl ReactionPolicy {
    /// Conservative default: nothing enabled.
    pub fn disabled() -> Self {
        Self {
            enabled: Vec::new(),
            cooldown_ms: 60_000,
            max_active_per_pool: 5,
            allow_operator_override: true,
        }
    }

    /// Enable specific reactions.
    pub fn with_enabled(mut self, reactions: Vec<ReactionType>) -> Self {
        self.enabled = reactions;
        self
    }

    /// Enable all reactions.
    pub fn all_enabled() -> Self {
        Self {
            enabled: vec![
                ReactionType::QuarantineEndpoint,
                ReactionType::LowerWeight,
                ReactionType::TightenConcurrency,
                ReactionType::ShedLoad,
                ReactionType::HardenTrust,
                ReactionType::DepreferEndpoint,
            ],
            cooldown_ms: 60_000,
            max_active_per_pool: 10,
            allow_operator_override: true,
        }
    }

    /// Check if a reaction type is enabled.
    pub fn is_enabled(&self, reaction: ReactionType) -> bool {
        self.enabled.contains(&reaction)
    }

    pub fn summary(&self) -> String {
        let names: Vec<&str> = self.enabled.iter().map(|r| r.name()).collect();
        format!(
            "policy: enabled=[{}], cooldown={}ms, max_active={}",
            names.join(", "), self.cooldown_ms, self.max_active_per_pool,
        )
    }
}

// ----------------------------------------------------------------
// Quarantine lifecycle
// ----------------------------------------------------------------

/// State of an endpoint quarantine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QuarantinePhase {
    /// Endpoint is quarantined — excluded from selection.
    Active,
    /// Cooldown expired — endpoint enters probation.
    /// Limited traffic allowed to test recovery.
    Probation,
    /// Probation passed — endpoint restored to normal.
    Cleared,
    /// Operator manually overrode the quarantine.
    OverrideCleared,
}

impl QuarantinePhase {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Probation => "probation",
            Self::Cleared => "cleared",
            Self::OverrideCleared => "override-cleared",
        }
    }

    /// Whether the endpoint should be excluded from selection.
    pub fn is_excluded(&self) -> bool {
        matches!(self, Self::Active)
    }

    /// Whether the endpoint is in a limited-traffic state.
    pub fn is_limited(&self) -> bool {
        matches!(self, Self::Probation)
    }
}

/// Full quarantine record for an endpoint.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct QuarantineRecord {
    /// Endpoint being quarantined.
    pub endpoint_id: String,
    /// Pool this endpoint belongs to.
    pub pool_name: String,
    /// Current phase.
    pub phase: QuarantinePhase,
    /// Condition that triggered quarantine.
    pub trigger: AlertCondition,
    /// Evidence string (from ActiveCondition.detail).
    pub evidence: String,
    /// When quarantine was entered.
    pub entered_at_ms: u64,
    /// Cooldown duration (ms).
    pub cooldown_ms: u64,
    /// Probation duration (ms) — limited traffic after cooldown.
    pub probation_ms: u64,
    /// Successes required during probation to clear.
    pub probation_successes_needed: u32,
    /// Successes observed during probation.
    pub probation_successes: u32,
}

impl QuarantineRecord {
    pub fn new(
        endpoint_id: &str,
        pool_name: &str,
        trigger: AlertCondition,
        evidence: &str,
        now_ms: u64,
        cooldown_ms: u64,
    ) -> Self {
        Self {
            endpoint_id: endpoint_id.into(),
            pool_name: pool_name.into(),
            phase: QuarantinePhase::Active,
            trigger,
            evidence: evidence.into(),
            entered_at_ms: now_ms,
            cooldown_ms,
            probation_ms: cooldown_ms / 2,
            probation_successes_needed: 3,
            probation_successes: 0,
        }
    }

    /// Advance quarantine state based on elapsed time and observations.
    pub fn advance(&mut self, now_ms: u64) -> QuarantinePhase {
        match self.phase {
            QuarantinePhase::Active => {
                if now_ms >= self.entered_at_ms + self.cooldown_ms {
                    self.phase = QuarantinePhase::Probation;
                }
            }
            QuarantinePhase::Probation => {
                // Check if probation time expired
                let probation_start = self.entered_at_ms + self.cooldown_ms;
                if now_ms >= probation_start + self.probation_ms {
                    // Time expired: clear if enough successes, else re-quarantine
                    if self.probation_successes >= self.probation_successes_needed {
                        self.phase = QuarantinePhase::Cleared;
                    } else {
                        // Re-enter active quarantine
                        self.phase = QuarantinePhase::Active;
                        self.entered_at_ms = now_ms;
                        self.probation_successes = 0;
                    }
                }
            }
            QuarantinePhase::Cleared | QuarantinePhase::OverrideCleared => {
                // Terminal states — no further transitions
            }
        }
        self.phase
    }

    /// Record a successful invocation during probation.
    pub fn record_probation_success(&mut self) {
        if self.phase == QuarantinePhase::Probation {
            self.probation_successes += 1;
            if self.probation_successes >= self.probation_successes_needed {
                self.phase = QuarantinePhase::Cleared;
            }
        }
    }

    /// Operator override: force-clear the quarantine.
    pub fn operator_override(&mut self) {
        self.phase = QuarantinePhase::OverrideCleared;
    }

    pub fn explain(&self) -> String {
        format!(
            "quarantine: {} [{}] trigger={}, evidence='{}', entered={}ms, cooldown={}ms",
            self.endpoint_id, self.phase.name(),
            self.trigger.name(), self.evidence,
            self.entered_at_ms, self.cooldown_ms,
        )
    }
}

// ----------------------------------------------------------------
// Reaction record (audit artifact)
// ----------------------------------------------------------------

/// Audit record for an automatic reaction.
///
/// Every reaction emits this record answering:
///   - which condition fired
///   - what evidence supported it
///   - which policy allowed the action
///   - what action was taken
///   - when it will be reconsidered
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReactionRecord {
    /// Condition that triggered the reaction.
    pub condition: AlertCondition,
    /// Evidence string from condition detection.
    pub evidence: String,
    /// Target (endpoint ID or pool name).
    pub target: String,
    /// Reaction type taken.
    pub reaction: ReactionType,
    /// Whether policy allowed the reaction.
    pub policy_allowed: bool,
    /// Whether the reaction was actually applied.
    pub applied: bool,
    /// Reason if not applied (policy disabled, cooldown, max active).
    pub reason: String,
    /// When this reaction was evaluated.
    pub evaluated_at: String,
    /// When the reaction will be reconsidered (ms from epoch).
    pub reconsider_at_ms: u64,
}

impl ReactionRecord {
    pub fn explain(&self) -> String {
        let status = if self.applied { "applied" } else { "skipped" };
        format!(
            "reaction: {} → {} [{}] target={}, evidence='{}', reason='{}'",
            self.condition.name(), self.reaction.name(), status,
            self.target, self.evidence, self.reason,
        )
    }
}

// ----------------------------------------------------------------
// Active reaction state
// ----------------------------------------------------------------

/// An active reaction currently in effect.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ActiveReaction {
    pub target: String,
    pub pool_name: String,
    pub reaction: ReactionType,
    pub condition: AlertCondition,
    pub applied_at_ms: u64,
    pub reconsider_at_ms: u64,
}

impl ActiveReaction {
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.reconsider_at_ms
    }

    pub fn summary(&self) -> String {
        format!(
            "{} on {} (pool={}, trigger={}, reconsider={}ms)",
            self.reaction.name(), self.target, self.pool_name,
            self.condition.name(), self.reconsider_at_ms,
        )
    }
}

// ----------------------------------------------------------------
// Reaction evaluator
// ----------------------------------------------------------------

/// Manages active reactions and evaluates new conditions against policy.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReactionEngine {
    /// Active reactions currently in effect.
    pub active: Vec<ActiveReaction>,
    /// Quarantined endpoints.
    pub quarantines: Vec<QuarantineRecord>,
    /// Audit log of all reaction evaluations.
    #[serde(skip)]
    pub audit_log: Vec<ReactionRecord>,
}

impl ReactionEngine {
    pub fn new() -> Self {
        Self {
            active: Vec::new(),
            quarantines: Vec::new(),
            audit_log: Vec::new(),
        }
    }

    /// Evaluate a detected condition and potentially apply a reaction.
    pub fn evaluate(
        &mut self,
        condition: AlertCondition,
        target: &str,
        pool_name: &str,
        evidence: &str,
        policy: &ReactionPolicy,
        now_ms: u64,
    ) -> ReactionRecord {
        let now_str = format!("{}ms", now_ms);

        // Determine prescribed reaction
        let reaction = match default_reaction_for(condition) {
            Some(r) => r,
            None => {
                let record = ReactionRecord {
                    condition,
                    evidence: evidence.into(),
                    target: target.into(),
                    reaction: ReactionType::QuarantineEndpoint, // placeholder
                    policy_allowed: false,
                    applied: false,
                    reason: "no automatic reaction defined for this condition".into(),
                    evaluated_at: now_str,
                    reconsider_at_ms: 0,
                };
                self.audit_log.push(record.clone());
                return record;
            }
        };

        // Check if policy enables this reaction
        if !policy.is_enabled(reaction) {
            let record = ReactionRecord {
                condition,
                evidence: evidence.into(),
                target: target.into(),
                reaction,
                policy_allowed: false,
                applied: false,
                reason: format!("{} is not enabled in policy", reaction.name()),
                evaluated_at: now_str,
                reconsider_at_ms: 0,
            };
            self.audit_log.push(record.clone());
            return record;
        }

        // Check cooldown: is there a recent reaction on the same target?
        let in_cooldown = self.active.iter().any(|a|
            a.target == target
            && a.reaction == reaction
            && !a.is_expired(now_ms)
        );
        if in_cooldown {
            let record = ReactionRecord {
                condition,
                evidence: evidence.into(),
                target: target.into(),
                reaction,
                policy_allowed: true,
                applied: false,
                reason: "reaction still in cooldown on this target".into(),
                evaluated_at: now_str,
                reconsider_at_ms: 0,
            };
            self.audit_log.push(record.clone());
            return record;
        }

        // Check max active per pool
        let pool_active = self.active.iter()
            .filter(|a| a.pool_name == pool_name && !a.is_expired(now_ms))
            .count() as u32;
        if pool_active >= policy.max_active_per_pool {
            let record = ReactionRecord {
                condition,
                evidence: evidence.into(),
                target: target.into(),
                reaction,
                policy_allowed: true,
                applied: false,
                reason: format!(
                    "max active reactions ({}) reached for pool {}",
                    policy.max_active_per_pool, pool_name,
                ),
                evaluated_at: now_str,
                reconsider_at_ms: 0,
            };
            self.audit_log.push(record.clone());
            return record;
        }

        // Apply the reaction
        let reconsider_at = now_ms + policy.cooldown_ms;

        self.active.push(ActiveReaction {
            target: target.into(),
            pool_name: pool_name.into(),
            reaction,
            condition,
            applied_at_ms: now_ms,
            reconsider_at_ms: reconsider_at,
        });

        // If quarantine, create quarantine record
        if reaction == ReactionType::QuarantineEndpoint {
            self.quarantines.push(QuarantineRecord::new(
                target, pool_name, condition, evidence,
                now_ms, policy.cooldown_ms,
            ));
        }

        let record = ReactionRecord {
            condition,
            evidence: evidence.into(),
            target: target.into(),
            reaction,
            policy_allowed: true,
            applied: true,
            reason: format!("condition {} triggered {}", condition.name(), reaction.name()),
            evaluated_at: now_str,
            reconsider_at_ms: reconsider_at,
        };
        self.audit_log.push(record.clone());
        record
    }

    /// Advance all quarantine lifecycles.
    pub fn advance_quarantines(&mut self, now_ms: u64) {
        for q in &mut self.quarantines {
            q.advance(now_ms);
        }
    }

    /// Remove expired reactions and cleared quarantines.
    pub fn gc(&mut self, now_ms: u64) {
        self.active.retain(|a| !a.is_expired(now_ms));
        self.quarantines.retain(|q|
            q.phase != QuarantinePhase::Cleared
            && q.phase != QuarantinePhase::OverrideCleared
        );
    }

    /// Check if an endpoint is currently quarantined.
    pub fn is_quarantined(&self, endpoint_id: &str) -> bool {
        self.quarantines.iter().any(|q|
            q.endpoint_id == endpoint_id && q.phase.is_excluded()
        )
    }

    /// Check if an endpoint is in probation.
    pub fn is_in_probation(&self, endpoint_id: &str) -> bool {
        self.quarantines.iter().any(|q|
            q.endpoint_id == endpoint_id && q.phase.is_limited()
        )
    }

    /// Get quarantine record for an endpoint (if any).
    pub fn quarantine_for(&self, endpoint_id: &str) -> Option<&QuarantineRecord> {
        self.quarantines.iter().find(|q| q.endpoint_id == endpoint_id)
    }

    /// Get mutable quarantine record for an endpoint.
    pub fn quarantine_for_mut(&mut self, endpoint_id: &str) -> Option<&mut QuarantineRecord> {
        self.quarantines.iter_mut().find(|q| q.endpoint_id == endpoint_id)
    }

    /// Operator override: clear a quarantine.
    pub fn operator_clear_quarantine(&mut self, endpoint_id: &str) -> bool {
        if let Some(q) = self.quarantine_for_mut(endpoint_id) {
            q.operator_override();
            true
        } else {
            false
        }
    }

    /// Active reaction count for a pool.
    pub fn active_count_for_pool(&self, pool_name: &str, now_ms: u64) -> usize {
        self.active.iter()
            .filter(|a| a.pool_name == pool_name && !a.is_expired(now_ms))
            .count()
    }

    /// Operator-readable report of current state.
    pub fn report(&self) -> String {
        let mut lines = Vec::new();
        lines.push("=== Adaptive Control ===".into());

        if self.active.is_empty() {
            lines.push("  no active reactions".into());
        } else {
            lines.push(format!("  active reactions: {}", self.active.len()));
            for a in &self.active {
                lines.push(format!("    {}", a.summary()));
            }
        }

        if !self.quarantines.is_empty() {
            lines.push(String::new());
            lines.push(format!("  quarantines: {}", self.quarantines.len()));
            for q in &self.quarantines {
                lines.push(format!("    {}", q.explain()));
            }
        }

        lines.join("\n")
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn all_policy() -> ReactionPolicy {
        ReactionPolicy::all_enabled()
    }

    fn disabled_policy() -> ReactionPolicy {
        ReactionPolicy::disabled()
    }

    // -- Trigger-to-reaction mapping --

    #[test]
    fn condition_reaction_mapping() {
        assert_eq!(default_reaction_for(AlertCondition::EndpointFlapping), Some(ReactionType::QuarantineEndpoint));
        assert_eq!(default_reaction_for(AlertCondition::SustainedSaturation), Some(ReactionType::ShedLoad));
        assert_eq!(default_reaction_for(AlertCondition::RepeatedTrustDenials), Some(ReactionType::HardenTrust));
        assert_eq!(default_reaction_for(AlertCondition::QueueStarvation), Some(ReactionType::TightenConcurrency));
        assert_eq!(default_reaction_for(AlertCondition::FailoverChurn), Some(ReactionType::DepreferEndpoint));
        assert_eq!(default_reaction_for(AlertCondition::PoolExhausted), None);
    }

    #[test]
    fn reaction_scope() {
        assert_eq!(ReactionType::QuarantineEndpoint.scope(), ReactionScope::Endpoint);
        assert_eq!(ReactionType::LowerWeight.scope(), ReactionScope::Endpoint);
        assert_eq!(ReactionType::DepreferEndpoint.scope(), ReactionScope::Endpoint);
        assert_eq!(ReactionType::TightenConcurrency.scope(), ReactionScope::Pool);
        assert_eq!(ReactionType::ShedLoad.scope(), ReactionScope::Pool);
        assert_eq!(ReactionType::HardenTrust.scope(), ReactionScope::Pool);
    }

    // -- Policy gating --

    #[test]
    fn disabled_policy_blocks_all_reactions() {
        let mut engine = ReactionEngine::new();
        let record = engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "5 transitions", &disabled_policy(), 1000,
        );
        assert!(!record.applied);
        assert!(!record.policy_allowed);
        assert!(record.reason.contains("not enabled"));
    }

    #[test]
    fn enabled_policy_allows_reaction() {
        let mut engine = ReactionEngine::new();
        let record = engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "5 transitions", &all_policy(), 1000,
        );
        assert!(record.applied);
        assert!(record.policy_allowed);
    }

    #[test]
    fn pool_exhausted_never_triggers_automatic() {
        let mut engine = ReactionEngine::new();
        let record = engine.evaluate(
            AlertCondition::PoolExhausted, "pool-a", "pool-a",
            "0/3 healthy", &all_policy(), 1000,
        );
        assert!(!record.applied);
        assert!(record.reason.contains("no automatic reaction"));
    }

    // -- Cooldown --

    #[test]
    fn cooldown_prevents_duplicate_reaction() {
        let mut engine = ReactionEngine::new();
        let policy = all_policy();

        let r1 = engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "flapping", &policy, 1000,
        );
        assert!(r1.applied);

        // Same target, same reaction, within cooldown
        let r2 = engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "flapping again", &policy, 2000,
        );
        assert!(!r2.applied);
        assert!(r2.reason.contains("cooldown"));
    }

    #[test]
    fn cooldown_expires_allows_new_reaction() {
        let mut engine = ReactionEngine::new();
        let policy = ReactionPolicy::all_enabled().with_enabled(vec![ReactionType::QuarantineEndpoint]);
        let policy = ReactionPolicy {
            cooldown_ms: 5000,
            ..policy
        };

        engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "flapping", &policy, 1000,
        );

        // GC expired
        engine.gc(7000);

        let r2 = engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "flapping again", &policy, 7000,
        );
        assert!(r2.applied);
    }

    // -- Max active per pool --

    #[test]
    fn max_active_per_pool_enforced() {
        let mut engine = ReactionEngine::new();
        let policy = ReactionPolicy {
            enabled: vec![
                ReactionType::QuarantineEndpoint,
                ReactionType::DepreferEndpoint,
            ],
            cooldown_ms: 60_000,
            max_active_per_pool: 2,
            allow_operator_override: true,
        };

        engine.evaluate(AlertCondition::EndpointFlapping, "ep-a", "pool-a", "f1", &policy, 1000);
        engine.evaluate(AlertCondition::FailoverChurn, "ep-b", "pool-a", "f2", &policy, 2000);

        // Third should be rejected
        let r3 = engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-c", "pool-a",
            "f3", &policy, 3000,
        );
        assert!(!r3.applied);
        assert!(r3.reason.contains("max active"));
    }

    // -- Quarantine lifecycle --

    #[test]
    fn quarantine_created_on_flapping() {
        let mut engine = ReactionEngine::new();
        engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "5 transitions", &all_policy(), 1000,
        );
        assert!(engine.is_quarantined("ep-a"));
        assert!(!engine.is_in_probation("ep-a"));
    }

    #[test]
    fn quarantine_transitions_to_probation() {
        let mut engine = ReactionEngine::new();
        let policy = ReactionPolicy { cooldown_ms: 10_000, ..ReactionPolicy::all_enabled() };

        engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "flapping", &policy, 1000,
        );
        assert!(engine.is_quarantined("ep-a"));

        // Advance past cooldown
        engine.advance_quarantines(12_000);
        assert!(!engine.is_quarantined("ep-a"));
        assert!(engine.is_in_probation("ep-a"));
    }

    #[test]
    fn probation_clears_on_successes() {
        let mut engine = ReactionEngine::new();
        let policy = ReactionPolicy { cooldown_ms: 10_000, ..ReactionPolicy::all_enabled() };

        engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "flapping", &policy, 1000,
        );

        // Enter probation
        engine.advance_quarantines(12_000);
        assert!(engine.is_in_probation("ep-a"));

        // Record successes during probation
        let q = engine.quarantine_for_mut("ep-a").unwrap();
        q.record_probation_success();
        q.record_probation_success();
        q.record_probation_success();

        assert_eq!(q.phase, QuarantinePhase::Cleared);
        assert!(!engine.is_quarantined("ep-a"));
        assert!(!engine.is_in_probation("ep-a"));
    }

    #[test]
    fn probation_re_quarantines_on_timeout_without_successes() {
        let mut engine = ReactionEngine::new();
        let policy = ReactionPolicy { cooldown_ms: 10_000, ..ReactionPolicy::all_enabled() };

        engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "flapping", &policy, 1000,
        );

        // Enter probation at 12_000
        engine.advance_quarantines(12_000);
        assert!(engine.is_in_probation("ep-a"));

        // Probation expires (cooldown/2 = 5_000 after probation start = 17_000)
        // No successes recorded
        engine.advance_quarantines(18_000);
        assert!(engine.is_quarantined("ep-a")); // Re-quarantined
    }

    #[test]
    fn operator_override_clears_quarantine() {
        let mut engine = ReactionEngine::new();
        engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "flapping", &all_policy(), 1000,
        );
        assert!(engine.is_quarantined("ep-a"));

        assert!(engine.operator_clear_quarantine("ep-a"));
        assert!(!engine.is_quarantined("ep-a"));

        let q = engine.quarantine_for("ep-a").unwrap();
        assert_eq!(q.phase, QuarantinePhase::OverrideCleared);
    }

    #[test]
    fn gc_removes_cleared_quarantines() {
        let mut engine = ReactionEngine::new();
        engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "flapping", &all_policy(), 1000,
        );
        engine.operator_clear_quarantine("ep-a");

        assert_eq!(engine.quarantines.len(), 1);
        engine.gc(2000);
        assert_eq!(engine.quarantines.len(), 0);
    }

    // -- Audit trail --

    #[test]
    fn audit_log_captures_all_evaluations() {
        let mut engine = ReactionEngine::new();
        engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "flap", &all_policy(), 1000,
        );
        engine.evaluate(
            AlertCondition::PoolExhausted, "pool-b", "pool-b",
            "0 healthy", &all_policy(), 2000,
        );
        engine.evaluate(
            AlertCondition::SustainedSaturation, "pool-a", "pool-a",
            "80% rejection", &disabled_policy(), 3000,
        );

        assert_eq!(engine.audit_log.len(), 3);
        assert!(engine.audit_log[0].applied);
        assert!(!engine.audit_log[1].applied); // PoolExhausted → no reaction
        assert!(!engine.audit_log[2].applied); // disabled policy
    }

    #[test]
    fn reaction_record_explain() {
        let mut engine = ReactionEngine::new();
        let record = engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "5 transitions", &all_policy(), 1000,
        );
        let explain = record.explain();
        assert!(explain.contains("endpoint-flapping"));
        assert!(explain.contains("quarantine-endpoint"));
        assert!(explain.contains("applied"));
        assert!(explain.contains("ep-a"));
    }

    // -- Report --

    #[test]
    fn report_includes_active_state() {
        let mut engine = ReactionEngine::new();
        engine.evaluate(
            AlertCondition::EndpointFlapping, "ep-a", "pool-a",
            "flapping", &all_policy(), 1000,
        );

        let report = engine.report();
        assert!(report.contains("Adaptive Control"));
        assert!(report.contains("active reactions: 1"));
        assert!(report.contains("quarantine"));
        assert!(report.contains("ep-a"));
    }

    #[test]
    fn report_empty_when_no_reactions() {
        let engine = ReactionEngine::new();
        let report = engine.report();
        assert!(report.contains("no active reactions"));
    }

    // -- Different conditions produce different reactions --

    #[test]
    fn saturation_triggers_shed_load() {
        let mut engine = ReactionEngine::new();
        let record = engine.evaluate(
            AlertCondition::SustainedSaturation, "pool-a", "pool-a",
            "80% rejection", &all_policy(), 1000,
        );
        assert!(record.applied);
        assert_eq!(record.reaction, ReactionType::ShedLoad);
    }

    #[test]
    fn trust_denials_trigger_harden() {
        let mut engine = ReactionEngine::new();
        let record = engine.evaluate(
            AlertCondition::RepeatedTrustDenials, "pool-a", "pool-a",
            "15 denials", &all_policy(), 1000,
        );
        assert!(record.applied);
        assert_eq!(record.reaction, ReactionType::HardenTrust);
    }

    #[test]
    fn failover_churn_triggers_deprefer() {
        let mut engine = ReactionEngine::new();
        let record = engine.evaluate(
            AlertCondition::FailoverChurn, "ep-a", "pool-a",
            "12 failovers", &all_policy(), 1000,
        );
        assert!(record.applied);
        assert_eq!(record.reaction, ReactionType::DepreferEndpoint);
    }

    #[test]
    fn queue_starvation_triggers_tighten() {
        let mut engine = ReactionEngine::new();
        let record = engine.evaluate(
            AlertCondition::QueueStarvation, "pool-a", "pool-a",
            "25 queue-full", &all_policy(), 1000,
        );
        assert!(record.applied);
        assert_eq!(record.reaction, ReactionType::TightenConcurrency);
    }
}
