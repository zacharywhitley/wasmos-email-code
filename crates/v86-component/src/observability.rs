//! S6.2 — Metrics, rolling state, and operator observability.
//!
//! Turns the existing audit and explain artifacts into an operational
//! state surface that summarizes health, saturation, trust outcomes,
//! and routing behavior over time.
//!
//! Distinction:
//!   - Explain = why one decision happened (per-event, already exists)
//!   - Observe = what the system is doing overall (aggregate, this module)
//!
//! Doctrine:
//!   - Metrics are grounded in existing correlation IDs and records
//!   - Current vs recent vs cumulative state are distinguishable
//!   - Derived conditions (flapping, saturation) are codified, not guessed
//!   - Operator output is readable without external tooling

use std::collections::BTreeMap;
use crate::invoke::InvocationStatus;
use crate::scheduling::AdmissionOutcome;
use crate::resilience::EndpointHealthState;

// ----------------------------------------------------------------
// Counters
// ----------------------------------------------------------------

/// Rolling counters for a single logical service or endpoint.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct InvocationCounters {
    pub admitted: u64,
    pub queued: u64,
    pub rejected_endpoint_capacity: u64,
    pub rejected_pool_capacity: u64,
    pub rejected_global_capacity: u64,
    pub rejected_queue_full: u64,
    pub rejected_budget: u64,
    pub expired_in_queue: u64,
    pub retries_attempted: u64,
    pub failovers_performed: u64,
    pub trust_denials: u64,
    pub successes: u64,
    pub failures: u64,
}

impl InvocationCounters {
    pub fn record_admission(&mut self, outcome: AdmissionOutcome) {
        match outcome {
            AdmissionOutcome::Admitted => self.admitted += 1,
            AdmissionOutcome::Queued => self.queued += 1,
            AdmissionOutcome::RejectedEndpointCapacity => self.rejected_endpoint_capacity += 1,
            AdmissionOutcome::RejectedPoolCapacity => self.rejected_pool_capacity += 1,
            AdmissionOutcome::RejectedGlobalCapacity => self.rejected_global_capacity += 1,
            AdmissionOutcome::RejectedQueueFull => self.rejected_queue_full += 1,
            AdmissionOutcome::RejectedBudget => self.rejected_budget += 1,
            AdmissionOutcome::ExpiredInQueue => self.expired_in_queue += 1,
        }
    }

    pub fn record_invocation(&mut self, status: InvocationStatus) {
        if status.is_success() {
            self.successes += 1;
        } else {
            self.failures += 1;
        }
        match status {
            InvocationStatus::Unauthorized
            | InvocationStatus::Untrusted
            | InvocationStatus::VerificationFailed => {
                self.trust_denials += 1;
            }
            _ => {}
        }
    }

    pub fn record_retry(&mut self) {
        self.retries_attempted += 1;
    }

    pub fn record_failover(&mut self) {
        self.failovers_performed += 1;
    }

    pub fn total_rejected(&self) -> u64 {
        self.rejected_endpoint_capacity
            + self.rejected_pool_capacity
            + self.rejected_global_capacity
            + self.rejected_queue_full
            + self.rejected_budget
            + self.expired_in_queue
    }

    pub fn total_attempted(&self) -> u64 {
        self.admitted + self.queued + self.total_rejected()
    }

    /// Rejection rate as fraction (0.0 to 1.0).
    pub fn rejection_rate(&self) -> f64 {
        let total = self.total_attempted();
        if total == 0 { 0.0 } else { self.total_rejected() as f64 / total as f64 }
    }

    /// Failure rate of dispatched invocations.
    pub fn failure_rate(&self) -> f64 {
        let dispatched = self.successes + self.failures;
        if dispatched == 0 { 0.0 } else { self.failures as f64 / dispatched as f64 }
    }
}

// ----------------------------------------------------------------
// Gauges
// ----------------------------------------------------------------

/// Point-in-time gauge values for an endpoint or pool.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ConcurrencyGauges {
    pub in_flight: u32,
    pub queue_depth: u32,
    pub health: EndpointHealthState,
}

impl ConcurrencyGauges {
    pub fn new() -> Self {
        Self { in_flight: 0, queue_depth: 0, health: EndpointHealthState::Unknown }
    }
}

// ----------------------------------------------------------------
// Latency distribution
// ----------------------------------------------------------------

