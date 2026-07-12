//! Native runner for guest components that import `host:wasmtime`.
//!
//! Loads a component (binary or WAT), wires selected host:wasmtime interfaces
//! onto the linker, instantiates the component, and invokes its `run` export.
//! `run` may be `func() -> u32`, `func() -> s32`, or `func()`.
//!
//! # Capability model
//!
//! By default the runner registers only the *bootstrap* surface a guest needs
//! to compile and run pure-computational core-wasm modules — types, trap,
//! config, engine, store, module, instance, linker. Any richer capability
//! (WASI, component-model nesting, disk cache, host logger, wasi:cli/*)
//! must be opted in with `--cap`. Full trust is `--full-trust`.

use anyhow::{Context, Result, bail};
use clap::Parser;
use std::path::PathBuf;
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};
use wasmtime_wit_impl::{
    BootstrapArtifact, BootstrapCtx, CapsCtx, HostState,
    add_all_to_linker, add_to_linker, caps,
};
use manifest_runner::{ComponentRef, DeploymentManifest, KNOWN_CAPS, manifest::blake3_of};

#[derive(Parser)]
#[command(
    name = "wasmtime-cli",
    about = "Run a WASM component against the host:wasmtime WIT surface",
    after_help = "Capabilities accepted by --cap:\n  \
                  wasi           host:wasmtime/wasi (preview-1 ctx builder)\n  \
                  component      host:wasmtime/component (nested components)\n  \
                  cache          host:wasmtime/cache (disk cache)\n  \
                  logging        host:wasmtime/logging (host log crate)\n  \
                  compiler       host:wasmtime/compiler (extra cranelift setters)\n  \
                  profiling      host:wasmtime/profiling\n  \
                  debug          host:wasmtime/debug\n  \
                  gc             host:wasmtime/gc (wasm-gc proposal)\n  \
                  threads        host:wasmtime/threads (stub)\n  \
                  module-compile host:wasmtime/module-compile (raw wasm binary + validate)\n  \
                  wasi-p2        wasmtime_wasi preview-2 full (wasi:cli/*, wasi:io/*, wasi:filesystem/*, wasi:sockets/*, wasi:random/*, wasi:clocks/*)\n  \
                  wasi-p2-pure   wasmtime_wasi preview-2 without filesystem or sockets — cli + io + clocks + random only",
)]
struct Cli {
    /// Path to a `.wasm` component binary or a `.wat` component text file.
    component: PathBuf,

    /// List the component's exports instead of running it.
    #[arg(long)]
    list_exports: bool,

    /// Grant an individual capability (repeat for more). See end of --help.
    #[arg(long = "cap", value_name = "NAME", num_args = 1)]
    cap: Vec<String>,

    /// Full trust — grant every capability. Equivalent to `--cap X` for every
    /// known capability.
    #[arg(long)]
    full_trust: bool,

    /// Fuel to spend on the outer component run. When exhausted the guest
    /// traps with the wasmtime OutOfFuel trap code.
    #[arg(long, value_name = "N")]
    fuel: Option<u64>,

    /// Cap the total linear memory the guest can allocate in the outer store,
    /// in bytes. Grows past this cap fail.
    #[arg(long, value_name = "BYTES")]
    memory_max: Option<usize>,

    /// Skip auto-scaffolding a bare `.wasm` input. Without this flag,
    /// passing a bare wasm binary (no JSON manifest, no --actor,
    /// no --list-exports) synthesizes a minimal deployment-manifest
    /// with default control-plane + controller components and routes
    /// through the manifest runner. `--no-scaffold` forces the older
    /// direct-.wasm code path.
    #[arg(long)]
    no_scaffold: bool,

    /// Runtime backend to auto-scaffold against. Picks which
    /// `tegmentum:runtime` adapter component the synthesized
    /// manifest points at:
    ///   - `wasmtime` (default) → adapter-wasmtime.wasm
    ///   - `wamr`               → adapter-wamr.wasm (stub today)
    /// Overridable per-invocation via WASMTIME_CLI_ADAPTER env var.
    /// Ignored when a JSON manifest is passed — the manifest picks
    /// its own control-plane.
    #[arg(long, value_name = "NAME", default_value = "wasmtime")]
    backend: String,

