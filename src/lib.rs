//! Host implementation of the `wasmtime:runtime` WIT world.
//!
//! Guest components import the interfaces defined in `wit/`; this crate
//! generates the corresponding `Host*` traits with `wasmtime::component::bindgen!`
//! and implements them by delegating to the native `wasmtime::*` API.

wasmtime::component::bindgen!({
    path: "wit",
    world: "runtime-host",
});