/// Simple latency tracker using min/max/sum/count for percentile-free
/// distributions. Sufficient for operator inspection without the
/// complexity of full histograms.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LatencyDistribution {
    pub count: u64,
    pub sum_ms: u64,
    pub min_ms: u64,
    pub max_ms: u64,
    /// Recent samples for approximate p50/p95/p99 (bounded ring).
    #[serde(skip)]
    samples: Vec<u64>,
    #[serde(skip)]
    sample_capacity: usize,
}

impl LatencyDistribution {
    pub fn new(sample_capacity: usize) -> Self {
        Self {
            count: 0,
            sum_ms: 0,
            min_ms: u64::MAX,
            max_ms: 0,
            samples: Vec::with_capacity(sample_capacity),
            sample_capacity,
        }
    }

    pub fn record(&mut self, duration_ms: u64) {
        self.count += 1;
        self.sum_ms += duration_ms;
        if duration_ms < self.min_ms { self.min_ms = duration_ms; }
        if duration_ms > self.max_ms { self.max_ms = duration_ms; }

        if self.samples.len() < self.sample_capacity {
            self.samples.push(duration_ms);
        } else if self.sample_capacity > 0 {
            let idx = (self.count as usize - 1) % self.sample_capacity;
            self.samples[idx] = duration_ms;
        }
    }

    pub fn mean_ms(&self) -> f64 {
        if self.count == 0 { 0.0 } else { self.sum_ms as f64 / self.count as f64 }
    }

    /// Approximate percentile from recent samples.
    pub fn percentile(&self, p: f64) -> u64 {
        if self.samples.is_empty() { return 0; }
        let mut sorted = self.samples.clone();
        sorted.sort_unstable();
        let idx = ((p / 100.0) * (sorted.len() as f64 - 1.0)).round() as usize;
        sorted[idx.min(sorted.len() - 1)]
    }

    pub fn p50(&self) -> u64 { self.percentile(50.0) }
    pub fn p95(&self) -> u64 { self.percentile(95.0) }
    pub fn p99(&self) -> u64 { self.percentile(99.0) }

    pub fn summary(&self) -> String {
        if self.count == 0 {
            return "latency: no samples".into();
        }
        format!(
            "latency: count={}, mean={:.1}ms, min={}ms, max={}ms, p50={}ms, p95={}ms, p99={}ms",
            self.count, self.mean_ms(), self.min_ms, self.max_ms,
            self.p50(), self.p95(), self.p99(),
        )
    }
}

impl Default for LatencyDistribution {
    fn default() -> Self {
        Self::new(256)
    }
}

// ----------------------------------------------------------------
// Endpoint summary
// ----------------------------------------------------------------

/// Aggregated state for a single endpoint.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EndpointSummary {
    pub endpoint_id: String,
    pub health: EndpointHealthState,
    pub gauges: ConcurrencyGauges,
    pub counters: InvocationCounters,
    pub queue_wait: LatencyDistribution,
    pub execution: LatencyDistribution,
    /// How many times this endpoint was selected by routing.
    pub selection_count: u64,
    /// Last observed health transition.
    pub last_health_change: String,
}

impl EndpointSummary {
    pub fn new(endpoint_id: &str) -> Self {
        Self {
            endpoint_id: endpoint_id.into(),
            health: EndpointHealthState::Unknown,
            gauges: ConcurrencyGauges::new(),
            counters: InvocationCounters::default(),
            queue_wait: LatencyDistribution::new(128),
            execution: LatencyDistribution::new(128),
            selection_count: 0,
            last_health_change: String::new(),
        }
    }

    pub fn report(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("endpoint: {} [{}]", self.endpoint_id, self.health.name()));
        lines.push(format!(
            "  in-flight={}, queued={}, selected={}",
            self.gauges.in_flight, self.gauges.queue_depth, self.selection_count,
        ));
        lines.push(format!(
            "  admitted={}, rejected={}, rate={:.1}%",
            self.counters.admitted, self.counters.total_rejected(),
            self.counters.rejection_rate() * 100.0,
        ));
        lines.push(format!(
            "  ok={}, fail={}, fail_rate={:.1}%, trust_deny={}",
            self.counters.successes, self.counters.failures,
            self.counters.failure_rate() * 100.0,
            self.counters.trust_denials,
        ));
        lines.push(format!(
            "  retries={}, failovers={}",
            self.counters.retries_attempted, self.counters.failovers_performed,
        ));
        lines.push(format!("  queue: {}", self.queue_wait.summary()));
        lines.push(format!("  exec:  {}", self.execution.summary()));
        lines.join("\n")
    }
}

