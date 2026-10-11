//! §44 Model lifecycle + §45 Model eviction — the state machine
//! + eviction-scoring shape.
//!
//! The OpenVINO adapter directly owns the `LOADED → COMPILED
//! → READY` transitions; every state before + after belongs to
//! Cognition's broader model manager. This module lets that
//! manager talk to the adapter in a common vocabulary.

use std::time::{Duration, Instant};

/// §44 lifecycle states. Every model has exactly one at any
/// time. The adapter's `load()` moves a model
/// `UNRESOLVED..=FETCHED..=VERIFIED..` → `LOADED` and then to
/// `READY` after compile. Eviction moves `READY` → `EVICTABLE`
/// (still on-disk, still known) → `UNLOADED` (memory reclaimed).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum LifecycleState {
    /// A ResourceId with no bytes fetched yet.
    Unresolved,
    /// Bytes on disk but not yet integrity-checked.
    Fetched,
    /// Digest matches; the artifact is safe to hand to the plugin.
    Verified,
    /// `ov_core_read_model_from_memory_buffer` has returned an
    /// `ov_model_t*`. The plugin owns the parsed graph.
    Loaded,
    /// `ov_core_compile_model` has returned a
    /// `ov_compiled_model_t*`. Kernel is JIT'd; not yet servicing
    /// requests.
    Compiled,
    /// A warm-up pass has run; infer requests should now hit
    /// steady-state timings.
    Ready,
    /// Kept in the LRU but marked as a valid eviction target.
    Evictable,
    /// Compiled + kernel memory freed. Re-serving requires a
    /// re-compile pass (cache hit if `CACHE_DIR` is set).
    Unloaded,
}

impl LifecycleState {
    /// Stable lowercase name for logging + telemetry.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unresolved => "unresolved",
            Self::Fetched => "fetched",
            Self::Verified => "verified",
            Self::Loaded => "loaded",
            Self::Compiled => "compiled",
            Self::Ready => "ready",
            Self::Evictable => "evictable",
            Self::Unloaded => "unloaded",
        }
    }

    /// True if this state is a legal source for a
    /// `→ next_state` transition. The state machine is strict —
    /// no reverse edges (an evicted model must re-`load` from
    /// scratch to reach `Ready` again).
    pub fn can_transition_to(self, next: LifecycleState) -> bool {
        use LifecycleState::*;
        let seq: &[LifecycleState] = &[
            Unresolved, Fetched, Verified, Loaded, Compiled, Ready, Evictable, Unloaded,
        ];
        let a = seq.iter().position(|s| *s == self);
        let b = seq.iter().position(|s| *s == next);
        matches!((a, b), (Some(x), Some(y)) if y == x + 1)
    }
}

/// §45 eviction bookkeeping — the metrics the LRU consults.
#[derive(Clone, Debug)]
pub struct EvictionInfo {
    /// Last time the model serviced an infer request. `None`
    /// when the model has never been asked to run.
    pub last_access: Option<Instant>,
    /// Cost of getting back to `Ready` after eviction. Includes
    /// re-load + re-compile + warm-up.
    pub reload_cost: Duration,
    /// Compile-only cost (subset of reload_cost). Reported
    /// separately so a caller can prefer evicting models whose
    /// compile is cached under `CACHE_DIR`.
    pub compile_cost: Duration,
    /// Approx. resident bytes released by evicting this model.
    pub resident_bytes: u64,
    /// Whether a compiled-model cache entry exists on disk
    /// (`CACHE_DIR` hit expected on re-load). If true, reload
    /// cost is roughly `load + warm-up` (compile is a cache
    /// hit); if false, full reload_cost applies.
    pub has_compiled_cache: bool,
    /// Caller-supplied probability that this model will be
    /// asked to run again in the near future. Higher = keep.
    /// Range 0.0..=1.0; 1.0 disables eviction.
    pub expected_reuse: f32,
}

impl EvictionInfo {
    /// Score this model for eviction under the given policy.
    /// **Higher score = evict first.** The eviction planner
    /// picks the highest-scoring model to unload.
    pub fn score(&self, policy: &EvictionPolicy, now: Instant) -> f64 {
        // Idle time: how long since we've used this model.
        let idle_s = self
            .last_access
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(policy.never_used_idle_s);

        // Reload cost dampens the score — a costly-to-reload
        // model wants to stay resident.
        let effective_reload = if self.has_compiled_cache {
            // Compile is cached; only load + warm-up cost.
            self.reload_cost.saturating_sub(self.compile_cost)
        } else {
            self.reload_cost
        };
        let reload_ms = effective_reload.as_secs_f64() * 1000.0;

        let reuse = (self.expected_reuse.max(0.0).min(1.0)) as f64;
        let mem_mb = (self.resident_bytes as f64) / 1_000_000.0;

        policy.idle_weight * idle_s + policy.memory_weight * mem_mb
            - policy.reload_weight * reload_ms
            - policy.reuse_weight * (reuse * 100.0)
    }
}

