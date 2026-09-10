//! End-to-end sandwich test for the STREAMING HTTP capability stack
//! (ADR-0003 §Streaming).
//!
//! Sibling of `e2e_sandwich_http.rs` (buffered) — same shape, but
//! exercises adapter-wasm-cm's `HttpStreamingGuest` impl and the
//! Layer-1 `wasmos:host/http-streaming` primitive:
//!
//! ```text
//! guest wasm (uses wasmos:runtime/http-streaming — or wasi:http@0.3
//!             once the wasi-p3-http-cm streaming route lands)
//!   -> adapter-wasm-cm        (imports wasmos:host/http-streaming,
//!                              exports wasmos:runtime/http-streaming)
//!     -> wasmos-runtime       (serves wasmos:host/http-streaming via
//!                              reqwest-async + `StreamProducer` over
//!                              public `wasmtime::component::
//!                              StreamReader<u8>`)
//!         -> the network
//! ```
//!
//! # Three tests
//!
//! * `streaming_adapter_exports_http_streaming_interface` — loads the
//!   componentized adapter-wasm-cm and asserts it exports
//!   `wasmos:runtime/http-streaming@0.3.0`. Proves the un-gated
//!   `HttpStreamingGuest` impl compiled and componentized cleanly with
//!   the wit-bindgen 0.60 stream-return pattern
//!   (docs/wit-bindgen-stream-returns.md).
//!
//! * `streaming_middle_layer_instantiates` — instantiates the adapter
//!   against the real wasmos:host/http-streaming bridge (no more
//!   trap-stub for the async fetch import). Guards the invariant
//!   that trap-stubs can't cover async funcs — before the real Host
//!   impl landed, this panicked with "type mismatch with async".
//!
//! * `streaming_sandwich_incremental_chunks` — end-to-end round-trip
//!   through guest → adapter → wasmos:host/http-streaming → reqwest,
//!   against a hyper server that hand-chunks 3 body frames with 30ms
//!   sleeps between them. Asserts headers land early, body reassembles
//!   byte-for-byte, and first-to-last chunk spread ≥ 20ms so nothing
//!   in the sandwich is buffering the whole body.
//!
//! # Artefact discovery
//!
//! Same skip-if-missing pattern as `e2e_sandwich_http.rs`. Build:
//!
//! ```sh
//! cd wasmos && just build-adapter-wasm-cm
//! ```
//!
//! Env override: `WASMOS_ADAPTER_WASM_CM` — path to
//! `adapter_wasm_cm.component.wasm`.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{combinators::BoxBody, BodyExt, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper::{Request as HyperReq, Response as HyperResp};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::sleep;

use wasmos_runtime::{caps, HostState};
use wasmtime::component::{
    types::ComponentItem, Accessor, Component, Linker, Source, StreamConsumer, StreamReader,
    StreamResult, Val,
};
use wasmtime::{Engine, Store, StoreContextMut};

fn adapter_wasm_cm_path() -> PathBuf {
    if let Ok(v) = std::env::var("WASMOS_ADAPTER_WASM_CM") {
        return PathBuf::from(v);
    }
    // The recipe builds under `[profile.wasm-release]` so
    // `wasm-release/` is the canonical output dir. The `release/`
    // fallback covers users with a stale pre-profile build.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let wasm_release =
        root.join("target/wasm32-unknown-unknown/wasm-release/adapter_wasm_cm.component.wasm");
    if wasm_release.exists() {
        return wasm_release;
    }
    root.join("target/wasm32-unknown-unknown/release/adapter_wasm_cm.component.wasm")
}

fn skip_if_missing(path: &PathBuf, name: &str, build_cmd: &str) -> bool {
    if !path.exists() {
        eprintln!(
            "SKIP: {name} not found at {}\n    build with: {build_cmd}",
            path.display()
        );
        return true;
    }
    false
}

