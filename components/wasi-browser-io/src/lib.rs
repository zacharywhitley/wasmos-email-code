//! wasi:io implementor over wasmos:browser/{console, opfs, fetch}.
//!
//! Phase 2.4 — scaffold only.  This is the central resource-table
//! owner: input-stream, output-stream, pollable, error.  The impl
//! must support three creation paths:
//!   * cli/stdio writes (sink := wasmos:browser/console)
//!   * fs reads/writes (sink/source := wasmos:browser/opfs file handle)
//!   * http response bodies (source := wasmos:browser/fetch response handle)
//!
//! The underlying byte-source polymorphism is a tagged enum inside
//! each stream's state; the WIT exports stay uniform.

#![no_std]

wit_bindgen::generate!({
    world: "io",
    path: "wit",
    generate_all,
});

struct Component;

// TODO(2.4): impl exports::wasi::io::error::Guest for Component
// TODO(2.4): impl exports::wasi::io::poll::Guest for Component
// TODO(2.4): impl exports::wasi::io::streams::Guest for Component
// TODO(2.4): resource table + stream-source enum (console/opfs/fetch)