    /// Inherit stdin / stdout / stderr from this process into the guest's
    /// WASI ctx. Only meaningful with `--cap wasi-p2` or `--full-trust`.
    #[arg(long)]
    inherit_stdio: bool,

    /// Inherit the process environment as-is into the guest's WASI ctx.
    #[arg(long)]
    inherit_env: bool,

    /// Set one KEY=VALUE environment entry visible via wasi:cli/environment.
    /// Repeat for more.
    #[arg(long = "env", value_name = "KEY=VAL", num_args = 1)]
    env: Vec<String>,

    /// Append one argv entry visible via wasi:cli/environment.get-arguments.
    /// Repeat for more.
    #[arg(long = "arg", value_name = "VAL", num_args = 1)]
    arg: Vec<String>,

    /// Preopen HOST-PATH as GUEST-PATH inside the guest's WASI filesystem.
    /// Format: `HOST=GUEST` (e.g. `--preopen /tmp/data=/data`). Repeat for more.
    /// Native embedder decision — the CLI operator is trusted to name paths.
    #[arg(long = "preopen", value_name = "HOST=GUEST", num_args = 1)]
    preopen: Vec<String>,

    /// Hand the guest an artifact through `host:bootstrap`. Format:
    /// `NAME=PATH` (e.g. `--artifact policy=./policy.json`). Repeat for
    /// more. Control-plane guests fetch by name via
    /// `bootstrap.get-artifact`.
    #[arg(long = "artifact", value_name = "NAME=PATH", num_args = 1)]
    artifact: Vec<String>,

    /// Optional role tag for artifacts. Format: `NAME=ROLE`. Sets the
    /// `artifact-descriptor.role` field. Default role is empty.
    #[arg(long = "artifact-role", value_name = "NAME=ROLE", num_args = 1)]
    artifact_role: Vec<String>,

    /// Drive the guest as an actor: instantiate as
    /// `control-plane-actor`, call `lifecycle.init`, then `handle` for
    /// each `--message`, then `lifecycle.shutdown`. Requires the guest
    /// to export `host:control-plane/lifecycle@0.1.0`.
    #[arg(long)]
    actor: bool,

    /// Send a message to an actor guest. Value is passed as-is to
    /// `lifecycle.handle`. Repeat for more messages, delivered in
    /// order. Only meaningful with `--actor`.
    #[arg(long = "message", value_name = "BYTES", num_args = 1)]
    message: Vec<String>,

    /// After startup (and any `--message` deliveries), call each
    /// endpoint of `host:control-plane/inspect` and print the result.
    /// Requires the guest to export `inspect`. Only meaningful with
    /// `--actor`.
    #[arg(long)]
    inspect: bool,
}

impl Cli {
    /// Convert CLI flags into a `manifest_runner::RunOptions`. Manifest
    /// mode routes through the runner library; no clap types leak past
    /// this boundary.
    fn to_run_options(&self) -> manifest_runner::RunOptions {
        manifest_runner::RunOptions {
            cap: self.cap.clone(),
            full_trust: self.full_trust,
            arg: self.arg.clone(),
            env: self.env.clone(),
            inherit_stdio: self.inherit_stdio,
            inherit_env: self.inherit_env,
            preopen: self.preopen.clone(),
            artifact: self.artifact.clone(),
            artifact_role: self.artifact_role.clone(),
            fuel: self.fuel,
            memory_max: self.memory_max,
        }
    }
}

