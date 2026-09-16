//! S6.1 — Invocation scheduling, concurrency limits, and fairness.
//!
//! S6.0 chooses *where* to send work. This module defines *when*
//! work is admitted and how much can run concurrently.
//!
//! Doctrine:
//!   - Concurrency must be explicit, not emergent from runtime behavior
//!   - Overload produces classified outcomes, not generic transport failure
//!   - Rejection under saturation is first-class and explainable
//!   - Queue budget is enforced — requests expire rather than block forever
//!   - Fairness is per logical service with a global ceiling
//!   - Projection-visible overload behavior is deterministic

use crate::compose::ProjectionFailure;
use crate::resilience::TimeoutPolicy;

// ----------------------------------------------------------------
// Concurrency limits
// ----------------------------------------------------------------

/// Explicit concurrency ceilings at two levels.
///
/// These prevent a single hot endpoint or service from consuming
/// the whole system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConcurrencyLimits {
    /// Max in-flight invocations to a single endpoint.
    pub per_endpoint: u32,
    /// Max in-flight invocations across the entire pool/logical service.
    pub per_pool: u32,
    /// Global ceiling across all pools (0 = unlimited).
    pub global: u32,
}

impl ConcurrencyLimits {
    pub fn new(per_endpoint: u32, per_pool: u32, global: u32) -> Self {
        Self { per_endpoint, per_pool, global }
    }

    /// Conservative default: 4 per endpoint, 16 per pool, 64 global.
    pub fn default_limits() -> Self {
        Self { per_endpoint: 4, per_pool: 16, global: 64 }
    }

    /// Unlimited (for testing or permissive environments).
    pub fn unlimited() -> Self {
        Self { per_endpoint: u32::MAX, per_pool: u32::MAX, global: 0 }
    }

    pub fn summary(&self) -> String {
        let global_str = if self.global == 0 { "unlimited".into() } else { self.global.to_string() };
        format!("limits(ep={}, pool={}, global={})", self.per_endpoint, self.per_pool, global_str)
    }
}

// ----------------------------------------------------------------
// Admission policy
// ----------------------------------------------------------------

/// How invocations are handled when capacity is available or exhausted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AdmissionPolicy {
    /// Admit if capacity exists, else reject immediately.
    /// No queuing. Fast fail under overload.
    Immediate,
    /// Queue up to a bounded depth, then reject.
    /// Queued requests have a timeout budget.
    QueueBounded,
    /// Admit opportunistically. No queue guarantee.
    /// May drop under pressure without explicit rejection.
    BestEffort,
}

impl AdmissionPolicy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Immediate => "immediate",
            Self::QueueBounded => "queue-bounded",
            Self::BestEffort => "best-effort",
        }
    }
}

// ----------------------------------------------------------------
// Queue policy
// ----------------------------------------------------------------

/// Configuration for bounded queuing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QueuePolicy {
    /// Maximum number of queued requests.
    pub max_depth: u32,
    /// Maximum time a request can wait in queue (ms) before expiry.
    pub queue_timeout_ms: u64,
    /// Whether FIFO ordering is enforced (always true for now).
    pub fifo: bool,
}

impl QueuePolicy {
    pub fn new(max_depth: u32, queue_timeout_ms: u64) -> Self {
        Self { max_depth, queue_timeout_ms, fifo: true }
    }

    /// Default: 32 deep, 10s queue timeout.
    pub fn default_policy() -> Self {
        Self { max_depth: 32, queue_timeout_ms: 10_000, fifo: true }
    }

    pub fn summary(&self) -> String {
        format!("queue(max={}, timeout={}ms, fifo={})", self.max_depth, self.queue_timeout_ms, self.fifo)
    }
}

// ----------------------------------------------------------------
// Concurrency state
// ----------------------------------------------------------------

/// Tracks current in-flight and queued counts for admission decisions.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ConcurrencyState {
    /// In-flight invocations to the specific endpoint.
    pub endpoint_in_flight: u32,
    /// In-flight invocations across the pool.
    pub pool_in_flight: u32,
    /// Global in-flight across all pools.
    pub global_in_flight: u32,
    /// Current queue depth for this pool.
    pub queue_depth: u32,
    /// Endpoint ID being evaluated.
    pub endpoint_id: String,
    /// Pool / logical service name.
    pub pool_name: String,
}

impl ConcurrencyState {
    pub fn new(endpoint_id: &str, pool_name: &str) -> Self {
        Self {
            endpoint_in_flight: 0,
            pool_in_flight: 0,
            global_in_flight: 0,
            queue_depth: 0,
            endpoint_id: endpoint_id.into(),
            pool_name: pool_name.into(),
        }
    }

