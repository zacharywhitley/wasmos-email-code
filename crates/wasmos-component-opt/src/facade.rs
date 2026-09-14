//! Builder-style embedding facade (§44).
//!
//! Wraps the parse → passes → core-opt → encode → validate pipeline
//! behind a fluent builder so tools that embed `component-opt` don't
//! have to assemble it by hand.
//!
//! ```no_run
//! use wasmos_component_opt::{Optimizer, OptLevel};
//!
//! # let input_bytes: &[u8] = &[];
//! let optimized = Optimizer::new()
//!     .level(OptLevel::O2)
//!     .retain_export("infer")
//!     .strip_names(true)
//!     .optimize(input_bytes)?;
//! # anyhow::Ok::<()>(())
//! ```

use std::collections::HashSet;

use anyhow::{Context, Result};

use crate::core_opt::{CoreOptConfig, CoreOptLevel, CoreOptimizer, ExternalCoreOptimizer};
use crate::ir::Component;
use crate::passes::{
    pipeline_boxes_for_level, NarrowInstanceExports, PassContext, Pipeline, RetainExports,
    RetainImports, StripCustom, StripCustomConfig,
};
use crate::{encode, parse, validate_binary};

pub use crate::passes::OptLevel;

#[derive(Default)]
pub struct Optimizer {
    level: Option<OptLevel>,
    retain_exports: HashSet<String>,
    retain_imports: HashSet<String>,
    strip: StripCustomConfig,
    core_optimizer: Option<Box<dyn CoreOptimizer>>,
    core_opt_config: CoreOptConfig,
    verify_each: bool,
    validate_output: bool,
    max_iterations: usize,
    explain: bool,
    /// Whether to recurse into nested-component subcomponents and run
    /// the same pipeline over each. Where the real per-artifact size
    /// wins live for WIT-generated composed components (the outer
    /// shell is thin plumbing; the bulk is inside). Default: on for
    /// levels ≥ O1.
    recurse_nested: bool,
    /// Depth limit for nested recursion. Defends against pathological
    /// inputs; typical WIT worlds nest 2-4 levels deep.
    max_nested_depth: usize,
    /// Suppresses the -O2 auto-enable of `wasm-opt` in `.level()`.
    /// Used for benchmarking (measure the component-level pipeline
    /// in isolation) and by tests that don't want an external
    /// subprocess. Default: false (auto-enable stays on).
    disable_auto_wasm_opt: bool,
}

impl Optimizer {
    /// Preset tuned for wasmos deploy artifacts.
    ///
    /// - `-O2` component-level pipeline
    /// - strips `name`/`component-name`, `producers`, and `.debug*`
    ///   custom sections
    /// - runs `wasm-opt` at `-Oz` over every embedded core module
    /// - re-validates via `wasmparser` before returning
    ///
    /// Pass `.retain_export("wasi:my-world/…")` for each interface
    /// wasmos will actually invoke on the artifact — DCE then strips
    /// everything else and unused imports collapse.
    pub fn wasmos() -> Self {
        Self::new()
            .level(OptLevel::O2)
            .strip_names(true)
            .strip_producers(true)
            .strip_debug(true)
            .wasm_opt()
            .core_opt_level(CoreOptLevel::Oz)
    }

    pub fn new() -> Self {
        Self {
            level: Some(OptLevel::O1),
            retain_exports: HashSet::new(),
            retain_imports: HashSet::new(),
            strip: StripCustomConfig::default(),
            core_optimizer: None,
            core_opt_config: CoreOptConfig::default(),
            verify_each: false,
            validate_output: true,
            max_iterations: 16,
            explain: false,
            recurse_nested: true,
            max_nested_depth: 6,
            disable_auto_wasm_opt: false,
        }
    }

    /// Suppress the -O2 auto-enable of `wasm-opt`. Callers can
    /// still add a core optimizer explicitly via
    /// `.core_optimizer(...)`. Useful for benchmarking the
    /// component-level pipeline in isolation and for tests that
    /// don't want an external subprocess.
    pub fn disable_auto_wasm_opt(mut self) -> Self {
        self.disable_auto_wasm_opt = true;
        self
    }

    /// Enable/disable recursion into nested-component subcomponents.
    /// Default: on. Turn off for tools that intentionally hold the
    /// nested payloads opaque.
    pub fn recurse_nested(mut self, yes: bool) -> Self {
        self.recurse_nested = yes;
        self
    }

