//! §30/§31 Engine-selection scoring — decomposed cost model
//! and weighted rollup.
//!
//! # Shape
//!
//! `score = w_e * execution_cost + w_i * init_cost + w_c *
//! compilation_cost + w_m * memory_penalty + w_p *
//! energy_penalty + w_x * compatibility_penalty`.
//!
//! Weights are chosen from a [`ScoringPolicy`] pre-baked for the
//! caller's intent (interactive, server-batch, laptop-background).
//! Lower score is better.

use crate::ExecutionIntent;

/// Additive-cost sample for one candidate — filled in by the
/// planner from its perf DB + device metadata.
///
/// Every field is in the same "generic cost units". Callers
/// picking absolute numbers usually normalize each dimension
/// to milliseconds (latency-side) and megabytes (memory-side)
/// then let the [`ScoringPolicy`] weights convert.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CandidateCost {
    /// Warm-p50 inference cost. Sourced from PerfDatabase median.
    pub execution_cost: f64,
    /// One-time initialization cost (plugin registration, driver
    /// warm-up). Amortized so it only shows on cold picks.
    pub initialization_cost: f64,
    /// Compile-model cost. Zero for cache hits.
    pub compilation_cost: f64,
    /// Resident memory penalty (compiled model + activations).
    pub memory_penalty: f64,
    /// Energy penalty — 0 for NPU on laptop, high for GPU under
    /// battery, medium for CPU. Populated from a policy table.
    pub energy_penalty: f64,
    /// Structural compatibility penalty — > 0 if the engine can
    /// technically run the model but with a known accuracy or
    /// coverage caveat (e.g. INT8 quantization fallback to FP16).
    pub compatibility_penalty: f64,
}

impl CandidateCost {
    /// Roll up into a single score under the given policy.
    /// Lower is better.
    pub fn score(&self, policy: &ScoringPolicy) -> f64 {
        policy.execution * self.execution_cost
            + policy.initialization * self.initialization_cost
            + policy.compilation * self.compilation_cost
            + policy.memory * self.memory_penalty
            + policy.energy * self.energy_penalty
            + policy.compatibility * self.compatibility_penalty
    }
}

/// Per-dimension weight table. Higher weight = the planner
/// cares more about that dimension.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScoringPolicy {
    pub execution: f64,
    pub initialization: f64,
    pub compilation: f64,
    pub memory: f64,
    pub energy: f64,
    pub compatibility: f64,
}

impl ScoringPolicy {
    /// Interactive weights per spec §31 ("latency >> throughput"
    /// — execution wins over everything else, init/compile still
    /// mattering because a cold pick pays them).
    pub fn interactive() -> Self {
        Self {
            execution: 10.0,
            initialization: 1.5,
            compilation: 1.5,
            memory: 0.2,
            energy: 0.1,
            compatibility: 8.0,
        }
    }

    /// Server-batch weights ("throughput >> startup" — a big
    /// batch amortizes init + compile; memory + compatibility
    /// dominate).
    pub fn server_batch() -> Self {
        Self {
            execution: 4.0,
            initialization: 0.05,
            compilation: 0.05,
            memory: 2.0,
            energy: 0.1,
            compatibility: 8.0,
        }
    }

    /// Laptop-background weights ("energy may strongly favor
    /// NPU"). Energy weight dominates; execution matters less.
    pub fn laptop_background() -> Self {
        Self {
            execution: 2.0,
            initialization: 1.0,
            compilation: 1.0,
            memory: 1.0,
            energy: 8.0,
            compatibility: 6.0,
        }
    }

    /// Pick a policy from a Cognition-side ExecutionIntent.
    ///
    /// - Latency → interactive
    /// - Throughput → server_batch
    /// - Balanced → equal weights across every dimension
    /// - PowerEfficient → laptop_background
    pub fn for_intent(intent: ExecutionIntent) -> Self {
        match intent {
            ExecutionIntent::Latency => Self::interactive(),
            ExecutionIntent::Throughput => Self::server_batch(),
            ExecutionIntent::Balanced => Self::balanced(),
            ExecutionIntent::PowerEfficient => Self::laptop_background(),
        }
    }

    /// Every weight = 1.0 — no preference between dimensions.
    /// Useful as the neutral fallback when the caller can't
    /// commit to an intent.
    pub fn balanced() -> Self {
        Self {
            execution: 1.0,
            initialization: 1.0,
            compilation: 1.0,
            memory: 1.0,
            energy: 1.0,
            compatibility: 1.0,
        }
    }
}

impl Default for ScoringPolicy {
    fn default() -> Self {
        Self::balanced()
    }
}

