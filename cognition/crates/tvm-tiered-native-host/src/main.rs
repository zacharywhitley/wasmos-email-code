//! `tvm-tiered-native-host` — wasmtime binary that runs the
//! `tvm-tiered-smoke-guest` wasm component against a native
//! `host:tvm-runtime@0.1.0` satisfier + a Tiered VM (tvm-wasm)
//! `SharedTvmHost`.
//!
//! # What it does
//!
//! 1. Parses CLI args: composed wasm path (`--component`) + a bytes
//!    file (`--bytes-file`).
//!
//! 2. `std::fs::read`s the bytes file, allocates a `BlobArena` region
//!    on a fresh `SharedTvmHost`, writes the file bytes into it, and
//!    packs the resulting `tvm-core::Handle` into a u64 to feed the
//!    guest.
//!
//! 3. Sets up a wasmtime 48 Engine + Linker parametrised over a
//!    `HostState { table, ctx }` — the resource table sessions live
//!    in, and a `WasiCtx` populated with argv[0..2] = ["guest",
//!    "<packed-handle-decimal>", "<len-decimal>"].
//!
//! 4. Wires WASI via `wasmtime_wasi::p2::add_to_linker_sync` and the
//!    tvm-runtime primitive via the ADR-0029 escape-hatch bridge:
//!    `wasmos_runtime_select::sync_bridge_resource::
//!    install_host_call` installs `HostTvmRuntime::new().
//!    with_tiered_vm(shared)` onto the linker under
//!    `INTERFACE_NAME`. The abstraction handler owns the tvm-wasm
//!    `SharedTvmHost` and satisfies `session::load-by-handle` /
//!    `session::load-by-handles` by reading region bytes + spool-
//!    loading through `inflect_tvm_kernel::HostSession::load` —
//!    byte-for-byte equivalent to the retired wasmtime
//!    `add_tvm_runtime_to_linker_with_tiered_vm` path.
//!
//! 5. Instantiates the guest as a `wasi:cli/command` and calls
//!    `wasi:cli/run.run()`. The guest reads argv, unpacks the handle,
//!    calls `host:tvm-runtime/runtime.session::load-by-handle(handle,
//!    len)`, and prints one line to stdout summarising the result.
//!
//! # Naming discipline — two TVMs on one line
//!
//! `SharedTvmHost` / `TvmBytesHost` / `TvmManagerHost` are Tiered VM
//! (`~/git/tvm-wasm/`, the memory substrate). `host:tvm-runtime`
//! (invoked transitively by the guest) is Apache TVM's Layer-1
//! interface. See MEMORY note `two_tvms_disambiguation` +
//! `docs/tvm-tiered-vm-integration-plan.md` "Naming — read this
//! first".

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Parser;
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::p2::add_to_linker_sync;
use wasmtime_wasi::p2::bindings::sync::Command;
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use tvm_core::Handle as TvmCoreHandle;
use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
use tvm_wasmtime::bindings::tvm::memory::manager::Host as TvmManagerHost;
use tvm_wasmtime::bindings::tvm::memory::types::RegionKind as WitRegionKind;
use tvm_wasmtime::SharedTvmHost;

use wasmos_host_primitives::tvm::{HostTvmRuntime, INTERFACE_NAME};

/// CLI shape — kept minimal on purpose (this binary is a
/// demonstrator, not the production ingest path).
#[derive(Parser, Debug)]
#[command(
    name = "tvm-tiered-native-host",
    about = "Wasmtime host that instantiates the tvm-tiered-smoke-guest wasm component + drives session::load-by-handle via the ADR-0029 abstraction handler installed through the v48 escape-hatch bridge."
)]
struct Args {
    /// Path to the composed guest wasm (`target/wasm32-wasip1/release/tvm_tiered_smoke_guest.wasm`
    /// after `cargo component build --release -p tvm-tiered-smoke-guest`).
    #[arg(long)]
    component: PathBuf,

    /// Path to a byte stream to load into the tvm-wasm region + hand to
    /// the guest. A real Relax-VM `.so` succeeds all the way through;
    /// any other byte stream fails predictably at the last-mile
    /// `HostSession::load`.
    #[arg(long)]
    bytes_file: PathBuf,
}

