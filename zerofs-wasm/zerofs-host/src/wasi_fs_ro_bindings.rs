//! Second `bindgen!` invocation for the `fs-provider-ro` world — the
//! wasi:filesystem/{types, preopens} host-side surface. Kept separate
//! from `bindings.rs` (which targets the zerofs-component world) so
//! the two produced Rust name-spaces don't collide.
//!
//! 2026-09-29 — the wasmos-native replacement for the deleted
//! wasmtime-based `wasi_fs_ro.rs`. Registered on `HostImports` via
//! [`add_to_host_imports`] under wasmos's silent-last-wins WASI
//! override semantics (adapter registers full WASI first, then the
//! consumer's `HostImports` overrides).

wasmos_runtime_bindgen_macro::bindgen!({
    path: "wit",
    world: "fs-provider-ro",
});