/// §45 policy weights. Higher `idle_weight` → cold models leave
/// faster; higher `reload_weight` → expensive-to-reload models
/// (NPU-compiled) stay; higher `memory_weight` → big models
/// leave under memory pressure.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EvictionPolicy {
    pub idle_weight: f64,
    pub memory_weight: f64,
    pub reload_weight: f64,
    pub reuse_weight: f64,
    /// Idle time (seconds) attributed to a model that's never
    /// been used. Prevents a fresh compile from being evicted
    /// immediately just because it lacks an `last_access`.
    pub never_used_idle_s: f64,
}

impl Default for EvictionPolicy {
    fn default() -> Self {
        Self {
            idle_weight: 1.0,
            memory_weight: 0.5,
            reload_weight: 0.1,
            reuse_weight: 1.0,
            never_used_idle_s: 30.0,
        }
    }
}

/// Choose the model to evict from a set of `(name, info)`
/// entries. Returns `None` on empty input.
pub fn pick_eviction<'a, S: AsRef<str>>(
    candidates: &'a [(S, EvictionInfo)],
    policy: &EvictionPolicy,
    now: Instant,
) -> Option<&'a S> {
    candidates
        .iter()
        .max_by(|a, b| {
            let sa = a.1.score(policy, now);
            let sb = b.1.score(policy, now);
            sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_names_stable() {
        assert_eq!(LifecycleState::Unresolved.as_str(), "unresolved");
        assert_eq!(LifecycleState::Ready.as_str(), "ready");
        assert_eq!(LifecycleState::Unloaded.as_str(), "unloaded");
    }

    #[test]
    fn state_transitions_go_forward_only() {
        assert!(LifecycleState::Loaded.can_transition_to(LifecycleState::Compiled));
        assert!(LifecycleState::Compiled.can_transition_to(LifecycleState::Ready));
        assert!(LifecycleState::Ready.can_transition_to(LifecycleState::Evictable));
        assert!(!LifecycleState::Ready.can_transition_to(LifecycleState::Loaded));
        assert!(!LifecycleState::Unloaded.can_transition_to(LifecycleState::Ready));
        // Skipping is not allowed either.
        assert!(!LifecycleState::Loaded.can_transition_to(LifecycleState::Ready));
    }

    #[test]
    fn eviction_picks_the_coldest() {
        let now = Instant::now();
        let old = now - Duration::from_secs(120);
        let recent = now - Duration::from_secs(1);
        let cands = vec![
            (
                "hot",
                EvictionInfo {
                    last_access: Some(recent),
                    reload_cost: Duration::from_millis(200),
                    compile_cost: Duration::from_millis(180),
                    resident_bytes: 10_000_000,
                    has_compiled_cache: true,
                    expected_reuse: 0.9,
                },
            ),
            (
                "cold",
                EvictionInfo {
                    last_access: Some(old),
                    reload_cost: Duration::from_millis(200),
                    compile_cost: Duration::from_millis(180),
                    resident_bytes: 10_000_000,
                    has_compiled_cache: true,
                    expected_reuse: 0.1,
                },
            ),
        ];
        let policy = EvictionPolicy::default();
        assert_eq!(*pick_eviction(&cands, &policy, now).unwrap(), "cold");
    }

    #[test]
    fn eviction_defends_expensive_npu_compiles() {
        // Same idle, same memory, same reuse — but one has a
        // 30-second NPU compile with no cache. It should stay
        // resident under a policy with a decent reload weight.
        let now = Instant::now();
        let idle = now - Duration::from_secs(60);
        let cands = vec![
            (
                "npu-expensive",
                EvictionInfo {
                    last_access: Some(idle),
                    reload_cost: Duration::from_secs(30),
                    compile_cost: Duration::from_secs(28),
                    resident_bytes: 30_000_000,
                    has_compiled_cache: false,
                    expected_reuse: 0.5,
                },
            ),
            (
                "cpu-cheap",
                EvictionInfo {
                    last_access: Some(idle),
                    reload_cost: Duration::from_millis(200),
                    compile_cost: Duration::from_millis(180),
                    resident_bytes: 30_000_000,
                    has_compiled_cache: true,
                    expected_reuse: 0.5,
                },
            ),
        ];
        let policy = EvictionPolicy {
            reload_weight: 1.0,
            ..EvictionPolicy::default()
        };
        assert_eq!(*pick_eviction(&cands, &policy, now).unwrap(), "cpu-cheap");
    }

    #[test]
    fn empty_candidates_returns_none() {
        let cands: Vec<(&str, EvictionInfo)> = Vec::new();
        assert!(pick_eviction(&cands, &EvictionPolicy::default(), Instant::now()).is_none());
    }
}
