//! S5.4 — Lifecycle, resilience, and recovery semantics.
//!
//! Once an invocation is admitted (S5.3), the question becomes:
//! what happens when an allowed dependency misbehaves over time?
//!
//! This module defines:
//!   - Retry doctrine (explicit, never accidental)
//!   - Timeout and backoff policy (inspectable)
//!   - Endpoint health model (observational, not magical)
//!   - Re-resolution and failover semantics (policy-bounded)
//!   - Recovery chain audit (correlated across attempts)
//!   - Projection-visible failure behavior (classified)
//!
//! Doctrine:
//!   - No automatic retries for non-idempotent operations
//!   - Retries respect trust policy — re-resolution must verify
//!   - Health state is derived from observation, not declared
//!   - Failover is explicit and auditable
//!   - The guest sees classified behavior, not retry internals

use crate::invoke::InvocationStatus;
use crate::compose::ProjectionFailure;
use crate::trust_compute::TrustPolicy;

// ----------------------------------------------------------------
// Idempotency classification
// ----------------------------------------------------------------

/// Whether an operation is safe to retry without side effects.
///
/// This is the fundamental boundary: retries that cross an
/// idempotency boundary can cause duplicate effects. The system
/// must never retry across this boundary automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IdempotencyClass {
    /// Safe to retry — operation produces the same result on repeat.
    /// Examples: GET, read, query, health check.
    Idempotent,
    /// Retry may cause duplicate effects — requires explicit opt-in.
    /// Examples: POST, write, execute, send.
    NonIdempotent,
    /// Unknown — treat as non-idempotent (safe default).
    Unknown,
}

impl IdempotencyClass {
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Idempotent)
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Idempotent => "idempotent",
            Self::NonIdempotent => "non-idempotent",
            Self::Unknown => "unknown",
        }
    }
}

// ----------------------------------------------------------------
// Retry policy
// ----------------------------------------------------------------

/// Retry policy — defines whether and how retries occur.
///
/// Retries are owned by the invocation layer, not the projection
/// layer. The projection layer sees only the final outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "strategy", rename_all = "kebab-case")]
pub enum RetryPolicy {
    /// No retries. Failure is immediately terminal.
    None,
    /// Fixed delay between attempts.
    Fixed {
        max_attempts: u32,
        delay_ms: u64,
    },
    /// Exponential backoff with jitter.
    ExponentialBackoff {
        max_attempts: u32,
        initial_delay_ms: u64,
        max_delay_ms: u64,
    },
}

impl RetryPolicy {
    pub fn no_retry() -> Self {
        Self::None
    }

    pub fn fixed(max_attempts: u32, delay_ms: u64) -> Self {
        Self::Fixed { max_attempts, delay_ms }
    }

    pub fn exponential(max_attempts: u32, initial_delay_ms: u64, max_delay_ms: u64) -> Self {
        Self::ExponentialBackoff { max_attempts, initial_delay_ms, max_delay_ms }
    }

    pub fn max_attempts(&self) -> u32 {
        match self {
            Self::None => 1,
            Self::Fixed { max_attempts, .. } => *max_attempts,
            Self::ExponentialBackoff { max_attempts, .. } => *max_attempts,
        }
    }

    /// Compute delay for a given attempt number (0-indexed).
    pub fn delay_for_attempt(&self, attempt: u32) -> u64 {
        match self {
            Self::None => 0,
            Self::Fixed { delay_ms, .. } => *delay_ms,
            Self::ExponentialBackoff { initial_delay_ms, max_delay_ms, .. } => {
                let multiplier = if attempt >= 64 { u64::MAX } else { 1u64 << attempt };
                let delay = initial_delay_ms.saturating_mul(multiplier);
                delay.min(*max_delay_ms)
            }
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::None => "no-retry".into(),
            Self::Fixed { max_attempts, delay_ms } =>
                format!("fixed({}x, {}ms)", max_attempts, delay_ms),
            Self::ExponentialBackoff { max_attempts, initial_delay_ms, max_delay_ms } =>
                format!("exp-backoff({}x, {}ms..{}ms)", max_attempts, initial_delay_ms, max_delay_ms),
        }
    }
}

