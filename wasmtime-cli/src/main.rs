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
use wasmtime_wit_impl::{HostState, add_all_to_linker, add_to_linker, caps};

/// Individual capability names accepted by `--cap`.
///
/// Kept as a plain enum-like set of &'static str so users see a stable list
/// and clap can flag typos.
const KNOWN_CAPS: &[&str] = &[
    "wasi", "component", "cache", "logging", "compiler", "profiling",
    "debug", "gc", "threads", "wasi-p2", "wasi-p2-pure",
    "module-compile",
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
}

/// Async runtime: guest components run under `func.call_async` /
/// `linker.instantiate_async` so a long-running or explicitly-yielding
/// wasm module can suspend and resume without blocking the whole CLI.
/// Our HostState methods themselves are still sync (they don't await
/// anything internally), but the *wasm-side* async story works — a guest
/// that yields via task.return / stream reads / cooperative yields gets
/// re-driven by the tokio runtime.
#[tokio::main(flavor = "current_thread")]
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

    let bytes = std::fs::read(&cli.component)
        .with_context(|| format!("reading {}", cli.component.display()))?;

    let bytes = if is_wasm_binary(&bytes) {
        bytes
    } else {
        wat::parse_bytes(&bytes)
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
    let mut store = Store::new(&engine, HostState::with_wasi(wasi_ctx));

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

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating component (missing capability grant?)")?;

    if cli.list_exports {
        list_exports(&component);
        return Ok(());
    }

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
