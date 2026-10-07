//! Analysis manager with explicit invalidation.
//!
//! Analyses are cached keyed by their `TypeId`. Passes declare which
//! analyses they invalidate; after each `Pass::run` the pipeline tells
//! the manager to drop whatever that pass could have invalidated.
//!
//! Phase 4.1 scope: synchronous recomputation; no incremental analysis.
//! Phase 11 replaces this with incremental invalidation.

use std::any::{Any, TypeId};
use std::collections::HashMap;

use component_ir::Program;

/// Thin wrapper so trait objects can downcast back to the concrete
/// analysis output type.
pub trait AnalysisResult: Any + Send + Sync {}
impl<T: Any + Send + Sync> AnalysisResult for T {}

pub trait Analysis: 'static {
    type Output: AnalysisResult + 'static;
    fn name(&self) -> &'static str;
    fn compute(&self, program: &Program) -> Self::Output;
}

#[derive(Default)]
pub struct AnalysisManager {
    cache: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl std::fmt::Debug for AnalysisManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnalysisManager")
            .field("entries", &self.cache.len())
            .finish()
    }
}

impl AnalysisManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fetch or compute an analysis. Caller provides the analysis
    /// instance (small, cheap) so the manager can call `compute`.
    pub fn get<A: Analysis>(&mut self, program: &Program, analysis: &A) -> &A::Output {
        let key = TypeId::of::<A>();
        if !self.cache.contains_key(&key) {
            let output = analysis.compute(program);
            self.cache.insert(key, Box::new(output));
        }
        self.cache
            .get(&key)
            .expect("just inserted")
            .downcast_ref::<A::Output>()
            .expect("analysis output type stable per analysis")
    }

    /// Drop a specific analysis's cached result.
    pub fn invalidate<A: Analysis>(&mut self) {
        self.cache.remove(&TypeId::of::<A>());
    }

    /// Drop every cached analysis. Called after a destructive pass
    /// changes enough IR that recomputing selective entries would be
    /// more code than it saves.
    pub fn invalidate_all(&mut self) {
        self.cache.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }
}
