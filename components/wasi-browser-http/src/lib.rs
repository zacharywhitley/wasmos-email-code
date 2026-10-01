//! wasi:http implementor over wasmos:browser/fetch.
//!
//! Phase 2.6 — scaffold only.

#![no_std]

wit_bindgen::generate!({
    world: "http",
    path: "wit",
    generate_all,
});

struct Component;

// TODO(2.6): impl exports::wasi::http::types::Guest for Component
// TODO(2.6): impl exports::wasi::http::outgoing_handler::Guest for Component
