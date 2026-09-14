//! Binaryen-component-backed core optimizer. Feature-gated on
//! `binaryen-component`.
//!
//! Replaces the subprocess-based `wasm-opt` invocation with an
//! in-process `wasmtime` component-model call into Tegmentum's
//! `binaryen-wasm` component (see `~/git/binaryen-wasm/` /
//! `tegmentum:binaryen/optimizer@0.1.0`). The caller supplies the
//! component bytes at construction — no `include_bytes!` here, so
//! the 8+ MB artifact stays out of the crate's compiled footprint
//! unless the caller opts in explicitly.
//!
//! Advantages over the subprocess path:
//! - No fork/exec + temp-file churn per core module.
//! - Deterministic Binaryen version pinned to the supplied bytes.
//! - No system dependency on `wasm-opt` being on PATH.
//! - Portable — runs anywhere Wasmtime does.

use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::core_opt::{CoreOptConfig, CoreOptLevel, CoreOptimizer};
use crate::verify::validate_binary;

wasmtime::component::bindgen!({
    world: "binaryen-consumer",
    path: "wit/binaryen",
});

use exports::tegmentum::binaryen::analyzer::Analysis as WitAnalysis;
use exports::tegmentum::binaryen::optimizer::{
    FeatureSet, FixpointIteration as WitFixpointIteration, FixpointReport as WitFixpointReport,
    Options as OptimizerOptions, PassRun as WitPassRun, Report as WitReport,
};

/// Public re-shape of the WIT `pass-run` record — surfaced by
/// `optimize_with_report` so callers don't have to import the
/// bindgen-generated symbol tree.
#[derive(Debug, Clone)]
pub struct PassRun {
    pub name: String,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub elapsed_ms: u64,
    pub changed: bool,
}

impl From<WitPassRun> for PassRun {
    fn from(w: WitPassRun) -> Self {
        Self {
            name: w.name,
            bytes_in: w.bytes_in,
            bytes_out: w.bytes_out,
            elapsed_ms: w.elapsed_ms,
            changed: w.changed,
        }
    }
}

/// Public re-shape of the WIT `report` record.
#[derive(Debug, Clone)]
pub struct OptimizeReport {
    pub wasm: Vec<u8>,
    pub passes: Vec<PassRun>,
}

impl From<WitReport> for OptimizeReport {
    fn from(w: WitReport) -> Self {
        Self {
            wasm: w.wasm,
            passes: w.passes.into_iter().map(PassRun::from).collect(),
        }
    }
}

/// Public re-shape of one iteration of the fixpoint loop.
#[derive(Debug, Clone)]
pub struct FixpointIteration {
    pub index: u32,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub elapsed_ms: u64,
}

impl From<WitFixpointIteration> for FixpointIteration {
    fn from(w: WitFixpointIteration) -> Self {
        Self {
            index: w.index,
            bytes_in: w.bytes_in,
            bytes_out: w.bytes_out,
            elapsed_ms: w.elapsed_ms,
        }
    }
}

/// Public re-shape of the WIT `fixpoint-report` record.
#[derive(Debug, Clone)]
pub struct FixpointReport {
    /// The final optimized bytes.
    pub wasm: Vec<u8>,
    /// One entry per iteration in run-order.
    pub iterations: Vec<FixpointIteration>,
    /// `true` when the loop ran the full `max_iterations` without
    /// reaching a fixpoint (last iteration still shrank the
    /// module); `false` when we stopped because bytes-out
    /// equalled the previous iteration's bytes-out.
    pub hit_max: bool,
}

impl From<WitFixpointReport> for FixpointReport {
    fn from(w: WitFixpointReport) -> Self {
        Self {
            wasm: w.wasm,
            iterations: w
                .iterations
                .into_iter()
                .map(FixpointIteration::from)
                .collect(),
            hit_max: w.hit_max,
        }
    }
}

/// Public re-shape of the WIT `analysis` record.
#[derive(Debug, Clone)]
pub struct Analysis {
    /// Feature-set bits Binaryen resolved for the module. See
    /// `tegmentum:binaryen/features.feature-set` for the flag
    /// layout — the value is a u32 representing the union of
    /// feature bits.
    pub features_bits: u32,
    pub num_functions: u32,
    pub num_exports: u32,
    pub num_globals: u32,
    pub num_tables: u32,
    pub has_memory: bool,
}

