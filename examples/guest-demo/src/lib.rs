//! A cargo-component guest that drives wasmtime through host:wasmtime WIT.
//!
//! `run` compiles a small WAT module that adds 20 + 22, instantiates it,
//! calls the exported `add`, and returns 42.

// Everything below only exists on the wasm target — the crate is a
// cdylib whose sole output is the wasm32 component. On native hosts
// (macOS / Linux workspace builds) `bindings.rs` doesn't exist because
// `cargo component build` isn't part of `cargo build --workspace`.
// Gating the whole surface produces an empty native cdylib. Mirrors
// the pattern in crates/adapter-{wasmtime,js,wamr}.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it picks up
        // src/bindings.rs even though we're nested inside `mod component`.
        include!("bindings.rs");
    }

    use bindings::Guest;
    use bindings::host::wasmtime::engine::Engine;
    use bindings::host::wasmtime::instance::Instance;
    use bindings::host::wasmtime::module::Module;
    use bindings::host::wasmtime::module_wat;
    use bindings::host::wasmtime::refs::Val;
    use bindings::host::wasmtime::store::Store;

    struct Component;

    impl Guest for Component {
        fn run() -> u32 {
            let engine = Engine::new();
            let store = Store::new(&engine);

            let wat = r#"
            (module
                (func (export "add") (param i32 i32) (result i32)
                    local.get 0
                    local.get 1
                    i32.add))
        "#;

            let module: Module = module_wat::from_wat(&engine, wat)
                .expect("host:wasmtime should compile a valid WAT module");
            let instance = Instance::instantiate(&store, &module)
                .expect("nested module has no imports so instantiation must succeed");

            let add = instance
                .get_func(&store, "add")
                .expect("module exports `add`");

            let out = add
                .call(&store, vec![Val::VI32(20), Val::VI32(22)])
                .expect("add(20,22) shouldn't trap");

            match out.as_slice() {
                [Val::VI32(x)] => *x as u32,
                _ => panic!("unexpected result shape"),
            }
        }
    }

    bindings::export!(Component with_types_in bindings);
} // mod component
