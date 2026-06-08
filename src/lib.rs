// Wasmtime WIT Interface Implementation
//
// This library implements the WIT interfaces defined in the wit/ directory
// using the Wasmtime Rust API.

#![allow(warnings)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

// Include generated bindings
// wit_bindgen::generate!("wasmtime");

mod types;
mod config;
mod engine;
mod store;
mod module;
mod instance;
mod linker;
mod component;
mod wasi;
mod profiling;
mod debug;
mod async_impl;
mod cache;
mod compiler;
mod trap;
mod limiter;
mod gc;
mod logging;
mod threads;

// Re-export implementations
pub use types::*;
pub use config::*;
pub use engine::*;
pub use store::*;
pub use module::*;
pub use instance::*;
pub use linker::*;
pub use component::*;
pub use wasi::*;

// Global state management for resources
lazy_static::lazy_static! {
    static ref ENGINES: RwLock<HashMap<u32, Arc<wasmtime::Engine>>> = RwLock::new(HashMap::new());
    static ref STORES: RwLock<HashMap<u32, Arc<Mutex<wasmtime::Store<()>>>>> = RwLock::new(HashMap::new());
    static ref MODULES: RwLock<HashMap<u32, Arc<wasmtime::Module>>> = RwLock::new(HashMap::new());
    static ref INSTANCES: RwLock<HashMap<u32, Arc<wasmtime::Instance>>> = RwLock::new(HashMap::new());
    static ref NEXT_ID: Mutex<u32> = Mutex::new(1);
}

fn next_id() -> u32 {
    let mut id = NEXT_ID.lock().unwrap();
    let current = *id;
    *id += 1;
    current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_compilation() {
        // Basic smoke test
        let wat = r#"
            (module
                (func (export "add") (param i32 i32) (result i32)
                    local.get 0
                    local.get 1
                    i32.add
                )
            )
        "#;

        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, wat);
        assert!(module.is_ok());
    }
}