/// Async runtime: guest components run under `func.call_async` /
/// `linker.instantiate_async` so a long-running or explicitly-yielding
/// wasm module can suspend and resume without blocking the whole CLI.
/// Our HostState methods themselves are still sync (they don't await
/// anything internally), but the *wasm-side* async story works — a guest
/// that yields via task.return / stream reads / cooperative yields gets
/// re-driven by the tokio runtime.
// Multi-threaded runtime is required so wasmtime-wasi's sync-wrapping
// paths (e.g. wasi:cli/environment.get-environment) can `block_on` a
// worker thread without deadlocking against the current-thread
// runtime that drives `instantiate_async`. current_thread would panic
// with "Cannot start a runtime from within a runtime."
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    // Validate --cap values early so a typo isn't blamed on the guest.
    for c in &cli.cap {
        if !KNOWN_CAPS.contains(&c.as_str()) {
            bail!(
                "unknown --cap {c:?}. Known: {}",
                KNOWN_CAPS.join(", "),
            );
        }
    }

    // Auto-detect input: JSON manifest, wasm binary, or WAT source.
    // A leading `{` (after whitespace) is a manifest; `\0asm` is
    // wasm binary; anything else is WAT.
    let raw = std::fs::read(&cli.component)
        .with_context(|| format!("reading {}", cli.component.display()))?;

    if is_json_manifest(&raw) {
        let opts = cli.to_run_options();
        let code = manifest_runner::run(&cli.component, &opts).await?;
        std::process::exit(code);
    }

    let bytes = if is_wasm_binary(&raw) {
        raw
    } else {
        wat::parse_bytes(&raw)
            .with_context(|| format!("parsing {} as WAT", cli.component.display()))?
            .into_owned()
    };

    // `--backend rpc`: route target execution through tegmentum-daemon
    // over a Unix socket. Skips the entire manifest + adapter path —
    // the daemon owns the wasm runtime, this process is a thin client
    // that just ships bytes over.
    if cli.backend == "rpc" {
        let code = run_via_daemon(&bytes).await
            .context("routing target through tegmentum-daemon")?;
        std::process::exit(code);
    }

    // Zero-config paths: seed → auto-scaffold → direct.
    //
    // 1. Seed mode. If the input is a wasm binary that exports
    //    `tegmentum:manifest/seed@0.1.0.describe`, treat it as a
    //    programmatic manifest source: instantiate the seed, call
    //    describe(), deserialize the returned JSON, run the
    //    resulting manifest. The seed specifies the entire runtime
    //    surface — control-plane, controller, target, caps,
    //    workloads.
    //
    // 2. Auto-scaffold. If the input is a bare wasm binary (not a
    //    seed), synthesize a minimal manifest with default control-
    //    plane + controller and the input as the target. Same
    //    executor path.
    //
    // 3. Direct mode. `--list-exports`, `--actor`, `--no-scaffold`,
    //    or WAT input falls through to the code below (unchanged).
    let is_bare_wasm = is_wasm_binary(&bytes) && !raw_was_wat(&cli.component);
    let skip_scaffold =
        cli.list_exports || cli.actor || cli.no_scaffold;
    if is_bare_wasm && !skip_scaffold {
        // (1) Seed mode.
        if manifest_runner::seed::is_seed(&bytes) {
            let mut man = manifest_runner::seed::describe(&cli.component).await
                .context("describing seed manifest")?;
            for name in &cli.cap {
                man.caps_granted.push(manifest_runner::Capability {
                    name: name.clone(),
                    scope: None,
                });
            }
            let opts = cli.to_run_options();
            let code = manifest_runner::run_manifest(&man, &opts).await?;
            std::process::exit(code);
        }
        // (2) Auto-scaffold.
        if let Some(mut man) = synthesize_bare_wasm_manifest(&cli.component, &bytes, &cli.backend)? {
            for name in &cli.cap {
                man.caps_granted.push(manifest_runner::Capability {
                    name: name.clone(),
                    scope: None,
                });
            }
            let opts = cli.to_run_options();
            let code = manifest_runner::run_manifest(&man, &opts).await?;
            std::process::exit(code);
        }
    }

    // Build the outer engine — if the user set --fuel we have to enable
    // consume_fuel on the config, otherwise store.set_fuel would error.
    let mut config = wasmtime::Config::new();
    if cli.fuel.is_some() { config.consume_fuel(true); }
    let engine = Engine::new(&config).map_err(anyhow::Error::from).context("outer engine build")?;

    let mut linker: Linker<HostState> = Linker::new(&engine);

    if cli.full_trust {
        add_all_to_linker(&mut linker, |s| s)?;
        caps::wasi_p2(&mut linker)?;
    } else {
        // Always register bootstrap.
        add_to_linker(&mut linker, |s| s)?;
        for c in &cli.cap {
            grant_cap(c, &mut linker)?;
        }
    }

    let component = Component::from_binary(&engine, &bytes)
        .map_err(anyhow::Error::from)
        .context("compiling component")?;

    let wasi_ctx = build_wasi_ctx(&cli)?;

    // Populate host:bootstrap + host:caps from CLI flags. The control
    // plane sees `granted-caps` matching what --cap / --full-trust said,
    // and can fetch --artifact bytes by name.
    let bootstrap = build_bootstrap_ctx(&cli)?;
    let caps_ctx = build_caps_ctx(&cli);

    let host_state = HostState::with_wasi(wasi_ctx)
        .with_bootstrap(bootstrap)
        .with_caps(caps_ctx);
    let mut store = Store::new(&engine, host_state);

    // Apply the outer resource caps the user asked for. Fuel needs the
    // consume_fuel Config toggle set above; memory-max flows via
    // StoreLimitsBuilder + Store::limiter routed through HostState.limits.
    if let Some(fuel) = cli.fuel {
        store.set_fuel(fuel).map_err(anyhow::Error::from).context("set_fuel")?;
    }
    if let Some(cap) = cli.memory_max {
        // Wire outer-store StoreLimits — one-time, no need to expose a WIT.
        store.data_mut().outer_limits = wasmtime::StoreLimitsBuilder::new()
            .memory_size(cap)
            .build();
        store.limiter(|s: &mut HostState| &mut s.outer_limits);
    }

    if cli.list_exports {
        list_exports(&component);
        return Ok(());
    }

    // Actor mode: instantiate as control-plane-actor, drive
    // lifecycle + optionally inspect.
    if cli.actor {
        return run_actor(engine, store, linker, component, &cli).await;
    }

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating component (missing capability grant?)")?;

    let run = instance
        .get_func(&mut store, "run")
        .ok_or_else(|| anyhow::anyhow!("component has no `run` export (try --list-exports)"))?;

    let ty = run.ty(&store);
    if ty.params().len() != 0 {
        bail!("`run` must take no arguments, got {} params", ty.params().len());
    }

    let n_results = ty.results().len();
    let mut results = vec![Val::Bool(false); n_results];
    if let Err(e) = run.call_async(&mut store, &[], &mut results).await {
        // A component calling wasi:cli/exit.exit(N) surfaces as an
        // I32Exit downcast on the returned wasmtime::Error. Treat it as
        // the guest's declared exit code, not a runtime failure.
        if let Some(exit) = e.downcast_ref::<wasmtime_wasi::I32Exit>() {
            std::process::exit(exit.0);
        }
        return Err(anyhow::Error::from(e).context("calling `run`"));
    }

    match &results[..] {
        [] => {
            println!("run() -> ()");
            Ok(())
        }
        [Val::U32(code)] => {
            println!("run() -> u32 = {code}");
            std::process::exit(*code as i32);
        }
        [Val::S32(code)] => {
            println!("run() -> s32 = {code}");
            std::process::exit(*code);
        }
        other => {
            println!("run() -> {other:?}");
            Ok(())
        }
    }
}

