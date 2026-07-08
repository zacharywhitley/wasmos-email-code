//! Native runner for guest components that import `host:wasmtime`.
//!
//! Loads a component (binary or WAT), wires the phase-1/2 host bindings onto
//! a component `Linker`, instantiates the component, and invokes its `run`
//! export. Component's `run` may be either `run: func() -> u32` (returns an
//! exit code) or `run: func()` (unit).

use anyhow::{Context, Result, bail};
use clap::Parser;
use std::path::PathBuf;
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};
use wasmtime_wit_impl::{HostState, add_all_to_linker};

#[derive(Parser)]
#[command(
    name = "wasmtime-cli",
    about = "Run a WASM component against the host:wasmtime WIT surface"
)]
struct Cli {
    /// Path to a `.wasm` component binary or a `.wat` component text file.
    component: PathBuf,

    /// List the component's exports instead of running it.
    #[arg(long)]
    list_exports: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let bytes = std::fs::read(&cli.component)
        .with_context(|| format!("reading {}", cli.component.display()))?;

    // Accept both raw component binaries and WAT-of-component text.
    let bytes = if is_wasm_binary(&bytes) {
        bytes
    } else {
        wat::parse_bytes(&bytes)
            .with_context(|| format!("parsing {} as WAT", cli.component.display()))?
            .into_owned()
    };

    let engine = Engine::default();
    let mut linker: Linker<HostState> = Linker::new(&engine);
    // Full trust: the CLI hands the component every host:wasmtime interface.
    // Capability-sensitive embedders should skip this and compose via
    // wasmtime_wit_impl::{add_to_linker, caps} instead.
    add_all_to_linker(&mut linker, |s| s)?;

    let component = Component::from_binary(&engine, &bytes)
        .map_err(anyhow::Error::from)
        .context("compiling component")?;

    let mut store = Store::new(&engine, HostState::new());
    let instance = linker
        .instantiate(&mut store, &component)
        .map_err(anyhow::Error::from)
        .context("instantiating component")?;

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
    run.call(&mut store, &[], &mut results)
        .map_err(anyhow::Error::from)
        .context("calling `run`")?;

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