// ----------------------------------------------------------------
// Pool summary
// ----------------------------------------------------------------

/// Aggregated state for a logical service / endpoint pool.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PoolSummary {
    pub pool_name: String,
    pub endpoint_count: u32,
    pub healthy_endpoints: u32,
    pub counters: InvocationCounters,
    pub gauges: ConcurrencyGauges,
    pub queue_wait: LatencyDistribution,
    pub execution: LatencyDistribution,
    pub end_to_end: LatencyDistribution,
}

impl PoolSummary {
    pub fn new(pool_name: &str) -> Self {
        Self {
            pool_name: pool_name.into(),
            endpoint_count: 0,
            healthy_endpoints: 0,
            counters: InvocationCounters::default(),
            gauges: ConcurrencyGauges::new(),
            queue_wait: LatencyDistribution::new(256),
            execution: LatencyDistribution::new(256),
            end_to_end: LatencyDistribution::new(256),
        }
    }

    pub fn report(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "pool: {} ({}/{} endpoints healthy)",
            self.pool_name, self.healthy_endpoints, self.endpoint_count,
        ));
        lines.push(format!(
            "  in-flight={}, queued={}",
            self.gauges.in_flight, self.gauges.queue_depth,
        ));
        lines.push(format!(
            "  admitted={}, rejected={}, rate={:.1}%",
            self.counters.admitted, self.counters.total_rejected(),
            self.counters.rejection_rate() * 100.0,
        ));
        lines.push(format!(
            "  ok={}, fail={}, trust_deny={}",
            self.counters.successes, self.counters.failures,
            self.counters.trust_denials,
        ));
        lines.push(format!("  queue:  {}", self.queue_wait.summary()));
        lines.push(format!("  exec:   {}", self.execution.summary()));
        lines.push(format!("  e2e:    {}", self.end_to_end.summary()));
        lines.join("\n")
    }
}

// ----------------------------------------------------------------
// Alertable conditions
// ----------------------------------------------------------------

/// Derived operational conditions that may warrant attention.
///
/// These are codified states, not alerts. The operator or
/// higher-level policy decides what to do with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AlertCondition {
    /// Endpoint health oscillating between states rapidly.
    EndpointFlapping,
    /// Sustained high rejection rate (overload).
    SustainedSaturation,
    /// Repeated trust denials from the same source.
    RepeatedTrustDenials,
    /// Queue consistently full — requests starving.
    QueueStarvation,
    /// Frequent failovers — routing instability.
    FailoverChurn,
    /// All endpoints in pool unhealthy.
    PoolExhausted,
}

impl AlertCondition {
    pub fn name(&self) -> &'static str {
        match self {
            Self::EndpointFlapping => "endpoint-flapping",
            Self::SustainedSaturation => "sustained-saturation",
            Self::RepeatedTrustDenials => "repeated-trust-denials",
            Self::QueueStarvation => "queue-starvation",
            Self::FailoverChurn => "failover-churn",
            Self::PoolExhausted => "pool-exhausted",
        }
    }

    pub fn severity(&self) -> &'static str {
        match self {
            Self::PoolExhausted => "critical",
            Self::SustainedSaturation | Self::QueueStarvation => "warning",
            Self::EndpointFlapping | Self::FailoverChurn => "warning",
            Self::RepeatedTrustDenials => "notice",
        }
    }
}

/// An active alert condition with context.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ActiveCondition {
    pub condition: AlertCondition,
    pub target: String,
    pub detail: String,
    pub detected_at: String,
}

impl ActiveCondition {
    pub fn summary(&self) -> String {
        format!(
            "[{}] {} on {}: {}",
            self.condition.severity(),
            self.condition.name(),
            self.target,
            self.detail,
        )
    }
}

// ----------------------------------------------------------------
// Condition detection
// ----------------------------------------------------------------