fn build_wasi_ctx(cli: &Cli) -> Result<wasmtime_wasi::WasiCtx> {
    let mut b = wasmtime_wasi::WasiCtxBuilder::new();

    if cli.inherit_stdio {
        b.inherit_stdin().inherit_stdout().inherit_stderr();
    }
    if cli.inherit_env {
        b.inherit_env();
    }
    for kv in &cli.env {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--env expects KEY=VAL, got {kv:?}"))?;
        b.env(k, v);
    }
    for a in &cli.arg {
        b.arg(a);
    }
    for entry in &cli.preopen {
        let (host, guest) = entry
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--preopen expects HOST=GUEST, got {entry:?}"))?;
        b.preopened_dir(
            host,
            guest,
            wasmtime_wasi::DirPerms::all(),
            wasmtime_wasi::FilePerms::all(),
        )
        .map_err(anyhow::Error::from)
        .with_context(|| format!("preopening {host}"))?;
    }
    Ok(b.build())
}

fn grant_cap(name: &str, linker: &mut Linker<HostState>) -> Result<()> {
    fn id(s: &mut HostState) -> &mut HostState { s }
    match name {
        "wasi"          => caps::wasi(linker, id)?,
        "component"     => caps::component(linker, id)?,
        "cache"         => caps::cache(linker, id)?,
        "logging"       => caps::logging(linker, id)?,
        "compiler"      => caps::compiler(linker, id)?,
        "profiling"     => caps::profiling(linker, id)?,
        "debug"         => caps::debug(linker, id)?,
        "gc"            => caps::gc(linker, id)?,
        "threads"       => caps::threads(linker, id)?,
        "module-compile" => caps::module_compile(linker, id)?,
        "wasi-p2"       => caps::wasi_p2(linker)?,
        "wasi-p2-pure"  => caps::wasi_p2_pure(linker)?,
        "trap-unknown-imports" => {
            // Meta-cap: handled at instantiation time via
            // `Linker::define_unknown_imports_as_traps`. No linker
            // registration here — this is a marker consulted later.
        }
        _ => bail!("unknown cap {name:?}"),
    }
    Ok(())
}