/// Determine the effective retry policy for an invocation.
///
/// Non-idempotent operations never get automatic retries,
/// regardless of what the configured policy says.
pub fn effective_retry_policy(
    configured: RetryPolicy,
    idempotency: IdempotencyClass,
) -> RetryPolicy {
    if idempotency.is_retryable() {
        configured
    } else {
        // Non-idempotent or unknown: no automatic retries
        RetryPolicy::None
    }
}

// ----------------------------------------------------------------
// Retryable failure classification
// ----------------------------------------------------------------

/// Whether a specific failure status is worth retrying.
///
/// Some failures are definitively terminal — retrying won't help.
/// Others are transient and may succeed on retry.
pub fn is_retryable_failure(status: InvocationStatus) -> bool {
    match status {
        // Transient — may succeed on retry
        InvocationStatus::Unreachable => true,
        InvocationStatus::Timeout => true,
        InvocationStatus::TransportError => true,
        // Terminal — retrying won't help
        InvocationStatus::Success => false,
        InvocationStatus::ExecutionError => false,
        InvocationStatus::ContractViolation => false,
        InvocationStatus::Unauthorized => false,
        InvocationStatus::Untrusted => false,
        InvocationStatus::VerificationFailed => false,
    }
}

// ----------------------------------------------------------------
// Timeout policy
// ----------------------------------------------------------------

/// Timeout configuration for compute invocations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TimeoutPolicy {
    /// Per-attempt timeout in milliseconds.
    pub attempt_timeout_ms: u64,
    /// Total timeout across all attempts (including retries).
    pub total_timeout_ms: u64,
}

impl TimeoutPolicy {
    pub fn new(attempt_ms: u64, total_ms: u64) -> Self {
        Self { attempt_timeout_ms: attempt_ms, total_timeout_ms: total_ms }
    }

    /// Default: 30s per attempt, 120s total.
    pub fn default_policy() -> Self {
        Self { attempt_timeout_ms: 30_000, total_timeout_ms: 120_000 }
    }

    /// Whether there is budget remaining for another attempt.
    pub fn has_budget(&self, elapsed_ms: u64) -> bool {
        elapsed_ms + self.attempt_timeout_ms <= self.total_timeout_ms
    }

    pub fn summary(&self) -> String {
        format!("timeout({}ms/attempt, {}ms total)", self.attempt_timeout_ms, self.total_timeout_ms)
    }
}

// ----------------------------------------------------------------
// Endpoint health
// ----------------------------------------------------------------

/// Observational health state of a compute endpoint.
///
/// Health is derived from invocation outcomes, not declared.
/// Transitions are driven by `observe_outcome()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EndpointHealthState {
    /// No observations yet.
    Unknown,
    /// Recent invocations succeeded.
    Healthy,
    /// Some recent failures, but not consistently failing.
    Suspect,
    /// Consistently failing — endpoint appears down.
    Unreachable,
    /// Trust evaluation denied — policy blocked.
    Denied,
    /// Responding but with degraded performance or partial failures.
    Degraded,
}

impl EndpointHealthState {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Healthy => "healthy",
            Self::Suspect => "suspect",
            Self::Unreachable => "unreachable",
            Self::Denied => "denied",
            Self::Degraded => "degraded",
        }
    }

    /// Whether this state allows new invocations to be dispatched.
    pub fn allows_dispatch(&self) -> bool {
        match self {
            Self::Unknown | Self::Healthy | Self::Suspect | Self::Degraded => true,
            Self::Unreachable | Self::Denied => false,
        }
    }
}

/// Tracks endpoint health over a sliding window of observations.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EndpointHealthTracker {
    /// Endpoint identifier.
    pub endpoint_id: String,
    /// Current health state.
    pub state: EndpointHealthState,
    /// Total successes observed.
    pub successes: u64,
    /// Total failures observed.
    pub failures: u64,
    /// Consecutive failures (resets on success).
    pub consecutive_failures: u32,
    /// Consecutive successes (resets on failure).
    pub consecutive_successes: u32,
    /// Timestamp of last observation.
    pub last_observed: String,
    /// Timestamp of last state transition.
    pub last_transition: String,
    /// Threshold: consecutive failures to move to Unreachable.
    #[serde(default = "default_failure_threshold")]
    pub failure_threshold: u32,
    /// Threshold: consecutive successes to recover from Suspect.
    #[serde(default = "default_recovery_threshold")]
    pub recovery_threshold: u32,
}