    pub fn summary(&self) -> String {
        format!(
            "state(ep={}/{}, pool={}, global={}, queued={})",
            self.endpoint_id, self.endpoint_in_flight,
            self.pool_in_flight, self.global_in_flight,
            self.queue_depth,
        )
    }
}

// ----------------------------------------------------------------
// Admission decision
// ----------------------------------------------------------------

/// The outcome of an admission evaluation.
///
/// These are first-class, classified outcomes — not collapsed into
/// generic transport failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AdmissionOutcome {
    /// Invocation admitted for immediate dispatch.
    Admitted,
    /// Invocation queued — will be dispatched when capacity frees.
    Queued,
    /// Rejected: endpoint concurrency limit reached.
    RejectedEndpointCapacity,
    /// Rejected: pool/service concurrency limit reached.
    RejectedPoolCapacity,
    /// Rejected: global concurrency limit reached.
    RejectedGlobalCapacity,
    /// Rejected: queue is full.
    RejectedQueueFull,
    /// Rejected: total timeout budget insufficient for queue wait.
    RejectedBudget,
    /// Expired while waiting in queue (budget exhausted before dispatch).
    ExpiredInQueue,
}

impl AdmissionOutcome {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Admitted => "admitted",
            Self::Queued => "queued",
            Self::RejectedEndpointCapacity => "rejected-endpoint-capacity",
            Self::RejectedPoolCapacity => "rejected-pool-capacity",
            Self::RejectedGlobalCapacity => "rejected-global-capacity",
            Self::RejectedQueueFull => "rejected-queue-full",
            Self::RejectedBudget => "rejected-budget",
            Self::ExpiredInQueue => "expired-in-queue",
        }
    }

    pub fn is_admitted(&self) -> bool {
        matches!(self, Self::Admitted)
    }

    pub fn is_queued(&self) -> bool {
        matches!(self, Self::Queued)
    }

    pub fn is_rejected(&self) -> bool {
        matches!(self,
            Self::RejectedEndpointCapacity
            | Self::RejectedPoolCapacity
            | Self::RejectedGlobalCapacity
            | Self::RejectedQueueFull
            | Self::RejectedBudget
            | Self::ExpiredInQueue
        )
    }
}

/// Full admission decision with context.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AdmissionDecision {
    /// The outcome.
    pub outcome: AdmissionOutcome,
    /// Which limit was the binding constraint (if rejected).
    pub limiting_policy: String,
    /// Concurrency state at decision time.
    pub state_snapshot: ConcurrencyState,
    /// Queue position (if queued, 0-indexed).
    #[serde(default)]
    pub queue_position: Option<u32>,
    /// Timestamp of decision.
    pub decided_at: String,
}

impl AdmissionDecision {
    pub fn explain(&self) -> String {
        let mut parts = vec![
            format!("admission: {}", self.outcome.name()),
        ];
        if !self.limiting_policy.is_empty() {
            parts.push(format!("  limit: {}", self.limiting_policy));
        }
        parts.push(format!("  {}", self.state_snapshot.summary()));
        if let Some(pos) = self.queue_position {
            parts.push(format!("  queue position: {}", pos));
        }
        parts.join("\n")
    }
}

// ----------------------------------------------------------------
// Admission evaluation
// ----------------------------------------------------------------

/// Evaluate whether an invocation should be admitted, queued, or rejected.
pub fn evaluate_admission(
    state: &ConcurrencyState,
    limits: &ConcurrencyLimits,
    admission: AdmissionPolicy,
    queue_policy: &QueuePolicy,
    timeout: &TimeoutPolicy,
    elapsed_ms: u64,
) -> AdmissionDecision {
    let now = now_ms();

    // Check global ceiling first
    if limits.global > 0 && state.global_in_flight >= limits.global {
        return if admission == AdmissionPolicy::QueueBounded {
            try_queue(state, queue_policy, timeout, elapsed_ms, &now,
                "global ceiling", limits.global)
        } else {
            AdmissionDecision {
                outcome: AdmissionOutcome::RejectedGlobalCapacity,
                limiting_policy: format!("global={}", limits.global),
                state_snapshot: state.clone(),
                queue_position: None,
                decided_at: now,
            }
        };
    }

    // Check pool ceiling
    if state.pool_in_flight >= limits.per_pool {
        return if admission == AdmissionPolicy::QueueBounded {
            try_queue(state, queue_policy, timeout, elapsed_ms, &now,
                "pool ceiling", limits.per_pool)
        } else {
            AdmissionDecision {
                outcome: AdmissionOutcome::RejectedPoolCapacity,
                limiting_policy: format!("per_pool={}", limits.per_pool),
                state_snapshot: state.clone(),
                queue_position: None,
                decided_at: now,
            }
        };
    }

    // Check endpoint ceiling
    if state.endpoint_in_flight >= limits.per_endpoint {
        return if admission == AdmissionPolicy::QueueBounded {
            try_queue(state, queue_policy, timeout, elapsed_ms, &now,
                "endpoint ceiling", limits.per_endpoint)
        } else {
            AdmissionDecision {
                outcome: AdmissionOutcome::RejectedEndpointCapacity,
                limiting_policy: format!("per_endpoint={}", limits.per_endpoint),
                state_snapshot: state.clone(),
                queue_position: None,
                decided_at: now,
            }
        };
    }

    // Capacity available — admit
    AdmissionDecision {
        outcome: AdmissionOutcome::Admitted,
        limiting_policy: String::new(),
        state_snapshot: state.clone(),
        queue_position: None,
        decided_at: now,
    }
}