/// True when the input on disk was WAT (parsed to bytes via
/// `wat::parse_bytes` earlier in main). Used by scaffolding
/// eligibility — a `.wat` source is a legitimate scaffold target too.
fn raw_was_wat(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("wat"))
        .unwrap_or(false)
}

/// Route target execution through tegmentum-daemon.
///
/// Reads the daemon socket path from `$TEGMENTUM_DAEMON_SOCKET` (falling
/// back to `$XDG_RUNTIME_DIR/tegmentum.sock` / `$TMPDIR/tegmentum-<uid>.
/// sock`) and the bearer token from `$TEGMENTUM_TOKEN`. Runs a minimal
/// tegmentum:runtime sequence:
///
///   runtime.new → component.from-bytes → instance.from-component →
///   invoke("run" then "_start" as fallback)
///
/// Returns the first VI32 result as the process exit code, matching
/// the surface every other backend already presents.
async fn run_via_daemon(bytes: &[u8]) -> anyhow::Result<i32> {
    let token = std::env::var("TEGMENTUM_TOKEN")
        .map_err(|_| anyhow::anyhow!(
            "TEGMENTUM_TOKEN not set — issue one with `tegmentum-daemon issue-token \
             --session <name>` and export it"
        ))?;
    let socket = match std::env::var("TEGMENTUM_DAEMON_SOCKET") {
        Ok(s) => PathBuf::from(s),
        Err(_) => default_daemon_socket(),
    };

    let client = tegmentum_client::Client::connect(&socket, &token)
        .await
        .with_context(|| format!("connect to daemon at {}", socket.display()))?;

    let rt = client
        .runtime_new(tegmentum_rpc_codec::ResourceLimits::default())
        .await
        .context("runtime.new")?;
    let comp = client
        .component_from_bytes(rt, bytes)
        .await
        .context("component.from-bytes")?;
    let inst = client
        .instance_from_component(rt, comp, &[])
        .await
        .context("instance.from-component")?;

    let results = match client.invoke_await(inst, "run", &[]).await {
        Ok(r) => r,
        Err(tegmentum_client::Error::Rpc(e))
            if e.kind == tegmentum_rpc_codec::ErrorKind::NotFound =>
        {
            // No `run`? Try WASI's `_start` — mirrors how adapter-wamr's
            // run.exec picks up either.
            client.invoke_await(inst, "_start", &[]).await
                .context("invoke _start after run not found")?
        }
        Err(e) => return Err(anyhow::anyhow!("invoke: {e}")),
    };

    let code = match results.first() {
        Some(tegmentum_rpc_codec::Value::VI32(n)) => *n,
        Some(tegmentum_rpc_codec::Value::VNull) | None => 0,
        Some(other) => {
            eprintln!("wasmtime-cli --backend rpc: run() -> {other:?} (defaulting to 0)");
            0
        }
    };
    Ok(code)
}

/// Same default-socket resolution as tegmentum-daemon: honor
/// `$XDG_RUNTIME_DIR/tegmentum.sock`, else `$TMPDIR/tegmentum-<uid>.
/// sock`. Kept inline instead of depending on tegmentum-daemon so the
/// CLI doesn't drag daemon-only deps (clap-subcommands, hmac, ...) in.
fn default_daemon_socket() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        return PathBuf::from(dir).join("tegmentum.sock");
    }
    let uid = unsafe {
        extern "C" {
            fn getuid() -> u32;
        }
        getuid()
    };
    std::env::temp_dir().join(format!("tegmentum-{uid}.sock"))
}

