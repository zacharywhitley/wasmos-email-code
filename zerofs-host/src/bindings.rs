//! The single `bindgen!` invocation for the zerofs-component world.
//!
//! Previously duplicated verbatim across `host/src/{main,bench,stdfs_runner}.rs`.
//! Because the `with:` map ties the shared io/streams + wall-clock types to
//! wasmtime-wasi's own, downstream consumers of this crate all see the SAME
//! resource identities as wasmtime-wasi itself -- a prerequisite for e.g. the
//! v86 host also sharing streams with wasi:http.
//!
//! `path` is `../guest/wit` relative to this crate's `CARGO_MANIFEST_DIR`
//! (`zerofs-host/`), which resolves to `/…/zerofs-wasm/guest/wit`.

wasmtime::component::bindgen!({
    path: "../guest/wit",
    world: "zerofs-component",
    imports: { default: async },
    exports: { default: async },
    require_store_data_send: true,
    with: {
        "wasi:io/error": wasmtime_wasi::p2::bindings::io::error,
        "wasi:io/poll": wasmtime_wasi::p2::bindings::io::poll,
        "wasi:io/streams": wasmtime_wasi::p2::bindings::io::streams,
        "wasi:clocks/wall-clock": wasmtime_wasi::p2::bindings::clocks::wall_clock,
        // Compression-provider resource types are backed by native host
        // state pushed into the ResourceTable. `with` uses the dot syntax
        // (interface.resource), matching how `wasi:filesystem/types.descriptor`
        // is remapped in v86-fs-host.
        "tegmentum:compression-algorithm/compression-provider.compressor":
            crate::compression_host::HostCompressorState,
        "tegmentum:compression-algorithm/compression-provider.decompressor":
            crate::compression_host::HostDecompressorState,
    },
});
