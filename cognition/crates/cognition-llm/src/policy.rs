//! §39 execution overrides + §49 resource limits.
//!
//! Two intentionally small builders that sit above the engine
//! SPI. Neither type is required for normal generate() — the
//! defaults are always sensible — but they exist so expert
//! callers can pin what needs pinning without inventing their
//! own wire shape.
//!
//! # §39 ExecutionPolicy
//!
//! Wraps [`ExecutionRequirements`] with a fluent builder + a
//! set of hard overrides (`require_engine`, `disable_fallback`)
//! that the planner will enforce rather than treat as
//! preference. Normal application code shouldn't need this —
//! `LlmEngine::supports()` + score-based ranking already
//! handles the common case. Overrides exist for the "must run
//! on this exact backend / device" cases the spec calls out:
//! reproducibility harnesses, benchmark rigs, security postures
//! that ban network-based engines.
//!
//! # §49 SessionResourceLimits
//!
//! Session-scoped budgets applied on top of what the engine
//! itself enforces. Every field is `None` by default, meaning
//! "no cognition-level cap"; when set, the SPI enforcement seam
//! decides whether to reject before running or fail with a
//! `ResourceLimit` error mid-run.
//!
//! Not every backend can enforce every budget — WasmOS host
//! resource control handles what it can at the sandbox level
//! (memory, CPU time); the rest is engine-cooperative. Fields
//! the engine can't enforce are documented per-field.

use crate::types::{DeviceKind, ExecutionRequirements, Task};

/// §39 execution overrides. Constructs an
/// [`ExecutionRequirements`] alongside hard constraints the
/// planner cannot relax.
///
/// The requirements go to `LlmEngine::supports()` verbatim.
/// The overrides (`required_engine`, `fallback_disabled`) are
/// planner-level — the planner MUST reject a plan that
/// violates them, even if a lower-scored engine would
/// otherwise be chosen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExecutionPolicy {
    /// Base requirements. Delegated verbatim to
    /// `LlmEngine::supports()`.
    pub requirements: ExecutionRequirements,
    /// Pin the engine by id (e.g., `"cognition.ggml"`). The
    /// planner MUST reject any plan that would route to a
    /// different engine, regardless of score.
    pub required_engine: Option<String>,
    /// When true, [`RetryPolicy::default`] and any
    /// [`crate::recovery::FallbackChain`] planner MUST NOT
    /// promote the request through a fallback tier — a device
    /// loss or engine failure surfaces the original error
    /// verbatim.
    pub fallback_disabled: bool,
}

impl ExecutionPolicy {
    /// Empty policy — chat task, no overrides. Same defaults
    /// as `ExecutionRequirements::default()`.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn for_task(task: Task) -> Self {
        Self {
            requirements: ExecutionRequirements {
                task,
                ..ExecutionRequirements::default()
            },
            ..Self::default()
        }
    }

    /// Prefer `device` — planner is free to fall through to
    /// another device if the preferred one isn't available.
    pub fn prefer_device(mut self, device: DeviceKind) -> Self {
        self.requirements.device_preference = Some(device);
        self.requirements.require_device = false;
        self
    }

    /// Require `device` — planner MUST reject any plan that
    /// routes to a different device kind. Combines with
    /// `require_engine` for the fully-pinned execution shape.
    pub fn require_device(mut self, device: DeviceKind) -> Self {
        self.requirements.device_preference = Some(device);
        self.requirements.require_device = true;
        self
    }

    /// Pin the engine by id (`LlmEngine::inspect().id`).
    pub fn require_engine(mut self, engine_id: impl Into<String>) -> Self {
        self.required_engine = Some(engine_id.into());
        self
    }

    /// Cap the memory the planner may allocate for this
    /// execution. Distinct from
    /// [`SessionResourceLimits::max_model_memory`] — this one
    /// gates the initial supports/load probe; that one gates
    /// runtime growth.
    pub fn with_max_memory(mut self, bytes: u64) -> Self {
        self.requirements.max_memory = Some(bytes);
        self
    }

    pub fn need_structured_output(mut self) -> Self {
        self.requirements.need_structured_output = true;
        self
    }

    pub fn need_streaming(mut self) -> Self {
        self.requirements.need_streaming = true;
        self
    }

    /// Refuse the fallback ladder — device loss or engine
    /// failure surfaces the error verbatim instead of
    /// promoting to the next tier.
    pub fn disable_fallback(mut self) -> Self {
        self.fallback_disabled = true;
        self
    }
}

