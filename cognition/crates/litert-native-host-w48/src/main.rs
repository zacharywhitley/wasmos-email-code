//! `litert-native-host` — wasmtime binary that runs the composed
//! `wasi-nn-litert-mobilenet-smoke` artifact against a native LiteRT
//! install (linked libtensorflowlite_c via `litert-runtime-native`).
//!
//! ## What it does
//!
//! 1. Parses CLI args: composed wasm path, `.tflite` model path,
//!    input fixture path, optional `--dir HOST[:GUEST]` preopens,
//!    optional `--delegate=cpu|xnnpack|gpu` hint (mapped to the
//!    `WASI_NN_LITERT_SMOKE_TARGET` env var).
//!
//! 2. Sets up a wasmtime 47 Engine + Linker parametrised over a
//!    small `HostState` that owns a `wasmtime_wasi::WasiCtx` and a
//!    `wasmtime::component::ResourceTable` shared between the WASI
//!    resources and the `LitertSession` resources the litert
//!    primitive lives in.
//!
//! 3. Instantiates the artifact as a `wasi:cli/command` and invokes
//!    `wasi:cli/run.run()`.
//!
//! 4. Captures the guest's stdout, greps for
//!    `INFERENCE_MS=/SAMPLES=/ARGMAX=/ARGMAX_VALUE=/NOTE=`, and
//!    emits a single `RUN:` line per iteration for downstream bench
//!    aggregation.
//!
//! Fourth sibling of `executorch-native-host`; simpler by design —
//! no tiered-VM wire, no session-retention cache, no graph-loader
//! import. LiteRT's libtensorflowlite_c handles its own model bytes
//! lifetime.

#[cfg(target_family = "wasm")]
fn main() {}

#[cfg(not(target_family = "wasm"))]
fn main() -> anyhow::Result<()> {
    native::main()
}

#[cfg(not(target_family = "wasm"))]
mod native {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use anyhow::{anyhow, Context, Result};
    use clap::Parser;
    use wasmtime::component::{Component, Linker, ResourceTable};
    use wasmtime::{Cache, CacheConfig, Config, Engine, Store};
    use wasmtime_wasi::p2::add_to_linker_sync;
    use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
    use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

    use litert_runtime_native_w48::LitertRuntimeHost;