    /// Depth limit for nested-component recursion. Default: 6.
    pub fn max_nested_depth(mut self, depth: usize) -> Self {
        self.max_nested_depth = depth;
        self
    }

    /// Auto-enable `wasm-opt` (Binaryen) on embedded core modules
    /// if it's discoverable on the current `PATH`. Silent no-op
    /// when `wasm-opt` isn't available — the plain component-level
    /// pipeline still runs. Callers that want to opt out of the
    /// wasm-opt round when the binary IS on PATH can either avoid
    /// calling this (use `.new()` + `.level()` alone) or pass an
    /// explicit `core_optimizer` afterward with a different setup.
    ///
    /// Detection uses `wasm-opt --version` (stdout/stderr silenced).
    /// Sets `core_opt_level` to `Oz` by default; callers can override
    /// with `.core_opt_level(…)` after.
    pub fn wasm_opt_if_available(mut self) -> Self {
        if self.core_optimizer.is_some() {
            return self;
        }
        // Prefer the in-process `binaryen-component` backend when the
        // feature is compiled in AND the `BINARYEN_COMPONENT` env var
        // points at a loadable component — that avoids subprocess
        // + temp-file churn per core module. Fall back to the
        // `wasm-opt` subprocess when neither of those is available.
        #[cfg(feature = "binaryen-component")]
        {
            if let Some(opt) = crate::core_opt::BinaryenComponentOptimizer::from_env() {
                self.core_optimizer = Some(Box::new(opt));
                self.core_opt_config.level = CoreOptLevel::Oz;
                return self;
            }
        }
        let ok = std::process::Command::new("wasm-opt")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            self.core_optimizer = Some(Box::new(ExternalCoreOptimizer::wasm_opt()));
            // Default to Oz — that's what the empirical -15.64%
            // aggregate on the wasmos corpus came from.
            self.core_opt_config.level = CoreOptLevel::Oz;
        }
        self
    }

    /// Route core-module optimization through Tegmentum's
    /// `binaryen-wasm` component instead of the `wasm-opt`
    /// subprocess. Loads the component bytes from `path` at
    /// construction time. Feature-gated on `binaryen-component`.
    #[cfg(feature = "binaryen-component")]
    pub fn binaryen_component_from_path(
        mut self,
        path: impl AsRef<std::path::Path>,
    ) -> anyhow::Result<Self> {
        let opt = crate::core_opt::BinaryenComponentOptimizer::from_path(path)?;
        self.core_optimizer = Some(Box::new(opt));
        self.core_opt_config.level = CoreOptLevel::Oz;
        Ok(self)
    }

    /// Route core-module optimization through the caller-supplied
    /// `binaryen-wasm` component bytes. See
    /// `binaryen_component_from_path` for the from-path variant.
    /// Feature-gated on `binaryen-component`.
    #[cfg(feature = "binaryen-component")]
    pub fn binaryen_component_from_bytes(mut self, bytes: &[u8]) -> anyhow::Result<Self> {
        let opt = crate::core_opt::BinaryenComponentOptimizer::from_bytes(bytes)?;
        self.core_optimizer = Some(Box::new(opt));
        self.core_opt_config.level = CoreOptLevel::Oz;
        Ok(self)
    }

    /// Explicit Binaryen pass list for core-module optimization.
    /// When set, backends (both the `wasm-opt` subprocess and the
    /// `binaryen-component` in-process path) run EXACTLY these
    /// passes on every core module instead of the default `-O`
    /// pipeline. Order is preserved. Preferred over pushing
    /// `--pass-name` into `extra_args`.
    pub fn core_opt_passes<I, S>(mut self, passes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.core_opt_config.passes = passes.into_iter().map(Into::into).collect();
        self
    }

    /// Run the explicit pass list to convergence: repeat until
    /// serialized size stops shrinking or `max_iterations` runs
    /// have elapsed. Requires an explicit pass list via
    /// `.core_opt_passes(...)`; without it this is a no-op. Only
    /// the `binaryen-component` backend implements true fixpoint
    /// today; the `wasm-opt` subprocess backend still runs the
    /// passes ONCE (equivalent to `optimize` with the same list —
    /// there's no cheap way to measure post-pass byte size across
    /// a subprocess boundary, so extending it would need a
    /// different mechanism).
    pub fn core_opt_fixpoint(mut self, max_iterations: u32) -> Self {
        self.core_opt_config.fixpoint_iterations = Some(max_iterations);
        self
    }

    pub fn level(mut self, level: OptLevel) -> Self {
        self.level = Some(level);
        // At -O2 and above, auto-enable wasm-opt on embedded core
        // modules when it's discoverable on PATH. Empirically this
        // is where the byte savings live on real corpora (~-15.64%
        // aggregate across 28 real Component Model artifacts vs
        // ~-0.01% from plain -O2 pipeline). Silent no-op when
        // wasm-opt isn't available — the pipeline still runs.
        // Callers who don't want this can call `.core_optimizer(...)`
        // after `.level()` to override, or pre-set the optimizer
        // (this path skips auto-enable when one is already set).
        if !self.disable_auto_wasm_opt
            && matches!(
                level,
                OptLevel::O2 | OptLevel::O3 | OptLevel::Os | OptLevel::Oz
            )
        {
            self = self.wasm_opt_if_available();
        }
        self
    }

    pub fn retain_export(mut self, name: impl Into<String>) -> Self {
        self.retain_exports.insert(name.into());
        self
    }

    pub fn retain_exports<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for n in names {
            self.retain_exports.insert(n.into());
        }
        self
    }

    /// Drop every import whose name isn't in the retain list. Downstream
    /// DCE prunes what the dropped imports uniquely kept live. Use when
    /// downstream composition has already pinned the imports you don't
    /// name here — see `passes::RetainImports` (§19 / §51).
    pub fn retain_import(mut self, name: impl Into<String>) -> Self {
        self.retain_imports.insert(name.into());
        self
    }

    pub fn retain_imports<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for n in names {
            self.retain_imports.insert(n.into());
        }
        self
    }

    pub fn strip_names(mut self, yes: bool) -> Self {
        self.strip.strip_names = yes;
        self
    }

    pub fn strip_producers(mut self, yes: bool) -> Self {
        self.strip.strip_producers = yes;
        self
    }

    pub fn strip_debug(mut self, yes: bool) -> Self {
        self.strip.strip_debug = yes;
        self
    }

    pub fn strip_all_custom_sections(mut self, yes: bool) -> Self {
        self.strip.strip_all_custom = yes;
        self
    }

    pub fn strip_unused_capabilities(self, yes: bool) -> Self {
        // Section-19's "strip unused capabilities" is the composition of
        // DCE + unused-imports at every optimization level ≥ O1. This
        // builder call is a hint kept for API symmetry with §19; the
        // work happens whenever `level >= O1`.
        let _ = yes;
        self
    }

    pub fn core_optimizer(mut self, opt: impl CoreOptimizer + 'static) -> Self {
        self.core_optimizer = Some(Box::new(opt));
        self
    }

    pub fn wasm_opt(mut self) -> Self {
        self.core_optimizer = Some(Box::new(ExternalCoreOptimizer::wasm_opt()));
        self
    }

    pub fn core_opt_level(mut self, level: CoreOptLevel) -> Self {
        self.core_opt_config.level = level;
        self
    }

    pub fn verify_each(mut self, yes: bool) -> Self {
        self.verify_each = yes;
        self
    }

    pub fn validate_output(mut self, yes: bool) -> Self {
        self.validate_output = yes;
        self
    }

    pub fn max_iterations(mut self, n: usize) -> Self {
        self.max_iterations = n;
        self
    }

    pub fn explain(mut self, yes: bool) -> Self {
        self.explain = yes;
        self
    }

    /// Run the full pipeline: parse → passes → core-opt → encode → validate.
    pub fn optimize(&self, input: &[u8]) -> Result<Vec<u8>> {
        let (bytes, _stats) = self.optimize_with_stats(input)?;
        Ok(bytes)
    }

    /// Same as `optimize`, but also returns the pass log for programmatic
    /// consumption (§29).
    pub fn optimize_with_stats(&self, input: &[u8]) -> Result<(Vec<u8>, RunStats)> {
        self.optimize_with_stats_at_depth(input, 0)
    }

    fn optimize_with_stats_at_depth(
        &self,
        input: &[u8],
        depth: usize,
    ) -> Result<(Vec<u8>, RunStats)> {
        let mut component = parse(input)?;
        if self.verify_each {
            crate::verify::verify_ir(&component)
                .context("IR verification failed before running any pass")?;
        }

        // Recurse into nested-component subcomponents FIRST — run
        // the pipeline over each nested's bytes in isolation so
        // deep optimization is folded in before the outer's
        // pipeline sees them. Guarded by `recurse_nested` +
        // `max_nested_depth`.
        //
        // Order matters: this MUST run before the outer pipeline
        // fires. CrossComponentDedup mutates `nested.bytes` to
        // reference the enclosing scope via `alias outer`, and
        // those bytes are no longer parseable as a top-level
        // component (there's no enclosing scope in isolation).
        // Recursing after CCD would silently revert CCD's gains
        // via the error-swallowing `Err(_)` arm below.
        if self.recurse_nested && depth < self.max_nested_depth {
            for (_id, nested) in component.nested_components.iter_mut() {
                match self.optimize_with_stats_at_depth(&nested.bytes, depth + 1) {
                    Ok((optimized, _sub_stats)) => {
                        nested.bytes = optimized;
                    }
                    Err(_e) => {
                        // Silently keep the original bytes; the
                        // outer validate step catches invalid
                        // subcomponents anyway. Reader coverage gaps
                        // for constructs deep in WIT worlds
                        // (ResourceDrop canonicals, etc) surface
                        // here as no-op recursion.
                    }
                }
            }
        }

        let mut pipeline = self.build_pipeline();
        let mut ctx = PassContext::new().with_explain(self.explain);
        let iterations = pipeline.run_fixed_point(&mut component, &mut ctx, self.max_iterations)?;

        let core_opt_stats = if let Some(opt) = self.core_optimizer.as_deref() {
            Some(crate::core_opt::optimize_all_modules(
                &mut component,
                opt,
                &self.core_opt_config,
            )?)
        } else {
            None
        };

        if self.verify_each {
            crate::verify::verify_ir(&component)
                .context("IR verification failed after running the pipeline")?;
        }

        let out = encode(&component)?;
        // Only validate at the outermost level; nested
        // subcomponents are validated transitively.
        if self.validate_output && depth == 0 {
            validate_binary(&out)?;
        }

        Ok((
            out,
            RunStats {
                iterations,
                pass_log: ctx.log,
                core_opt: core_opt_stats,
            },
        ))
    }

    /// Return the optimized IR without encoding it. Useful for tools
    /// that want to run additional analyses.
    pub fn optimize_to_ir(&self, input: &[u8]) -> Result<Component> {
        let mut component = parse(input)?;
        let mut pipeline = self.build_pipeline();
        let mut ctx = PassContext::new().with_explain(self.explain);
        pipeline.run_fixed_point(&mut component, &mut ctx, self.max_iterations)?;
        if let Some(opt) = self.core_optimizer.as_deref() {
            crate::core_opt::optimize_all_modules(&mut component, opt, &self.core_opt_config)?;
        }
        Ok(component)
    }

    fn build_pipeline(&self) -> Pipeline {
        let mut p = Pipeline::new();
        if !self.retain_exports.is_empty() {
            p.add(RetainExports {
                keep: self.retain_exports.clone(),
            });
            // Follow retain-exports with structural interface
            // narrowing whenever the retain list carries `#item`
            // reach-through prefixes (§19). The pass is a no-op
            // when no `#item` entries are present.
            let narrow = NarrowInstanceExports::from_retain_list(self.retain_exports.iter());
            if !narrow.keep.is_empty() {
                p.add(narrow);
            }
        }
        if !self.retain_imports.is_empty() {
            p.add(RetainImports {
                keep: self.retain_imports.clone(),
            });
        }
        if self.strip.strip_names
            || self.strip.strip_producers
            || self.strip.strip_debug
            || self.strip.strip_all_custom
        {
            p.add(StripCustom(self.strip));
        }
        // Delegate to the library-side single source of truth
        // (`passes::pipeline_boxes_for_level`) so the facade,
        // the CLI, and `pipeline_for` can't silently diverge.
        for boxed in pipeline_boxes_for_level(self.level.unwrap_or(OptLevel::O1)) {
            p.add_boxed(boxed);
        }
        p
    }
}

#[derive(Debug, Default)]
pub struct RunStats {
    pub iterations: usize,
    pub pass_log: Vec<crate::passes::PassLogEntry>,
    pub core_opt: Option<crate::core_opt::CoreOptStats>,
}