impl From<WitAnalysis> for Analysis {
    fn from(w: WitAnalysis) -> Self {
        Self {
            features_bits: w
                .features
                .as_array()
                .iter()
                .copied()
                .fold(0u32, |a, b| a | (b as u32)),
            num_functions: w.num_functions,
            num_exports: w.num_exports,
            num_globals: w.num_globals,
            num_tables: w.num_tables,
            has_memory: w.has_memory,
        }
    }
}

struct HostState {
    table: ResourceTable,
    wasi: WasiCtx,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Core-module optimizer backed by Tegmentum's `binaryen-wasm`
/// component. Stateless from the caller's view; internally holds a
/// Wasmtime `Engine` + a pre-loaded `Component` so per-invocation
/// cost is just instantiation + one function call. Instantiation is
/// serialized via a mutex — the store is not `Sync`, and Binaryen's
/// C API keeps some options as process-global state, so parallel
/// calls would risk race conditions.
pub struct BinaryenComponentOptimizer {
    engine: Engine,
    component: Component,
    state: Mutex<()>,
}

impl BinaryenComponentOptimizer {
    /// Construct from the raw bytes of `binaryen_component.wasm`.
    /// See the `binaryen-wasm` project's `build/` output. Fails
    /// if the bytes don't decode as a valid component or if the
    /// Wasmtime engine can't be built with the required features
    /// (component-model + exceptions).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        // binaryen-wasm's guest uses the exceptions proposal;
        // matches `hosts/rust/src/main.rs` in the upstream repo.
        config.wasm_exceptions(true);
        let engine = Engine::new(&config)
            .map_err(|e| anyhow!(e.to_string()))
            .context("build wasmtime engine for binaryen component")?;
        let component = Component::from_binary(&engine, bytes)
            .map_err(|e| anyhow!(e.to_string()))
            .context("decode binaryen component bytes")?;
        Ok(Self {
            engine,
            component,
            state: Mutex::new(()),
        })
    }

    /// Convenience — read from a filesystem path. Useful when the
    /// caller has a fixed install location for the component
    /// artifact.
    pub fn from_path(path: impl AsRef<std::path::Path>) -> Result<Self> {
        let path = path.as_ref();
        let bytes = std::fs::read(path)
            .with_context(|| format!("read binaryen component from {}", path.display()))?;
        Self::from_bytes(&bytes)
    }

    /// Auto-detect via the `BINARYEN_COMPONENT` env var — mirrors
    /// binaryen-wasm's own host convention. Returns `None` when
    /// the env var is unset or the file can't be read.
    pub fn from_env() -> Option<Self> {
        let path = std::env::var("BINARYEN_COMPONENT").ok()?;
        Self::from_path(path).ok()
    }