fn default_failure_threshold() -> u32 { 3 }
fn default_recovery_threshold() -> u32 { 2 }

impl EndpointHealthTracker {
    pub fn new(endpoint_id: &str) -> Self {
        Self {
            endpoint_id: endpoint_id.into(),
            state: EndpointHealthState::Unknown,
            successes: 0,
            failures: 0,
            consecutive_failures: 0,
            consecutive_successes: 0,
            last_observed: String::new(),
            last_transition: String::new(),
            failure_threshold: default_failure_threshold(),
            recovery_threshold: default_recovery_threshold(),
        }
    }

    /// Observe an invocation outcome and update health state.
    pub fn observe(&mut self, status: InvocationStatus) -> EndpointHealthState {
        let now = now_ms();
        self.last_observed = now.clone();
        let old_state = self.state;

        match status {
            InvocationStatus::Success => {
                self.successes += 1;
                self.consecutive_successes += 1;
                self.consecutive_failures = 0;
                self.state = match old_state {
                    EndpointHealthState::Unknown => EndpointHealthState::Healthy,
                    EndpointHealthState::Suspect => {
                        if self.consecutive_successes >= self.recovery_threshold {
                            EndpointHealthState::Healthy
                        } else {
                            EndpointHealthState::Suspect
                        }
                    }
                    EndpointHealthState::Degraded => {
                        if self.consecutive_successes >= self.recovery_threshold {
                            EndpointHealthState::Healthy
                        } else {
                            EndpointHealthState::Degraded
                        }
                    }
                    // Success while unreachable — still suspect until proven
                    EndpointHealthState::Unreachable => EndpointHealthState::Suspect,
                    EndpointHealthState::Denied => EndpointHealthState::Denied,
                    EndpointHealthState::Healthy => EndpointHealthState::Healthy,
                };
            }

            InvocationStatus::Unauthorized
            | InvocationStatus::Untrusted
            | InvocationStatus::VerificationFailed => {
                self.failures += 1;
                self.consecutive_failures += 1;
                self.consecutive_successes = 0;
                self.state = EndpointHealthState::Denied;
            }

            _ => {
                // All other failures (transport, execution, contract, timeout)
                self.failures += 1;
                self.consecutive_failures += 1;
                self.consecutive_successes = 0;
                self.state = if self.consecutive_failures >= self.failure_threshold {
                    EndpointHealthState::Unreachable
                } else if old_state == EndpointHealthState::Healthy {
                    EndpointHealthState::Suspect
                } else {
                    EndpointHealthState::Suspect
                };
            }
        }

        if self.state != old_state {
            self.last_transition = now;
        }
        self.state
    }

    /// Mark endpoint as denied by policy (external signal, not observation).
    pub fn mark_denied(&mut self) {
        let now = now_ms();
        self.state = EndpointHealthState::Denied;
        self.last_transition = now;
    }

    pub fn explain(&self) -> String {
        format!(
            "health: {} (ok={}, fail={}, consec_fail={}, consec_ok={})",
            self.state.name(),
            self.successes, self.failures,
            self.consecutive_failures, self.consecutive_successes,
        )
    }
}

// ----------------------------------------------------------------
// Failover policy
// ----------------------------------------------------------------

/// What to do when an endpoint fails during recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailoverStrategy {
    /// Retry the same resolved endpoint.
    RetrySame,
    /// Re-resolve the logical name (may yield a different endpoint).
    ReResolve,
    /// Fail closed — no retry, no failover.
    FailClosed,
}

impl FailoverStrategy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::RetrySame => "retry-same",
            Self::ReResolve => "re-resolve",
            Self::FailClosed => "fail-closed",
        }
    }
}

