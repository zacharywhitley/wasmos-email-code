//! [`WasmosZ3Runner`] — the FC-0032 §60 canonical wiring.
//!
//! Loads the z3 wasm component through `wasmos-runtime-api`
//! per ADR-0029 (no direct wasmtime dep), feeds the SMT-LIB2
//! script to z3 via a preopened temp directory, and captures
//! the guest's stdout as the runner's return value.
//!
//! # Stdin handling
//!
//! `WasiEnvironment` doesn't expose stdin injection today, so
//! this runner uses the "file-argument" path z3-cli supports
//! natively: it writes the script to a temp file in a per-call
//! temp directory, preopens the directory as `/query` for the
//! guest, and passes `/query/query.smt2` as argv. z3-cli reads
//! the script from that path and writes the outcome to stdout.
//!
//! # Timeout handling
//!
//! The runner runs the wasm component under
//! `tokio::time::timeout`. A timeout maps to
//! [`RunnerError::Timeout`]; the caller's
//! [`crate::Z3Solver`] translates that to
//! `SolverError::Runtime` (distinct from an SMT `unknown` —
//! the decoder never sees output).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;
use wasmos_runtime_api::{
    CompiledComponent, ComponentSource, ExecutionContext, Preopen, Runtime, WasiEnvironment,
};

use crate::runner::{RunnerError, Z3Runner};

/// Configuration for [`WasmosZ3Runner`].
#[derive(Clone, Debug)]
pub struct WasmosZ3Config {
    /// Filesystem path to `z3-cli.component.wasm`. Defaults to
    /// `~/git/z3-wasm/dist/z3-cli.component.wasm` (the built
    /// component the z3-wasm project produces, referenced by
    /// FC-0032 §60).
    pub component_path: PathBuf,
    /// Identity string that surfaces on evidence. Defaults to
    /// `"z3-wasm@unknown"`; consumers who know the exact z3
    /// version override.
    pub identity: String,
    /// argv[0] the guest sees. z3-cli only reads argv[1..] for
    /// script paths, so this is cosmetic. Defaults to `"z3"`.
    pub argv0: String,
}

impl Default for WasmosZ3Config {
    fn default() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        Self {
            component_path: PathBuf::from(home).join("git/z3-wasm/dist/z3-cli.component.wasm"),
            identity: "z3-wasm@unknown".into(),
            argv0: "z3".into(),
        }
    }
}

/// A [`Z3Runner`] that runs the z3 wasm component through
/// [`wasmos_runtime_api::Runtime`].
pub struct WasmosZ3Runner {
    runtime: Arc<dyn Runtime>,
    config: WasmosZ3Config,
    /// One-shot component compile: compiled on the first call
    /// and cached for the runner's lifetime. `Mutex<Option<_>>`
    /// because compilation is async and we can't do it in
    /// `new()` (which is sync).
    component: Mutex<Option<CompiledComponent>>,
}

impl std::fmt::Debug for WasmosZ3Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmosZ3Runner")
            .field("config", &self.config)
            .finish()
    }
}

impl WasmosZ3Runner {
    /// New runner over `runtime` with `config`.
    pub fn new(runtime: Arc<dyn Runtime>, config: WasmosZ3Config) -> Self {
        Self {
            runtime,
            config,
            component: Mutex::new(None),
        }
    }

