//! ADR 0004 Layer-1 wasmos:host primitives — direct-host-trait tests.
//!
//! Exercises the Rust `Host` impls for `wasmos:host/timers` and
//! `wasmos:host/http` on `host_wamr::HostState`. Bypasses the WIT
//! boundary (no adapter-wamr.wasm to drive them from a guest side
//! yet — the WAMR-native adapter is a separate work item), which
//! keeps the test fast, offline, and independent of the guest tool
//! chain and independent of WAMR itself.
//!
//! Runs under the crate's default feature set (skeleton build, no
//! `--features wamr`) so it stays green on any CI that hasn't wired
//! up cmake + the WAMR vendored source tree. The wasmos:host impls
//! don't touch WAMR — they're pure Rust on top of `std::thread::sleep`
//! and `reqwest::blocking` — so gating on `wamr` would be misleading.
//!
//! What's covered:
//! - `wait-for-nanos` blocks for at least the requested duration and
//!   the zero-nanos fast path returns immediately.
//! - `monotonic-now-nanos` is non-decreasing across calls.
//! - `wait-until-nanos` returns immediately for a past deadline and
//!   waits at least the delta for a future deadline.
//! - `fetch` happy path: hits a canned hyper server on 127.0.0.1,
//!   round-trips status + headers + body.
//! - `fetch` bad-method: an unparseable method surfaces
//!   `error-category::invalid-argument`.
//! - `add_to_linker` registers wasmos:host/{timers,http} on a fresh
//!   component linker without error.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::service::service_fn;
use hyper::{Request as HyperReq, Response as HyperResp};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use host_wamr::wasmos::host::http::{Host as HttpHost, Request as HttpRequest};
use host_wamr::wasmos::host::timers::Host as TimersHost;
use host_wamr::wasmos::runtime::types::ErrorCategory;
use host_wamr::HostState;

#[test]
fn timers_wait_for_nanos_zero_returns_immediately() {
    let mut host = HostState::new();
    let start = std::time::Instant::now();
    TimersHost::wait_for_nanos(&mut host, 0).expect("wait-for-nanos 0 must succeed");
    assert!(
        start.elapsed() < Duration::from_millis(20),
        "wait-for-nanos(0) should not sleep; elapsed = {:?}",
        start.elapsed(),
    );
}

#[test]
fn timers_wait_for_nanos_bounds_a_short_sleep() {
    let mut host = HostState::new();
    let target = Duration::from_millis(20);
    let start = std::time::Instant::now();
    TimersHost::wait_for_nanos(&mut host, target.as_nanos() as u64)
        .expect("wait-for-nanos must succeed");
    let elapsed = start.elapsed();
    // Lower bound is the interesting property; upper bound has scheduling
    // slack so keep it generous.
    assert!(
        elapsed >= target,
        "wait-for-nanos({:?}) returned early: elapsed = {:?}",
        target, elapsed,
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "wait-for-nanos({:?}) took unreasonably long: elapsed = {:?}",
        target, elapsed,
    );
}

#[test]
fn timers_monotonic_now_is_non_decreasing() {
    let mut host = HostState::new();
    let a = TimersHost::monotonic_now_nanos(&mut host);
    // Two back-to-back reads must not regress; std::thread::yield_now
    // gives the scheduler a chance to interleave without adding real
    // sleep pressure to the test suite.
    std::thread::yield_now();
    let b = TimersHost::monotonic_now_nanos(&mut host);
    assert!(
        b >= a,
        "monotonic-now-nanos went backwards: a = {a}, b = {b}",
    );
}

#[test]
fn timers_wait_until_past_returns_immediately() {
    let mut host = HostState::new();
    let now = TimersHost::monotonic_now_nanos(&mut host);
    let start = std::time::Instant::now();
    // Deadline strictly in the past.
    let deadline = now.saturating_sub(1_000_000);
    TimersHost::wait_until_nanos(&mut host, deadline)
        .expect("wait-until past deadline must succeed");
    assert!(
        start.elapsed() < Duration::from_millis(20),
        "wait-until past deadline should not sleep; elapsed = {:?}",
        start.elapsed(),
    );
}

#[test]
fn timers_wait_until_future_bounds_delay() {
    let mut host = HostState::new();
    let now = TimersHost::monotonic_now_nanos(&mut host);
    let delta = Duration::from_millis(20);
    let deadline = now + delta.as_nanos() as u64;
    let start = std::time::Instant::now();
    TimersHost::wait_until_nanos(&mut host, deadline)
        .expect("wait-until future deadline must succeed");
    let elapsed = start.elapsed();
    assert!(
        elapsed >= delta,
        "wait-until future returned early: elapsed = {:?}, delta = {:?}",
        elapsed, delta,
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "wait-until future took unreasonably long: elapsed = {:?}",
        elapsed,
    );
}