/// Determine failover strategy based on trust policy and failure type.
///
/// Doctrine:
///   - Unreachable / TransportError → ReResolve
///     The endpoint may have moved, rotated, or crashed. Re-resolution
///     queries the pool for an alternate.
///   - Timeout → RetrySame
///     Timeout means the endpoint's identity is still valid — it responded
///     (or at least accepted the connection). The issue is latency, not
///     routing ambiguity. This is a deliberate choice: timeout is NOT
///     treated as a rerouting trigger.
///   - ExecutionError / ContractViolation → RetrySame
///     The endpoint is reachable and identity-valid. The failure is in
///     the invocation payload or component logic.
///   - Trust failures in strict → FailClosed
///     No recovery path. The endpoint was rejected by policy.
pub fn failover_for_failure(
    status: InvocationStatus,
    trust_policy: TrustPolicy,
) -> FailoverStrategy {
    match status {
        // Trust failures: strict fails closed, others retry same
        InvocationStatus::Unauthorized
        | InvocationStatus::Untrusted
        | InvocationStatus::VerificationFailed => {
            match trust_policy {
                TrustPolicy::Strict => FailoverStrategy::FailClosed,
                _ => FailoverStrategy::RetrySame,
            }
        }
        // Transport failures: re-resolve (endpoint may have moved)
        InvocationStatus::Unreachable
        | InvocationStatus::TransportError => FailoverStrategy::ReResolve,
        // Timeout: retry same (endpoint exists but slow)
        InvocationStatus::Timeout => FailoverStrategy::RetrySame,
        // Execution/contract errors: retry same (endpoint is valid)
        InvocationStatus::ExecutionError
        | InvocationStatus::ContractViolation => FailoverStrategy::RetrySame,
        // Success: no failover needed
        InvocationStatus::Success => FailoverStrategy::RetrySame,
    }
}

// ----------------------------------------------------------------
// Recovery record
// ----------------------------------------------------------------

/// A single attempt within a recovery chain.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RecoveryAttempt {
    /// Attempt number (0-indexed).
    pub attempt: u32,
    /// Endpoint used for this attempt.
    pub endpoint: String,
    /// Outcome status.
    pub status: InvocationStatus,
    /// Duration of this attempt in milliseconds.
    pub duration_ms: u64,
    /// Failover strategy that led to this attempt (None for first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover: Option<FailoverStrategy>,
    /// Whether endpoint was re-resolved for this attempt.
    pub re_resolved: bool,
    /// Timestamp of attempt.
    pub timestamp: String,
}

/// Full recovery chain — links all attempts under one correlation ID.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RecoveryRecord {
    /// Correlation ID (same as ComposedInvocationRecord).
    pub correlation_id: String,
    /// Retry policy that governed this recovery.
    pub retry_policy: RetryPolicy,
    /// Timeout policy that governed this recovery.
    pub timeout_policy: TimeoutPolicy,
    /// Idempotency classification of the operation.
    pub idempotency: IdempotencyClass,
    /// All attempts in order.
    pub attempts: Vec<RecoveryAttempt>,
    /// Final outcome status.
    pub final_status: InvocationStatus,
    /// Total wall-clock duration across all attempts.
    pub total_duration_ms: u64,
    /// Whether the operation ultimately succeeded.
    pub succeeded: bool,
}

impl RecoveryRecord {
    pub fn single_attempt(
        correlation_id: &str,
        endpoint: &str,
        status: InvocationStatus,
        duration_ms: u64,
        idempotency: IdempotencyClass,
    ) -> Self {
        Self {
            correlation_id: correlation_id.into(),
            retry_policy: RetryPolicy::None,
            timeout_policy: TimeoutPolicy::default_policy(),
            idempotency,
            attempts: vec![RecoveryAttempt {
                attempt: 0,
                endpoint: endpoint.into(),
                status,
                duration_ms,
                failover: None,
                re_resolved: false,
                timestamp: now_ms(),
            }],
            final_status: status,
            total_duration_ms: duration_ms,
            succeeded: status == InvocationStatus::Success,
        }
    }

    pub fn attempt_count(&self) -> u32 {
        self.attempts.len() as u32
    }

    pub fn had_retries(&self) -> bool {
        self.attempts.len() > 1
    }

    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "recovery: {} attempt(s), final={}, {}ms total",
            self.attempt_count(), self.final_status.name(), self.total_duration_ms,
        ));
        lines.push(format!(
            "  policy: {} / {} / {}",
            self.retry_policy.summary(),
            self.timeout_policy.summary(),
            self.idempotency.name(),
        ));
        for a in &self.attempts {
            let failover_str = a.failover
                .map(|f| format!(" [{}{}]", f.name(), if a.re_resolved { ",re-resolved" } else { "" }))
                .unwrap_or_default();
            lines.push(format!(
                "  #{}: {} → {} ({}ms){}",
                a.attempt, a.endpoint, a.status.name(), a.duration_ms, failover_str,
            ));
        }
        lines.join("\n")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Projection-visible failure behavior