/// Locate the default adapter-wasmtime.wasm — the reference
/// control-plane. Precedence:
///   1. `WASMTIME_CLI_ADAPTER` env var.
///   2. Relative path from this crate's compile-time manifest dir —
///      `target/wasm32-unknown-unknown/release/adapter_wasmtime.wasm`.
/// Returns `None` if neither yields a file that exists.
fn default_adapter_path(backend: &str) -> Option<PathBuf> {
    if let Ok(p) = std::env::var("WASMTIME_CLI_ADAPTER") {
        let p = PathBuf::from(p);
        if p.exists() { return Some(p); }
    }
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .to_path_buf();
    let filename = match backend {
        "wasmtime" => "adapter_wasmtime.wasm",
        "wamr" => "adapter_wamr.wasm",
        // Unknown backend name — bail out; the caller falls back to
        // direct-.wasm mode. Erroring here would surprise operators
        // who typo the flag; falling back gives them the ambient
        // path plus a chance to fix.
        _ => return None,
    };
    let p = repo.join(format!("target/wasm32-unknown-unknown/release/{filename}"));
    if p.exists() { Some(p) } else { None }
}

/// Locate the default controller-allow-all.wasm — the permissive
/// admission controller used when no policy is specified.
fn default_controller_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("WASMTIME_CLI_CONTROLLER") {
        let p = PathBuf::from(p);
        if p.exists() { return Some(p); }
    }
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .to_path_buf();
    let p = repo.join("target/wasm32-unknown-unknown/release/controller_allow_all.wasm");
    if p.exists() { Some(p) } else { None }
}

/// Synthesize a minimal `deployment-manifest` for a bare-wasm target.
/// Returns `Ok(None)` when the required default components aren't
/// present — the caller falls back to direct-.wasm mode.
fn synthesize_bare_wasm_manifest(
    target_path: &std::path::Path,
    target_bytes: &[u8],
    backend: &str,
) -> Result<Option<DeploymentManifest>> {
    let Some(adapter_path) = default_adapter_path(backend) else {
        return Ok(None);
    };
    let Some(controller_path) = default_controller_path() else {
        return Ok(None);
    };

    let adapter_bytes = std::fs::read(&adapter_path).with_context(|| {
        format!("reading default adapter {}", adapter_path.display())
    })?;
    let controller_bytes = std::fs::read(&controller_path).with_context(|| {
        format!("reading default controller {}", controller_path.display())
    })?;

    let target_name = target_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("target");

    Ok(Some(DeploymentManifest {
        name: Some(format!("bare-wasm-auto:{target_name}")),
        control_plane: ComponentRef {
            digest: blake3_of(&adapter_bytes),
            name: Some(format!("adapter-{backend}")),
            satisfies: Some(format!(
                "tegmentum:runtime/control (default, backend={backend})"
            )),
            path: Some(adapter_path),
        },
        controller: ComponentRef {
            digest: blake3_of(&controller_bytes),
            name: Some("controller-allow-all".into()),
            satisfies: Some("tegmentum:admission/control (permissive default)".into()),
            path: Some(controller_path),
        },
        target: ComponentRef {
            digest: blake3_of(target_bytes),
            name: Some(target_name.into()),
            satisfies: None,
            path: Some(target_path.to_path_buf()),
        },
        schema_version: None,
        components: vec![],
        composition: vec![],
        workloads: vec![],
        caps_granted: vec![],
        preopens: vec![],
        required_features: vec![],
        metadata: vec![("source".into(), "bare-wasm-auto".into())],
        manifest_digest: None,
    }))
}

fn is_wasm_binary(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\0asm")
}

fn list_exports(component: &Component) {
    let ty = component.component_type();
    let engine = component.engine();
    println!("component exports:");
    let mut any = false;
    for (name, _item) in ty.exports(engine) {
        println!("  - {name}");
        any = true;
    }
    if !any {
        println!("  (none)");
    }
}

