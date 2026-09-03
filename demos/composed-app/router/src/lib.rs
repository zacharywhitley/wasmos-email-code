//! Router for the composed-app demo.
//!
//! Exports `wasi:http/incoming-handler` so the composed `.wasm` is a
//! valid `wasi:http/proxy` component the wasmos host can serve
//! unchanged. Imports three custom handler interfaces
//! (`wasmos:composed-app/static-handler`,
//! `wasmos:composed-app/axum-handler`,
//! `wasmos:composed-app/proxy-handler`) whose implementations
//! `wasmos compose` is intended to wire to the three real leaf apps
//! (`wasmos-app-static`, `wasmos-app-axum`, `wasmos-app-proxy`) at
//! composition time.
//!
//! Dispatch rule (path-prefix, evaluated top-to-bottom):
//!   `/static` or `/static/*` → static-handler leaf
//!   `/proxy`  or `/proxy/*`  → proxy-handler  leaf
//!   `/hello`  or `/hello/*`
//!   or `/health`, `/whoami`, `/counter`, `/echo`
//!                            → axum-handler   leaf
//!   anything else            → 404
//!
//! Design note — path passthrough vs. path rewriting: this router
//! delegates the ORIGINAL `IncomingRequest` unchanged; the sub-handler
//! sees the full request path (including the router prefix). The
//! wasi:http/types `IncomingRequest` resource cannot be reconstructed
//! from inside a guest, so a path-rewriting router would need to
//! consume the request body, build an OutgoingRequest, and roundtrip
//! it through the host — substantial work and not what this
//! demo is about. Instead, the demo mirrors the URL scheme in the
//! leaf-side data:
//!   - static leaf's preopen mounts filesystem paths that mirror the
//!     `/static/` URL prefix (so `/static/index.html` resolves to
//!     `www/static/index.html` under the preopen).
//!   - axum leaf's real route paths (`/hello`, `/health`, …) are used
//!     as the router-side prefixes — no rewriting needed.
//!   - proxy leaf strips its own prefix via the WASMOS_PROXY_STRIP_PREFIX
//!     env var, so the upstream receives paths without `/proxy/`.
//!
//! Ownership: `IncomingRequest` and `ResponseOutparam` are transferred
//! by-value on the call into the chosen sub-handler; the router
//! doesn't touch them again after delegating. On the 404 path the
//! router owns the whole request-response lifecycle.

wit_bindgen::generate!({
    path: "../wit",
    world: "router",
    with: {
        // Share every wasi:* type with the wasip2 crate's already-published
        // bindings — the IncomingRequest / ResponseOutparam values the
        // router receives at the top of `handle` are the same Rust types
        // wasip2 exposes, and the same types the wasip2-linked leaves
        // expect. No conversion layer between the router and either the
        // custom handler ABI or the standard wasi:http/incoming-handler.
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

// wit-bindgen generates one submodule per custom handler interface
// under `wasmos::composed_app`. Same call shape as
// `wasi::http::incoming_handler::handle` — the whole point of the
// custom names is to be able to import three of them side-by-side.
use wasmos::composed_app::axum_handler;
use wasmos::composed_app::proxy_handler;
use wasmos::composed_app::static_handler;

struct Router;

impl exports::wasi::http::incoming_handler::Guest for Router {
    fn handle(request: IncomingRequest, response_out: ResponseOutparam) {
        // Read the path BEFORE delegating — once we hand the request
        // resource to a sub-handler, the sub-handler owns it and we
        // cannot query it anymore.
        let path = request.path_with_query().unwrap_or_default();

        // Path-prefix table — evaluated top-to-bottom, first match
        // wins. Kept explicit (rather than compiled from a config)
        // because the demo's whole point is that adding a leaf is a
        // one-line edit here + one binding entry in plan.json.
        if path == "/static" || path.starts_with("/static/") {
            static_handler::handle(request, response_out);
        } else if path == "/proxy" || path.starts_with("/proxy/") {
            proxy_handler::handle(request, response_out);
        } else if is_axum_route(&path) {
            axum_handler::handle(request, response_out);
        } else {
            write_not_found(request, response_out, &path);
        }
    }
}

/// Route table for the axum leaf. Matches `wasmos-app-axum`'s real
/// routes (`Router::new().route("/hello", …)` etc.) rather than a
/// prefix like `/api/*` — the router does not rewrite paths, so
/// dispatching on `/api/*` would deliver `/api/hello` to axum, which
/// has no such route and would 404. Using the leaf's real route
/// names avoids the mismatch without touching the leaf.
fn is_axum_route(path: &str) -> bool {
    match path {
        "/" | "/hello" | "/health" | "/whoami" | "/counter" | "/echo" => true,
        p if p.starts_with("/hello/") => true,
        _ => false,
    }
}

export!(Router);

/// 404 responder — consumes the request resource we own (no leaf will
/// touch it) and writes a small text body so `curl` shows something
/// useful.
fn write_not_found(request: IncomingRequest, response_out: ResponseOutparam, path: &str) {
    // Explicit drop documents that the router owns the whole
    // request-response lifecycle for the 404 path.
    drop(request);

    let body_text = format!(
        "no route for {path}\n\
         try one of:\n  /static/index.html\n  /hello\n  /health\n  /proxy/hello\n"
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