/// Thresholds for alertable condition detection.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AlertThresholds {
    /// Health transitions in recent window to flag flapping.
    pub flapping_transitions: u32,
    /// Rejection rate above this fraction triggers saturation alert.
    pub saturation_rejection_rate: f64,
    /// Trust denials in recent window to flag repeated denials.
    pub trust_denial_count: u64,
    /// Queue-full rejections in recent window to flag starvation.
    pub queue_starvation_rejections: u64,
    /// Failovers in recent window to flag churn.
    pub failover_churn_count: u64,
}

impl Default for AlertThresholds {
    fn default() -> Self {
        Self {
            flapping_transitions: 5,
            saturation_rejection_rate: 0.5,
            trust_denial_count: 10,
            queue_starvation_rejections: 20,
            failover_churn_count: 10,
        }
    }
}

/// Evaluate alertable conditions for an endpoint.
pub fn check_endpoint_conditions(
    summary: &EndpointSummary,
    health_transitions: u32,
    thresholds: &AlertThresholds,
) -> Vec<ActiveCondition> {
    let now = now_ms();
    let mut conditions = Vec::new();

    if health_transitions >= thresholds.flapping_transitions {
        conditions.push(ActiveCondition {
            condition: AlertCondition::EndpointFlapping,
            target: summary.endpoint_id.clone(),
            detail: format!("{} transitions in window", health_transitions),
            detected_at: now.clone(),
        });
    }

    if summary.counters.trust_denials >= thresholds.trust_denial_count {
        conditions.push(ActiveCondition {
            condition: AlertCondition::RepeatedTrustDenials,
            target: summary.endpoint_id.clone(),
            detail: format!("{} trust denials", summary.counters.trust_denials),
            detected_at: now.clone(),
        });
    }

    if summary.counters.failovers_performed >= thresholds.failover_churn_count {
        conditions.push(ActiveCondition {
            condition: AlertCondition::FailoverChurn,
            target: summary.endpoint_id.clone(),
            detail: format!("{} failovers", summary.counters.failovers_performed),
            detected_at: now,
        });
    }

    conditions
}

/// Evaluate alertable conditions for a pool.
pub fn check_pool_conditions(
    summary: &PoolSummary,
    thresholds: &AlertThresholds,
) -> Vec<ActiveCondition> {
    let now = now_ms();
    let mut conditions = Vec::new();

    if summary.counters.rejection_rate() >= thresholds.saturation_rejection_rate
        && summary.counters.total_attempted() > 10
    {
        conditions.push(ActiveCondition {
            condition: AlertCondition::SustainedSaturation,
            target: summary.pool_name.clone(),
            detail: format!(
                "{:.1}% rejection rate ({}/{})",
                summary.counters.rejection_rate() * 100.0,
                summary.counters.total_rejected(),
                summary.counters.total_attempted(),
            ),
            detected_at: now.clone(),
        });
    }

    if summary.counters.rejected_queue_full >= thresholds.queue_starvation_rejections {
        conditions.push(ActiveCondition {
            condition: AlertCondition::QueueStarvation,
            target: summary.pool_name.clone(),
            detail: format!("{} queue-full rejections", summary.counters.rejected_queue_full),
            detected_at: now.clone(),
        });
    }

    if summary.endpoint_count > 0 && summary.healthy_endpoints == 0 {
        conditions.push(ActiveCondition {
            condition: AlertCondition::PoolExhausted,
            target: summary.pool_name.clone(),
            detail: format!("0/{} endpoints healthy", summary.endpoint_count),
            detected_at: now,
        });
    }

    conditions
}

// ----------------------------------------------------------------
// Metrics registry
// ----------------------------------------------------------------

/// Top-level metrics registry aggregating all observability state.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MetricsRegistry {
    /// Per-endpoint summaries.
    pub endpoints: BTreeMap<String, EndpointSummary>,
    /// Per-pool summaries.
    pub pools: BTreeMap<String, PoolSummary>,
    /// Global counters (cumulative lifetime).
    pub global: InvocationCounters,
    /// Global latency distributions.
    pub global_queue_wait: LatencyDistribution,
    pub global_execution: LatencyDistribution,
    pub global_end_to_end: LatencyDistribution,
    /// Active alertable conditions.
    #[serde(skip)]
    pub active_conditions: Vec<ActiveCondition>,
    /// When the registry was created.
    pub started_at: String,
}