    /// Async twin of the sync [`Z3Runner::run`]. Consumers
    /// already inside tokio reach for this directly to avoid
    /// the per-call runtime-build overhead of the sync path.
    pub async fn run_async(
        &self,
        script: &str,
        timeout: Duration,
    ) -> Result<String, RunnerError> {
        // Compile the z3 component on demand + cache for reuse.
        let component = self.ensure_component().await?;

        // Materialise the script + open the WasiEnvironment.
        let tempdir = tempfile::tempdir()
            .map_err(|e| RunnerError::Start(format!("mkdir tempdir: {e}")))?;
        let script_path = tempdir.path().join("query.smt2");
        std::fs::write(&script_path, script)
            .map_err(|e| RunnerError::Start(format!("write script: {e}")))?;
        let guest_script_path = "/query/query.smt2";
        let (env, stdout_buf) = WasiEnvironment::sandboxed()
            .with_args([
                self.config.argv0.clone(),
                guest_script_path.to_string(),
            ])
            .with_preopen(Preopen::read_only(tempdir.path().to_path_buf(), "/query"))
            .with_stdout_capture();

        // Instantiate + drive the wasi:cli/run/run entrypoint.
        // Wrap in tokio::time::timeout so a hanging solver
        // surfaces as RunnerError::Timeout rather than blocking
        // the caller.
        let run_future = async {
            let mut instance = self
                .runtime
                .instantiate(&component, ExecutionContext::new().with_wasi(env))
                .await
                .map_err(|e| RunnerError::Execution(format!("instantiate: {e}")))?;
            let outcome = instance
                .call_wasi_command()
                .await
                .map_err(|e| RunnerError::Execution(format!("call_wasi_command: {e}")))?;
            match outcome {
                Ok(()) => Ok(()),
                Err(()) => {
                    // Guest returned Err; z3 may still have
                    // produced diagnostic output on stdout,
                    // so continue and let the caller decode.
                    Ok(())
                }
            }
        };
        tokio::time::timeout(timeout, run_future)
            .await
            .map_err(|_| RunnerError::Timeout(timeout))??;

        // Drain the captured stdout.
        let bytes = stdout_buf.lock().map_err(|_| {
            RunnerError::Execution("stdout capture mutex poisoned".into())
        })?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn ensure_component(&self) -> Result<CompiledComponent, RunnerError> {
        let mut slot = self.component.lock().await;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        let bytes = std::fs::read(&self.config.component_path).map_err(|e| {
            RunnerError::Start(format!(
                "read z3 component at {}: {e}",
                self.config.component_path.display()
            ))
        })?;
        let component = self
            .runtime
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes.into(),
                    name: Some("z3-cli.component".into()),
                },
                Default::default(),
            )
            .await
            .map_err(|e| RunnerError::Start(format!("compile z3 component: {e}")))?;
        *slot = Some(component.clone());
        Ok(component)
    }
}

impl Z3Runner for WasmosZ3Runner {
    fn run(&self, script: &str, timeout: Duration) -> Result<String, RunnerError> {
        // Sync bridge — build a per-call tokio current-thread
        // runtime the same way security-model-predicate-wasmos'
        // SyncRegistry does. Not the hot-path; async callers
        // reach for `run_async` directly.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| RunnerError::Start(format!("build tokio runtime: {e}")))?;
        rt.block_on(self.run_async(script, timeout))
    }

    fn identity(&self) -> String {
        self.config.identity.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_points_at_z3_wasm_checkout() {
        let cfg = WasmosZ3Config::default();
        let s = cfg.component_path.to_string_lossy().into_owned();
        assert!(
            s.contains("z3-wasm") && s.ends_with("z3-cli.component.wasm"),
            "unexpected default component path: {s}"
        );
        assert_eq!(cfg.argv0, "z3");
        assert!(cfg.identity.starts_with("z3-wasm"));
    }

    /// Diagnostic-only test: prints whether the default z3 wasm
    /// path exists on this machine. Skipped otherwise. The full
    /// end-to-end path (build a wasmtime-backed Runtime + drive
    /// the real component) lives in `tests/live_z3.rs` behind
    /// the `live-z3` cargo feature so day-to-day `cargo test`
    /// doesn't require a built z3 wasm on every CI worker.
    #[test]
    fn default_component_path_reachable_when_present() {
        let cfg = WasmosZ3Config::default();
        if !cfg.component_path.exists() {
            eprintln!(
                "note: default z3 wasm path {} not present — live test skipped",
                cfg.component_path.display()
            );
            return;
        }
        // File exists → make sure it's readable + non-empty.
        let md = std::fs::metadata(&cfg.component_path).expect("metadata");
        assert!(md.len() > 0, "z3 wasm component is empty");
    }
}
