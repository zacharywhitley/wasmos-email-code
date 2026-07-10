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

mod admission;
mod manifest;

use anyhow::{Context, Result, bail};
use clap::Parser;
use std::path::PathBuf;
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};
use wasmtime_wit_impl::{
    BootstrapArtifact, BootstrapCtx, CapsCtx, HostState,
    add_all_to_linker, add_to_linker, caps,
};

/// Individual capability names accepted by `--cap`.
///
/// Kept as a plain enum-like set of &'static str so users see a stable list
/// and clap can flag typos.
const KNOWN_CAPS: &[&str] = &[
    "wasi", "component", "cache", "logging", "compiler", "profiling",
    "debug", "gc", "threads", "wasi-p2", "wasi-p2-pure",
    "module-compile",
    // Meta-cap: at instantiation, any component import not satisfied by
    // an earlier `--cap` grant is bound to a runtime trap instead of
    // failing link. Needed when running composed artifacts that pull in
    // host-side interfaces (e.g. `compose:host/{runner,invoker,runtime-
    // info}`) which the CLI doesn't natively provide but the guest's
    // hot path also doesn't touch.
    "trap-unknown-imports",
];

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
        return run_manifest(&cli, &cli.component).await;
    }

    let bytes = if is_wasm_binary(&raw) {
        raw
    } else {
        wat::parse_bytes(&raw)
            .with_context(|| format!("parsing {} as WAT", cli.component.display()))?
            .into_owned()
    };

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
    build_wasi_ctx_with_extra_preopens(cli, &[])
}

/// Same as `build_wasi_ctx`, plus preopens sourced from a manifest.
/// Manifest preopens are ADDED to whatever `--preopen` already
/// established; there is no override. The runner creates the host
/// directory if it doesn't exist (best-effort — a permission error
/// surfaces at preopened_dir).
fn build_wasi_ctx_with_extra_preopens(
    cli: &Cli,
    manifest_preopens: &[manifest::Preopen],
) -> Result<wasmtime_wasi::WasiCtx> {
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
    for p in manifest_preopens {
        // Ensure the host directory exists — a composer expecting
        // /blobs to be a directory shouldn't fail because the
        // operator forgot to mkdir.
        std::fs::create_dir_all(&p.host_path).with_context(|| {
            format!(
                "creating manifest preopen host dir {}",
                p.host_path.display()
            )
        })?;
        b.preopened_dir(
            &p.host_path,
            &p.guest_path,
            wasmtime_wasi::DirPerms::all(),
            wasmtime_wasi::FilePerms::all(),
        )
        .map_err(anyhow::Error::from)
        .with_context(|| {
            format!(
                "manifest preopen {} -> {}",
                p.host_path.display(),
                p.guest_path
            )
        })?;
    }

    Ok(b.build())
}

/// Trap every non-wasi import of `component` — i.e., install runtime
/// traps for anything the linker doesn't already handle EXCEPT the
/// `wasi:*` namespace. wasi:* is deliberately left untouched so the
/// component linker's semver-compat fallback kicks in at
/// instantiation (which needs the more recent registered version to
/// satisfy an older import name).
///
/// wasmtime's built-in `define_unknown_imports_as_traps` installs
/// exact-name stubs that WIN over the semver fallback, which is why
/// we can't just call it here.
fn stub_non_wasi_imports_as_traps<T>(
    linker: &mut Linker<T>,
    component: &Component,
) -> Result<()> {
    let engine = component.engine().clone();
    let ty = component.component_type();
    for (name, extern_) in ty.imports(&engine) {
        // Skip namespaces the linker already handles:
        // - `wasi:*` — wasmtime-wasi (semver-compat lookup at
        //   instantiation).
        // - `host:*` — wasmtime-wit-impl (bootstrap, caps, wasmtime,
        //   control-plane).
        if name.starts_with("wasi:") || name.starts_with("host:") {
            continue;
        }
        stub_non_wasi_extern(linker, name, &extern_.ty, &engine)?;
    }
    Ok(())
}