// -----------------------------------------------------------------
// http fetch — happy-path + one bad-request classification. A tiny
// hyper server bound to 127.0.0.1:0 serves the canned response so
// the test stays offline and deterministic.
//
// The server is async (hyper is tokio-native) but the fetch bodies
// are sync — we spin the server up on a dedicated tokio runtime and
// call `HttpHost::fetch` from the outer std-threaded test.
// -----------------------------------------------------------------

fn spawn_echo_server_blocking() -> SocketAddr {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime build");
        rt.block_on(async move {
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .await
                .expect("bind ephemeral port");
            let addr = listener.local_addr().expect("local_addr");
            tx.send(addr).expect("send addr");
            loop {
                let (stream, _) = match listener.accept().await {
                    Ok(x) => x,
                    Err(_) => return,
                };
                let io = TokioIo::new(stream);
                let svc = service_fn(
                    |req: HyperReq<hyper::body::Incoming>| async move {
                        // Echo the request body back in the response body and set
                        // custom headers so the test can assert round-trip fidelity.
                        let method = req.method().clone();
                        let body_bytes = req
                            .into_body()
                            .collect()
                            .await
                            .map(|c| c.to_bytes())
                            .unwrap_or_default();
                        let resp = HyperResp::builder()
                            .status(201)
                            .header("x-echo-method", method.as_str())
                            .header("content-type", "application/octet-stream")
                            .body(Full::new(body_bytes))
                            .expect("build response");
                        Ok::<_, Infallible>(resp)
                    },
                );
                tokio::spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(io, svc)
                        .await;
                });
            }
        });
    });
    rx.recv().expect("receive addr")
}

#[test]
fn http_fetch_round_trips_status_headers_and_body() {
    let addr = spawn_echo_server_blocking();
    let url = format!("http://{addr}/echo");

    let mut host = HostState::new();
    let req = HttpRequest {
        method: "POST".into(),
        url,
        headers: vec![("x-test".to_string(), b"hello".to_vec())],
        body: b"payload".to_vec(),
        timeout_ns: 5_000_000_000, // 5s
    };
    let resp = HttpHost::fetch(&mut host, req)
        .expect("fetch must succeed against the local echo server");

    assert_eq!(resp.status, 201, "echo server returns 201");
    assert_eq!(resp.body, b"payload".to_vec(), "body must round-trip");
    let mut headers: std::collections::BTreeMap<String, Vec<u8>> = resp
        .headers
        .into_iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v))
        .collect();
    let echoed_method = headers
        .remove("x-echo-method")
        .expect("x-echo-method header present");
    assert_eq!(echoed_method, b"POST".to_vec());
}

#[test]
fn http_fetch_rejects_bad_method_with_invalid_argument() {
    let mut host = HostState::new();
    // A space is illegal in an HTTP method token per RFC 7230 §3.1.1;
    // reqwest::Method::from_bytes rejects it. Our host maps that to
    // invalid-argument.
    let req = HttpRequest {
        method: "BAD METHOD".into(),
        url: "http://127.0.0.1:0/unused".into(),
        headers: vec![],
        body: vec![],
        timeout_ns: 0,
    };
    let err = HttpHost::fetch(&mut host, req).expect_err("bad method must fail");
    assert!(
        matches!(err.category, ErrorCategory::InvalidArgument),
        "expected invalid-argument, got: {:?} ({})",
        err.category,
        err.message,
    );
}

// -----------------------------------------------------------------
// Linker wiring — sanity-check that host_wamr::add_to_linker (which
// registers wasmos:host/{timers,http} unconditionally alongside the
// host:wamr set) succeeds against a fresh Linker<HostState>.
// -----------------------------------------------------------------

#[test]
fn add_to_linker_registers_wasmos_host_interfaces() {
    let engine = wasmtime::Engine::default();
    let mut linker: wasmtime::component::Linker<HostState> =
        wasmtime::component::Linker::new(&engine);
    host_wamr::add_to_linker(&mut linker, |s| s)
        .expect("add_to_linker (incl. wasmos:host/*) should succeed");
    // Keep the linker alive past the assertion so it can't get
    // optimised into oblivion.
    let _ = std::sync::Arc::new(linker);
}
