//! Runtime invocation of a minimal guest component.
//!
//! Full witness: wasmtime loads the guest, the host implements
//! the `summary.report` import, the test calls the guest's
//! `list-accounts` export and asserts:
//!
//! 1. The guest invoked the host's `report` function exactly once.
//! 2. The guest returned the expected list of account ids.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

wasmtime::component::bindgen!({
    path: "../wasmos-email-component-indexer/minimal-guest/wit",
    world: "minimal-indexer",
});

/// Marker kept for the public API surface.
pub struct LocalSummary;

/// Host state for the minimal-guest invocation.
pub struct MinimalHost {
    table: ResourceTable,
    wasi: WasiCtx,
    /// How many times the guest called `report`.
    pub report_calls: Arc<Mutex<Vec<String>>>,
}

impl WasiView for MinimalHost {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl local::minimal_indexer::summary::Host for MinimalHost {
    fn report(&mut self, message: String) -> String {
        self.report_calls.lock().unwrap().push(message.clone());
        format!("ack:{}", message)
    }
}

/// Run the guest's `list-accounts` export under wasmtime with the
/// host's `summary.report` wired up. Returns (returned-list,
/// host-collected-reports).
pub fn invoke_list_accounts(
    component_path: &Path,
) -> Result<(Vec<String>, Vec<String>)> {
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config)?;
    let component = Component::from_file(&engine, component_path)?;

    let mut wasi = WasiCtxBuilder::new();
    wasi.inherit_stdout();
    wasi.inherit_stderr();
    let report_calls = Arc::new(Mutex::new(Vec::new()));
    let host = MinimalHost {
        table: ResourceTable::new(),
        wasi: wasi.build(),
        report_calls: report_calls.clone(),
    };

    let mut linker: Linker<MinimalHost> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    MinimalIndexer::add_to_linker::<MinimalHost, HasSelf<MinimalHost>>(
        &mut linker,
        |s| s,
    )?;

    let mut store = Store::new(&engine, host);
    let bindings = MinimalIndexer::instantiate(&mut store, &component, &linker)?;
    let items = bindings.call_list_accounts(&mut store)?;
    let reports = report_calls.lock().unwrap().clone();
    Ok((items, reports))
}
