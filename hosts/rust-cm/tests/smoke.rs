//! Compile-time smoke: install_in_linker accepts a store-state that
//! implements CoreEngineStoreState. Runtime behavior is the scaffold's
//! Unsupported returns; no component composition is exercised here.

use wasmcm_cm_host::{install_in_linker, CoreEngineStoreState};
use wasmtime::component::{Linker, ResourceTable};
use wasmtime::{Config, Engine};

struct S {
    engine: Engine,
    table: ResourceTable,
}

impl CoreEngineStoreState for S {
    fn engine(&self) -> &Engine {
        &self.engine
    }
    fn resource_table(&mut self) -> &mut ResourceTable {
        &mut self.table
    }
}

#[test]
fn install_in_linker_succeeds() {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    let engine = Engine::new(&cfg).unwrap();
    let mut linker: Linker<S> = Linker::new(&engine);
    install_in_linker(&mut linker).expect("install_in_linker");
}
