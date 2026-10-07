//! Plan cache (Phase 11 §49).
//!
//! Hash key: `(program_fingerprint, profile_version, cost_model_version,
//! compiler_version)` → `OptimizationPlan`. Phase 17 scope: an in-
//! memory `HashMap`; disk-backed storage lands when the plan format
//! stabilizes.

use std::collections::HashMap;

use crate::opt::plan::OptimizationPlan;

#[derive(Debug, Clone, Eq, PartialEq, Hash)]
pub struct CacheKey {
    pub program_fingerprint: String,
    pub profile_version: &'static str,
    pub cost_model_version: &'static str,
    pub compiler_version: &'static str,
}

#[derive(Default)]
pub struct PlanCache {
    entries: HashMap<CacheKey, OptimizationPlan>,
}

impl PlanCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &CacheKey) -> Option<&OptimizationPlan> {
        self.entries.get(key)
    }

    pub fn insert(&mut self, key: CacheKey, plan: OptimizationPlan) {
        self.entries.insert(key, plan);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