// -----------------------------------------------------------------
// Test 1 — the componentized adapter exports http-streaming.
// -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn streaming_adapter_exports_http_streaming_interface() {
    let adapter = adapter_wasm_cm_path();
    if skip_if_missing(
        &adapter,
        "adapter_wasm_cm.component.wasm",
        "just build-adapter-wasm-cm",
    ) {
        return;
    }

    let engine = Engine::default();
    let component = Component::from_file(&engine, &adapter).expect("load adapter-wasm-cm");

    let ty = component.component_type();
    let exports: Vec<String> = ty
        .exports(&engine)
        .filter_map(|(name, item)| match item.ty {
            ComponentItem::ComponentInstance(_) => Some(name.to_string()),
            _ => None,
        })
        .collect();
    assert!(
        exports
            .iter()
            .any(|n| n == "wasmos:runtime/http-streaming@0.3.0"),
        "adapter must export wasmos:runtime/http-streaming@0.3.0 \
         (ADR-0003 §Streaming Layer-2 impl); got exports: {exports:?}"
    );
    // Sibling buffered interface still exported — the streaming
    // migration must NOT have dropped the buffered path.
    assert!(
        exports.iter().any(|n| n == "wasmos:runtime/http@0.3.0"),
        "adapter must still export the buffered wasmos:runtime/http@0.3.0; \
         got exports: {exports:?}"
    );
}

// -----------------------------------------------------------------
// Test 2 — middle-layer instantiates against the real host bridge.
//
// Was formerly the "returns unsupported" test that asserted the trap-
// stub error path. Now that `src/lib.rs` carries the real
// `wasmos:host/http-streaming` bridge (async reqwest + `StreamReader`
// via `StreamProducer`), we assert the still-load-bearing invariant:
// linking against the async fetch import instantiates cleanly. The
// end-to-end call is now covered by
// `streaming_sandwich_incremental_chunks` below.
// -----------------------------------------------------------------