/// Try to queue a request, checking queue depth and budget.
fn try_queue(
    state: &ConcurrencyState,
    queue_policy: &QueuePolicy,
    timeout: &TimeoutPolicy,
    elapsed_ms: u64,
    now: &str,
    limit_name: &str,
    limit_value: u32,
) -> AdmissionDecision {
    // Check queue depth
    if state.queue_depth >= queue_policy.max_depth {
        return AdmissionDecision {
            outcome: AdmissionOutcome::RejectedQueueFull,
            limiting_policy: format!("{} ({}), queue_max={}", limit_name, limit_value, queue_policy.max_depth),
            state_snapshot: state.clone(),
            queue_position: None,
            decided_at: now.into(),
        };
    }

    // Check if total budget allows queue wait + one attempt execution
    let remaining = timeout.total_timeout_ms.saturating_sub(elapsed_ms);
    let needed = timeout.attempt_timeout_ms;
    if remaining < needed {
        return AdmissionDecision {
            outcome: AdmissionOutcome::RejectedBudget,
            limiting_policy: format!(
                "{} ({}), remaining={}ms < needed={}ms",
                limit_name, limit_value, remaining, needed,
            ),
            state_snapshot: state.clone(),
            queue_position: None,
            decided_at: now.into(),
        };
    }

    AdmissionDecision {
        outcome: AdmissionOutcome::Queued,
        limiting_policy: format!("{} ({})", limit_name, limit_value),
        state_snapshot: state.clone(),
        queue_position: Some(state.queue_depth),
        decided_at: now.into(),
    }
}

/// Check if a queued request has expired (should be called periodically).
pub fn check_queue_expiry(
    enqueued_at_ms: u64,
    current_ms: u64,
    queue_policy: &QueuePolicy,
) -> bool {
    current_ms.saturating_sub(enqueued_at_ms) >= queue_policy.queue_timeout_ms
}

// ----------------------------------------------------------------
// Scheduling record
// ----------------------------------------------------------------

/// Audit artifact capturing the full scheduling lifecycle of an invocation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SchedulingRecord {
    /// Correlation ID (links to ComposedInvocationRecord).
    pub correlation_id: String,
    /// Logical service / pool name.
    pub pool_name: String,
    /// Selected endpoint.
    pub endpoint_id: String,
    /// Admission decision.
    pub admission: AdmissionDecision,
    /// Time spent waiting in queue (ms). 0 if admitted immediately.
    pub queue_wait_ms: u64,
    /// Time spent executing (ms). 0 if never dispatched.
    pub execution_ms: u64,
    /// Whether the request was dispatched (admitted or dequeued).
    pub dispatched: bool,
    /// Final scheduling outcome.
    pub final_outcome: AdmissionOutcome,
}

impl SchedulingRecord {
    /// Create for an immediately admitted invocation.
    pub fn admitted(
        correlation_id: &str,
        pool_name: &str,
        endpoint_id: &str,
        admission: AdmissionDecision,
        execution_ms: u64,
    ) -> Self {
        Self {
            correlation_id: correlation_id.into(),
            pool_name: pool_name.into(),
            endpoint_id: endpoint_id.into(),
            admission,
            queue_wait_ms: 0,
            execution_ms,
            dispatched: true,
            final_outcome: AdmissionOutcome::Admitted,
        }
    }