/// §49 session-scoped budgets. Every field is optional; `None`
/// means "no cognition-level cap on this axis" (the engine's
/// own defaults still apply, and WasmOS host resource control
/// still enforces sandbox-level limits).
///
/// # Enforcement points
///
/// - `max_model_memory` / `max_kv_memory` — checked pre-load
///   against [`crate::MemoryInfo`]; a load that would exceed
///   surfaces as `EngineError::InsufficientMemory`.
/// - `max_context_tokens` — the engine's session context is
///   capped at min(engine's own limit, this value). Overflow
///   surfaces as `GenerationError::ContextOverflow`.
/// - `max_output_tokens` — hard cap on generation output.
///   Redundant with `GenerationOptions::max_output_tokens`
///   but session-scoped rather than per-request.
/// - `max_wall_time_ns` — the engine SHOULD check between
///   decode steps; a session that trips this returns
///   `GenerationError::ResourceLimit`.
/// - `max_cpu_time_ns` / `gpu_time_budget_ns` — advisory
///   unless the WasmOS host wires them to the sandbox
///   scheduler.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionResourceLimits {
    pub max_model_memory: Option<u64>,
    pub max_kv_memory: Option<u64>,
    pub max_context_tokens: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub max_wall_time_ns: Option<u64>,
    pub max_cpu_time_ns: Option<u64>,
    pub gpu_time_budget_ns: Option<u64>,
}

impl SessionResourceLimits {
    pub fn new() -> Self {
        Self::default()
    }

    /// Combine two limits — take the tighter (min) of each
    /// pair. Useful when composing user-supplied limits with
    /// system-supplied ones (e.g., tenant quota ANDed with
    /// per-request budget).
    pub fn intersect(mut self, other: SessionResourceLimits) -> Self {
        fn min_opt(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            match (a, b) {
                (Some(x), Some(y)) => Some(x.min(y)),
                (Some(x), None) | (None, Some(x)) => Some(x),
                (None, None) => None,
            }
        }
        fn min_opt_u32(a: Option<u32>, b: Option<u32>) -> Option<u32> {
            match (a, b) {
                (Some(x), Some(y)) => Some(x.min(y)),
                (Some(x), None) | (None, Some(x)) => Some(x),
                (None, None) => None,
            }
        }
        self.max_model_memory = min_opt(self.max_model_memory, other.max_model_memory);
        self.max_kv_memory = min_opt(self.max_kv_memory, other.max_kv_memory);
        self.max_context_tokens = min_opt_u32(self.max_context_tokens, other.max_context_tokens);
        self.max_output_tokens = min_opt_u32(self.max_output_tokens, other.max_output_tokens);
        self.max_wall_time_ns = min_opt(self.max_wall_time_ns, other.max_wall_time_ns);
        self.max_cpu_time_ns = min_opt(self.max_cpu_time_ns, other.max_cpu_time_ns);
        self.gpu_time_budget_ns = min_opt(self.gpu_time_budget_ns, other.gpu_time_budget_ns);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_builder_composes() {
        let p = ExecutionPolicy::for_task(Task::Chat)
            .require_engine("cognition.ggml")
            .require_device(DeviceKind::Cpu)
            .with_max_memory(4 * 1024 * 1024 * 1024)
            .need_streaming();
        assert_eq!(p.required_engine.as_deref(), Some("cognition.ggml"));
        assert_eq!(p.requirements.device_preference, Some(DeviceKind::Cpu));
        assert!(p.requirements.require_device);
        assert_eq!(p.requirements.max_memory, Some(4 * 1024 * 1024 * 1024));
        assert!(p.requirements.need_streaming);
        assert!(!p.requirements.need_structured_output);
        assert!(!p.fallback_disabled);
    }

    #[test]
    fn prefer_device_does_not_require() {
        let p = ExecutionPolicy::new().prefer_device(DeviceKind::Gpu);
        assert_eq!(p.requirements.device_preference, Some(DeviceKind::Gpu));
        assert!(!p.requirements.require_device);
    }

    #[test]
    fn disable_fallback_survives_further_chaining() {
        let p = ExecutionPolicy::new().disable_fallback().need_streaming();
        assert!(p.fallback_disabled);
        assert!(p.requirements.need_streaming);
    }

    #[test]
    fn intersect_takes_tighter_bound() {
        let a = SessionResourceLimits {
            max_model_memory: Some(8_000_000),
            max_output_tokens: Some(500),
            max_wall_time_ns: None,
            ..SessionResourceLimits::default()
        };
        let b = SessionResourceLimits {
            max_model_memory: Some(4_000_000),
            max_output_tokens: Some(1000),
            max_wall_time_ns: Some(60_000_000_000),
            ..SessionResourceLimits::default()
        };
        let c = a.intersect(b);
        assert_eq!(c.max_model_memory, Some(4_000_000)); // tighter wins
        assert_eq!(c.max_output_tokens, Some(500));      // tighter wins
        assert_eq!(c.max_wall_time_ns, Some(60_000_000_000)); // only b had it
    }

    #[test]
    fn intersect_of_two_empties_is_empty() {
        let empty = SessionResourceLimits::default();
        assert_eq!(empty.intersect(empty), empty);
    }
}
