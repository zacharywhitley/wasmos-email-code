//! `wasmos-runtime` — ADR-0029 §38 operator CLI.
//!
//! ```text
//! $ wasmos-runtime info
//! WasmOS Runtime
//!
//! API:             1
//! Channel:         lts
//! Implementation:  wasmtime
//! Version:         48.0.1
//! Adapter:         wasmos-runtime-wasmtime-v48 0.1.0
//!
//! Capabilities:
//!   wasi:filesystem
//!   wasi:http
//!   wasi:p2
//!   wasm:bulk-memory
//!   ...
//! ```
//!
//! Three subcommands:
//!
//! - `info` — dump the selected adapter's [`RuntimeMetadata`] in the
//!   ADR §38 format.
//! - `run <path>` — execute a wasip2 Command component through the
//!   selected adapter, exit with the guest's `run` result.
//! - `conform` — run the conformance suite against the selected
//!   adapter and print the structured report; exit non-zero on any
//!   failure.
//!
//! Build with `cargo build -p wasmos-runtime-cli` for the LTS default,
//! or `cargo build -p wasmos-runtime-cli --no-default-features
//! --features wasmtime-edge` (through the selector) for the edge
//! adapter. Consumers never name a specific adapter in the source.

use std::path::PathBuf;

use anyhow::Result;
use bytes::Bytes;
use clap::{Parser, Subcommand};

use wasmos_runtime_api::wasi::{Preopen, WasiEnvironment};
use wasmos_runtime_select::{
    ComponentSource, ExecutionContext, Runtime, RuntimeConfig, SELECTED_ADAPTER_LABEL,
    SelectedRuntime,
};

/// The `wasmos-runtime` operator CLI. See ADR-0029 §38.
#[derive(Parser)]
#[command(
    name = "wasmos-runtime",
    about = "Inspect and drive the selected wasmos runtime adapter",
    long_about = None,
    version = env!("CARGO_PKG_VERSION"),
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print the selected adapter's identity + capability set in the
    /// ADR §38 format. Consumed by diagnostics, telemetry, and
    /// bug-report templates.
    Info,

    /// Execute a wasip2 Command component through the selected
    /// adapter. Exits 0 on guest success, non-zero on any failure
    /// including a guest-signalled `Err(())`.
    Run {
        /// Path to the `.wasm` component. Read verbatim; must be a
        /// wasip2 Command world component.
        #[arg(long, value_name = "PATH")]
        component: PathBuf,

        /// Grant the guest inherited stdio (stdin/stdout/stderr) —
        /// off by default so the CLI stays sandboxed unless the
        /// operator opts in.
        #[arg(long)]
        inherit_stdio: bool,

        /// Grant the guest network access. Off by default.
        #[arg(long)]
        allow_network: bool,

        /// Inject a bootstrap artifact for guests that import
        /// `host:bootstrap/bootstrap`. Repeat once per artifact:
        ///
        ///   --bootstrap-artifact name=path[:role[:digest]]
        ///
        /// `role` defaults to `"artifact"`, `digest` to empty. Bytes
        /// are read from `path` verbatim. See
        /// `tests/e2e-compose-dynlink/README.md` for the compose:dynlink
        /// use case (register a provider .wasm under a name the
        /// guest resolves via `linker.resolve-by-id`).
        #[arg(long = "bootstrap-artifact", value_name = "SPEC")]
        bootstrap_artifacts: Vec<String>,

        /// Preopen a host directory into the guest's wasi:filesystem
        /// namespace. Repeat once per preopen. Syntax matches
        /// `wasmtime run --dir`:
        ///
        ///   --dir HOST[::GUEST][:ro]
        ///
        /// `GUEST` defaults to `HOST`. Suffix `:ro` for read-only.
        #[arg(long = "dir", value_name = "SPEC")]
        dirs: Vec<String>,

        /// Set a guest environment variable. Repeat once per var:
        ///
        ///   --env KEY=VALUE
        #[arg(long = "env", value_name = "KEY=VALUE")]
        envs: Vec<String>,

        /// Positional arguments passed to the guest as `argv[1..]`.
        /// `argv[0]` is always the component's file name.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Run the ADR §29 conformance suite against the selected
    /// adapter and print the report. Exits non-zero if any check
    /// failed or was skipped (skip counts as failure per the ADR
    /// §29 policy).
    Conform,
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Info => run_info().await,
        Command::Run {
            component,
            inherit_stdio,
            allow_network,
            bootstrap_artifacts,
            dirs,
            envs,
            args,
        } => {
            run_component(
                component,
                inherit_stdio,
                allow_network,
                bootstrap_artifacts,
                dirs,
                envs,
                args,
            )
            .await
        }
        Command::Conform => run_conform().await,
    }
}

/// `info` subcommand — construct the runtime with default config and
/// print its [`RuntimeMetadata`] via the ADR §38 Display format.
async fn run_info() -> Result<()> {
    let runtime = SelectedRuntime::new(RuntimeConfig::default())
        .map_err(|e| anyhow::anyhow!("failed to construct {SELECTED_ADAPTER_LABEL}: {e}"))?;
    print!("{}", runtime.metadata());
    Ok(())
}