impl MetricsRegistry {
    pub fn new() -> Self {
        Self {
            endpoints: BTreeMap::new(),
            pools: BTreeMap::new(),
            global: InvocationCounters::default(),
            global_queue_wait: LatencyDistribution::new(512),
            global_execution: LatencyDistribution::new(512),
            global_end_to_end: LatencyDistribution::new(512),
            active_conditions: Vec::new(),
            started_at: now_ms(),
        }
    }

    /// Get or create an endpoint summary.
    pub fn endpoint(&mut self, endpoint_id: &str) -> &mut EndpointSummary {
        self.endpoints.entry(endpoint_id.into())
            .or_insert_with(|| EndpointSummary::new(endpoint_id))
    }

    /// Get or create a pool summary.
    pub fn pool(&mut self, pool_name: &str) -> &mut PoolSummary {
        self.pools.entry(pool_name.into())
            .or_insert_with(|| PoolSummary::new(pool_name))
    }

    /// Record an admission decision.
    pub fn record_admission(
        &mut self,
        pool_name: &str,
        endpoint_id: &str,
        outcome: AdmissionOutcome,
    ) {
        self.global.record_admission(outcome);
        self.pool(pool_name).counters.record_admission(outcome);
        self.endpoint(endpoint_id).counters.record_admission(outcome);
    }

    /// Record a completed invocation.
    pub fn record_invocation(
        &mut self,
        pool_name: &str,
        endpoint_id: &str,
        status: InvocationStatus,
        queue_wait_ms: u64,
        execution_ms: u64,
    ) {
        let end_to_end = queue_wait_ms + execution_ms;

        self.global.record_invocation(status);
        self.global_queue_wait.record(queue_wait_ms);
        self.global_execution.record(execution_ms);
        self.global_end_to_end.record(end_to_end);

        let pool = self.pool(pool_name);
        pool.counters.record_invocation(status);
        pool.queue_wait.record(queue_wait_ms);
        pool.execution.record(execution_ms);
        pool.end_to_end.record(end_to_end);

        let ep = self.endpoint(endpoint_id);
        ep.counters.record_invocation(status);
        ep.queue_wait.record(queue_wait_ms);
        ep.execution.record(execution_ms);
    }

    /// Record a retry.
    pub fn record_retry(&mut self, pool_name: &str, endpoint_id: &str) {
        self.global.record_retry();
        self.pool(pool_name).counters.record_retry();
        self.endpoint(endpoint_id).counters.record_retry();
    }

    /// Record a failover.
    pub fn record_failover(&mut self, pool_name: &str, endpoint_id: &str) {
        self.global.record_failover();
        self.pool(pool_name).counters.record_failover();
        self.endpoint(endpoint_id).counters.record_failover();
    }

    /// Record endpoint selection.
    pub fn record_selection(&mut self, endpoint_id: &str) {
        self.endpoint(endpoint_id).selection_count += 1;
    }

    /// Update gauge values for an endpoint.
    pub fn update_gauges(
        &mut self,
        endpoint_id: &str,
        in_flight: u32,
        queue_depth: u32,
        health: EndpointHealthState,
    ) {
        let ep = self.endpoint(endpoint_id);
        ep.gauges.in_flight = in_flight;
        ep.gauges.queue_depth = queue_depth;
        let old_health = ep.health;
        ep.health = health;
        ep.gauges.health = health;
        if old_health != health {
            ep.last_health_change = now_ms();
        }
    }

    /// Update pool-level gauges.
    pub fn update_pool_gauges(
        &mut self,
        pool_name: &str,
        endpoint_count: u32,
        healthy_endpoints: u32,
        total_in_flight: u32,
        total_queued: u32,
    ) {
        let pool = self.pool(pool_name);
        pool.endpoint_count = endpoint_count;
        pool.healthy_endpoints = healthy_endpoints;
        pool.gauges.in_flight = total_in_flight;
        pool.gauges.queue_depth = total_queued;
    }

