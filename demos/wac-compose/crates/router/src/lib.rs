//! Router for the WAC compose demo.
//!
//! The composed proxy component's entry point. Exports
//! `wasi:http/incoming-handler` (so the composed .wasm IS a
//! `wasi:http/proxy` component the wasmos host can serve
//! unchanged) and imports two custom handler interfaces
//! (`wasmos:compose/greeter-handler`, `wasmos:compose/status-handler`)
//! whose implementations WAC wires to the two leaf components at
//! composition time.
//!
//! Dispatch rule (path-prefix, evaluated in order):
//!   `/greeter/*` or `/greeter` → greeter leaf
//!   `/status/*`  or `/status`  → status leaf
//!   anything else              → 404
//!
//! The request and response-outparam resources are passed through to
//! the chosen leaf by value; ownership transfers with the call, so
//! the router never touches them again after delegating.

wit_bindgen::generate!({
    path: "../../wit",
    world: "router",
    with: {
        "wasi:http/types@0.2.12": ::wasip2::http::types,
        "wasi:http/incoming-handler@0.2.12": ::wasip2::exports::http::incoming_handler,
        "wasi:http/outgoing-handler@0.2.12": ::wasip2::http::outgoing_handler,
        "wasi:io/streams@0.2.12": ::wasip2::io::streams,
        "wasi:io/error@0.2.12": ::wasip2::io::error,
        "wasi:io/poll@0.2.12": ::wasip2::io::poll,
        "wasi:clocks/monotonic-clock@0.2.12": ::wasip2::clocks::monotonic_clock,
        "wasi:clocks/wall-clock@0.2.12": ::wasip2::clocks::wall_clock,
        "wasi:random/random@0.2.12": ::wasip2::random::random,
        "wasi:cli/stdout@0.2.12": ::wasip2::cli::stdout,
        "wasi:cli/stderr@0.2.12": ::wasip2::cli::stderr,
        "wasi:cli/stdin@0.2.12": ::wasip2::cli::stdin,
    },
    generate_all,
});

use wasip2::http::types::{
    Fields, IncomingRequest, OutgoingBody, OutgoingResponse, ResponseOutparam,
};

/// Bindings the router generates for the two imported handlers. They
/// have the same signature (`handle(incoming-request,
/// response-outparam)`) but distinct module paths — this is exactly
/// the property that lets WAC wire two different leaves into one
/// router.
use wasmos::compose::greeter_handler;
use wasmos::compose::status_handler;

struct Router;

impl exports::wasi::http::incoming_handler::Guest for Router {
    fn handle(request: IncomingRequest, response_out: ResponseOutparam) {
        // Grab the path BEFORE delegating — once we hand the request
        // resource off, the sub-handler owns it and we can't query it
        // anymore. `path_with_query` returns e.g. "/greeter/foo?x=1";
        // we only care about the prefix so a leading-slash string
        // match is enough.
        let path = request.path_with_query().unwrap_or_default();

        if path == "/greeter" || path.starts_with("/greeter/") {
            greeter_handler::handle(request, response_out);
        } else if path == "/status" || path.starts_with("/status/") {
            status_handler::handle(request, response_out);
        } else {
            write_not_found(request, response_out, &path);
        }
    }
}

export!(Router);

/// 404 responder. Consumes `request` (we own it — no leaf will) and
/// writes a small text body so `curl` shows something useful.
fn write_not_found(request: IncomingRequest, response_out: ResponseOutparam, path: &str) {
    // Drop the request resource — nothing else needs it. Explicit
    // `drop` here documents that the router now owns the whole
    // request-response lifecycle for this path.
    drop(request);

    let body_text = format!(
        "no route for {path}\ntry: /greeter, /greeter/anything, /status, /status/anything\n"
    );

    let headers = Fields::new();
    headers
        .set(&"content-type".to_string(), &[b"text/plain".to_vec()])
        .expect("set content-type");
    let response = OutgoingResponse::new(headers);
    response.set_status_code(404).expect("valid status code");
    let body = response.body().expect("body available once");
    ResponseOutparam::set(response_out, Ok(response));
    let stream = body.write().expect("body stream available once");
    stream
        .blocking_write_and_flush(body_text.as_bytes())
        .expect("write body");
    drop(stream);
    OutgoingBody::finish(body, None).expect("finish body");
}