/// Host state for the wasmtime store. Post-Arc-B this is just
/// `WasiCtx` + `ResourceTable` — the abstraction handler owns its
/// own state (side-table of allocated sessions + the SharedTvmHost
/// clone) inside its `Arc<SyncHostCall>` and doesn't need anything
/// on the store side.
struct HostState {
    table: ResourceTable,
    ctx: WasiCtx,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.ctx,
            table: &mut self.table,
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tvm-tiered-native-host: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<()> {
    let args = Args::parse();

    if !args.component.exists() {
        anyhow::bail!("guest wasm not found: {}", args.component.display());
    }
    if !args.bytes_file.exists() {
        anyhow::bail!("bytes file not found: {}", args.bytes_file.display());
    }

    // ── Step 1: read bytes + allocate region ─────────────────────────
    let bytes = std::fs::read(&args.bytes_file)
        .with_context(|| format!("reading bytes file {}", args.bytes_file.display()))?;
    let len_u32: u32 = u32::try_from(bytes.len()).with_context(|| {
        format!(
            "bytes file {} is {} bytes — > u32::MAX; multi-region composition (load-by-handles) needed",
            args.bytes_file.display(),
            bytes.len()
        )
    })?;
    eprintln!(
        "[native-host] read {} bytes from {}",
        len_u32,
        args.bytes_file.display()
    );

    let tiered_vm_host = SharedTvmHost::new();
    let mut host = tiered_vm_host.clone();
    let region_id = TvmManagerHost::create_region(&mut host, WitRegionKind::BlobArena, len_u32)
        .map_err(|e| anyhow::anyhow!("SharedTvmHost::create_region: {e:?}"))?;
    let wit_handle = TvmManagerHost::alloc(&mut host, region_id, len_u32)
        .map_err(|e| anyhow::anyhow!("SharedTvmHost::alloc: {e:?}"))?;
    TvmBytesHost::write(&mut host, wit_handle, bytes)
        .map_err(|e| anyhow::anyhow!("TvmBytesHost::write: {e:?}"))?;
    let core_handle = TvmCoreHandle {
        region_id: wit_handle.region_id,
        generation: wit_handle.generation,
        offset: wit_handle.offset,
    };
    let packed = core_handle.pack();
    eprintln!(
        "[native-host] allocated region {region_id}, packed handle=0x{packed:016x}, len={len_u32}"
    );

    // ── Step 2: wasmtime engine + linker + component ─────────────────
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config)
        .map_err(anyhow::Error::from)
        .context("Engine::new")?;
    let component = Component::from_file(&engine, &args.component)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component from {}", args.component.display()))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    add_to_linker_sync(&mut linker)
        .map_err(anyhow::Error::from)
        .context("wasmtime-wasi p2 add_to_linker_sync")?;

    // ── Step 2b: install the abstraction handler via the escape-hatch ─
    // Bridges HostTvmRuntime (a wasmos_runtime_api::SyncHostCall)
    // onto the raw wasmtime linker. Handler holds an Arc-shared
    // SharedTvmHost clone; the linker's per-method closures dispatch
    // through `handler.call(...)` on every host-call invocation.
    // Installed AFTER Component::from_file (the bridge walks
    // component imports to know which resource/method surface to
    // register) and BEFORE Command::instantiate.
    let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
        Arc::new(HostTvmRuntime::new().with_tiered_vm(tiered_vm_host.clone()));
    wasmos_runtime_select::sync_bridge_resource::install_host_call::<HostState>(
        &engine,
        &mut linker,
        &component,
        INTERFACE_NAME,
        handler,
    )
    .map_err(anyhow::Error::from)
    .context("sync_bridge_resource::install_host_call for host:tvm-runtime/runtime@0.1.0")?;

    // ── Step 3: build the WasiCtx with argv = [prog, handle_str, len_str]
    let handle_str = packed.to_string();
    let len_str = u64::from(len_u32).to_string();
    let mut wasi_builder = WasiCtxBuilder::new();
    wasi_builder
        .inherit_stdout()
        .inherit_stderr()
        .args(&["tvm-tiered-smoke-guest", &handle_str, &len_str]);

    // ── Step 4: instantiate + call wasi:cli/run.run() ────────────────
    let mut store = Store::new(
        &engine,
        HostState {
            table: ResourceTable::new(),
            ctx: wasi_builder.build(),
        },
    );

    let command = Command::instantiate(&mut store, &component, &linker)
        .map_err(anyhow::Error::from)
        .context("Command::instantiate — is the guest exporting wasi:cli/run@0.2.3?")?;

    eprintln!("[native-host] calling wasi:cli/run.run() on the guest");
    let guest_result = command
        .wasi_cli_run()
        .call_run(&mut store)
        .map_err(anyhow::Error::from)
        .context("wasi:cli/run.run() call")?;

    match guest_result {
        Ok(()) => {
            eprintln!("[native-host] guest wasi:cli/run.run() returned Ok(()) — see stdout above for the SMOKE line");
            Ok(())
        }
        Err(()) => {
            eprintln!(
                "[native-host] guest wasi:cli/run.run() returned Err(()) — see stdout above for the SMOKE ERR line"
            );
            anyhow::bail!("guest reported failure");
        }
    }
}