    /// Create for a rejected invocation (never dispatched).
    pub fn rejected(
        correlation_id: &str,
        pool_name: &str,
        endpoint_id: &str,
        admission: AdmissionDecision,
    ) -> Self {
        let outcome = admission.outcome;
        Self {
            correlation_id: correlation_id.into(),
            pool_name: pool_name.into(),
            endpoint_id: endpoint_id.into(),
            admission,
            queue_wait_ms: 0,
            execution_ms: 0,
            dispatched: false,
            final_outcome: outcome,
        }
    }

    /// Create for a queued invocation that was eventually dispatched.
    pub fn queued_then_dispatched(
        correlation_id: &str,
        pool_name: &str,
        endpoint_id: &str,
        admission: AdmissionDecision,
        queue_wait_ms: u64,
        execution_ms: u64,
    ) -> Self {
        Self {
            correlation_id: correlation_id.into(),
            pool_name: pool_name.into(),
            endpoint_id: endpoint_id.into(),
            admission,
            queue_wait_ms,
            execution_ms,
            dispatched: true,
            final_outcome: AdmissionOutcome::Admitted,
        }
    }

    /// Create for a queued invocation that expired.
    pub fn expired(
        correlation_id: &str,
        pool_name: &str,
        endpoint_id: &str,
        admission: AdmissionDecision,
        queue_wait_ms: u64,
    ) -> Self {
        Self {
            correlation_id: correlation_id.into(),
            pool_name: pool_name.into(),
            endpoint_id: endpoint_id.into(),
            admission,
            queue_wait_ms,
            execution_ms: 0,
            dispatched: false,
            final_outcome: AdmissionOutcome::ExpiredInQueue,
        }
    }

    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "scheduling: {} → {}",
            self.pool_name, self.final_outcome.name(),
        ));
        lines.push(format!("  endpoint: {}", self.endpoint_id));
        lines.push(format!(
            "  timing: queued={}ms, exec={}ms, dispatched={}",
            self.queue_wait_ms, self.execution_ms, self.dispatched,
        ));
        lines.push(self.admission.explain());
        lines.join("\n")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Projection-visible overload behavior
// ----------------------------------------------------------------

/// How overload/admission rejection surfaces to the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OverloadBehavior {
    /// Immediate connection refusal (TCP RST).
    ImmediateRefusal,
    /// Translate to service-unavailable.
    ServiceUnavailable,
    /// Let queue timeout surface as a regular timeout.
    Timeout,
}

impl OverloadBehavior {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ImmediateRefusal => "immediate-refusal",
            Self::ServiceUnavailable => "service-unavailable",
            Self::Timeout => "timeout",
        }
    }
}

/// Map an admission outcome to projection-visible behavior.
pub fn overload_projection_behavior(outcome: AdmissionOutcome) -> OverloadBehavior {
    match outcome {
        // Admitted/queued: no overload visible
        AdmissionOutcome::Admitted | AdmissionOutcome::Queued => {
            // Not an overload condition — this shouldn't be called,
            // but return a safe default.
            OverloadBehavior::ServiceUnavailable
        }
        // Capacity rejections: immediate refusal
        AdmissionOutcome::RejectedEndpointCapacity
        | AdmissionOutcome::RejectedPoolCapacity
        | AdmissionOutcome::RejectedGlobalCapacity
        | AdmissionOutcome::RejectedQueueFull => OverloadBehavior::ImmediateRefusal,
        // Budget rejection: service unavailable (no point waiting)
        AdmissionOutcome::RejectedBudget => OverloadBehavior::ServiceUnavailable,
        // Queue expiry: surfaces as timeout
        AdmissionOutcome::ExpiredInQueue => OverloadBehavior::Timeout,
    }
}

/// Map an admission outcome to a ProjectionFailure (for compose integration).
pub fn admission_to_projection_failure(outcome: AdmissionOutcome) -> Option<ProjectionFailure> {
    match outcome {
        AdmissionOutcome::Admitted | AdmissionOutcome::Queued => None,
        AdmissionOutcome::RejectedEndpointCapacity
        | AdmissionOutcome::RejectedPoolCapacity
        | AdmissionOutcome::RejectedGlobalCapacity
        | AdmissionOutcome::RejectedQueueFull => Some(ProjectionFailure::ServiceUnavailable),
        AdmissionOutcome::RejectedBudget => Some(ProjectionFailure::ServiceUnavailable),
        AdmissionOutcome::ExpiredInQueue => Some(ProjectionFailure::Timeout),
    }
}

// ----------------------------------------------------------------
// Combined scheduling policy
// ----------------------------------------------------------------

/// Full scheduling configuration for a logical service.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SchedulingPolicy {
    pub admission: AdmissionPolicy,
    pub concurrency: ConcurrencyLimits,
    pub queue: QueuePolicy,
}

