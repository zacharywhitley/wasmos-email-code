//! Pass framework and built-in passes.
//!
//! A `Pass` is a mutable transformation over the IR. `Pipeline` runs
//! a sequence of passes, logging what each one did. `run_fixed_point`
//! keeps invoking the pipeline until no pass reports a change,
//! subject to a safety limit (§24).
//!
//! Every pass declares:
//!
//!   - a stable `name()` used by CLI flags and the `passes` command,
//!   - a `safety()` classification (§38): Safe, Specializing,
//!     Aggressive, or Experimental,
//!   - a `description()` for the CLI listing.
//!
//! §66's per-pass documentation lives in each pass module.

use anyhow::Result;

use crate::ir::Component;

pub mod alias_cleanup;
pub mod canonical_boundary_elision;
pub mod canonical_fuse;
pub mod canonical_reverse_fuse;
pub mod cross_component_dedup;
pub mod dce;
pub mod dead_instance_elim;
pub mod dead_nested_component_elim;
pub mod module_dedup;
pub mod narrow_instance_exports;
pub mod retain_exports;
pub mod retain_imports;
pub mod strip_custom;
pub mod type_dedup;
pub mod type_dedup_by_alias;
pub mod unused_imports;

pub use alias_cleanup::AliasCleanup;
pub use canonical_boundary_elision::{CanonicalBoundaryElision, Milestone};
pub use canonical_fuse::FuseIdentityAdapters;
pub use canonical_reverse_fuse::{CanonicalReverseFuse, P2Milestone};
pub use cross_component_dedup::CrossComponentDedup;
pub use dce::DeadEntityElimination;
pub use dead_instance_elim::DeadInstanceElimination;
pub use dead_nested_component_elim::DeadNestedComponentElimination;
pub use module_dedup::DuplicateModuleElimination;
pub use narrow_instance_exports::NarrowInstanceExports;
pub use retain_exports::RetainExports;
pub use retain_imports::RetainImports;
pub use strip_custom::{StripCustom, StripCustomConfig};
pub use type_dedup::TypeDeduplication;
pub use type_dedup_by_alias::TypeDedupByAlias;
pub use unused_imports::UnusedImportElimination;

// ============================================================================
// Traits and shared types
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassSafety {
    Safe,
    Specializing,
    Aggressive,
    Experimental,
}

impl std::fmt::Display for PassSafety {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PassSafety::Safe => f.write_str("SAFE"),
            PassSafety::Specializing => f.write_str("SPECIALIZING"),
            PassSafety::Aggressive => f.write_str("AGGRESSIVE"),
            PassSafety::Experimental => f.write_str("EXPERIMENTAL"),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct PassStats {
    pub removed_entities: usize,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PassResult {
    pub changed: bool,
    pub stats: PassStats,
}

impl PassResult {
    pub fn unchanged() -> Self {
        Self {
            changed: false,
            stats: PassStats::default(),
        }
    }
    pub fn changed(stats: PassStats) -> Self {
        Self {
            changed: true,
            stats,
        }
    }
}

#[derive(Debug, Default)]
pub struct PassContext {
    pub explain: bool,
    pub log: Vec<PassLogEntry>,
    /// Analysis cache — invalidated when a pass reports `changed`.
    /// See §16.
    pub(crate) analyses: analyses::AnalysisCache,
}

impl PassContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_explain(mut self, explain: bool) -> Self {
        self.explain = explain;
        self
    }

    /// Reachability analysis from every export. Cheap to call from
    /// multiple passes in a pipeline — the result is memoized until
    /// a mutating pass invalidates it.
    pub fn reachability<'a>(&'a mut self, c: &crate::ir::Component) -> &'a dce::LiveSets {
        self.analyses.reachability(c)
    }

    /// Called by `Pipeline` after every pass that reports `changed`.
    pub(crate) fn invalidate_analyses(&mut self) {
        self.analyses.invalidate();
    }
}

pub mod analyses {
    use super::dce;
    use crate::ir::Component;

    #[derive(Debug, Default)]
    pub struct AnalysisCache {
        epoch: u64,
        reachability: Option<(u64, dce::LiveSets)>,
    }

    impl AnalysisCache {
        pub fn invalidate(&mut self) {
            self.epoch = self.epoch.wrapping_add(1);
        }

        pub fn reachability<'a>(&'a mut self, c: &Component) -> &'a dce::LiveSets {
            let cur = self.epoch;
            let hit = matches!(self.reachability, Some((e, _)) if e == cur);
            if !hit {
                let sets = dce::compute_reachable(c);
                self.reachability = Some((cur, sets));
            }
            &self.reachability.as_ref().unwrap().1
        }
    }
}

#[derive(Debug, Clone)]
pub struct PassLogEntry {
    pub pass: String,
    pub message: String,
}

