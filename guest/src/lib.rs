//! ZeroFS filesystem core as a `wasm32-wasip2` component.
//!
//! Backed by a host-provided object store (the `object-store` WIT import). Exports
//! a small path-based API (mount/make-dir/write-file/read-file/list-dir/sync) and
//! the standard `wasi:filesystem` interface (+ `wasi:io` streams and a thin
//! `wasi:cli`/`clocks`/`random` virtualization so a real `std::fs` consumer can be
//! composed onto it). See `wasi_fs`, `wasi_io`, `wasi_virt`, `host_object_store`.
#[allow(warnings)]
mod bindings;
mod fs_api;
mod host_object_store;
mod wasi_fs;
mod wasi_io;
mod wasi_virt;
mod wit_aead;
mod wit_compression;

use bindings::Guest;

struct Component;

impl Guest for Component {
    fn version() -> String {
        format!(
            "zerofs-wasm fs-core component; linked {} / {}",
            std::any::type_name::<zerofs::db::Db>(),
            std::any::type_name::<zerofs::fs::ZeroFS>(),
        )
    }

    fn mount() -> Result<(), String> {
        fs_api::mount()
    }

    fn make_dir(path: String) -> Result<(), String> {
        fs_api::make_dir(&path)
    }

    fn write_file(path: String, data: Vec<u8>) -> Result<(), String> {
        fs_api::write_file(&path, data)
    }

    fn read_file(path: String) -> Result<Vec<u8>, String> {
        fs_api::read_file(&path)
    }

    fn list_dir(path: String) -> Result<Vec<String>, String> {
        fs_api::list_dir(&path)
    }

    fn sync() -> Result<(), String> {
        fs_api::sync()
    }

    fn probe_list_segments() -> Result<u32, String> {
        fs_api::probe_list_segments()
    }
}

bindings::export!(Component with_types_in bindings);