    /// Full operator-readable state snapshot.
    pub fn report(&self) -> String {
        let mut lines = Vec::new();
        lines.push("=== System Observability ===".into());
        lines.push(format!("uptime since: {}", self.started_at));
        lines.push(String::new());

        // Global
        lines.push("--- Global ---".into());
        lines.push(format!(
            "admitted={}, rejected={}, rate={:.1}%",
            self.global.admitted, self.global.total_rejected(),
            self.global.rejection_rate() * 100.0,
        ));
        lines.push(format!(
            "ok={}, fail={}, trust_deny={}, retries={}, failovers={}",
            self.global.successes, self.global.failures,
            self.global.trust_denials,
            self.global.retries_attempted, self.global.failovers_performed,
        ));
        lines.push(format!("queue:  {}", self.global_queue_wait.summary()));
        lines.push(format!("exec:   {}", self.global_execution.summary()));
        lines.push(format!("e2e:    {}", self.global_end_to_end.summary()));

        // Pools
        if !self.pools.is_empty() {
            lines.push(String::new());
            lines.push("--- Pools ---".into());
            for pool in self.pools.values() {
                lines.push(pool.report());
                lines.push(String::new());
            }
        }

        // Endpoints
        if !self.endpoints.is_empty() {
            lines.push("--- Endpoints ---".into());
            for ep in self.endpoints.values() {
                lines.push(ep.report());
                lines.push(String::new());
            }
        }

        // Active conditions
        if !self.active_conditions.is_empty() {
            lines.push("--- Active Conditions ---".into());
            for cond in &self.active_conditions {
                lines.push(format!("  {}", cond.summary()));
            }
        }

        lines.join("\n")
    }

    /// Evaluate all alertable conditions against current state.
    pub fn evaluate_conditions(&mut self, thresholds: &AlertThresholds) {
        self.active_conditions.clear();

        for ep in self.endpoints.values() {
            // Use a simple heuristic: if failures are high relative to
            // successes, there may be flapping. Real flapping detection
            // would track state transitions over time.
            let health_transitions = if ep.counters.failures > 0 && ep.counters.successes > 0 {
                // Approximate transitions from interleaved success/failure
                (ep.counters.failures.min(ep.counters.successes) * 2) as u32
            } else {
                0
            };
            let mut conds = check_endpoint_conditions(ep, health_transitions, thresholds);
            self.active_conditions.append(&mut conds);
        }

        for pool in self.pools.values() {
            let mut conds = check_pool_conditions(pool, thresholds);
            self.active_conditions.append(&mut conds);
        }
    }
}

// ----------------------------------------------------------------
// Helpers
// ----------------------------------------------------------------