pub trait Pass {
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str {
        ""
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Safe
    }
    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult>;
}

// ============================================================================
// Registry
// ============================================================================

#[derive(Debug, Clone)]
pub struct PassInfo {
    pub name: &'static str,
    pub safety: PassSafety,
    pub description: &'static str,
}

pub fn registered_passes() -> Vec<PassInfo> {
    let mut all: Vec<PassInfo> = vec![
        info(&alias_cleanup::AliasCleanup),
        info(&unused_imports::UnusedImportElimination),
        info(&dce::DeadEntityElimination),
        info(&dead_nested_component_elim::DeadNestedComponentElimination),
        info(&dead_instance_elim::DeadInstanceElimination),
        info(&module_dedup::DuplicateModuleElimination),
        info(&type_dedup::TypeDeduplication),
        info(&type_dedup_by_alias::TypeDedupByAlias),
        info(&retain_exports::RetainExports {
            keep: std::collections::HashSet::new(),
        }),
        info(&retain_imports::RetainImports {
            keep: std::collections::HashSet::new(),
        }),
        info(&narrow_instance_exports::NarrowInstanceExports {
            keep: std::collections::HashMap::new(),
        }),
        info(&strip_custom::StripCustom(
            strip_custom::StripCustomConfig::default(),
        )),
        info(&canonical_fuse::FuseIdentityAdapters),
        info(&canonical_boundary_elision::CanonicalBoundaryElision::default()),
        info(&canonical_reverse_fuse::CanonicalReverseFuse::default()),
        info(&cross_component_dedup::CrossComponentDedup),
    ];
    all.sort_by_key(|p| p.name);
    all
}

fn info<P: Pass>(p: &P) -> PassInfo {
    PassInfo {
        name: p.name(),
        safety: p.safety(),
        description: p.description(),
    }
}

pub fn make_pass(name: &str) -> Option<Box<dyn Pass>> {
    match name {
        "alias-cleanup" | "aliases" => Some(Box::new(alias_cleanup::AliasCleanup)),
        "unused-imports" => Some(Box::new(unused_imports::UnusedImportElimination)),
        "dce" => Some(Box::new(dce::DeadEntityElimination)),
        "dead-nested" | "dead-nested-component" => Some(Box::new(
            dead_nested_component_elim::DeadNestedComponentElimination,
        )),
        "dead-instance" => Some(Box::new(dead_instance_elim::DeadInstanceElimination)),
        "module-dedup" => Some(Box::new(module_dedup::DuplicateModuleElimination)),
        "type-dedup" => Some(Box::new(type_dedup::TypeDeduplication)),
        "type-dedup-by-alias" => Some(Box::new(type_dedup_by_alias::TypeDedupByAlias)),
        "canonical-fuse-identity" | "canonical-fuse" => {
            Some(Box::new(canonical_fuse::FuseIdentityAdapters))
        }
        // Default flavor: CBE-3 (scalar only) — the safest domain.
        "canonical-boundary-elision" | "cbe" | "cbe-3" => Some(Box::new(
            canonical_boundary_elision::CanonicalBoundaryElision::new(
                canonical_boundary_elision::Milestone::Cbe3,
            ),
        )),
        // CBE-4: additionally accepts record / tuple / variant /
        // option / result / flags / enum whose leaves are scalars.
        "cbe-4" => Some(Box::new(
            canonical_boundary_elision::CanonicalBoundaryElision::new(
                canonical_boundary_elision::Milestone::Cbe4,
            ),
        )),
        // CBE-5: additionally accepts strings / lists / large
        // composites — gated on canonical-options compatibility
        // (memory + realloc + encoding).
        "cbe-5" => Some(Box::new(
            canonical_boundary_elision::CanonicalBoundaryElision::new(
                canonical_boundary_elision::Milestone::Cbe5,
            ),
        )),
        "cross-component-dedup" => Some(Box::new(cross_component_dedup::CrossComponentDedup)),
        // §53 P2 mirror of `canonical-boundary-elision`: rewrites
        // `lower(lift(A)) => A` on the configured milestone's
        // semantic domain. Default (bare `canonical-reverse-fuse`
        // and legacy `canonical-reverse-fuse-identity`) is
        // `P2Milestone::SymmetricAsync` — the widest safe slice,
        // matching the pass's `-O2` wiring.
        "canonical-reverse-fuse" | "canonical-reverse-fuse-identity" => Some(Box::new(
            canonical_reverse_fuse::CanonicalReverseFuse::default(),
        )),
        // Per-milestone P2 dispatch names mirror P1's `cbe-3` /
        // `cbe-4` / `cbe-5` conventions. `cbe-3-reverse`
        // (scalar-only, empty options) is the safest slice;
        // `cbe-9-reverse` (symmetric-async, widest) is the same as
        // the default `canonical-reverse-fuse`.
        "canonical-reverse-fuse-cbe3" | "cbe-3-reverse" => {
            Some(Box::new(canonical_reverse_fuse::CanonicalReverseFuse::new(
                canonical_reverse_fuse::P2Milestone::Scalar,
            )))
        }
        "canonical-reverse-fuse-cbe4" | "cbe-4-reverse" => {
            Some(Box::new(canonical_reverse_fuse::CanonicalReverseFuse::new(
                canonical_reverse_fuse::P2Milestone::FlatComposite,
            )))
        }
        "canonical-reverse-fuse-cbe5" | "cbe-5-reverse" => {
            Some(Box::new(canonical_reverse_fuse::CanonicalReverseFuse::new(
                canonical_reverse_fuse::P2Milestone::MemoryBased,
            )))
        }
        "canonical-reverse-fuse-cbe7" | "cbe-7-reverse" => {
            Some(Box::new(canonical_reverse_fuse::CanonicalReverseFuse::new(
                canonical_reverse_fuse::P2Milestone::ResourceTransparent,
            )))
        }
        "canonical-reverse-fuse-cbe9" | "cbe-9-reverse" => {
            Some(Box::new(canonical_reverse_fuse::CanonicalReverseFuse::new(
                canonical_reverse_fuse::P2Milestone::SymmetricAsync,
            )))
        }
        _ => None,
    }
}

