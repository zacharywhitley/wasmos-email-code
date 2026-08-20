//! JIT-install-loop guest — parallel realization of the F-JIT-Loader-Java-
//! Reference pattern, driven from wasm guest via host:wasmtime WIT instead
//! of from a Java host via wasmtime4j Caller<T> JNI.
//!
//! ## What `run()` does
//!
//! 1. `Engine::default()` — via `engine.new-default`.
//! 2. `Store::new(engine)`.
//! 3. Compile the OUTER module (embedded byte fixture): declares an
//!    exported memory and an exported funcref table with min size 1.
//! 4. Instantiate outer directly (no imports).
//! 5. Read outer's `memory` + `table` exports via `instance.get-memory` and
//!    `instance.get-table` — these are the caller-side shared resources
//!    the inner module will import.
//! 6. Build a `Linker`; define `env.memory` and `env.table` on it, both
//!    pointing at outer's exports.
//! 7. Compile the INNER module (embedded byte fixture): imports `env.memory`
//!    and `env.table`, exports `main: () -> i32`.
//! 8. `linker.instantiate` the inner.
//! 9. `inner_instance.get-func("main")` — the funcref we want to install.
//! 10. `outer_table.grow(delta=1, init=v-funcref(main))` — this is the new
//!     `wasm-table.grow` added in r.2/r.3. Returns previous size = 1 =
//!     install index.
//! 11. Return the install index as `s32`.
//!
//! Expected `run()` return value: **1** (install index for a table that
//! started with 1 slot and grew by 1).

// wit-bindgen expansion in bindings.rs (wasm target only). See workspace
// Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

// The crate is a cdylib whose sole output is the wasm32 component. On
// native hosts (macOS / Linux workspace builds), `cargo component build`
// isn't part of `cargo build --workspace`, so `bindings.rs` doesn't exist.
// Gating the whole surface produces an empty native cdylib — mirrors the
// pattern in crates/adapter-{wasmtime,js,wamr} and the sibling guest-demo-*
// examples.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        include!("bindings.rs");
    }

    use bindings::host::wasmtime::engine::Engine;
    use bindings::host::wasmtime::instance::Instance;
    use bindings::host::wasmtime::linker::Linker;
    use bindings::host::wasmtime::module_compile;
    use bindings::host::wasmtime::refs::Val;
    use bindings::host::wasmtime::store::Store;

    /// Outer module wasm bytes (from build.rs / wat).
    const OUTER_WASM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/outer.wasm"));

    /// Inner module wasm bytes (from build.rs / wat). Imports env.memory +
    /// env.table, exports `main`.
    const INNER_WASM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/inner.wasm"));

    struct Component;

    impl bindings::Guest for Component {
        fn run() -> i32 {
            let engine = Engine::new();
            let store = Store::new(&engine);

            let outer_module = match module_compile::from_binary(&engine, OUTER_WASM) {
                Ok(m) => m,
                Err(_) => return -1,
            };

            let inner_module = match module_compile::from_binary(&engine, INNER_WASM) {
                Ok(m) => m,
                Err(_) => return -2,
            };

            let outer_instance = match Instance::instantiate(&store, &outer_module) {
                Ok(i) => i,
                Err(_) => return -3,
            };

            let outer_memory = match outer_instance.get_memory(&store, "memory") {
                Some(m) => m,
                None => return -4,
            };
            let outer_table = match outer_instance.get_table(&store, "table") {
                Some(t) => t,
                None => return -5,
            };

            let linker = Linker::new(&engine);
            if linker
                .define_memory(&store, "env", "memory", &outer_memory)
                .is_err()
            {
                return -6;
            }
            if linker
                .define_table(&store, "env", "table", &outer_table)
                .is_err()
            {
                return -7;
            }

            let inner_instance = match linker.instantiate(&store, &inner_module) {
                Ok(i) => i,
                Err(_) => return -8,
            };

            let inner_main = match inner_instance.get_func(&store, "main") {
                Some(f) => f,
                None => return -9,
            };

            let install_index =
                match outer_table.grow(&store, 1, Val::VFuncref(inner_main)) {
                    Ok(prev) => prev,
                    Err(_) => return -10,
                };

            // Only ever expected to be 1 (WAT-declared table min-size).
            if install_index > i32::MAX as u64 {
                return -11;
            }
            install_index as i32
        }
    }

    bindings::export!(Component with_types_in bindings);

} // mod component