fn now_ms() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| format!("{}ms", d.as_millis()))
        .unwrap_or_default()
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- Counter basics --

    #[test]
    fn counters_track_admissions() {
        let mut c = InvocationCounters::default();
        c.record_admission(AdmissionOutcome::Admitted);
        c.record_admission(AdmissionOutcome::Admitted);
        c.record_admission(AdmissionOutcome::RejectedPoolCapacity);
        assert_eq!(c.admitted, 2);
        assert_eq!(c.rejected_pool_capacity, 1);
        assert_eq!(c.total_rejected(), 1);
        assert_eq!(c.total_attempted(), 3);
    }

    #[test]
    fn counters_track_invocations() {
        let mut c = InvocationCounters::default();
        c.record_invocation(InvocationStatus::Success);
        c.record_invocation(InvocationStatus::Success);
        c.record_invocation(InvocationStatus::Timeout);
        assert_eq!(c.successes, 2);
        assert_eq!(c.failures, 1);
    }

    #[test]
    fn counters_track_trust_denials() {
        let mut c = InvocationCounters::default();
        c.record_invocation(InvocationStatus::Unauthorized);
        c.record_invocation(InvocationStatus::Untrusted);
        c.record_invocation(InvocationStatus::VerificationFailed);
        assert_eq!(c.trust_denials, 3);
        assert_eq!(c.failures, 3);
    }

    #[test]
    fn rejection_rate_calculation() {
        let mut c = InvocationCounters::default();
        for _ in 0..7 { c.record_admission(AdmissionOutcome::Admitted); }
        for _ in 0..3 { c.record_admission(AdmissionOutcome::RejectedEndpointCapacity); }
        assert!((c.rejection_rate() - 0.3).abs() < 0.01);
    }

    #[test]
    fn failure_rate_calculation() {
        let mut c = InvocationCounters::default();
        for _ in 0..8 { c.record_invocation(InvocationStatus::Success); }
        for _ in 0..2 { c.record_invocation(InvocationStatus::Timeout); }
        assert!((c.failure_rate() - 0.2).abs() < 0.01);
    }

    #[test]
    fn zero_division_safe() {
        let c = InvocationCounters::default();
        assert_eq!(c.rejection_rate(), 0.0);
        assert_eq!(c.failure_rate(), 0.0);
    }

    // -- Latency distribution --

    #[test]
    fn latency_basic_stats() {
        let mut d = LatencyDistribution::new(100);
        d.record(10);
        d.record(20);
        d.record(30);
        assert_eq!(d.count, 3);
        assert_eq!(d.min_ms, 10);
        assert_eq!(d.max_ms, 30);
        assert!((d.mean_ms() - 20.0).abs() < 0.1);
    }

    #[test]
    fn latency_percentiles() {
        let mut d = LatencyDistribution::new(100);
        for i in 1..=100 {
            d.record(i);
        }
        assert!(d.p50() >= 49 && d.p50() <= 51);
        assert!(d.p95() >= 94 && d.p95() <= 96);
        assert!(d.p99() >= 98);
    }

    #[test]
    fn latency_empty_safe() {
        let d = LatencyDistribution::new(100);
        assert_eq!(d.mean_ms(), 0.0);
        assert_eq!(d.p50(), 0);
        assert_eq!(d.summary(), "latency: no samples");
    }

    #[test]
    fn latency_ring_buffer_wraps() {
        let mut d = LatencyDistribution::new(10);
        for i in 0..50 {
            d.record(i);
        }
        assert_eq!(d.count, 50);
        // Ring should hold last ~10 values (40..49)
        assert_eq!(d.samples.len(), 10);
    }

    // -- Registry --

    #[test]
    fn registry_records_admission() {
        let mut reg = MetricsRegistry::new();
        reg.record_admission("pool-a", "ep-1", AdmissionOutcome::Admitted);
        reg.record_admission("pool-a", "ep-1", AdmissionOutcome::RejectedPoolCapacity);

        assert_eq!(reg.global.admitted, 1);
        assert_eq!(reg.global.rejected_pool_capacity, 1);
        assert_eq!(reg.pools["pool-a"].counters.admitted, 1);
        assert_eq!(reg.endpoints["ep-1"].counters.admitted, 1);
    }

    #[test]
    fn registry_records_invocation() {
        let mut reg = MetricsRegistry::new();
        reg.record_invocation("pool-a", "ep-1", InvocationStatus::Success, 5, 20);
        reg.record_invocation("pool-a", "ep-1", InvocationStatus::Timeout, 0, 30000);

        assert_eq!(reg.global.successes, 1);
        assert_eq!(reg.global.failures, 1);
        assert_eq!(reg.global_execution.count, 2);
        assert_eq!(reg.global_end_to_end.count, 2);
        assert_eq!(reg.endpoints["ep-1"].execution.count, 2);
    }

    #[test]
    fn registry_records_retry_and_failover() {
        let mut reg = MetricsRegistry::new();
        reg.record_retry("pool-a", "ep-1");
        reg.record_failover("pool-a", "ep-1");

        assert_eq!(reg.global.retries_attempted, 1);
        assert_eq!(reg.global.failovers_performed, 1);
        assert_eq!(reg.endpoints["ep-1"].counters.retries_attempted, 1);
    }

    #[test]
    fn registry_tracks_selection() {
        let mut reg = MetricsRegistry::new();
        reg.record_selection("ep-1");
        reg.record_selection("ep-1");
        reg.record_selection("ep-2");

        assert_eq!(reg.endpoints["ep-1"].selection_count, 2);
        assert_eq!(reg.endpoints["ep-2"].selection_count, 1);
    }

    #[test]
    fn registry_updates_gauges() {
        let mut reg = MetricsRegistry::new();
        reg.update_gauges("ep-1", 3, 2, EndpointHealthState::Healthy);

        let ep = &reg.endpoints["ep-1"];
        assert_eq!(ep.gauges.in_flight, 3);
        assert_eq!(ep.gauges.queue_depth, 2);
        assert_eq!(ep.health, EndpointHealthState::Healthy);
    }

    #[test]
    fn registry_updates_pool_gauges() {
        let mut reg = MetricsRegistry::new();
        reg.update_pool_gauges("pool-a", 3, 2, 8, 5);

        let pool = &reg.pools["pool-a"];
        assert_eq!(pool.endpoint_count, 3);
        assert_eq!(pool.healthy_endpoints, 2);
        assert_eq!(pool.gauges.in_flight, 8);
        assert_eq!(pool.gauges.queue_depth, 5);
    }

    // -- Alertable conditions --

    #[test]
    fn detect_sustained_saturation() {
        let mut pool = PoolSummary::new("pool-sat");
        for _ in 0..5 { pool.counters.record_admission(AdmissionOutcome::Admitted); }
        for _ in 0..15 { pool.counters.record_admission(AdmissionOutcome::RejectedPoolCapacity); }

        let conds = check_pool_conditions(&pool, &AlertThresholds::default());
        assert!(conds.iter().any(|c| c.condition == AlertCondition::SustainedSaturation));
    }

    #[test]
    fn detect_queue_starvation() {
        let mut pool = PoolSummary::new("pool-starve");
        pool.counters.rejected_queue_full = 25;

        let conds = check_pool_conditions(&pool, &AlertThresholds::default());
        assert!(conds.iter().any(|c| c.condition == AlertCondition::QueueStarvation));
    }

    #[test]
    fn detect_pool_exhausted() {
        let mut pool = PoolSummary::new("pool-dead");
        pool.endpoint_count = 3;
        pool.healthy_endpoints = 0;

        let conds = check_pool_conditions(&pool, &AlertThresholds::default());
        assert!(conds.iter().any(|c| c.condition == AlertCondition::PoolExhausted));
    }

    #[test]
    fn no_alert_below_thresholds() {
        let pool = PoolSummary::new("pool-ok");
        let conds = check_pool_conditions(&pool, &AlertThresholds::default());
        assert!(conds.is_empty());
    }

    #[test]
    fn detect_repeated_trust_denials() {
        let mut ep = EndpointSummary::new("ep-denied");
        ep.counters.trust_denials = 15;

        let conds = check_endpoint_conditions(&ep, 0, &AlertThresholds::default());
        assert!(conds.iter().any(|c| c.condition == AlertCondition::RepeatedTrustDenials));
    }

    #[test]
    fn detect_endpoint_flapping() {
        let ep = EndpointSummary::new("ep-flap");
        let conds = check_endpoint_conditions(&ep, 8, &AlertThresholds::default());
        assert!(conds.iter().any(|c| c.condition == AlertCondition::EndpointFlapping));
    }

    #[test]
    fn detect_failover_churn() {
        let mut ep = EndpointSummary::new("ep-churn");
        ep.counters.failovers_performed = 12;

        let conds = check_endpoint_conditions(&ep, 0, &AlertThresholds::default());
        assert!(conds.iter().any(|c| c.condition == AlertCondition::FailoverChurn));
    }

    // -- Registry condition evaluation --

    #[test]
    fn registry_evaluates_conditions() {
        let mut reg = MetricsRegistry::new();
        // Create a saturated pool
        for _ in 0..5 { reg.record_admission("pool-a", "ep-1", AdmissionOutcome::Admitted); }
        for _ in 0..20 { reg.record_admission("pool-a", "ep-1", AdmissionOutcome::RejectedPoolCapacity); }

        reg.evaluate_conditions(&AlertThresholds::default());
        assert!(!reg.active_conditions.is_empty());
        assert!(reg.active_conditions.iter().any(|c| c.condition == AlertCondition::SustainedSaturation));
    }

    // -- Report output --

    #[test]
    fn report_includes_all_sections() {
        let mut reg = MetricsRegistry::new();
        reg.record_admission("pool-a", "ep-1", AdmissionOutcome::Admitted);
        reg.record_invocation("pool-a", "ep-1", InvocationStatus::Success, 5, 20);
        reg.update_pool_gauges("pool-a", 2, 2, 1, 0);

        let report = reg.report();
        assert!(report.contains("System Observability"));
        assert!(report.contains("Global"));
        assert!(report.contains("Pools"));
        assert!(report.contains("pool-a"));
        assert!(report.contains("Endpoints"));
        assert!(report.contains("ep-1"));
    }

    // -- Condition severity --

    #[test]
    fn severity_classification() {
        assert_eq!(AlertCondition::PoolExhausted.severity(), "critical");
        assert_eq!(AlertCondition::SustainedSaturation.severity(), "warning");
        assert_eq!(AlertCondition::RepeatedTrustDenials.severity(), "notice");
    }
}
