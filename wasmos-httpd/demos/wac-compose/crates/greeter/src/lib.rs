//! Greeter leaf for the WAC compose demo.
//!
//! Exports `wasmos:compose/greeter-handler`, which has the same
//! function signature as `wasi:http/incoming-handler.handle` — the
//! distinct interface name is what lets the router import BOTH this
//! leaf and the status leaf without an interface-name collision.
//!
//! Answers every request with `hello from greeter\n` (plain text,
//! 200 OK). No routing, no body reading — the router already did the
//! path dispatch by the time this runs.

// Generate export bindings for our custom world. The wasi:http/types
// interface is remapped onto wasip2's already-published bindings so
// the IncomingRequest / ResponseOutparam types we receive from the
// router are the same Rust types wasip2 exposes — no conversion
// wrapper, one ABI shape end-to-end.
wit_bindgen::generate!({
    path: "../../wit",
    world: "greeter-leaf",
    with: {
        "wasi:http/types@0.2.12": ::wasip2::http::types,
        "wasi:io/streams@0.2.12": ::wasip2::io::streams,
        "wasi:io/error@0.2.12": ::wasip2::io::error,
        "wasi:io/poll@0.2.12": ::wasip2::io::poll,
    },
    generate_all,
});

use wasip2::http::types::{Fields, OutgoingBody, OutgoingResponse};

struct Component;

impl exports::wasmos::compose::greeter_handler::Guest for Component {
    fn handle(
        _request: ::wasip2::http::types::IncomingRequest,
        response_out: ::wasip2::http::types::ResponseOutparam,
    ) {
        write_fixed_response(response_out, 200, b"hello from greeter\n");
    }
}

export!(Component);

/// Small helper — build an OutgoingResponse with a fixed body, send
/// headers via `ResponseOutparam::set`, then write and finish the
/// body. Extracted so the code path is identical to the status leaf's
/// (differs only in the payload).
fn write_fixed_response(
    response_out: ::wasip2::http::types::ResponseOutparam,
    status: u16,
    body_bytes: &[u8],
) {
    let headers = Fields::new();
    headers
        .set(&"content-type".to_string(), &[b"text/plain".to_vec()])
        .expect("set content-type");
    let response = OutgoingResponse::new(headers);
    response
        .set_status_code(status)
        .expect("valid status code");

    // Take the body handle BEFORE handing the response to the
    // outparam — after `ResponseOutparam::set` the response resource
    // is owned by the host and can't be borrowed here anymore.
    let body = response.body().expect("body available once");

    // Send headers/status. This consumes `response`.
    ::wasip2::http::types::ResponseOutparam::set(response_out, Ok(response));

    // Now stream the body.
    let stream = body.write().expect("body stream available once");
    stream
        .blocking_write_and_flush(body_bytes)
        .expect("write body");
    // Drop the stream first — OutgoingBody::finish rejects a body
    // whose write-stream child is still alive.
    drop(stream);
    OutgoingBody::finish(body, None).expect("finish body");
}