impl SchedulingPolicy {
    /// Conservative default: immediate admission, moderate limits.
    pub fn default_policy() -> Self {
        Self {
            admission: AdmissionPolicy::Immediate,
            concurrency: ConcurrencyLimits::default_limits(),
            queue: QueuePolicy::default_policy(),
        }
    }

    /// Queue-bounded with custom limits.
    pub fn queued(per_endpoint: u32, per_pool: u32, queue_depth: u32, queue_timeout_ms: u64) -> Self {
        Self {
            admission: AdmissionPolicy::QueueBounded,
            concurrency: ConcurrencyLimits::new(per_endpoint, per_pool, 0),
            queue: QueuePolicy::new(queue_depth, queue_timeout_ms),
        }
    }

    /// Best-effort with unlimited concurrency (for testing).
    pub fn permissive() -> Self {
        Self {
            admission: AdmissionPolicy::BestEffort,
            concurrency: ConcurrencyLimits::unlimited(),
            queue: QueuePolicy::default_policy(),
        }
    }

    pub fn explain(&self) -> String {
        format!(
            "scheduling: admission={}, {}, {}",
            self.admission.name(),
            self.concurrency.summary(),
            self.queue.summary(),
        )
    }
}

// ----------------------------------------------------------------
// Fairness tracker
// ----------------------------------------------------------------

/// Per-logical-service fairness tracking.
///
/// Ensures no single service monopolizes the global ceiling.
/// Each service has a fair share of the global capacity.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FairnessTracker {
    /// Service name → current in-flight count.
    pub service_in_flight: std::collections::BTreeMap<String, u32>,
    /// Global in-flight total.
    pub global_in_flight: u32,
    /// Global ceiling.
    pub global_ceiling: u32,
}

impl FairnessTracker {
    pub fn new(global_ceiling: u32) -> Self {
        Self {
            service_in_flight: std::collections::BTreeMap::new(),
            global_in_flight: 0,
            global_ceiling,
        }
    }

    /// Record an invocation being admitted for a service.
    pub fn admit(&mut self, service: &str) {
        *self.service_in_flight.entry(service.into()).or_insert(0) += 1;
        self.global_in_flight += 1;
    }

    /// Record an invocation completing for a service.
    pub fn complete(&mut self, service: &str) {
        if let Some(count) = self.service_in_flight.get_mut(service) {
            *count = count.saturating_sub(1);
        }
        self.global_in_flight = self.global_in_flight.saturating_sub(1);
    }

    /// Current in-flight for a service.
    pub fn service_count(&self, service: &str) -> u32 {
        self.service_in_flight.get(service).copied().unwrap_or(0)
    }

    /// Number of active services.
    pub fn active_services(&self) -> usize {
        self.service_in_flight.values().filter(|&&v| v > 0).count()
    }

    /// Fair share for a service (global ceiling / active services).
    /// Returns the ceiling if only one service or no global limit.
    pub fn fair_share(&self) -> u32 {
        if self.global_ceiling == 0 {
            return u32::MAX;
        }
        let active = self.active_services().max(1) as u32;
        self.global_ceiling / active
    }

    /// Check if admitting one more for this service would exceed
    /// its fair share of the global ceiling.
    pub fn would_exceed_fair_share(&self, service: &str) -> bool {
        if self.global_ceiling == 0 {
            return false;
        }
        let current = self.service_count(service);
        current >= self.fair_share()
    }

    /// Check if the global ceiling would be exceeded.
    pub fn would_exceed_global(&self) -> bool {
        self.global_ceiling > 0 && self.global_in_flight >= self.global_ceiling
    }