/// Build `wasmos:runtime/http-streaming/streaming-request` as a
/// dynamic component `Val`. Mirrors `build_val_request` in
/// `e2e_sandwich_http.rs`, minus the `body` field — streaming keeps
/// the body on the second parameter (a `stream<u8>`).
fn build_val_streaming_request(
    method: &str,
    url: &str,
    headers: Vec<(&str, &[u8])>,
    timeout_ns: u64,
) -> Val {
    let hdrs = headers
        .into_iter()
        .map(|(k, v)| {
            Val::Tuple(vec![
                Val::String(k.to_string()),
                Val::List(v.iter().map(|b| Val::U8(*b)).collect()),
            ])
        })
        .collect();
    Val::Record(vec![
        ("method".to_string(), Val::String(method.to_string())),
        ("url".to_string(), Val::String(url.to_string())),
        ("headers".to_string(), Val::List(hdrs)),
        ("timeout-ns".to_string(), Val::U64(timeout_ns)),
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_middle_layer_instantiates() {
    let adapter = adapter_wasm_cm_path();
    if skip_if_missing(
        &adapter,
        "adapter_wasm_cm.component.wasm",
        "just build-adapter-wasm-cm",
    ) {
        return;
    }

    let engine = Engine::default();
    let component = Component::from_file(&engine, &adapter).expect("load adapter-wasm-cm");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    // Trap-stub the imports we don't care about here (wasmos:runtime/
    // core, wasmcm:host/*, wasi:*, ...); the real wasmos:host/* impls
    // — including the now-live http-streaming bridge — layer on top
    // via last-write-wins shadowing.
    linker.allow_shadowing(true);
    linker
        .define_unknown_imports_as_traps(&component)
        .expect("trap-stub imports (baseline)");
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire wasmos:host/* including http-streaming");
    let _ = caps::wasi_p2(&mut linker);

    let state = HostState::new().with_engine(engine.clone());
    let mut store = Store::new(&engine, state);

    // Instantiation is the load-bearing assertion — before the real
    // async-fn Host impl for http-streaming landed, this call panicked
    // with "type mismatch with async" because trap-stubs can't cover
    // async funcs. The end-to-end fetch invocation lives in
    // `streaming_sandwich_incremental_chunks` below.
    let _instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate adapter-wasm-cm with real streaming host");

    // Keep the helper reachable so it doesn't warn as unused (it's
    // exercised by the incremental-chunks test below).
    let _placeholder =
        build_val_streaming_request("GET", "http://127.0.0.1:0/unused", vec![], 5_000_000_000);
}

// -----------------------------------------------------------------
// Test 3 — chunks arrive incrementally end-to-end through the
// guest → adapter → wasmos:host/http-streaming → reqwest sandwich.
//
// Server contract (mirrors e2e_wasmos_host_streaming.rs):
//   * GET /chunked-body — 3 body chunks with 30ms sleeps between,
//     header `x-source: chunked` delivered eagerly.
//
// Assertions:
//   * `status = 200` returned as soon as headers land.
//   * headers arrive well before the total 60ms of chunk spacing
//     (< 200ms — even a slow CI box shouldn't miss that budget).
//   * body reassembles to "chunk-1|chunk-2|chunk-3".
//   * first-to-last body-chunk timing spans >= 20ms — proving the
//     stream isn't buffered end-to-end at any layer of the sandwich.
//
// # Concurrency shape
//
// `Func::call_async` internally uses `run_concurrent_trap_on_idle` —
// after the guest export function returns, still-alive spawned tasks
// (adapter-wasm-cm's response-body pump inside `spawn_local`) would
// idle-trap because no reader is attached to the response body. So
// this test drives everything under a single `store.run_concurrent`
// closure: `call_concurrent` awaits the guest's fetch return, then
// `pipe` attaches the timing consumer to the response body stream,
// then `poll_no_interesting_tasks` waits for the adapter's response-
// body pump (and our host-side reqwest pull) to drain.
// -----------------------------------------------------------------

async fn spawn_chunking_server() -> SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        loop {
            let (stream, _) = match listener.accept().await {
                Ok(x) => x,
                Err(_) => return,
            };
            let io = TokioIo::new(stream);
            let svc = service_fn(handle_chunking);
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });
    addr
}

async fn handle_chunking(
    req: HyperReq<Incoming>,
) -> Result<HyperResp<BoxBody<Bytes, Infallible>>, Infallible> {
    match (req.method().as_str(), req.uri().path()) {
        ("GET", "/chunked-body") => {
            // Hand-chunk 3 frames with 30ms sleeps between them so the
            // client can prove incremental delivery. Header
            // `x-source: chunked` is emitted eagerly with the response
            // head.
            let (tx, rx) = mpsc::channel::<Result<Frame<Bytes>, Infallible>>(4);
            tokio::spawn(async move {
                let _ = tx
                    .send(Ok(Frame::data(Bytes::from_static(b"chunk-1|"))))
                    .await;
                sleep(Duration::from_millis(30)).await;
                let _ = tx
                    .send(Ok(Frame::data(Bytes::from_static(b"chunk-2|"))))
                    .await;
                sleep(Duration::from_millis(30)).await;
                let _ = tx
                    .send(Ok(Frame::data(Bytes::from_static(b"chunk-3"))))
                    .await;
            });
            let body_stream = tokio_stream::wrappers::ReceiverStream::new(rx);
            let body = BodyExt::boxed(StreamBody::new(body_stream));
            Ok(HyperResp::builder()
                .status(200)
                .header("x-source", "chunked")
                .body(body)
                .unwrap())
        }
        _ => Ok(HyperResp::builder()
            .status(404)
            .body(http_body_util::Empty::<Bytes>::new().boxed())
            .unwrap()),
    }
}

/// StreamConsumer that timestamps each chunk it takes and forwards it
/// into a shared vec. Generic over the store's data type so the same
/// impl works whether we're inside `run_concurrent(Accessor<HostState>)`
/// or a `HasSelf<T>` variant.
struct TimingConsumer {
    chunks: Arc<Mutex<Vec<(Vec<u8>, Duration)>>>,
    t_start: Instant,
}

impl<D> StreamConsumer<D> for TimingConsumer {
    type Item = u8;
    fn poll_consume(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        store: StoreContextMut<'_, D>,
        src: Source<'_, Self::Item>,
        _finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let mut src = src.as_direct(store);
        let buf = src.remaining();
        let n = buf.len();
        // Only record non-empty chunks — a zero-length write from the
        // writer's readiness-probe path isn't a body chunk.
        if n > 0 {
            let chunk = buf.to_vec();
            let ts = self.t_start.elapsed();
            self.chunks.lock().unwrap().push((chunk, ts));
        }
        src.mark_read(n);
        Poll::Ready(Ok(StreamResult::Completed))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_sandwich_incremental_chunks() {
    let adapter = adapter_wasm_cm_path();
    if skip_if_missing(
        &adapter,
        "adapter_wasm_cm.component.wasm",
        "just build-adapter-wasm-cm",
    ) {
        return;
    }

    let addr = spawn_chunking_server().await;
    let url = format!("http://{addr}/chunked-body");

    let engine = Engine::default();
    let component = Component::from_file(&engine, &adapter).expect("load adapter-wasm-cm");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    linker.allow_shadowing(true);
    linker
        .define_unknown_imports_as_traps(&component)
        .expect("trap-stub imports (baseline)");
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire wasmos:host/* including http-streaming");
    let _ = caps::wasi_p2(&mut linker);

    let state = HostState::new().with_engine(engine.clone());
    let mut store = Store::new(&engine, state);

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate adapter-wasm-cm");

    let http_streaming_idx = instance
        .get_export_index(&mut store, None, "wasmos:runtime/http-streaming@0.3.0")
        .expect("find wasmos:runtime/http-streaming@0.3.0 export");
    let fetch_idx = instance
        .get_export_index(&mut store, Some(&http_streaming_idx), "fetch")
        .expect("find fetch func");
    let fetch = instance
        .get_func(&mut store, fetch_idx)
        .expect("get fetch func");

    let req_val = build_val_streaming_request("GET", &url, vec![], 5_000_000_000);

    let chunks: Arc<Mutex<Vec<(Vec<u8>, Duration)>>> = Arc::new(Mutex::new(Vec::new()));
    let chunks_capture = chunks.clone();

    // Everything under one `run_concurrent` closure — the event loop
    // needs to keep running after `call_concurrent` resolves so the
    // adapter's `spawn_local` response-body pump can drain into our
    // TimingConsumer. See the section header at the top of this test.
    let (status, header_x_source, headers_at) = store
        .run_concurrent(
            async |accessor: &Accessor<HostState>| -> wasmtime::Result<_> {
                // Empty request-body stream host-side (GET has no body).
                // `StreamReader<u8>::new` with `iter::empty::<u8>()` gives a
                // reader that yields `Dropped` on the first read.
                let empty_body_reader = accessor.with(|mut access| {
                    StreamReader::<u8>::new(&mut access, std::iter::empty::<u8>())
                })?;
                let empty_body_any = accessor
                    .with(|mut access| empty_body_reader.try_into_stream_any(&mut access))?;
                let empty_body_val = Val::Stream(empty_body_any);

                let t_start = Instant::now();
                let mut results = vec![Val::Bool(false)];
                fetch
                    .call_concurrent(accessor, &[req_val, empty_body_val], &mut results)
                    .await?;
                let headers_at = t_start.elapsed();

                // Unwrap `result<streaming-response, error>`.
                let Val::Result(inner) = &results[0] else {
                    panic!("expected Val::Result, got {:?}", results[0]);
                };
                let resp = match inner {
                    Ok(Some(v)) => v.as_ref().clone(),
                    Ok(None) => panic!("fetch returned ok(none)"),
                    Err(Some(e)) => panic!("fetch returned err: {e:?}"),
                    Err(None) => panic!("fetch returned err(none)"),
                };
                let Val::Record(fields) = resp else {
                    panic!("expected record<streaming-response>, got {resp:?}");
                };

                let status = fields
                    .iter()
                    .find_map(|(k, v)| (k == "status").then_some(v.clone()))
                    .expect("status field");
                let Val::U16(status) = status else {
                    panic!("status not u16: {status:?}");
                };

                // Pull x-source header for the eager-headers assertion.
                let headers = fields
                    .iter()
                    .find_map(|(k, v)| (k == "headers").then_some(v.clone()))
                    .expect("headers field");
                let mut x_source: Option<Vec<u8>> = None;
                if let Val::List(hdr_vals) = headers {
                    for h in hdr_vals {
                        if let Val::Tuple(kv) = h {
                            if let (Val::String(name), Val::List(bytes_vals)) = (&kv[0], &kv[1]) {
                                if name.eq_ignore_ascii_case("x-source") {
                                    x_source = Some(
                                        bytes_vals
                                            .iter()
                                            .filter_map(|v| {
                                                if let Val::U8(b) = v {
                                                    Some(*b)
                                                } else {
                                                    None
                                                }
                                            })
                                            .collect(),
                                    );
                                }
                            }
                        }
                    }
                }

                // Extract the body stream from the response record and
                // convert the dynamic StreamAny back to a typed
                // StreamReader<u8>. Pipe it to the timing consumer, then
                // wait for the adapter's spawn_local pump to finish
                // draining the reqwest bytes_stream.
                let body_val = fields
                    .into_iter()
                    .find_map(|(k, v)| (k == "body").then_some(v))
                    .expect("body field");
                let Val::Stream(body_any) = body_val else {
                    panic!("body field not a stream: {body_val:?}");
                };
                let body_reader = StreamReader::<u8>::try_from_stream_any(body_any)
                    .expect("body stream is stream<u8>");
                accessor.with(|mut access| {
                    body_reader.pipe(
                        &mut access,
                        TimingConsumer {
                            chunks: chunks_capture,
                            t_start,
                        },
                    )
                })?;

                // Wait for the adapter's spawn_local response-body pump
                // to run to completion. When it does, all "interesting
                // tasks" for the store are done and this returns Ready.
                std::future::poll_fn(|cx| accessor.poll_no_interesting_tasks(cx)).await;

                Ok((status, x_source, headers_at))
            },
        )
        .await
        .expect("run_concurrent outer")
        .expect("run_concurrent inner");

    assert_eq!(status, 200, "expected 200 from chunking server");
    assert_eq!(
        header_x_source.as_deref(),
        Some(&b"chunked"[..]),
        "x-source header must be delivered eagerly with status"
    );

    // Headers should land well within the 60ms of server chunk spacing.
    assert!(
        headers_at < Duration::from_millis(200),
        "headers took too long: {:?} — the sandwich is not delivering \
         headers before the body drains (>200ms is way past 60ms of \
         server chunk spacing)",
        headers_at,
    );

    // Reassemble the body — non-empty chunks only (writer probes
    // sometimes fire zero-length writes; TimingConsumer only records
    // non-empty ones).
    let chunks_final = chunks.lock().unwrap().clone();
    assert!(
        chunks_final.len() >= 2,
        "expected at least 2 non-empty body chunks (server sends 3), got {}: {:?}",
        chunks_final.len(),
        chunks_final,
    );
    let assembled: Vec<u8> = chunks_final
        .iter()
        .flat_map(|(b, _)| b.iter().copied())
        .collect();
    assert_eq!(
        assembled,
        b"chunk-1|chunk-2|chunk-3".to_vec(),
        "body must reassemble byte-for-byte, got {:?}",
        String::from_utf8_lossy(&assembled),
    );

    // First-to-last chunk spread should reflect the server's
    // 30ms*2 = 60ms spacing (allow slack for scheduling). <20ms means
    // some layer along the sandwich is buffering the entire body
    // before yielding chunks.
    let first = chunks_final.first().unwrap().1;
    let last = chunks_final.last().unwrap().1;
    let spread = last.saturating_sub(first);
    assert!(
        spread >= Duration::from_millis(20),
        "chunks arrived too close together ({:?} spread) — streaming \
         may be buffered somewhere along the sandwich. first={:?} last={:?}",
        spread,
        first,
        last,
    );
}