/// Build the `BootstrapCtx` from `--artifact NAME=PATH` (+ optional
/// `--artifact-role NAME=ROLE`) flags. Each artifact is read from disk;
/// bytes are cached in-memory for `bootstrap.get-artifact` calls.
fn build_bootstrap_ctx(cli: &Cli) -> Result<BootstrapCtx> {
    let mut ctx = BootstrapCtx::default();
    ctx.args = cli.arg.clone();

    // First pass: role tags.
    let mut roles = std::collections::HashMap::<String, String>::new();
    for entry in &cli.artifact_role {
        let (name, role) = entry.split_once('=').ok_or_else(|| {
            anyhow::anyhow!("--artifact-role expects NAME=ROLE, got {entry:?}")
        })?;
        roles.insert(name.to_string(), role.to_string());
    }

    // Second pass: artifact bytes.
    for entry in &cli.artifact {
        let (name, path) = entry.split_once('=').ok_or_else(|| {
            anyhow::anyhow!("--artifact expects NAME=PATH, got {entry:?}")
        })?;
        let bytes = std::fs::read(path)
            .with_context(|| format!("reading artifact {name} from {path}"))?;
        let role = roles.remove(name).unwrap_or_default();
        ctx.artifacts.insert(name.to_string(), BootstrapArtifact {
            role,
            digest: String::new(),  // CLI doesn't compute; embedder-provided in real deployments
            bytes,
        });
    }
    Ok(ctx)
}

/// Build the `CapsCtx` reflecting what the CLI committed to
/// registering on the linker. Under `--full-trust` every known cap
/// plus `wasi-p2` is granted; otherwise the explicit `--cap` set.
fn build_caps_ctx(cli: &Cli) -> CapsCtx {
    let mut ctx = CapsCtx::default();
    if cli.full_trust {
        for c in KNOWN_CAPS { ctx.granted.insert((*c).into()); }
        ctx.granted.insert("wasi-p2".into());
    } else {
        for c in &cli.cap { ctx.granted.insert(c.clone()); }
    }
    ctx
}

/// Actor-mode dispatch: instantiate the guest as a `control-plane-actor`,
/// call `lifecycle.init`, deliver each `--message` via `lifecycle.handle`
/// (printing the response), optionally call every `inspect.*` endpoint,
/// then `lifecycle.shutdown`. Guest that doesn't export lifecycle fails
/// at ControlPlaneActor::instantiate_async with a clear error.
async fn run_actor(
    _engine: Engine,
    mut store: Store<HostState>,
    linker: Linker<HostState>,
    component: Component,
    cli: &Cli,
) -> Result<()> {
    use wasmtime_wit_impl::actor::ControlPlaneActor;

    let bindings = ControlPlaneActor::instantiate_async(&mut store, &component, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating as control-plane-actor (guest must export host:control-plane/lifecycle)")?;

    let lifecycle = bindings.host_control_plane_lifecycle();

    // 1. init
    if let Err(e) = lifecycle.call_init(&mut store).await? {
        bail!("lifecycle.init returned: {e}");
    }

    // 2. optional per-message dispatch
    for msg in &cli.message {
        let response = lifecycle.call_handle(&mut store, msg.as_bytes()).await?;
        match response {
            Ok(bytes) => match std::str::from_utf8(&bytes) {
                Ok(s) => println!("handle({msg:?}) -> {s}"),
                Err(_) => println!("handle({msg:?}) -> <{} bytes non-utf8>", bytes.len()),
            },
            Err(e) => println!("handle({msg:?}) -> err: {e}"),
        }
    }

    // 3. optional inspect
    if cli.inspect {
        let inspect = bindings.host_control_plane_inspect();
        let name = inspect.call_name(&mut store).await?;
        let uptime = inspect.call_uptime_secs(&mut store).await?;
        let count = inspect.call_guest_count(&mut store).await?;
        let guests = inspect.call_list_guests(&mut store).await?;
        let metrics = inspect.call_metrics(&mut store).await?;
        println!("inspect.name      = {name:?}");
        println!("inspect.uptime    = {uptime}s");
        println!("inspect.guests    = {count} live");
        for g in &guests {
            println!("  {:?} {:?} state={:?} uptime={}s", g.id, g.name, g.state, g.uptime_secs);
        }
        println!("inspect.metrics   = {metrics}");
    }

    // 4. shutdown
    lifecycle.call_shutdown(&mut store).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Manifest mode — auto-detected when the input file is JSON.
// ---------------------------------------------------------------------------

/// Cheap sniff: does the input look like a JSON manifest? First non-
/// whitespace byte is `{`.
fn is_json_manifest(bytes: &[u8]) -> bool {
    bytes.iter().find(|b| !b.is_ascii_whitespace()).copied() == Some(b'{')
}

