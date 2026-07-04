// M0 embedded host: loads the guest-probe component, provides the `host-api`
// import + WASI p2, calls the exported `ping`, and confirms the host import
// fired. This proves the wasmtime 46.0.1 <-> wasip2 component pipeline before
// we port any real ZeroFS code.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Engine, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// Generate host-side bindings for the `probe` world from the shared WIT.
wasmtime::component::bindgen!({
    path: "../wit",
    world: "probe",
});

/// Per-store host state: WASI context + resource table, plus a log sink so the
/// test can assert the guest actually called back into `host-api.log`.
struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    logs: Arc<Mutex<Vec<String>>>,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

// Implement the `host-api` import: `zerofs:probe/host-api`.
impl zerofs::probe::host_api::Host for HostState {
    fn log(&mut self, msg: String) {
        println!("[host] {msg}");
        self.logs.lock().unwrap().push(msg);
    }
}

fn main() -> Result<()> {
    let wasm_path = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| {
        // Default to the cargo-component output location (it compiles to a
        // wasip1 core module and adapts it into a wasip2 component).
        PathBuf::from("target/wasm32-wasip1/debug/guest_probe.wasm")
    });

    let engine = Engine::default();
    let component = Component::from_file(&engine, &wasm_path)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component from {}", wasm_path.display()))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
        .map_err(anyhow::Error::from)
        .context("adding wasi to linker")?;
    Probe::add_to_linker::<_, HasSelf<HostState>>(&mut linker, |state| state)
        .map_err(anyhow::Error::from)
        .context("adding host-api to linker")?;

    let logs = Arc::new(Mutex::new(Vec::new()));
    let state = HostState {
        wasi: WasiCtxBuilder::new().inherit_stdout().inherit_stderr().build(),
        table: ResourceTable::new(),
        logs: logs.clone(),
    };
    let mut store = Store::new(&engine, state);

    let probe = Probe::instantiate(&mut store, &component, &linker)
        .map_err(anyhow::Error::from)
        .context("instantiating component")?;

    let n = 41;
    let result = probe
        .call_ping(&mut store, n)
        .map_err(anyhow::Error::from)
        .context("calling ping")?;
    println!("[host] ping({n}) returned {result}");

    assert_eq!(result, n + 1, "unexpected ping result");
    assert!(
        !logs.lock().unwrap().is_empty(),
        "host-api.log was never called by the guest"
    );

    println!("[host] OK: export returned correct value and host import fired");
    Ok(())
}