// ============================================================================
// Pipelines
// ============================================================================

pub struct Pipeline {
    passes: Vec<Box<dyn Pass>>,
}

impl Default for Pipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl Pipeline {
    pub fn new() -> Self {
        Self { passes: Vec::new() }
    }

    pub fn add<P: Pass + 'static>(&mut self, pass: P) -> &mut Self {
        self.passes.push(Box::new(pass));
        self
    }

    pub fn add_boxed(&mut self, pass: Box<dyn Pass>) -> &mut Self {
        self.passes.push(pass);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.passes.is_empty()
    }

    pub fn len(&self) -> usize {
        self.passes.len()
    }

    /// Run each pass exactly once.
    pub fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<bool> {
        let mut any_changed = false;
        for pass in &mut self.passes {
            let result = pass.run(c, ctx)?;
            if result.changed {
                any_changed = true;
                ctx.invalidate_analyses();
                if ctx.explain {
                    ctx.log.push(PassLogEntry {
                        pass: pass.name().to_string(),
                        message: format!(
                            "changed: removed {} entities",
                            result.stats.removed_entities
                        ),
                    });
                    for note in result.stats.notes {
                        ctx.log.push(PassLogEntry {
                            pass: pass.name().to_string(),
                            message: note,
                        });
                    }
                }
            } else if ctx.explain && !result.stats.notes.is_empty() {
                // Passes that ran candidate-detection + proof but
                // rewrote nothing still surface their per-candidate
                // breakdown under `--explain`. Without this drain,
                // corpus sweeps over artifacts that produce
                // rejection reasons (e.g. `ReentrancyRisk`,
                // `ComponentDomainMismatch`) would see zero output.
                for note in result.stats.notes {
                    ctx.log.push(PassLogEntry {
                        pass: pass.name().to_string(),
                        message: note,
                    });
                }
            }
        }
        Ok(any_changed)
    }

    /// Run passes to fixed point, bounded by `max_iterations`. See §24.
    pub fn run_fixed_point(
        &mut self,
        c: &mut Component,
        ctx: &mut PassContext,
        max_iterations: usize,
    ) -> Result<usize> {
        for iter in 0..max_iterations {
            if !self.run(c, ctx)? {
                return Ok(iter);
            }
        }
        Ok(max_iterations)
    }
}

// ============================================================================
// Convenience pipelines
// ============================================================================

#[derive(Debug, Clone, Copy)]
pub enum OptLevel {
    O0,
    O1,
    O2,
    O3,
    Os,
    Oz,
}

pub fn pipeline_for(level: OptLevel) -> Pipeline {
    let mut p = Pipeline::new();
    for boxed in pipeline_boxes_for_level(level) {
        p.add_boxed(boxed);
    }
    p
}