/// Pick the lowest-score candidate from a set of `(name, cost)`
/// pairs. Ties break in favor of the earliest listed candidate.
/// Returns `None` on empty input.
pub fn pick_lowest_score<'a, S: AsRef<str>>(
    candidates: &'a [(S, CandidateCost)],
    policy: &ScoringPolicy,
) -> Option<&'a S> {
    candidates
        .iter()
        .min_by(|a, b| {
            let sa = a.1.score(policy);
            let sb = b.1.score(policy);
            sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cost(exec: f64, energy: f64) -> CandidateCost {
        CandidateCost {
            execution_cost: exec,
            energy_penalty: energy,
            ..Default::default()
        }
    }

    #[test]
    fn interactive_picks_low_execution() {
        let ort_cpu = cost(12.4, 3.0);
        let ov_cpu = cost(8.9, 3.0);
        let ov_npu = cost(6.1, 0.5);
        let cands = vec![
            ("ORT/CPU", ort_cpu),
            ("OV/CPU", ov_cpu),
            ("OV/NPU", ov_npu),
        ];
        let policy = ScoringPolicy::interactive();
        let winner = pick_lowest_score(&cands, &policy).unwrap();
        assert_eq!(*winner, "OV/NPU"); // still fastest AND lowest energy
    }

    #[test]
    fn laptop_background_picks_low_energy_over_low_latency() {
        // A candidate with worse latency but much lower energy
        // must win under the laptop-background policy.
        let ort_cpu = cost(5.0, 8.0);
        let ov_npu = cost(9.0, 1.0);
        let cands = vec![("ORT/CPU", ort_cpu), ("OV/NPU", ov_npu)];
        let policy = ScoringPolicy::laptop_background();
        let winner = pick_lowest_score(&cands, &policy).unwrap();
        assert_eq!(*winner, "OV/NPU");
    }

    #[test]
    fn server_batch_ignores_startup_cost() {
        // Under server-batch, a candidate with a 200 ms init +
        // compile cost but faster execution wins over a
        // zero-init but slower one.
        let cold_but_fast = CandidateCost {
            execution_cost: 2.0,
            initialization_cost: 200.0,
            compilation_cost: 200.0,
            ..Default::default()
        };
        let warm_but_slow = CandidateCost {
            execution_cost: 10.0,
            initialization_cost: 0.0,
            compilation_cost: 0.0,
            ..Default::default()
        };
        let cands = vec![
            ("cold-fast", cold_but_fast),
            ("warm-slow", warm_but_slow),
        ];
        let policy = ScoringPolicy::server_batch();
        let winner = pick_lowest_score(&cands, &policy).unwrap();
        assert_eq!(*winner, "cold-fast");
    }

    #[test]
    fn for_intent_maps_to_expected_policy() {
        let latency = ScoringPolicy::for_intent(ExecutionIntent::Latency);
        assert_eq!(latency, ScoringPolicy::interactive());
        let throughput = ScoringPolicy::for_intent(ExecutionIntent::Throughput);
        assert_eq!(throughput, ScoringPolicy::server_batch());
        let power = ScoringPolicy::for_intent(ExecutionIntent::PowerEfficient);
        assert_eq!(power, ScoringPolicy::laptop_background());
        let balanced = ScoringPolicy::for_intent(ExecutionIntent::Balanced);
        assert_eq!(balanced, ScoringPolicy::balanced());
    }

    #[test]
    fn pick_lowest_score_returns_none_on_empty() {
        let cands: Vec<(&str, CandidateCost)> = Vec::new();
        assert!(pick_lowest_score(&cands, &ScoringPolicy::balanced()).is_none());
    }

    #[test]
    fn compatibility_penalty_can_flip_the_winner() {
        // OpenVINO/CPU is faster but has a known compat issue
        // (INT8 fallback). Under interactive weights compat=8×,
        // so even a tiny compat penalty flips the choice.
        let ort_cpu = CandidateCost {
            execution_cost: 12.4,
            ..Default::default()
        };
        let ov_cpu = CandidateCost {
            execution_cost: 8.9,
            // Under interactive: exec=10×, compat=8×. ORT score
            // = 124; OV base = 89. Need compat×8 > 35 to flip.
            compatibility_penalty: 5.0,
            ..Default::default()
        };
        let cands = vec![("ORT/CPU", ort_cpu), ("OV/CPU", ov_cpu)];
        let policy = ScoringPolicy::interactive();
        let winner = pick_lowest_score(&cands, &policy).unwrap();
        assert_eq!(*winner, "ORT/CPU");
    }
}