    #[derive(Parser, Debug)]
    #[command(
        name = "litert-native-host",
        about = "Wasmtime host for the wasi-nn-litert composed smoke wasm. Satisfies host:litert-runtime@0.1.0 natively via litert-runtime-native (wraps libtensorflowlite_c)."
    )]
    struct Args {
        /// Path to the composed wasm produced by
        /// `scripts/compose-wasi-nn-litert-cpu.sh`.
        #[arg(long)]
        component: PathBuf,

        /// Path to the `.tflite` model fixture, INSIDE the guest
        /// preopen — i.e. the path the smoke wasm will pass to
        /// `std::fs::read`. Combined with `--dir` this is typically
        /// something like `/models/mobilenet_v2_1.0_224.tflite`.
        #[arg(long)]
        model: String,

        /// Path to the input tensor bytes fixture, INSIDE the guest
        /// preopen (raw fp32 little-endian, sized to the model).
        /// E.g. `/models/mobilenet_v2_1.0_224_sample.bin`.
        #[arg(long)]
        input: String,

        /// Preopen a host directory into the guest, `HOST[:GUEST]`.
        /// If `:GUEST` is omitted the guest sees the same path as
        /// the host. Repeatable. Typically
        /// `--dir "$FIXTURE_DIR:/models"`.
        #[arg(long = "dir", value_name = "HOST[:GUEST]", num_args = 1..)]
        dirs: Vec<String>,

        /// Delegate hint forwarded to the smoke wasm via the
        /// `WASI_NN_LITERT_SMOKE_TARGET` env var. Accepted values:
        /// `cpu`, `xnnpack`, `gpu`, `gpu-auto`, `ml-drift`. Empty /
        /// omitted → the smoke defaults to `cpu`.
        #[arg(long)]
        delegate: Option<String>,

        /// Iterations to run inside a single host process. Emits
        /// one `RUN:` line per iteration on stdout for the bench
        /// harness to aggregate.
        #[arg(long, default_value_t = 1)]
        runs: u32,

        /// Extra env pass-through — `KEY=VALUE`. Repeatable.
        #[arg(long = "env", value_name = "KEY=VALUE")]
        envs: Vec<String>,

        /// Wire wasmtime's built-in code-cache at PATH so
        /// `Component::from_file` becomes a fast deserialize on a
        /// cache hit. The special value `default` selects
        /// wasmtime's own project-dirs location. Env var
        /// `LITERT_NATIVE_HOST_CACHE_DIR` is the flag-free
        /// equivalent — CLI wins when both are set. Off by default.
        #[arg(long, value_name = "PATH")]
        cache_dir: Option<String>,

        /// Root directory the `host:artifact-service` FsRoot backend
        /// serves lookups out of. When unset the root defaults to
        /// `parent(--model)` — matches every embedder that assumes the
        /// model file and its side-inputs live in one directory. Set
        /// this when the smoke or bench harness stages artifacts under
        /// a different tree (e.g. a shared read-only fixture mount vs
        /// the write-scratched model directory).
        #[arg(long, value_name = "PATH")]
        artifact_service_root: Option<PathBuf>,
    }

    /// Wasmtime store data.
    ///
    /// Note: `artifact-service` is no longer part of `HostState`. As of
    /// wasmos v0.3.0 the crate's wasmtime bindgen path is retired; the
    /// abstraction handler installs directly onto the linker via
    /// [`install_artifact_service_abstraction`] and holds its own state
    /// (side-table of resolved artifacts) via an `Arc<SyncHostCall>`
    /// captured in the linker's per-method closures. Nothing on the
    /// store side needs to carry it — same shape the
    /// `wasi-nn-native-host` sibling adopted in Arc A.
    pub struct HostState {
        ctx: WasiCtx,
        table: ResourceTable,
    }

    impl HostState {
        fn new(ctx: WasiCtx) -> Self {
            Self {
                ctx,
                table: ResourceTable::new(),
            }
        }
    }

    impl WasiView for HostState {
        fn ctx(&mut self) -> WasiCtxView<'_> {
            WasiCtxView {
                ctx: &mut self.ctx,
                table: &mut self.table,
            }
        }
    }

    pub fn main() -> Result<()> {
        let args = Args::parse();

        if !args.component.exists() {
            return Err(anyhow!(
                "composed wasm not found: {}",
                args.component.display()
            ));
        }

        eprintln!(
            "litert-native-host: component={} model={} input={} runs={} delegate={:?}",
            args.component.display(),
            args.model,
            args.input,
            args.runs,
            args.delegate,
        );

        let cache_dir = resolve_cache_dir_spec(args.cache_dir.as_deref());
        let engine = build_engine(cache_dir.as_ref()).context("build wasmtime engine")?;
        let component = Component::from_file(&engine, &args.component)
            .map_err(anyhow::Error::from)
            .with_context(|| format!("loading component from {}", args.component.display()))?;

        // Build the Linker once — every iteration reuses it against
        // a fresh Store. The single ResourceTable on `HostState` is
        // shared between wasi:* resources and LitertSession
        // resources; wasmtime's ResourceTable is type-generic so
        // heterogeneous resources coexist.
        let mut linker: Linker<HostState> = Linker::new(&engine);
        add_to_linker_sync(&mut linker)
            .map_err(anyhow::Error::from)
            .context("wasmtime-wasi p2 add_to_linker_sync")?;
        {
            // Session-2 LiteRT slice: litert-runtime-native migrated to
            // `#[host_iface(sync)]`; install `LitertRuntimeHost` via
            // the sync-bridge-resource escape hatch.
            let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
                Arc::new(LitertRuntimeHost::new());
            wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
                &engine,
                &mut linker,
                &component,
                LitertRuntimeHost::INTERFACE_NAME,
                handler,
            )
            .map_err(anyhow::Error::from)
            .context("install host:litert-runtime via bridge (Session-2 LiteRT slice)")?;
        }

        // ADR-0029 abstraction-side satisfier for
        // `host:artifact-service/service@0.2.1`. Installed AFTER
        // `Component::from_file` (the escape-hatch bridge needs to
        // walk component imports) and BEFORE `instantiate_pre` (the
        // linker's per-method closures need to be present by then).
        // See `install_artifact_service_abstraction`'s doc for why
        // this replaces the retired wasmtime bindgen path.
        // CLI --artifact-service-root wins when set; otherwise fall
        // back to `parent(--model)`. The .` fallback is the last resort
        // for pathological --model values without a parent segment.
        let artifact_root = args.artifact_service_root.clone().unwrap_or_else(|| {
            PathBuf::from(&args.model)
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."))
        });
        install_artifact_service_abstraction(&engine, &mut linker, &component, artifact_root)
            .context("install_artifact_service_abstraction")?;

        // Pre-instantiate — avoids re-running the linker's per-import
        // resolution on every iteration. Standard wasmtime Command
        // pattern.
        let pre = linker
            .instantiate_pre(&component)
            .map_err(anyhow::Error::from)
            .context("linker.instantiate_pre(component)")?;
        let command_pre = wasmtime_wasi::p2::bindings::sync::CommandPre::new(pre)
            .map_err(anyhow::Error::from)
            .context(
                "CommandPre::new — is the composed artifact exporting wasi:cli/run@0.2.3?",
            )?;

        let mut any_failure = false;
        for iter in 1..=args.runs {
            match run_once(&engine, &command_pre, &args, iter) {
                Ok(()) => {}
                Err(e) => {
                    eprintln!("litert-native-host: iteration {iter} FAILED: {e:#}");
                    any_failure = true;
                }
            }
        }

        if any_failure {
            return Err(anyhow!("one or more iterations failed"));
        }
        Ok(())
    }

    /// Install the ADR-0029 abstraction-side satisfier for
    /// `host:artifact-service/service@0.2.1` onto `linker`. Bridges
    /// [`wasmos_artifact_service_host::abstraction::HostArtifactServiceHost`]
    /// (which is a `wasmos_runtime_api::SyncHostCall`) onto the raw
    /// wasmtime linker via
    /// [`wasmos_runtime_select::sync_bridge_resource::install_host_call`].
    ///
    /// The `Component` reference is required — the escape-hatch bridge
    /// walks its imports to discover which interface(s) to wire.
    ///
    /// The handler is stateful (holds a side-table of resolved
    /// `ArtifactResource` reps keyed by u32). One handler is installed
    /// per host process and shared across every iteration's Store —
    /// safe because the internal state is `Mutex`-guarded and each
    /// guest instantiation gets fresh wasmtime `ResourceAny` values
    /// that the bridge marshals through its own per-store `BridgeCtx`.
    ///
    /// Backend: [`FsRootBackend`](wasmos_artifact_service_host::FsRootBackend)
    /// rooted at `artifact_root`, path-traversal-hardened at lookup
    /// time. Mirrors the pre-v0.3 wiring shape (previously
    /// `HostArtifactServiceCtx::new(FsRootBackend::new(...))` on the
    /// per-store [`HostState`]).
    ///
    /// If the component doesn't import `host:artifact-service`, this
    /// call is a no-op — same behaviour as the retired wasmtime
    /// bindgen path.
    pub fn install_artifact_service_abstraction(
        engine: &Engine,
        linker: &mut Linker<HostState>,
        component: &Component,
        artifact_root: PathBuf,
    ) -> Result<()> {
        let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> = Arc::new(
            wasmos_artifact_service_host::abstraction::HostArtifactServiceHost::new(
                wasmos_artifact_service_host::FsRootBackend::new(artifact_root),
            ),
        );
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
            engine,
            linker,
            component,
            wasmos_artifact_service_host::abstraction::INTERFACE_NAME,
            handler,
        )
        .map(|_| ())
        .map_err(anyhow::Error::from)
        .context(
            "sync_bridge_resource::install_host_call for \
             host:artifact-service/service@0.2.1",
        )
    }

    fn run_once(
        engine: &Engine,
        command_pre: &wasmtime_wasi::p2::bindings::sync::CommandPre<HostState>,
        args: &Args,
        iter: u32,
    ) -> Result<()> {
        let stdout_pipe = MemoryOutputPipe::new(128 * 1024);

        let mut wasi_builder = WasiCtxBuilder::new();
        wasi_builder
            .inherit_stderr()
            .stdout(stdout_pipe.clone())
            .env("WASI_NN_LITERT_SMOKE_MODEL_PATH", &args.model)
            .env("WASI_NN_LITERT_SMOKE_INPUT_PATH", &args.input);
        if let Some(delegate) = args.delegate.as_deref() {
            wasi_builder.env("WASI_NN_LITERT_SMOKE_TARGET", delegate);
        }
        for kv in &args.envs {
            let (k, v) = kv
                .split_once('=')
                .ok_or_else(|| anyhow!("--env expects KEY=VALUE, got {kv:?}"))?;
            wasi_builder.env(k, v);
        }

        // argv[0] = program name (WASI convention); argv[1] = model
        // path; argv[2] = input path; argv[3] = delegate hint
        // (optional). Matches the smoke's wasi:cli/run.run() parse
        // order.
        let mut argv: Vec<String> = vec![
            "wasi-nn-litert-mobilenet-smoke".to_string(),
            args.model.clone(),
            args.input.clone(),
        ];
        if let Some(delegate) = args.delegate.as_deref() {
            argv.push(delegate.to_string());
        }
        wasi_builder.args(&argv);

        for spec in &args.dirs {
            let (host_str, guest_str) = match spec.split_once(':') {
                Some((h, g)) => (h.to_string(), g.to_string()),
                None => (spec.clone(), spec.clone()),
            };
            let host_path = PathBuf::from(&host_str);
            if !host_path.exists() {
                return Err(anyhow!(
                    "--dir host path does not exist: {} (spec {spec:?})",
                    host_path.display()
                ));
            }
            wasi_builder
                .preopened_dir(&host_path, &guest_str, FsPerms::ReadOnly)
                .map_err(anyhow::Error::from)
                .with_context(|| {
                    format!(
                        "preopened_dir host={} guest={}",
                        host_path.display(),
                        guest_str
                    )
                })?;
        }

        let wasi_ctx = wasi_builder.build();
        // artifact-service is no longer on HostState — it's installed
        // on the linker via the abstraction bridge in `main()` and
        // holds its own per-process state. See
        // `install_artifact_service_abstraction`.
        let state = HostState::new(wasi_ctx);
        let mut store = Store::new(engine, state);

        let t_wall = Instant::now();
        let command = command_pre
            .instantiate(&mut store)
            .map_err(anyhow::Error::from)
            .context("Command instantiate")?;
        let run_result = command
            .wasi_cli_run()
            .call_run(&mut store)
            .map_err(anyhow::Error::from)
            .context("wasi:cli/run.run() call trapped")?;
        let wall = t_wall.elapsed();

        drop(store);
        let stdout_bytes = stdout_pipe
            .try_into_inner()
            .ok_or_else(|| anyhow!("MemoryOutputPipe still had live clones — invariant broken"))?;
        let stdout_str = String::from_utf8_lossy(stdout_bytes.as_ref()).into_owned();
        for line in stdout_str.lines() {
            eprintln!("    [guest stdout] {line}");
        }

        if let Err(()) = run_result {
            return Err(anyhow!(
                "wasi:cli/run.run() returned Err(()) — check the [guest stdout] lines above"
            ));
        }

        let inference_ms = parse_kv_f64(&stdout_str, "INFERENCE_MS").unwrap_or(f64::NAN);
        let samples = parse_kv_u64(&stdout_str, "SAMPLES").unwrap_or(0);
        let argmax = parse_kv_u64(&stdout_str, "ARGMAX")
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".to_string());
        let argmax_value = parse_kv_f64(&stdout_str, "ARGMAX_VALUE")
            .map(|v| format!("{v:.4}"))
            .unwrap_or_else(|| "-".to_string());
        let note = parse_kv_string(&stdout_str, "NOTE").unwrap_or_default();

        println!(
            "RUN: iter={} inference_ms={:.2} wall_ms={:.2} samples={} argmax={} argmax_value={} note={}",
            iter,
            inference_ms,
            wall_ms(wall),
            samples,
            argmax,
            argmax_value,
            note.replace(' ', "_"),
        );

        Ok(())
    }

    fn wall_ms(d: Duration) -> f64 {
        d.as_secs_f64() * 1000.0
    }

    fn parse_kv_string(haystack: &str, key: &str) -> Option<String> {
        for line in haystack.lines() {
            if let Some(rest) = line.strip_prefix(&format!("{key}=")) {
                return Some(rest.trim().to_string());
            }
        }
        None
    }

    fn parse_kv_u64(haystack: &str, key: &str) -> Option<u64> {
        parse_kv_string(haystack, key).and_then(|s| s.parse().ok())
    }

    fn parse_kv_f64(haystack: &str, key: &str) -> Option<f64> {
        parse_kv_string(haystack, key).and_then(|s| s.parse().ok())
    }

    enum CacheDirSpec {
        Default,
        Path(PathBuf),
    }

    fn resolve_cache_dir_spec(cli: Option<&str>) -> Option<CacheDirSpec> {
        let val: Option<String> = cli
            .map(|s| s.to_string())
            .or_else(|| std::env::var("LITERT_NATIVE_HOST_CACHE_DIR").ok());
        let val = val?;
        let trimmed = val.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed == "default" {
            return Some(CacheDirSpec::Default);
        }
        Some(CacheDirSpec::Path(PathBuf::from(trimmed)))
    }

    fn build_engine(cache_dir: Option<&CacheDirSpec>) -> Result<Engine> {
        let mut cfg = Config::new();
        if let Some(spec) = cache_dir {
            let mut cache_cfg = CacheConfig::new();
            if let CacheDirSpec::Path(p) = spec {
                cache_cfg.with_directory(p);
            }
            let cache = Cache::new(cache_cfg)
                .map_err(anyhow::Error::from)
                .context(
                    "initialising wasmtime code cache — check --cache-dir path is absolute + writable",
                )?;
            eprintln!(
                "litert-native-host: code cache enabled at {}",
                cache.directory().display()
            );
            cfg.cache(Some(cache));
        }
        Engine::new(&cfg).map_err(anyhow::Error::from)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn parse_kv_lines() {
            let text = "\
INFERENCE_MS=42.42
SAMPLES=1001
ARGMAX=795
ARGMAX_VALUE=0.3838
NOTE=outputs=[output:dims=[1,1001]:ty=Fp32]
";
            assert_eq!(parse_kv_f64(text, "INFERENCE_MS"), Some(42.42));
            assert_eq!(parse_kv_u64(text, "SAMPLES"), Some(1001));
            assert_eq!(parse_kv_u64(text, "ARGMAX"), Some(795));
            assert_eq!(parse_kv_f64(text, "ARGMAX_VALUE"), Some(0.3838));
            assert!(parse_kv_string(text, "NOTE").unwrap().starts_with("outputs=["));
        }
    }
}
