//! wasi:filesystem implementor over wasmos:browser/opfs.
//!
//! Phase 2.5 — scaffold only.
//!
//! The core job here is translating wasi's descriptor + preopens
//! abstraction into the primitive's `(preopen-index, path)` flat
//! shape.  The hardest WIT concepts to carry:
//!   * `descriptor-flags` → read vs. write toggle on primitive open
//!   * `path-flags` → symlink following (OPFS has no symlinks; map
//!     through as a no-op)
//!   * `read-via-stream` / `write-via-stream` — return a wasi:io
//!     input-stream / output-stream resource backed by the OPFS
//!     file-handle.  Resource identity must be compatible with
//!     wasi-browser-io's own stream resources via composition.

#![no_std]

wit_bindgen::generate!({
    world: "fs",
    path: "wit",
    generate_all,
});

struct Component;

// TODO(2.5): impl exports::wasi::filesystem::preopens::Guest for Component
// TODO(2.5): impl exports::wasi::filesystem::types::Guest for Component
// TODO(2.5): descriptor resource + path-to-(preopen, rel) resolver
