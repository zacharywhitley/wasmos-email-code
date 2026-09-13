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

use exports::tegmentum::binaryen::optimizer::{
    FeatureSet, Options as OptimizerOptions,
};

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

        let opts = OptimizerOptions {
            optimize_level: level_to_optimize(cfg.level),
            shrink_level: level_to_shrink(cfg.level),
            debug_info: false,
            // All feature bits on — downstream tooling shouldn't
            // have to sniff. Matches binaryen-wasm's own default.
            features: FeatureSet::all(),
            // If the caller passed `extra_args` that look like
            // pass names (single-token `--pass-name` or
            // `pass-name`), route them through the explicit
            // `passes` list. Anything else is ignored — the
            // subprocess-only knobs (--flag) don't map cleanly
            // onto the component's options record.
            passes: extract_passes(&cfg.extra_args),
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
        if !trimmed.chars().next().map_or(false, |c| c.is_ascii_alphabetic()) {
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