fn stub_non_wasi_extern<T>(
    linker: &mut Linker<T>,
    name: &str,
    ty: &wasmtime::component::types::ComponentItem,
    engine: &Engine,
) -> Result<()> {
    use wasmtime::component::types::ComponentItem;

    match ty {
        ComponentItem::ComponentInstance(inst) => {
            let mut inst_linker = linker.instance(name)?;
            let parent = name.to_string();
            for (export_name, export) in inst.exports(engine) {
                stub_instance_export(&mut inst_linker, &parent, export_name, &export.ty)?;
            }
        }
        ComponentItem::ComponentFunc(_) => {
            let n = name.to_string();
            linker.root().func_new(name, move |_, _, _, _| {
                Err(wasmtime::Error::msg(format!(
                    "unknown import: `{n}` has not been defined"
                )))
            })?;
        }
        // Types have no runtime funcs; modules are exotic and unused
        // in the compose:host case. Skip.
        _ => {}
    }
    Ok(())
}

fn stub_instance_export<T>(
    linker: &mut wasmtime::component::LinkerInstance<T>,
    parent: &str,
    export_name: &str,
    ty: &wasmtime::component::types::ComponentItem,
) -> Result<()> {
    use wasmtime::component::types::ComponentItem;
    match ty {
        ComponentItem::ComponentFunc(_) => {
            let full = format!("{parent}#{export_name}");
            linker.func_new(export_name, move |_, _, _, _| {
                Err(wasmtime::Error::msg(format!(
                    "unknown import: `{full}` has not been defined"
                )))
            })?;
        }
        ComponentItem::Resource(_) => {
            let ty = wasmtime::component::ResourceType::host::<()>();
            linker.resource(export_name, ty, |_, _| Ok(()))?;
        }
        _ => {}
    }
    Ok(())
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

/// Execute a deployment manifest end-to-end.
///
/// Implements the executor obligations from
/// `wit/deps/tegmentum-manifest/runner.wit`:
///
/// 1. Verify component digests.
/// 2. Run composition steps in order (shell to `wac plug`).
/// 3. Consult admission per workload (deferred in MVP — TODO).
/// 4. Compute final caps via four-way intersection.
/// 5. Instantiate + invoke entry, return its exit code.
///
/// CLI flags on the outer `Cli` struct (--cap, --artifact, --actor,
/// etc.) are honored ALONGSIDE manifest fields — the CLI flags get
/// intersected too. Explicit CLI grants can't widen; they can only
/// re-affirm what the manifest already declared.
async fn run_manifest(cli: &Cli, manifest_path: &std::path::Path) -> Result<()> {
    use manifest::DeploymentManifest;

    let man = DeploymentManifest::from_json_file(manifest_path)
        .with_context(|| format!("loading manifest {}", manifest_path.display()))?;

    println!("manifest: {} ({})", man.name, man.entry.digest);

    // 1. Verify all declared component digests.
    DeploymentManifest::verify_digest(&man.entry)
        .with_context(|| format!("verifying entry digest"))?;
    for w in &man.workloads {
        // Reuse ComponentRef-shaped digest check by wrapping the workload path.
        let as_component = manifest::ComponentRef {
            digest: w.digest.clone(),
            name: Some(w.artifact_name.clone()),
            satisfies: None,
            path: w.path.clone(),
        };
        DeploymentManifest::verify_digest(&as_component)
            .with_context(|| format!("verifying workload {}", w.artifact_name))?;
    }
    if let Some(ac) = &man.admission_controller {
        DeploymentManifest::verify_digest(ac)
            .with_context(|| "verifying admission-controller digest")?;
    }

    // 2. Composition steps.
    //    Build a digest -> path map from entry + admission-controller
    //    + workloads + declared components. Iterate composition steps,
    //    invoke `wac plug` per plug-step, materialize intermediate
    //    outputs to /tmp, verify against declared output-digest.
    let composed_entry_path = if !man.composition.is_empty() {
        execute_composition(&man)?
    } else {
        man.entry.path.clone().ok_or_else(|| {
            anyhow::anyhow!("entry has no path and no composition steps to produce one")
        })?
    };

    // 3. Admission per workload.
    //
    // For every workload-ref, if manifest.admission-controller is
    // set, call it via `tegmentum:admission/control.admit` and act
    // on the decision:
    //   Allow(caps) → publish the workload; log the (already
    //                 intersect-with-requested) cap grant.
    //   Deny(reason) → log the deny reason VERBOSELY (executor
    //                  obligation #4), block the workload, abort
    //                  the manifest with a terse error to the caller.
    //
    // The admission controller runs in its own throwaway store —
    // separate from the entry component's state. See
    // `admission::consult` docs for TOCTOU + trust-model notes.
    let mut admission_decisions: Vec<(String, Vec<manifest::Capability>)> = Vec::new();
    if let Some(ac_ref) = &man.admission_controller {
        manifest::DeploymentManifest::verify_digest(ac_ref)
            .context("verifying admission-controller digest")?;
        let ac_path = ac_ref.path.as_ref().ok_or_else(|| {
            anyhow::anyhow!("admission-controller has no path resolved")
        })?;
        for w in &man.workloads {
            let outcome = admission::consult(
                ac_path,
                &w.digest,
                &w.requested_caps,
                &man.metadata,
            )
            .await
            .with_context(|| {
                format!("consulting admission for workload {:?}", w.artifact_name)
            })?;
            match outcome {
                admission::AdmissionOutcome::Allow { caps } => {
                    eprintln!(
                        "manifest: admission ALLOW {} — granted caps: {}",
                        w.artifact_name,
                        caps.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(","),
                    );
                    admission_decisions.push((w.artifact_name.clone(), caps));
                }
                admission::AdmissionOutcome::Deny { reason } => {
                    // Log verbosely; return terse. Executor obligation #4.
                    eprintln!(
                        "manifest: admission DENY {} — reason: {reason}",
                        w.artifact_name,
                    );
                    bail!(
                        "workload {:?} denied by admission controller",
                        w.artifact_name
                    );
                }
            }
        }
    } else {
        // No admission controller — every workload's requested caps
        // pass through, subject to the four-way intersection below.
        for w in &man.workloads {
            admission_decisions.push((w.artifact_name.clone(), w.requested_caps.clone()));
        }
    }
    // admission_decisions is currently informational — per-workload
    // cap enforcement is a follow-up (would require bootstrap to key
    // caps by workload artifact name). What's landed today:
    //   - block-on-deny is real
    //   - executor obligations #1 (subset) + #4 (deny logging) are
    //     enforced in admission::consult / here
    //   - #2 (outer bound) still comes from the manifest.caps-granted
    //     ∩ CLI --cap intersection below
    let _ = admission_decisions;

    // 4. Compute final caps. MVP intersection:
    //    manifest.caps-granted ∩ CLI --cap (if any).
    let manifest_cap_names: Vec<String> = man.caps_granted.iter().map(|c| c.name.clone()).collect();
    let effective_caps: Vec<String> = if cli.cap.is_empty() {
        manifest_cap_names.clone()
    } else {
        // Intersect
        manifest_cap_names
            .iter()
            .filter(|c| cli.cap.iter().any(|cc| cc == *c))
            .cloned()
            .collect()
    };
    for c in &effective_caps {
        if !KNOWN_CAPS.contains(&c.as_str()) {
            bail!("manifest cap {c:?} not in known set: {}", KNOWN_CAPS.join(", "));
        }
    }

    // Read entry component bytes.
    // Entry component path: either the manifest.entry.path (no
    // composition steps) or the last composition step's output.
    let bytes = std::fs::read(&composed_entry_path).with_context(|| {
        format!("reading entry component {}", composed_entry_path.display())
    })?;

    // Build outer engine.
    let mut config = wasmtime::Config::new();
    if cli.fuel.is_some() {
        config.consume_fuel(true);
    }
    let engine = Engine::new(&config)?;
    let mut linker: Linker<HostState> = Linker::new(&engine);

    // 5. Register linker caps.
    if cli.full_trust {
        add_all_to_linker(&mut linker, |s| s)?;
        caps::wasi_p2(&mut linker)?;
    } else {
        add_to_linker(&mut linker, |s| s)?;
        for c in &effective_caps {
            grant_cap(c, &mut linker)?;
        }
    }

    let component = Component::from_binary(&engine, &bytes)
        .map_err(anyhow::Error::from)
        .context("compiling entry component")?;

    // 5b. If `trap-unknown-imports` was granted, bind unresolved
    // NON-{wasi,host} imports to runtime traps. Two namespaces are
    // deliberately skipped:
    //
    // - `wasi:*` — wasmtime-wasi provides these via a
    //   semver-compatible linker lookup at instantiation. An
    //   exact-name trap installed here would win over that
    //   fallback and fire on the older version an older component
    //   imports (e.g. `wasi:cli@0.2.9`).
    //
    // - `host:*` — wasmtime-wit-impl already registers bootstrap,
    //   caps, wasmtime, and control-plane surfaces via
    //   `add_to_linker` / `add_all_to_linker`. Trap-stubbing them
    //   here would double-register and hit "map entry defined
    //   twice" at build time.
    //
    // Everything else — `compose:host/*`, `sys:compose/types`,
    // `tegmentum:runtime/*` when no runtime impl is present — gets
    // stubbed. The guest's hot path (the exports we actually call)
    // must not touch stubbed imports.
    if effective_caps.iter().any(|c| c == "trap-unknown-imports") {
        stub_non_wasi_imports_as_traps(&mut linker, &component)
            .context("binding unknown non-{wasi,host} imports as traps")?;
    }

    // 6. Populate HostState. Manifest preopens are ADDED on top of
    // any `--preopen` the operator passed on the CLI.
    let wasi_ctx = build_wasi_ctx_with_extra_preopens(cli, &man.preopens)?;
    let mut bootstrap_ctx = BootstrapCtx::default();
    bootstrap_ctx.args = cli.arg.clone();
    for w in &man.workloads {
        let path = w.path.as_ref().ok_or_else(|| {
            anyhow::anyhow!("workload {:?} has no path resolved", w.artifact_name)
        })?;
        let wl_bytes = std::fs::read(path)
            .with_context(|| format!("reading workload {}", path.display()))?;
        bootstrap_ctx.artifacts.insert(
            w.artifact_name.clone(),
            BootstrapArtifact {
                role: "workload".into(),
                digest: w.digest.clone(),
                bytes: wl_bytes,
            },
        );
    }
    let mut caps_ctx = CapsCtx::default();
    for c in &effective_caps {
        caps_ctx.granted.insert(c.clone());
    }
    let host_state = HostState::with_wasi(wasi_ctx)
        .with_bootstrap(bootstrap_ctx)
        .with_caps(caps_ctx);
    let mut store = Store::new(&engine, host_state);
    if let Some(fuel) = cli.fuel {
        store.set_fuel(fuel).map_err(anyhow::Error::from).context("set_fuel")?;
    }
    if let Some(cap) = cli.memory_max {
        store.data_mut().outer_limits = wasmtime::StoreLimitsBuilder::new()
            .memory_size(cap)
            .build();
        store.limiter(|s: &mut HostState| &mut s.outer_limits);
    }

    // Instantiate + run wasi:cli/run entry (or bare `run`).
    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating entry component")?;

    let run = instance
        .get_func(&mut store, "run")
        .ok_or_else(|| anyhow::anyhow!("entry component has no `run` export"))?;
    let ty = run.ty(&store);
    let mut results = vec![Val::Bool(false); ty.results().len()];
    if let Err(e) = run.call_async(&mut store, &[], &mut results).await {
        if let Some(exit) = e.downcast_ref::<wasmtime_wasi::I32Exit>() {
            std::process::exit(exit.0);
        }
        return Err(anyhow::Error::from(e).context("calling entry `run`"));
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

/// Execute composition steps in a manifest.
///
/// Builds a digest→path table from entry + admission-controller +
/// workloads + declared components. For each plug-step:
///  1. Look up plug-digest and socket-digest in the table.
///  2. Materialize a temp path for the output.
///  3. Shell to `wac plug --plug <plug> <socket> -o <out>`.
///  4. Verify the output's blake3 against declared `output-digest`.
///  5. Register the output in the table so later steps can reference it.
fn execute_composition(man: &manifest::DeploymentManifest) -> Result<PathBuf> {
    use std::collections::HashMap;
    use std::process::Command as SysCommand;

    let mut paths: HashMap<String, PathBuf> = HashMap::new();
    let mut record = |c: &manifest::ComponentRef| {
        if let Some(p) = &c.path {
            paths.insert(c.digest.clone(), p.clone());
        }
    };
    record(&man.entry);
    if let Some(ac) = &man.admission_controller {
        record(ac);
    }
    for c in &man.components {
        record(c);
    }
    for w in &man.workloads {
        if let Some(p) = &w.path {
            paths.insert(w.digest.clone(), p.clone());
        }
    }

    let tmp_root = std::env::temp_dir().join(format!(
        "wasmtime-cli-compose-{}-{}",
        sanitize(&man.name),
        std::process::id()
    ));
    std::fs::create_dir_all(&tmp_root).with_context(|| {
        format!("creating composition scratch dir {}", tmp_root.display())
    })?;

    let mut last_output: Option<PathBuf> = None;
    for (idx, step) in man.composition.iter().enumerate() {
        match step {
            manifest::CompositionStep::Plug(plug) => {
                let plug_path = paths.get(&plug.plug_digest).ok_or_else(|| {
                    anyhow::anyhow!(
                        "composition step {idx}: plug digest {:?} not in components table",
                        plug.plug_digest
                    )
                })?;
                let socket_path = paths.get(&plug.socket_digest).ok_or_else(|| {
                    anyhow::anyhow!(
                        "composition step {idx}: socket digest {:?} not in components table",
                        plug.socket_digest
                    )
                })?;
                let out_path = tmp_root.join(format!("step-{idx}.wasm"));

                eprintln!(
                    "manifest compose {idx}: {} + {} -> {}",
                    plug_path.display(),
                    socket_path.display(),
                    out_path.display()
                );
                let status = SysCommand::new("wac")
                    .arg("plug")
                    .arg("--plug")
                    .arg(plug_path)
                    .arg(socket_path)
                    .arg("-o")
                    .arg(&out_path)
                    .status()
                    .with_context(|| "invoking `wac plug` — is it on $PATH?")?;
                if !status.success() {
                    bail!("wac plug (step {idx}) failed: {status}");
                }

                let out_bytes = std::fs::read(&out_path)
                    .with_context(|| format!("reading composition output {}", out_path.display()))?;
                let observed = manifest::blake3_of(&out_bytes);
                if observed != plug.output_digest {
                    bail!(
                        "composition step {idx} digest mismatch: manifest declares {}, wac plug output hashes to {}",
                        plug.output_digest,
                        observed
                    );
                }
                paths.insert(plug.output_digest.clone(), out_path.clone());
                last_output = Some(out_path);
            }
        }
    }

    if let Some(p) = paths.get(&man.entry.digest) {
        Ok(p.clone())
    } else if let Some(p) = last_output {
        Ok(p)
    } else {
        man.entry
            .path
            .clone()
            .ok_or_else(|| anyhow::anyhow!("no composition output and no entry path"))
    }
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}