/// Single source of truth for the per-level component-pass list.
/// Both `pipeline_for` (library) and
/// `main::pipeline_boxes_for_level` (CLI) delegate here so the
/// -O2 pipeline can't silently diverge between entry points.
///
/// -O2 and above: -O1 plus type/module dedup, the safe
/// canonical-ABI identity-adapter fusion, and cross-component
/// instance-type hoisting. Run to fixed point — the fuse pass
/// leaves orphan Lift/Lower entries for the following DCE round
/// to reclaim, and cross-component-dedup mutates nested-component
/// bytes so downstream passes see the updated shape.
pub fn pipeline_boxes_for_level(level: OptLevel) -> Vec<Box<dyn Pass>> {
    let mut out: Vec<Box<dyn Pass>> = Vec::new();
    match level {
        OptLevel::O0 => {}
        OptLevel::O1 => {
            out.push(Box::new(alias_cleanup::AliasCleanup));
            out.push(Box::new(dce::DeadEntityElimination));
            out.push(Box::new(unused_imports::UnusedImportElimination));
        }
        OptLevel::O2 | OptLevel::O3 | OptLevel::Os | OptLevel::Oz => {
            out.push(Box::new(alias_cleanup::AliasCleanup));
            // `canonical_fuse::FuseIdentityAdapters` targets a
            // strict subset of what CBE-3+ handles — its only
            // domain is `lift(lower(F))` with EMPTY options on
            // both sides, which is a subset of CBE-5's memory-
            // based domain, which in turn is a subset of CBE-9's
            // async-symmetric-or-transparent domain. Retired
            // from -O2 (2026-09-14) — CBE-9 subsumes it. The pass
            // stays available via `--passes canonical-fuse-identity`
            // for callers that want the narrower, no-options-only
            // rewrite in isolation.
            //
            // Canonical Boundary Elision at CBE-9 (widest safe
            // domain — accepts any transparent signature under
            // symmetric-async or fully-sync). §30 safety promoted
            // 2026-09-13. `prove_async` still rejects mixed
            // async/sync and callback-carrying async even at CBE-9.
            out.push(Box::new(
                canonical_boundary_elision::CanonicalBoundaryElision::new(
                    canonical_boundary_elision::Milestone::Cbe9,
                ),
            ));
            // §53 P2 mirror on the widest safe milestone (CBE-9-
            // equivalent symmetric-async / resource-transparent
            // domain). Promoted to Safe 2026-09-13 alongside its
            // §30 runtime warrant (see `tests/canonical_elision_
            // differential.rs::p2_scalar_sandwich_differential_
            // wasmtime`). CBE covers the `lift(lower(_))`
            // direction; this pass covers the mirror
            // `lower(lift(_))` direction, so both boundary
            // orderings collapse under -O2. Runs after CBE so any
            // shapes CBE exposed downstream are visible. The
            // milestone knob is `P2Milestone::SymmetricAsync` —
            // callers who want a narrower slice on their own
            // pipeline construct the pass via
            // `CanonicalReverseFuse::new(...)` instead.
            out.push(Box::new(canonical_reverse_fuse::CanonicalReverseFuse::new(
                canonical_reverse_fuse::P2Milestone::SymmetricAsync,
            )));
            out.push(Box::new(dce::DeadEntityElimination));
            out.push(Box::new(unused_imports::UnusedImportElimination));
            out.push(Box::new(type_dedup::TypeDeduplication));
            out.push(Box::new(type_dedup_by_alias::TypeDedupByAlias));
            out.push(Box::new(module_dedup::DuplicateModuleElimination));
            out.push(Box::new(cross_component_dedup::CrossComponentDedup));
        }
    }
    out
}

/// The canonical-boundary-elision pipeline recommended by
/// design §48: place elision BEFORE DCE so the elided
/// boundary's supporting entities become unreachable and DCE
/// can reclaim them, then run elision AGAIN after cleanup to
/// catch chains exposed by the first pass (design §26 fixed-
/// point behavior). Callers loop the returned pipeline through
/// `Pipeline::run_fixed_point` to hit convergence.
///
/// Now also included inside `pipeline_for(OptLevel::O2)` — the
/// pass promoted to `PassSafety::Safe` 2026-09-13 once
/// `tests/canonical_elision_differential.rs` closed the §30
/// runtime coverage gap. Use this helper when you want a
/// dedicated CBE-only fixed-point (different milestone gate,
/// different placement) rather than the -O2 pipeline's single
/// CBE-5 pass.
pub fn pipeline_for_canonical_elision(
    milestone: canonical_boundary_elision::Milestone,
) -> Pipeline {
    let mut p = Pipeline::new();
    // Round 1 — canonical-boundary-elision, then alias/DCE
    // cleanup so downstream analyses see the trimmed graph.
    p.add(canonical_boundary_elision::CanonicalBoundaryElision::new(
        milestone,
    ));
    p.add(alias_cleanup::AliasCleanup);
    p.add(dce::DeadEntityElimination);
    p.add(unused_imports::UnusedImportElimination);
    // Round 2 — a second elision pass catches chains that
    // became visible after the first cleanup (design §26).
    p.add(canonical_boundary_elision::CanonicalBoundaryElision::new(
        milestone,
    ));
    p.add(alias_cleanup::AliasCleanup);
    p.add(dce::DeadEntityElimination);
    p
}