/// `run` subcommand — compile and instantiate the given component,
/// then invoke its wasip2 Command `run` export.
async fn run_component(
    path: PathBuf,
    inherit_stdio: bool,
    allow_network: bool,
    bootstrap_artifacts: Vec<String>,
    dirs: Vec<String>,
    envs: Vec<String>,
    args: Vec<String>,
) -> Result<()> {
    let bytes = std::fs::read(&path)
        .map_err(|e| anyhow::anyhow!("failed to read {}: {e}", path.display()))?;

    let component_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("component")
        .to_string();

    let runtime = SelectedRuntime::new(RuntimeConfig::default())
        .map_err(|e| anyhow::anyhow!("runtime construction failed: {e}"))?;

    let source = ComponentSource::Bytes {
        bytes: Bytes::from(bytes),
        name: Some(component_name.clone()),
    };
    let component = runtime
        .compile_component(source, Default::default())
        .await
        .map_err(|e| anyhow::anyhow!("compile failed: {e}"))?;

    // Assemble the WASI environment from the CLI flags.
    let mut wasi = if inherit_stdio {
        WasiEnvironment::inherit_stdio()
    } else {
        WasiEnvironment::sandboxed()
    };
    if allow_network {
        wasi = wasi.with_network();
    }

    // argv[0] = component name (wasmtime convention). Positional args
    // after become argv[1..].
    wasi = wasi.with_arg(component_name);
    for a in &args {
        wasi = wasi.with_arg(a.clone());
    }

    // Env vars.
    for spec in &envs {
        let (k, v) = spec
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--env {spec:?}: expected `KEY=VALUE`"))?;
        wasi = wasi.with_env(k, v);
    }

    // Preopens.
    for spec in &dirs {
        wasi = wasi.with_preopen(parse_dir_spec(spec)?);
    }

    // Optional host:bootstrap satisfier — for guests that import
    // `host:bootstrap/bootstrap` (e.g. anything compiled through the
    // compose-dynlink adapter). Parse each `--bootstrap-artifact`
    // spec, register on HostImports.
    let mut ctx = ExecutionContext::new().with_wasi(wasi);
    if !bootstrap_artifacts.is_empty() {
        let mut bootstrap = wasmos_runtime_bootstrap_host::BootstrapHost::new();
        for spec in &bootstrap_artifacts {
            let entry = parse_artifact_spec(spec)?;
            let bytes = std::fs::read(&entry.path).map_err(|e| {
                anyhow::anyhow!(
                    "reading --bootstrap-artifact {} at {}: {e}",
                    entry.name,
                    entry.path.display()
                )
            })?;
            bootstrap =
                bootstrap.with_artifact(entry.name.clone(), entry.role, entry.digest, bytes);
        }
        let imports = wasmos_runtime_api::HostImports::new().register(
            "host:bootstrap/bootstrap@0.1.0",
            std::sync::Arc::new(bootstrap),
        );
        ctx = ctx.with_host_imports(imports);
    }

    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .map_err(|e| anyhow::anyhow!("instantiate failed: {e}"))?;

    match instance.call_wasi_command().await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(())) => {
            eprintln!("guest.run() returned Err(())");
            std::process::exit(1);
        }
        Err(e) => Err(anyhow::anyhow!("run failed: {e}")),
    }
}

/// One parsed `--bootstrap-artifact name=path[:role[:digest]]` spec.
struct ArtifactSpec {
    name: String,
    path: PathBuf,
    role: String,
    digest: String,
}

/// Parse `--dir HOST[::GUEST][:ro]` (wasmtime-syntax).
///
/// `GUEST` defaults to `HOST`. A trailing `:ro` on the guest part
/// makes the preopen read-only; without it, read-write.
fn parse_dir_spec(spec: &str) -> Result<Preopen> {
    let (host_str, guest_str) = match spec.split_once("::") {
        Some((h, g)) => (h, g),
        None => (spec, spec),
    };
    let (guest_path, read_only) = match guest_str.strip_suffix(":ro") {
        Some(g) => (g.to_string(), true),
        None => (guest_str.to_string(), false),
    };
    Ok(Preopen {
        host_path: PathBuf::from(host_str),
        guest_path,
        read_only,
    })
}

/// Parse `name=path[:role[:digest]]`. `role` defaults to `"artifact"`;
/// `digest` defaults to empty. The `:` inside `path` is not
/// disambiguated — filenames containing `:` need to be renamed. This
/// matches the operator-CLI simplicity of `wasmtime run --dir` and
/// similar flags.
fn parse_artifact_spec(spec: &str) -> Result<ArtifactSpec> {
    let (name, rest) = spec.split_once('=').ok_or_else(|| {
        anyhow::anyhow!("--bootstrap-artifact {spec:?}: expected `name=path[:role[:digest]]`")
    })?;
    let parts: Vec<&str> = rest.splitn(3, ':').collect();
    let path = PathBuf::from(parts[0]);
    let role = parts
        .get(1)
        .map(|s| s.to_string())
        .unwrap_or_else(|| "artifact".to_string());
    let digest = parts.get(2).map(|s| s.to_string()).unwrap_or_default();
    Ok(ArtifactSpec {
        name: name.to_string(),
        path,
        role,
        digest,
    })
}

/// `conform` subcommand — run the conformance suite and print the
/// report. Exit non-zero if any check didn't pass.
async fn run_conform() -> Result<()> {
    let runtime = SelectedRuntime::new(RuntimeConfig::default())
        .map_err(|e| anyhow::anyhow!("runtime construction failed: {e}"))?;
    let report = wasmos_runtime_conformance::run_conformance(&runtime).await;
    print!("{report}");
    if report.all_passed() {
        Ok(())
    } else {
        std::process::exit(1);
    }
}
