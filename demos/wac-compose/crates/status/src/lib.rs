//! Status leaf for the WAC compose demo.
//!
//! Exports `wasmos:compose/status-handler`. Identical shape to the
//! greeter leaf (a copy-paste is the point — this demonstrates
//! composing two independently-authored proxy-shaped components) but
//! answers `ok\n` on every request.

wit_bindgen::generate!({
    path: "../../wit",
    world: "status-leaf",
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

impl exports::wasmos::compose::status_handler::Guest for Component {
    fn handle(
        _request: ::wasip2::http::types::IncomingRequest,
        response_out: ::wasip2::http::types::ResponseOutparam,
    ) {
        write_fixed_response(response_out, 200, b"ok\n");
    }
}

export!(Component);

/// Duplicated from the greeter leaf — kept inline so each crate is a
/// self-contained composition unit (no shared support crate to also
/// pull into the composed artifact).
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
    let body = response.body().expect("body available once");
    ::wasip2::http::types::ResponseOutparam::set(response_out, Ok(response));
    let stream = body.write().expect("body stream available once");
    stream
        .blocking_write_and_flush(body_bytes)
        .expect("write body");
    drop(stream);
    OutgoingBody::finish(body, None).expect("finish body");
}