// ----------------------------------------------------------------

/// How a failure should be surfaced to the guest through the
/// projection layer.
///
/// Not all failures should be exposed identically. Some warrant
/// immediate connection refusal, others should appear as a
/// service error, and some should be masked as unavailable
/// to avoid leaking internal topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProjectionBehavior {
    /// Surface the exact failure class to the guest.
    /// Used when the guest needs to distinguish failure modes.
    SurfaceDirect,
    /// Translate to service-unavailable (TCP RST / connection refused).
    /// Used for transport failures — the service appears down.
    TranslateUnavailable,
    /// Immediate close — reject the connection before any data.
    /// Used for trust failures — deny access without explanation.
    ImmediateClose,
}

impl ProjectionBehavior {
    pub fn name(&self) -> &'static str {
        match self {
            Self::SurfaceDirect => "surface-direct",
            Self::TranslateUnavailable => "translate-unavailable",
            Self::ImmediateClose => "immediate-close",
        }
    }
}

/// Determine how a projection failure should be surfaced to the guest.
pub fn projection_behavior(
    failure: ProjectionFailure,
    trust_policy: TrustPolicy,
) -> ProjectionBehavior {
    match failure {
        // Trust failures: immediate close in strict, surface direct otherwise
        ProjectionFailure::Unauthorized
        | ProjectionFailure::Untrusted
        | ProjectionFailure::VerificationFailed => {
            match trust_policy {
                TrustPolicy::Strict => ProjectionBehavior::ImmediateClose,
                _ => ProjectionBehavior::SurfaceDirect,
            }
        }
        // Transport failures: translate to unavailable
        ProjectionFailure::ServiceUnavailable
        | ProjectionFailure::TransportFailure => ProjectionBehavior::TranslateUnavailable,
        // Timeout: surface directly (guest may want to retry)
        ProjectionFailure::Timeout => ProjectionBehavior::SurfaceDirect,
        // Backend/config errors: surface directly
        ProjectionFailure::BackendError
        | ProjectionFailure::ConfigurationError => ProjectionBehavior::SurfaceDirect,
    }
}

// ----------------------------------------------------------------
// Combined resilience policy
// ----------------------------------------------------------------

/// Full resilience configuration for a compute invocation path.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResiliencePolicy {
    pub retry: RetryPolicy,
    pub timeout: TimeoutPolicy,
    pub idempotency: IdempotencyClass,
    pub trust_policy: TrustPolicy,
}

impl ResiliencePolicy {
    /// Conservative default: no retries, 30s timeout, unknown idempotency.
    pub fn conservative() -> Self {
        Self {
            retry: RetryPolicy::None,
            timeout: TimeoutPolicy::default_policy(),
            idempotency: IdempotencyClass::Unknown,
            trust_policy: TrustPolicy::TrustedLocal,
        }
    }

    /// For idempotent read operations: exponential backoff, 3 attempts.
    pub fn for_reads() -> Self {
        Self {
            retry: RetryPolicy::exponential(3, 100, 5_000),
            timeout: TimeoutPolicy::new(10_000, 60_000),
            idempotency: IdempotencyClass::Idempotent,
            trust_policy: TrustPolicy::TrustedLocal,
        }
    }

    /// For non-idempotent writes: no retry regardless of config.
    pub fn for_writes() -> Self {
        Self {
            retry: RetryPolicy::None,
            timeout: TimeoutPolicy::new(30_000, 30_000),
            idempotency: IdempotencyClass::NonIdempotent,
            trust_policy: TrustPolicy::TrustedLocal,
        }
    }

    /// Effective retry policy (respects idempotency boundary).
    pub fn effective_retry(&self) -> RetryPolicy {
        effective_retry_policy(self.retry, self.idempotency)
    }

