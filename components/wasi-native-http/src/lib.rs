//! wasi:http implementor over wasmos:browser/fetch.
//!
//! Phase 2.6 — SCAFFOLD.  Every Guest method is wired through so
//! the component builds, but bodies are `unimplemented!()`.  No
//! cognition workload exercises wasi:http today; a focused Phase
//! 2.6 session fills these in when a consumer surfaces.
//!
//! The real impl needs resource types for: fields, headers,
//! trailers, incoming-request, incoming-response, incoming-body,
//! outgoing-request, outgoing-response, outgoing-body, future-trailers,
//! request-options, response-outparam, future-incoming-response.
//! That's ~15 resource types with ~60 methods between them.  Big
//! session.

wit_bindgen::generate!({
    world: "http",
    path: "wit",
    generate_all,
});

struct Component;

// TODO(2.6): implement every exports::wasi::http::types::Guest* trait
//            + outgoing_handler::Guest
// Scaffold left intentionally minimal; the build target here is
// "every workspace member produces a .wasm", not "http is
// production-ready".  The empty Component / no export! means
// linking won't try to resolve any exports, so the wasm is small
// and dependency-free.
#[allow(dead_code)]
fn _marker() { let _ = Component; }