    /// Instantiate the component once and hand back both the
    /// store and the typed export handle. Callers use this to
    /// invoke arbitrary interface methods without going through
    /// the `CoreOptimizer` trait. Serialized via the mutex — see
    /// `optimize` for the rationale.
    fn instantiate(&self) -> Result<(Store<HostState>, BinaryenConsumer)> {
        let mut linker = Linker::<HostState>::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| anyhow!(e.to_string()))
            .context("wire WASI into binaryen component linker")?;
        let wasi = WasiCtxBuilder::new().build();
        let state = HostState {
            table: ResourceTable::new(),
            wasi,
        };
        let mut store = Store::new(&self.engine, state);
        let binaryen = BinaryenConsumer::instantiate(&mut store, &self.component, &linker)
            .map_err(|e| anyhow!(e.to_string()))
            .context("instantiate binaryen component")?;
        Ok((store, binaryen))
    }

    /// Analyze a wasm binary without optimizing — returns the
    /// module's feature-set + counts (funcs, exports, globals,
    /// tables, memory-present). Cheap heuristic gate for callers
    /// that want to skip Oz on trivial modules or sniff the
    /// declared feature-set before choosing a pipeline.
    pub fn analyze(&self, module: &[u8]) -> Result<Analysis> {
        let _guard = self
            .state
            .lock()
            .map_err(|_| anyhow!("binaryen-component mutex poisoned"))?;
        let (mut store, binaryen) = self.instantiate()?;
        let result = binaryen
            .tegmentum_binaryen_analyzer()
            .call_analyze(&mut store, module, FeatureSet::all())
            .map_err(|e| anyhow!(e.to_string()))
            .context("call binaryen analyzer")?
            .map_err(|s| anyhow!("binaryen analyze failed: {s}"))?;
        Ok(result.into())
    }

    /// Optimize + per-pass telemetry. Requires an explicit pass
    /// list — Binaryen's default -O pipeline runs an internal
    /// composite whose sub-steps aren't individually observable
    /// through the C API (see the WIT doc-comment on
    /// `optimize-with-report`). Returns per-pass byte deltas +
    /// elapsed wall-clock ms alongside the final bytes.
    pub fn optimize_with_report(
        &self,
        module: &[u8],
        cfg: &CoreOptConfig,
        passes: &[String],
    ) -> Result<OptimizeReport> {
        let _guard = self
            .state
            .lock()
            .map_err(|_| anyhow!("binaryen-component mutex poisoned"))?;
        let (mut store, binaryen) = self.instantiate()?;
        let opts = OptimizerOptions {
            optimize_level: level_to_optimize(cfg.level),
            shrink_level: level_to_shrink(cfg.level),
            debug_info: false,
            features: FeatureSet::all(),
            passes: Some(passes.to_vec()),
        };
        let report = binaryen
            .tegmentum_binaryen_optimizer()
            .call_optimize_with_report(&mut store, module, &opts)
            .map_err(|e| anyhow!(e.to_string()))
            .context("call binaryen optimize_with_report")?
            .map_err(|s| anyhow!("binaryen optimize_with_report failed: {s}"))?;
        let out: OptimizeReport = report.into();
        validate_binary(&out.wasm).with_context(|| {
            format!(
                "binaryen-component report output failed re-validation \
                 (input {} bytes, output {} bytes)",
                module.len(),
                out.wasm.len()
            )
        })?;
        Ok(out)
    }

    /// Run `passes` repeatedly until the serialized size stops
    /// shrinking, or until `max_iterations` pipelines have run.
    /// Requires an explicit pass list (same reason as
    /// `optimize_with_report`: Binaryen's default -O pipeline
    /// runs an opaque composite). Fails when `max_iterations` is
    /// 0 or the pass list is empty. Returns per-iteration bytes-
    /// in/out + elapsed-ms plus a `hit_max` flag so callers can
    /// tell "stopped because it converged" from "ran out of
    /// budget."
    pub fn optimize_until_fixpoint(
        &self,
        module: &[u8],
        cfg: &CoreOptConfig,
        passes: &[String],
        max_iterations: u32,
    ) -> Result<FixpointReport> {
        if passes.is_empty() {
            return Err(anyhow!(
                "optimize_until_fixpoint requires a non-empty pass list"
            ));
        }
        if max_iterations == 0 {
            return Err(anyhow!(
                "optimize_until_fixpoint requires max_iterations >= 1"
            ));
        }
        let _guard = self
            .state
            .lock()
            .map_err(|_| anyhow!("binaryen-component mutex poisoned"))?;
        let (mut store, binaryen) = self.instantiate()?;
        let opts = OptimizerOptions {
            optimize_level: level_to_optimize(cfg.level),
            shrink_level: level_to_shrink(cfg.level),
            debug_info: false,
            features: FeatureSet::all(),
            passes: Some(passes.to_vec()),
        };
        let report = binaryen
            .tegmentum_binaryen_optimizer()
            .call_optimize_until_fixpoint(&mut store, module, &opts, max_iterations)
            .map_err(|e| anyhow!(e.to_string()))
            .context("call binaryen optimize_until_fixpoint")?
            .map_err(|s| anyhow!("binaryen optimize_until_fixpoint failed: {s}"))?;
        let out: FixpointReport = report.into();
        validate_binary(&out.wasm).with_context(|| {
            format!(
                "binaryen-component fixpoint output failed re-validation \
                 (input {} bytes, output {} bytes)",
                module.len(),
                out.wasm.len()
            )
        })?;
        Ok(out)
    }
}

fn level_to_optimize(level: CoreOptLevel) -> u8 {
    // Binaryen's optimize-level is 0..=3. The library's -O4 maps
    // to 3 (there's no wider setting); -Os and -Oz map to
    // optimize-level 2 with shrink-level 1/2 respectively.
    match level {
        CoreOptLevel::O0 => 0,
        CoreOptLevel::O1 => 1,
        CoreOptLevel::O2 | CoreOptLevel::Os | CoreOptLevel::Oz => 2,
        CoreOptLevel::O3 | CoreOptLevel::O4 => 3,
    }
}

fn level_to_shrink(level: CoreOptLevel) -> u8 {
    match level {
        CoreOptLevel::Os => 1,
        CoreOptLevel::Oz => 2,
        _ => 0,
    }
}