    pub fn explain(&self) -> String {
        let effective = self.effective_retry();
        format!(
            "resilience: {} / {} / idempotency={} / trust={}{}",
            effective.summary(),
            self.timeout.summary(),
            self.idempotency.name(),
            self.trust_policy.name(),
            if effective != self.retry {
                format!(" (configured {} suppressed by idempotency)", self.retry.summary())
            } else {
                String::new()
            },
        )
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

    // -- Idempotency --

    #[test]
    fn idempotency_gates_retry() {
        assert!(IdempotencyClass::Idempotent.is_retryable());
        assert!(!IdempotencyClass::NonIdempotent.is_retryable());
        assert!(!IdempotencyClass::Unknown.is_retryable());
    }

    // -- Retry policy --

    #[test]
    fn no_retry_has_one_attempt() {
        let p = RetryPolicy::no_retry();
        assert_eq!(p.max_attempts(), 1);
        assert_eq!(p.delay_for_attempt(0), 0);
    }

    #[test]
    fn fixed_retry_constant_delay() {
        let p = RetryPolicy::fixed(3, 500);
        assert_eq!(p.max_attempts(), 3);
        assert_eq!(p.delay_for_attempt(0), 500);
        assert_eq!(p.delay_for_attempt(1), 500);
        assert_eq!(p.delay_for_attempt(2), 500);
    }

    #[test]
    fn exponential_backoff_grows() {
        let p = RetryPolicy::exponential(5, 100, 10_000);
        assert_eq!(p.max_attempts(), 5);
        assert_eq!(p.delay_for_attempt(0), 100);   // 100 * 2^0
        assert_eq!(p.delay_for_attempt(1), 200);   // 100 * 2^1
        assert_eq!(p.delay_for_attempt(2), 400);   // 100 * 2^2
        assert_eq!(p.delay_for_attempt(3), 800);   // 100 * 2^3
        // Capped at max
        assert_eq!(p.delay_for_attempt(10), 10_000);
    }

    #[test]
    fn effective_policy_suppresses_non_idempotent() {
        let configured = RetryPolicy::exponential(3, 100, 5_000);
        let effective = effective_retry_policy(configured, IdempotencyClass::NonIdempotent);
        assert_eq!(effective, RetryPolicy::None);

        let effective2 = effective_retry_policy(configured, IdempotencyClass::Idempotent);
        assert_eq!(effective2.max_attempts(), 3);
    }

    #[test]
    fn unknown_idempotency_suppresses_retry() {
        let configured = RetryPolicy::fixed(5, 100);
        let effective = effective_retry_policy(configured, IdempotencyClass::Unknown);
        assert_eq!(effective, RetryPolicy::None);
    }

    // -- Retryable failure classification --

    #[test]
    fn retryable_failures() {
        assert!(is_retryable_failure(InvocationStatus::Unreachable));
        assert!(is_retryable_failure(InvocationStatus::Timeout));
        assert!(is_retryable_failure(InvocationStatus::TransportError));
    }

    #[test]
    fn terminal_failures() {
        assert!(!is_retryable_failure(InvocationStatus::Success));
        assert!(!is_retryable_failure(InvocationStatus::ExecutionError));
        assert!(!is_retryable_failure(InvocationStatus::ContractViolation));
        assert!(!is_retryable_failure(InvocationStatus::Unauthorized));
        assert!(!is_retryable_failure(InvocationStatus::Untrusted));
        assert!(!is_retryable_failure(InvocationStatus::VerificationFailed));
    }

    // -- Timeout policy --

    #[test]
    fn timeout_budget() {
        let t = TimeoutPolicy::new(10_000, 30_000);
        assert!(t.has_budget(0));       // 0 + 10k <= 30k
        assert!(t.has_budget(20_000));  // 20k + 10k <= 30k
        assert!(!t.has_budget(21_000)); // 21k + 10k > 30k
    }

    // -- Endpoint health --

    #[test]
    fn health_starts_unknown() {
        let h = EndpointHealthTracker::new("ep-1");
        assert_eq!(h.state, EndpointHealthState::Unknown);
        assert!(h.state.allows_dispatch());
    }

    #[test]
    fn health_transitions_on_success() {
        let mut h = EndpointHealthTracker::new("ep-1");
        h.observe(InvocationStatus::Success);
        assert_eq!(h.state, EndpointHealthState::Healthy);
        assert_eq!(h.successes, 1);
        assert_eq!(h.consecutive_successes, 1);
    }

    #[test]
    fn health_becomes_suspect_on_failure() {
        let mut h = EndpointHealthTracker::new("ep-1");
        h.observe(InvocationStatus::Success);
        assert_eq!(h.state, EndpointHealthState::Healthy);

        h.observe(InvocationStatus::Timeout);
        assert_eq!(h.state, EndpointHealthState::Suspect);
        assert_eq!(h.consecutive_failures, 1);
    }

    #[test]
    fn health_becomes_unreachable_after_threshold() {
        let mut h = EndpointHealthTracker::new("ep-1");
        h.observe(InvocationStatus::Success);

        for _ in 0..3 {
            h.observe(InvocationStatus::Unreachable);
        }
        assert_eq!(h.state, EndpointHealthState::Unreachable);
        assert!(!h.state.allows_dispatch());
    }

    #[test]
    fn health_recovers_through_suspect() {
        let mut h = EndpointHealthTracker::new("ep-1");
        // Build up to unreachable
        for _ in 0..3 {
            h.observe(InvocationStatus::Unreachable);
        }
        assert_eq!(h.state, EndpointHealthState::Unreachable);

        // One success → suspect (not immediately healthy)
        h.observe(InvocationStatus::Success);
        assert_eq!(h.state, EndpointHealthState::Suspect);

        // Second success → healthy (meets recovery threshold)
        h.observe(InvocationStatus::Success);
        assert_eq!(h.state, EndpointHealthState::Healthy);
    }

    #[test]
    fn trust_failure_marks_denied() {
        let mut h = EndpointHealthTracker::new("ep-1");
        h.observe(InvocationStatus::Unauthorized);
        assert_eq!(h.state, EndpointHealthState::Denied);
        assert!(!h.state.allows_dispatch());
    }

    #[test]
    fn denied_stays_denied_on_success() {
        let mut h = EndpointHealthTracker::new("ep-1");
        h.observe(InvocationStatus::Untrusted);
        assert_eq!(h.state, EndpointHealthState::Denied);

        // Success doesn't clear denied — that requires policy change
        h.observe(InvocationStatus::Success);
        assert_eq!(h.state, EndpointHealthState::Denied);
    }

    // -- Failover strategy --

    #[test]
    fn failover_transport_re_resolves() {
        assert_eq!(
            failover_for_failure(InvocationStatus::Unreachable, TrustPolicy::Permissive),
            FailoverStrategy::ReResolve,
        );
        assert_eq!(
            failover_for_failure(InvocationStatus::TransportError, TrustPolicy::Strict),
            FailoverStrategy::ReResolve,
        );
    }

    #[test]
    fn failover_trust_strict_fails_closed() {
        assert_eq!(
            failover_for_failure(InvocationStatus::Unauthorized, TrustPolicy::Strict),
            FailoverStrategy::FailClosed,
        );
        assert_eq!(
            failover_for_failure(InvocationStatus::Untrusted, TrustPolicy::Strict),
            FailoverStrategy::FailClosed,
        );
    }

    #[test]
    fn failover_trust_permissive_retries() {
        assert_eq!(
            failover_for_failure(InvocationStatus::Unauthorized, TrustPolicy::Permissive),
            FailoverStrategy::RetrySame,
        );
    }

    #[test]
    fn failover_timeout_retries_same() {
        assert_eq!(
            failover_for_failure(InvocationStatus::Timeout, TrustPolicy::Strict),
            FailoverStrategy::RetrySame,
        );
    }

    #[test]
    fn failover_execution_error_retries_same() {
        assert_eq!(
            failover_for_failure(InvocationStatus::ExecutionError, TrustPolicy::Strict),
            FailoverStrategy::RetrySame,
        );
    }

    // -- Projection behavior --

    #[test]
    fn trust_failures_immediate_close_in_strict() {
        assert_eq!(
            projection_behavior(ProjectionFailure::Unauthorized, TrustPolicy::Strict),
            ProjectionBehavior::ImmediateClose,
        );
        assert_eq!(
            projection_behavior(ProjectionFailure::Untrusted, TrustPolicy::Strict),
            ProjectionBehavior::ImmediateClose,
        );
        assert_eq!(
            projection_behavior(ProjectionFailure::VerificationFailed, TrustPolicy::Strict),
            ProjectionBehavior::ImmediateClose,
        );
    }

    #[test]
    fn trust_failures_surface_direct_in_permissive() {
        assert_eq!(
            projection_behavior(ProjectionFailure::Unauthorized, TrustPolicy::Permissive),
            ProjectionBehavior::SurfaceDirect,
        );
    }

    #[test]
    fn transport_failures_translate_unavailable() {
        assert_eq!(
            projection_behavior(ProjectionFailure::ServiceUnavailable, TrustPolicy::Strict),
            ProjectionBehavior::TranslateUnavailable,
        );
        assert_eq!(
            projection_behavior(ProjectionFailure::TransportFailure, TrustPolicy::Permissive),
            ProjectionBehavior::TranslateUnavailable,
        );
    }

    #[test]
    fn timeout_surfaces_direct() {
        assert_eq!(
            projection_behavior(ProjectionFailure::Timeout, TrustPolicy::Strict),
            ProjectionBehavior::SurfaceDirect,
        );
    }

    #[test]
    fn backend_error_surfaces_direct() {
        assert_eq!(
            projection_behavior(ProjectionFailure::BackendError, TrustPolicy::Strict),
            ProjectionBehavior::SurfaceDirect,
        );
    }

    // -- Recovery record --

    #[test]
    fn single_attempt_record() {
        let r = RecoveryRecord::single_attempt(
            "cor-001", "ep-a", InvocationStatus::Success, 15, IdempotencyClass::Idempotent,
        );
        assert!(r.succeeded);
        assert_eq!(r.attempt_count(), 1);
        assert!(!r.had_retries());
    }

    #[test]
    fn multi_attempt_record() {
        let mut r = RecoveryRecord::single_attempt(
            "cor-002", "ep-a", InvocationStatus::Timeout, 30_000, IdempotencyClass::Idempotent,
        );
        r.retry_policy = RetryPolicy::fixed(3, 500);
        r.attempts.push(RecoveryAttempt {
            attempt: 1,
            endpoint: "ep-a".into(),
            status: InvocationStatus::Timeout,
            duration_ms: 30_000,
            failover: Some(FailoverStrategy::RetrySame),
            re_resolved: false,
            timestamp: String::new(),
        });
        r.attempts.push(RecoveryAttempt {
            attempt: 2,
            endpoint: "ep-b".into(),
            status: InvocationStatus::Success,
            duration_ms: 50,
            failover: Some(FailoverStrategy::ReResolve),
            re_resolved: true,
            timestamp: String::new(),
        });
        r.final_status = InvocationStatus::Success;
        r.total_duration_ms = 60_050;
        r.succeeded = true;

        assert!(r.had_retries());
        assert_eq!(r.attempt_count(), 3);
        assert!(r.succeeded);
    }

    #[test]
    fn recovery_explain_readable() {
        let r = RecoveryRecord::single_attempt(
            "cor-003", "cluster/primary", InvocationStatus::Timeout, 30_000,
            IdempotencyClass::Idempotent,
        );
        let explain = r.explain();
        assert!(explain.contains("1 attempt(s)"));
        assert!(explain.contains("timeout"));
        assert!(explain.contains("cluster/primary"));
        assert!(explain.contains("idempotent"));
    }

    // -- Resilience policy --

    #[test]
    fn conservative_policy_no_retries() {
        let p = ResiliencePolicy::conservative();
        assert_eq!(p.effective_retry(), RetryPolicy::None);
    }

    #[test]
    fn read_policy_has_retries() {
        let p = ResiliencePolicy::for_reads();
        assert_eq!(p.effective_retry().max_attempts(), 3);
    }

    #[test]
    fn write_policy_no_retries() {
        let p = ResiliencePolicy::for_writes();
        assert_eq!(p.effective_retry(), RetryPolicy::None);
    }

    #[test]
    fn explain_shows_suppression() {
        let mut p = ResiliencePolicy::for_reads();
        p.idempotency = IdempotencyClass::NonIdempotent;
        let explain = p.explain();
        assert!(explain.contains("suppressed by idempotency"));
    }
}
