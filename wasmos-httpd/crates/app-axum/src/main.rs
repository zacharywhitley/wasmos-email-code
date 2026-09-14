//! Primary WasmOS application-programming model.
//!
//! An axum `Router` compiled as a `wasi:http/proxy` component via
//! `wstd-axum`. Runs anywhere a wasi:http host exists — `wasmtime
//! serve`, Cloudflare, or a browser Service Worker with a wasi:http
//! shim. Zero hand-rolled HTTP.
//!
//! Build: `cargo build --release -p wasmos-app-axum --target wasm32-wasip2`
//! Serve: `wasmtime serve -Scli target/wasm32-wasip2/release/wasmos_app_axum.wasm`

use std::sync::atomic::{AtomicU64, Ordering};

use axum::extract::{Path, Query};
use axum::response::{Html, IntoResponse, Json};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;

// Per-instance monotonic counter. Each fresh wasmtime::Store gets a
// private copy of this static because WASM linear memory is per-instance.
// Under `wasmos http gateway`, a session's warm Store keeps the same
// memory across requests, so alice's counter increments 1, 2, 3, … while
// bob's counter starts fresh at 1.
static COUNTER: AtomicU64 = AtomicU64::new(0);

#[wstd_axum::http_server]
fn main() -> Router {
    Router::new()
        .route("/", get(index))
        .route("/health", get(health))
        .route("/hello", get(hello))
        .route("/hello/{name}", get(hello_name))
        .route("/whoami", get(whoami))
        .route("/counter", get(counter))
        .route("/echo", post(echo))
}

async fn counter() -> String {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst) + 1;
    format!("{n}\n")
}

async fn index() -> Html<&'static str> {
    Html(concat!(
        "<h1>wasmos-app-axum</h1>",
        "<p>An axum Router compiled as a wasi:http/proxy component.</p>",
        "<ul>",
        "<li><a href=\"/health\">/health</a></li>",
        "<li><a href=\"/hello\">/hello</a></li>",
        "<li><a href=\"/hello/world\">/hello/{name}</a></li>",
        "<li><a href=\"/whoami\">/whoami</a></li>",
        "<li><a href=\"/counter\">/counter</a> (per-instance)</li>",
        "<li>POST /echo (returns request body verbatim)</li>",
        "</ul>",
    ))
}

async fn health() -> &'static str {
    "ok\n"
}

#[derive(Deserialize)]
struct HelloQuery {
    #[serde(default)]
    shout: bool,
}

async fn hello(Query(q): Query<HelloQuery>) -> String {
    if q.shout {
        "HELLO, WORLD\n".into()
    } else {
        "hello, world\n".into()
    }
}

async fn hello_name(Path(name): Path<String>) -> String {
    format!("hello, {name}\n")
}

async fn whoami(headers: axum::http::HeaderMap) -> Json<serde_json::Value> {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-");
    let ua = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-");
    Json(serde_json::json!({ "host": host, "user_agent": ua }))
}

async fn echo(body: axum::body::Bytes) -> impl IntoResponse {
    (
        [("content-type", "application/octet-stream")],
        body,
    )
}