    pub fn explain(&self) -> String {
        let mut lines = vec![format!(
            "fairness: global={}/{}, services={}",
            self.global_in_flight, self.global_ceiling, self.active_services(),
        )];
        for (name, count) in &self.service_in_flight {
            if *count > 0 {
                lines.push(format!("  {}: {}", name, count));
            }
        }
        lines.join("\n")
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
    use crate::resilience::TimeoutPolicy;

    fn default_timeout() -> TimeoutPolicy {
        TimeoutPolicy::new(30_000, 120_000)
    }

    fn state(ep_inflight: u32, pool_inflight: u32, global_inflight: u32, queued: u32) -> ConcurrencyState {
        ConcurrencyState {
            endpoint_in_flight: ep_inflight,
            pool_in_flight: pool_inflight,
            global_in_flight: global_inflight,
            queue_depth: queued,
            endpoint_id: "ep-a".into(),
            pool_name: "compute.analytics".into(),
        }
    }

    // -- Admit under capacity --

    #[test]
    fn admit_when_under_all_limits() {
        let s = state(0, 0, 0, 0);
        let limits = ConcurrencyLimits::default_limits();
        let decision = evaluate_admission(
            &s, &limits, AdmissionPolicy::Immediate,
            &QueuePolicy::default_policy(), &default_timeout(), 0,
        );
        assert!(decision.outcome.is_admitted());
    }

    #[test]
    fn admit_at_boundary() {
        let limits = ConcurrencyLimits::new(4, 16, 64);
        let s = state(3, 15, 63, 0);
        let decision = evaluate_admission(
            &s, &limits, AdmissionPolicy::Immediate,
            &QueuePolicy::default_policy(), &default_timeout(), 0,
        );
        assert!(decision.outcome.is_admitted());
    }

    // -- Reject endpoint capacity with Immediate --

    #[test]
    fn reject_endpoint_capacity_immediate() {
        let limits = ConcurrencyLimits::new(4, 16, 64);
        let s = state(4, 5, 10, 0);
        let decision = evaluate_admission(
            &s, &limits, AdmissionPolicy::Immediate,
            &QueuePolicy::default_policy(), &default_timeout(), 0,
        );
        assert_eq!(decision.outcome, AdmissionOutcome::RejectedEndpointCapacity);
        assert!(decision.limiting_policy.contains("per_endpoint"));
    }

    // -- Reject pool capacity --

    #[test]
    fn reject_pool_capacity_immediate() {
        let limits = ConcurrencyLimits::new(4, 8, 64);
        let s = state(2, 8, 10, 0);
        let decision = evaluate_admission(
            &s, &limits, AdmissionPolicy::Immediate,
            &QueuePolicy::default_policy(), &default_timeout(), 0,
        );
        assert_eq!(decision.outcome, AdmissionOutcome::RejectedPoolCapacity);
    }

    // -- Reject global capacity --

    #[test]
    fn reject_global_capacity_immediate() {
        let limits = ConcurrencyLimits::new(4, 16, 8);
        let s = state(2, 5, 8, 0);
        let decision = evaluate_admission(
            &s, &limits, AdmissionPolicy::Immediate,
            &QueuePolicy::default_policy(), &default_timeout(), 0,
        );
        assert_eq!(decision.outcome, AdmissionOutcome::RejectedGlobalCapacity);
    }

    // -- Queue under QueueBounded --

    #[test]
    fn queue_when_endpoint_full() {
        let limits = ConcurrencyLimits::new(4, 16, 64);
        let s = state(4, 5, 10, 0);
        let decision = evaluate_admission(
            &s, &limits, AdmissionPolicy::QueueBounded,
            &QueuePolicy::new(32, 10_000), &default_timeout(), 0,
        );
        assert!(decision.outcome.is_queued());
        assert_eq!(decision.queue_position, Some(0));
    }

    #[test]
    fn queue_position_increments() {
        let limits = ConcurrencyLimits::new(4, 16, 64);
        let s = state(4, 5, 10, 5);
        let decision = evaluate_admission(
            &s, &limits, AdmissionPolicy::QueueBounded,
            &QueuePolicy::new(32, 10_000), &default_timeout(), 0,
        );
        assert!(decision.outcome.is_queued());
        assert_eq!(decision.queue_position, Some(5));
    }

    // -- Reject queue full --

    #[test]
    fn reject_queue_full() {
        let limits = ConcurrencyLimits::new(4, 16, 64);
        let s = state(4, 5, 10, 32);
        let decision = evaluate_admission(
            &s, &limits, AdmissionPolicy::QueueBounded,
            &QueuePolicy::new(32, 10_000), &default_timeout(), 0,
        );
        assert_eq!(decision.outcome, AdmissionOutcome::RejectedQueueFull);
    }

    // -- Reject budget --

    #[test]
    fn reject_budget_when_insufficient_remaining() {
        let limits = ConcurrencyLimits::new(4, 16, 64);
        let s = state(4, 5, 10, 0);
        // Total budget 120s, already elapsed 100s, attempt needs 30s
        // Remaining: 20s. Queue timeout 10s. But need 30s for attempt after queue.
        let decision = evaluate_admission(
            &s, &limits, AdmissionPolicy::QueueBounded,
            &QueuePolicy::new(32, 10_000),
            &TimeoutPolicy::new(30_000, 120_000),
            100_000,
        );
        assert_eq!(decision.outcome, AdmissionOutcome::RejectedBudget);
    }

    #[test]
    fn queue_when_budget_sufficient() {
        let limits = ConcurrencyLimits::new(4, 16, 64);
        let s = state(4, 5, 10, 0);
        // Total budget 120s, elapsed 0, attempt needs 30s, queue timeout 10s
        // Remaining: 120s, needed: 30s per attempt. Fine.
        let decision = evaluate_admission(
            &s, &limits, AdmissionPolicy::QueueBounded,
            &QueuePolicy::new(32, 10_000),
            &TimeoutPolicy::new(30_000, 120_000),
            0,
        );
        assert!(decision.outcome.is_queued());
    }

    // -- Queue expiry --

    #[test]
    fn queue_expiry_detection() {
        let policy = QueuePolicy::new(32, 10_000);
        assert!(!check_queue_expiry(1000, 5000, &policy));   // 4s < 10s
        assert!(!check_queue_expiry(1000, 10999, &policy));  // 9.999s < 10s
        assert!(check_queue_expiry(1000, 11000, &policy));   // 10s = 10s
        assert!(check_queue_expiry(1000, 20000, &policy));   // 19s > 10s
    }

    // -- Fairness --

    #[test]
    fn fairness_tracks_services() {
        let mut ft = FairnessTracker::new(16);
        ft.admit("svc-a");
        ft.admit("svc-a");
        ft.admit("svc-b");

        assert_eq!(ft.service_count("svc-a"), 2);
        assert_eq!(ft.service_count("svc-b"), 1);
        assert_eq!(ft.global_in_flight, 3);
        assert_eq!(ft.active_services(), 2);
    }

    #[test]
    fn fairness_complete_decrements() {
        let mut ft = FairnessTracker::new(16);
        ft.admit("svc-a");
        ft.admit("svc-a");
        ft.complete("svc-a");

        assert_eq!(ft.service_count("svc-a"), 1);
        assert_eq!(ft.global_in_flight, 1);
    }

    #[test]
    fn fair_share_divides_evenly() {
        let mut ft = FairnessTracker::new(16);
        ft.admit("svc-a");
        ft.admit("svc-b");
        // 2 active services, ceiling 16 → fair share = 8
        assert_eq!(ft.fair_share(), 8);
    }

    #[test]
    fn fair_share_single_service_gets_full_ceiling() {
        let mut ft = FairnessTracker::new(16);
        ft.admit("svc-a");
        // 1 active service → fair share = 16
        assert_eq!(ft.fair_share(), 16);
    }

    #[test]
    fn would_exceed_fair_share() {
        let mut ft = FairnessTracker::new(4);
        ft.admit("svc-a");
        ft.admit("svc-a");
        ft.admit("svc-b");
        ft.admit("svc-b");
        // fair share = 4/2 = 2. svc-a has 2 → would exceed
        assert!(ft.would_exceed_fair_share("svc-a"));
        assert!(ft.would_exceed_fair_share("svc-b"));
        // svc-c has 0 → would not exceed
        assert!(!ft.would_exceed_fair_share("svc-c"));
    }

    #[test]
    fn global_ceiling_enforced() {
        let mut ft = FairnessTracker::new(4);
        ft.admit("svc-a");
        ft.admit("svc-a");
        ft.admit("svc-b");
        assert!(!ft.would_exceed_global());
        ft.admit("svc-b");
        assert!(ft.would_exceed_global());
    }

    #[test]
    fn unlimited_global_never_exceeds() {
        let mut ft = FairnessTracker::new(0);
        for _ in 0..1000 {
            ft.admit("svc-a");
        }
        assert!(!ft.would_exceed_global());
        assert!(!ft.would_exceed_fair_share("svc-a"));
    }

    // -- Projection-visible overload --

    #[test]
    fn capacity_rejection_is_immediate_refusal() {
        assert_eq!(
            overload_projection_behavior(AdmissionOutcome::RejectedEndpointCapacity),
            OverloadBehavior::ImmediateRefusal,
        );
        assert_eq!(
            overload_projection_behavior(AdmissionOutcome::RejectedPoolCapacity),
            OverloadBehavior::ImmediateRefusal,
        );
        assert_eq!(
            overload_projection_behavior(AdmissionOutcome::RejectedGlobalCapacity),
            OverloadBehavior::ImmediateRefusal,
        );
        assert_eq!(
            overload_projection_behavior(AdmissionOutcome::RejectedQueueFull),
            OverloadBehavior::ImmediateRefusal,
        );
    }

    #[test]
    fn budget_rejection_is_service_unavailable() {
        assert_eq!(
            overload_projection_behavior(AdmissionOutcome::RejectedBudget),
            OverloadBehavior::ServiceUnavailable,
        );
    }

    #[test]
    fn queue_expiry_is_timeout() {
        assert_eq!(
            overload_projection_behavior(AdmissionOutcome::ExpiredInQueue),
            OverloadBehavior::Timeout,
        );
    }

    #[test]
    fn admission_to_projection_failure_mapping() {
        assert_eq!(admission_to_projection_failure(AdmissionOutcome::Admitted), None);
        assert_eq!(admission_to_projection_failure(AdmissionOutcome::Queued), None);
        assert_eq!(
            admission_to_projection_failure(AdmissionOutcome::RejectedEndpointCapacity),
            Some(ProjectionFailure::ServiceUnavailable),
        );
        assert_eq!(
            admission_to_projection_failure(AdmissionOutcome::ExpiredInQueue),
            Some(ProjectionFailure::Timeout),
        );
    }

    // -- Scheduling record --

    #[test]
    fn scheduling_record_admitted() {
        let decision = AdmissionDecision {
            outcome: AdmissionOutcome::Admitted,
            limiting_policy: String::new(),
            state_snapshot: state(1, 3, 5, 0),
            queue_position: None,
            decided_at: "1234ms".into(),
        };
        let record = SchedulingRecord::admitted(
            "cor-001", "compute.analytics", "ep-a", decision, 42,
        );
        assert!(record.dispatched);
        assert_eq!(record.queue_wait_ms, 0);
        assert_eq!(record.execution_ms, 42);
    }

    #[test]
    fn scheduling_record_queued_dispatched() {
        let decision = AdmissionDecision {
            outcome: AdmissionOutcome::Queued,
            limiting_policy: "endpoint ceiling (4)".into(),
            state_snapshot: state(4, 5, 10, 3),
            queue_position: Some(3),
            decided_at: "1234ms".into(),
        };
        let record = SchedulingRecord::queued_then_dispatched(
            "cor-002", "compute.analytics", "ep-a", decision, 500, 30,
        );
        assert!(record.dispatched);
        assert_eq!(record.queue_wait_ms, 500);
        assert_eq!(record.execution_ms, 30);
    }

    #[test]
    fn scheduling_record_expired() {
        let decision = AdmissionDecision {
            outcome: AdmissionOutcome::Queued,
            limiting_policy: "pool ceiling (8)".into(),
            state_snapshot: state(2, 8, 15, 5),
            queue_position: Some(5),
            decided_at: "1234ms".into(),
        };
        let record = SchedulingRecord::expired(
            "cor-003", "compute.db", "ep-b", decision, 10_000,
        );
        assert!(!record.dispatched);
        assert_eq!(record.queue_wait_ms, 10_000);
        assert_eq!(record.final_outcome, AdmissionOutcome::ExpiredInQueue);
    }

    // -- Explain output --

    #[test]
    fn explain_includes_scheduling_details() {
        let decision = AdmissionDecision {
            outcome: AdmissionOutcome::Queued,
            limiting_policy: "endpoint ceiling (4)".into(),
            state_snapshot: state(4, 6, 12, 2),
            queue_position: Some(2),
            decided_at: "5000ms".into(),
        };
        let record = SchedulingRecord::queued_then_dispatched(
            "cor-004", "compute.analytics", "ep-a", decision, 200, 50,
        );
        let explain = record.explain();
        assert!(explain.contains("compute.analytics"));
        assert!(explain.contains("ep-a"));
        assert!(explain.contains("queued=200ms"));
        assert!(explain.contains("exec=50ms"));
        assert!(explain.contains("endpoint ceiling"));
        assert!(explain.contains("queue position: 2"));
    }

    // -- Scheduling policy presets --

    #[test]
    fn default_policy_is_immediate() {
        let p = SchedulingPolicy::default_policy();
        assert_eq!(p.admission, AdmissionPolicy::Immediate);
        assert_eq!(p.concurrency.per_endpoint, 4);
    }

    #[test]
    fn queued_policy() {
        let p = SchedulingPolicy::queued(2, 8, 16, 5_000);
        assert_eq!(p.admission, AdmissionPolicy::QueueBounded);
        assert_eq!(p.concurrency.per_endpoint, 2);
        assert_eq!(p.queue.max_depth, 16);
    }

    #[test]
    fn permissive_policy() {
        let p = SchedulingPolicy::permissive();
        assert_eq!(p.admission, AdmissionPolicy::BestEffort);
        assert_eq!(p.concurrency.per_endpoint, u32::MAX);
    }
}