impl CoreOptimizer for BinaryenComponentOptimizer {
    fn name(&self) -> &'static str {
        "binaryen-component"
    }

    fn optimize(&self, module: &[u8], cfg: &CoreOptConfig) -> Result<Vec<u8>> {
        // Serialize concurrent calls — Binaryen holds pass-argument
        // and level state as process-global, so parallel
        // instantiations of the SAME component would race.
        let _guard = self
            .state
            .lock()
            .map_err(|_| anyhow!("binaryen-component mutex poisoned"))?;
        let (mut store, binaryen) = self.instantiate()?;

        // Fixpoint path: when the caller set `fixpoint_iterations`
        // AND supplied an explicit pass list, route through
        // `optimize-until-fixpoint` instead of the one-shot
        // `optimize` (the fixpoint call requires an explicit pass
        // list per the WIT contract). Falls through to the normal
        // path when either precondition is missing.
        if let (Some(max_iters), false) = (cfg.fixpoint_iterations, cfg.passes.is_empty()) {
            drop(_guard);
            return self
                .optimize_until_fixpoint(module, cfg, &cfg.passes, max_iters)
                .map(|report| report.wasm);
        }

        // Analyzer-gated skip: if the module has no functions AND no
        // memory, Binaryen's optimizer has nothing to touch. Skip
        // the full pipeline (which is otherwise ~20-30ms per module
        // for the wasmtime + component-model round-trip) and return
        // the input unchanged. A module with just imports / globals
        // / tables and no functions is a rare shape in practice
        // (mostly boilerplate wrappers) but the analyze call is
        // cheap and the skip is measurable throughput win on
        // trivial-module corpora. Explicit-passes callers opt out
        // of the skip: they've said "run these passes, count me
        // interested in the emission regardless of triviality."
        if cfg.passes.is_empty() && cfg.extra_args.is_empty() {
            if let Ok(a) = binaryen
                .tegmentum_binaryen_analyzer()
                .call_analyze(&mut store, module, FeatureSet::all())
                .map_err(|e| anyhow!(e.to_string()))?
            {
                if a.num_functions == 0 && !a.has_memory {
                    return Ok(module.to_vec());
                }
            }
        }

        let opts = OptimizerOptions {
            optimize_level: level_to_optimize(cfg.level),
            shrink_level: level_to_shrink(cfg.level),
            debug_info: false,
            // All feature bits on — downstream tooling shouldn't
            // have to sniff. Matches binaryen-wasm's own default.
            features: FeatureSet::all(),
            // Prefer the first-class `passes` field when the
            // caller supplied one (via `CoreOptConfig` or
            // `.core_opt_passes(...)` on the facade). Fall back to
            // heuristic scraping of `extra_args` for the
            // subprocess-shape configs that were the only path
            // before this field landed. Empty ≡ None ≡ run
            // Binaryen's default -O pipeline.
            passes: if !cfg.passes.is_empty() {
                Some(cfg.passes.clone())
            } else {
                extract_passes(&cfg.extra_args)
            },
        };

        let optimized = binaryen
            .tegmentum_binaryen_optimizer()
            .call_optimize(&mut store, module, &opts)
            .map_err(|e| anyhow!(e.to_string()))
            .context("call binaryen optimizer")?
            .map_err(|s| anyhow!("binaryen optimize failed: {s}"))?;

        validate_binary(&optimized).with_context(|| {
            format!(
                "binaryen-component output failed re-validation \
                 (input {} bytes, output {} bytes)",
                module.len(),
                optimized.len()
            )
        })?;

        Ok(optimized)
    }
}

/// Convert `extra_args` shaped like `--pass-name` or `pass-name`
/// into a `Some(Vec<String>)` pass list. Returns `None` when the
/// list is empty — passing `None` tells Binaryen to run its
/// default pipeline (which is what the CLI's plain -O flag does).
fn extract_passes(extra_args: &[String]) -> Option<Vec<String>> {
    let mut passes: Vec<String> = Vec::new();
    for arg in extra_args {
        let trimmed = arg.trim_start_matches("--");
        // Skip flags with values (e.g. `--memory-limit`); a
        // conservative check — no `=` and starts with a letter.
        if trimmed.is_empty() || trimmed.contains('=') {
            continue;
        }
        if !trimmed
            .chars()
            .next()
            .map_or(false, |c| c.is_ascii_alphabetic())
        {
            continue;
        }
        passes.push(trimmed.to_string());
    }
    if passes.is_empty() {
        None
    } else {
        Some(passes)
    }
}
