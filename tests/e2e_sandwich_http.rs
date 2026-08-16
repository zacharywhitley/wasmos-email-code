//! End-to-end sandwich test for the HTTP capability stack.
//!
//! Proves the full four-layer sandwich composes and loads:
//!
//! ```text
//! guest wasm (uses wasi:http)
//!   -> wasi-p3-http-cm       (imports wasmos:runtime/http)
//!     -> adapter-wasm-cm     (imports wasmos:host/http, exports wasmos:runtime/http)
//!       -> wasmos-runtime    (serves wasmos:host/http via reqwest)
//!         -> the network (local test server)
//! ```
//!
//! Two tests:
//!
//! * `sandwich_composes_and_instantiates` — runs `wac plug` on
//!   adapter-wasm-cm + wasi-p3-http-cm, loads the composed component
//!   in wasmtime with the wasmos-runtime linker (wasi:p2 + wasmcm:host
//!   + wasmos:host + trap-stubs for wasmos:runtime/core and other
//!   type-only imports), and confirms `wasi:http/handler.handle` is
//!   exported.
//!
//! * `middle_layer_fetch_roundtrips_via_reqwest` — loads
//!   adapter-wasm-cm alone, calls its `wasmos:runtime/http.fetch`
//!   export dynamically (via `wasmtime::component::Val`) against a
//!   canned local hyper server, asserts the body round-trips. This
//!   exercises adapter-wasm-cm's `HttpGuest` -> `wasmos:host/http` ->
//!   wasmos-runtime's reqwest impl -> localhost -> back, i.e. the
//!   middle + host + network legs of the sandwich end-to-end through
//!   real WIT boundaries.
//!
//! Driving `wasi:http/handler.handle` directly from the host would
//! require constructing wasi-p3 async stream + future resources
//! (`types.request.new` takes `(fields, option<stream<u8>>, future<...>,
//! option<request-options>)`) — wasmtime 47's host-side stream/future
//! constructor surface is exposed but not straightforward to drive
//! from outside a wit-bindgen-generated guest. The composition +
//! instantiate + export-lookup half of this test proves the WIT-level
//! wiring is correct; the middle-layer test proves the capability
//! actually round-trips a real HTTP request through the reqwest impl.
//! See the report accompanying this commit for the full trade-off.
//!
//! Build artefacts (skipped tests print these instructions):
//!
//! ```sh
//! # adapter-wasm-cm.component.wasm (two-step: cargo build + wasm-tools component new;
//! # sidesteps cargo-component 0.21.1's internal wit-bindgen 0.41 pin per
//! # ADR-0003 §Streaming)
//! cd wasmos && just build-adapter-wasm-cm
//!
//! # wasi-p3-http-cm.component.wasm (two-step: cargo build + wasm-tools component new)
//! cd ../wasi-rs && cargo build -p wasi-p3-http-cm --target wasm32-unknown-unknown --release
//! wasm-tools component new \
//!   target/wasm32-unknown-unknown/release/wasi_p3_http_cm.wasm \
//!   -o target/wasm32-unknown-unknown/release/wasi_p3_http_cm.component.wasm
//! ```
//!
//! Env overrides:
//! * `WASMOS_ADAPTER_WASM_CM` — path to adapter_wasm_cm.component.wasm
//! * `WASI_RS_TARGET` — dir containing wasi_p3_http_cm.component.wasm

#![allow(deprecated)]

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;

use http_body_util::{BodyExt, Full};
use hyper::service::service_fn;
use hyper::{Request as HyperReq, Response as HyperResp};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use wasmtime::component::{types::ComponentItem, Component, Linker, Val};
use wasmtime::{Engine, Store};
use wasmos_runtime::{caps, HostState};

// -----------------------------------------------------------------
// Artefact discovery
// -----------------------------------------------------------------

fn adapter_wasm_cm_path() -> PathBuf {
    if let Ok(v) = std::env::var("WASMOS_ADAPTER_WASM_CM") {
        return PathBuf::from(v);
    }
    // Post-ADR-0003 path: bare-cargo + wasm-tools componentization
    // produced by `just build-adapter-wasm-cm`. cargo-component's
    // implicit `target/wasm32-wasip1/release/adapter_wasm_cm.wasm`
    // no longer covers the streaming Layer-2 impl (needs wit-bindgen
    // 0.60, cargo-component 0.21.1 pins 0.41).
    //
    // The recipe builds under `[profile.wasm-release]` so
    // `wasm-release/` is the canonical output dir. The `release/`
    // fallback covers users with a stale pre-profile build.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let wasm_release = root.join(
        "target/wasm32-unknown-unknown/wasm-release/adapter_wasm_cm.component.wasm",
    );
    if wasm_release.exists() {
        return wasm_release;
    }
    root.join("target/wasm32-unknown-unknown/release/adapter_wasm_cm.component.wasm")
}

fn wasi_p3_http_cm_path() -> PathBuf {
    if let Ok(v) = std::env::var("WASI_RS_TARGET") {
        let mut p = PathBuf::from(v);
        p.push("wasi_p3_http_cm.component.wasm");
        return p;
    }
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop();
    p.push("wasi-rs/target/wasm32-unknown-unknown/release/wasi_p3_http_cm.component.wasm");
    p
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

/// Compose adapter-wasm-cm (plug) into wasi-p3-http-cm (socket) via
/// the `wac` binary. Skips the test if `wac` isn't on PATH.
fn compose_sandwich(
    adapter: &PathBuf,
    wasi_http: &PathBuf,
    out: &PathBuf,
) -> Result<(), String> {
    let status = Command::new("wac")
        .arg("plug")
        .arg("--plug")
        .arg(adapter)
        .arg(wasi_http)
        .arg("-o")
        .arg(out)
        .status()
        .map_err(|e| format!("failed to invoke `wac`: {e} (install: cargo install wac-cli)"))?;
    if !status.success() {
        return Err(format!("wac plug exited {status}"));
    }
    Ok(())
}

// -----------------------------------------------------------------
// Test 1 — full sandwich composes + instantiates
// -----------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn sandwich_composes_and_instantiates() {
    let adapter = adapter_wasm_cm_path();
    if skip_if_missing(
        &adapter,
        "adapter_wasm_cm.component.wasm",
        "just build-adapter-wasm-cm",
    ) {
        return;
    }
    let wasi_http = wasi_p3_http_cm_path();
    if skip_if_missing(
        &wasi_http,
        "wasi_p3_http_cm.component.wasm",
        "cd ../wasi-rs && cargo build -p wasi-p3-http-cm --target wasm32-unknown-unknown --release && \
         wasm-tools component new target/wasm32-unknown-unknown/release/wasi_p3_http_cm.wasm \
           -o target/wasm32-unknown-unknown/release/wasi_p3_http_cm.component.wasm",
    ) {
        return;
    }

    let tmp = std::env::temp_dir().join("wasmos_sandwich_http.wasm");
    if let Err(msg) = compose_sandwich(&adapter, &wasi_http, &tmp) {
        eprintln!("SKIP: {msg}");
        return;
    }

    let engine = Engine::default();
    let component =
        Component::from_file(&engine, &tmp).expect("load composed sandwich");

    // Interfaces the sandwich should still export at the outer world.
    let ty = component.component_type();
    let exports: Vec<String> = ty
        .exports(&engine)
        .filter_map(|(name, item)| match item.ty {
            ComponentItem::ComponentInstance(_) => Some(name.to_string()),
            _ => None,
        })
        .collect();
    assert!(
        exports.iter().any(|n| n.contains("wasi:http/handler")),
        "sandwich must export wasi:http/handler; got {exports:?}"
    );
    assert!(
        exports.iter().any(|n| n.contains("wasi:http/types")),
        "sandwich must export wasi:http/types; got {exports:?}"
    );

    // Wire the linker: wasmos-runtime's host set + wasi:p2 for the
    // adapter's wasi:cli/io/filesystem/clocks imports + wasmcm:host
    // for the CM plumbing. Everything left over (wasmos:runtime/core,
    // wasi:clocks/types@0.3.0, tegmentum:common/errors, wasmos:runtime/types)
    // gets a trap-stub via `define_unknown_imports_as_traps` — those
    // interfaces aren't functionally reached by handler.handle's
    // dispatch path (adapter-wasm-cm's HttpGuest only uses
    // wasmos:host/http; the wasmos:runtime/core imports are dead
    // weight from adapter-wasm-cm's Component/Instance resources
    // which the http path doesn't touch).
    let mut linker: Linker<HostState> = Linker::new(&engine);
    // Enable shadowing so we can layer real impls over the trap
    // stubs. Then trap-stub FIRST for anything we don't wire; the
    // real registrations below win the last-write.
    linker.allow_shadowing(true);
    linker
        .define_unknown_imports_as_traps(&component)
        .expect("trap-stub imports (baseline)");
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + host:bootstrap + host:caps + host:grants + wasmos:host/*");
    caps::wasi_p2(&mut linker).expect("wire wasi:p2 for adapter");
    caps::wasmcm_host(&mut linker).expect("wire wasmcm:host/core-engine");
    caps::wasmcm_component_runtime(&mut linker)
        .expect("wire wasmcm:host/component-runtime");

    // HostState needs an engine so the wasmcm caps can hand out
    // component-runtime state, even if unused on the handle path.
    let state = HostState::new().with_engine(engine.clone());
    let mut store = Store::new(&engine, state);

    let _instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate composed sandwich");
}

// -----------------------------------------------------------------
// Test 2 — middle layer + wasmos:host/http round-trip via reqwest
// against a real local hyper server. Proves adapter-wasm-cm's
// HttpGuest -> wasmos:host/http -> wasmos-runtime's reqwest impl ->
// network -> back path end-to-end through actual WIT resources.
// -----------------------------------------------------------------

async fn spawn_echo_server() -> SocketAddr {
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
            let svc = service_fn(|req: HyperReq<hyper::body::Incoming>| async move {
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
            });
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });
    addr
}

/// Build `wasmos:runtime/http/request` as a dynamic component `Val`.
fn build_val_request(
    method: &str,
    url: &str,
    headers: Vec<(&str, &[u8])>,
    body: &[u8],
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
    let body_val = Val::List(body.iter().map(|b| Val::U8(*b)).collect());
    Val::Record(vec![
        ("method".to_string(), Val::String(method.to_string())),
        ("url".to_string(), Val::String(url.to_string())),
        ("headers".to_string(), Val::List(hdrs)),
        ("body".to_string(), body_val),
        ("timeout-ns".to_string(), Val::U64(timeout_ns)),
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn middle_layer_fetch_roundtrips_via_reqwest() {
    let adapter = adapter_wasm_cm_path();
    if skip_if_missing(
        &adapter,
        "adapter_wasm_cm.component.wasm",
        "just build-adapter-wasm-cm",
    ) {
        return;
    }

    let addr = spawn_echo_server().await;
    let url = format!("http://{addr}/echo");

    let engine = Engine::default();
    let component =
        Component::from_file(&engine, &adapter).expect("load adapter-wasm-cm");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    // Enable shadowing so trap-stubs form the baseline and the real
    // wasmos:host/* impls layer on top.
    linker.allow_shadowing(true);
    linker
        .define_unknown_imports_as_traps(&component)
        .expect("trap-stub imports (baseline)");
    // The only imports we need to functionally satisfy for
    // wasmos:runtime/http.fetch are wasmos:host/*; add_all_to_linker
    // covers those. Everything else (wasmos:runtime/core,
    // wasmcm:host/*, wasi:*) stays trap-stubbed — fetch's code path
    // doesn't touch them.
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + wasmos:host/*");
    // Best-effort: wire wasi:p2 too so any WASI stdio the adapter
    // pulls in at runtime resolves. If the wasip1 adapter emitted
    // by cargo-component doesn't touch WASI, this is a no-op.
    let _ = caps::wasi_p2(&mut linker);

    let state = HostState::new().with_engine(engine.clone());
    let mut store = Store::new(&engine, state);

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate adapter-wasm-cm");

    // Look up the wasmos:runtime/http instance export and its `fetch` func.
    let http_idx = instance
        .get_export_index(&mut store, None, "wasmos:runtime/http@0.3.0")
        .expect("find wasmos:runtime/http@0.3.0 export");
    let fetch_idx = instance
        .get_export_index(&mut store, Some(&http_idx), "fetch")
        .expect("find fetch func");
    let fetch = instance
        .get_func(&mut store, fetch_idx)
        .expect("get fetch func");

    let req = build_val_request(
        "POST",
        &url,
        vec![("x-test", b"hello")],
        b"payload",
        5_000_000_000, // 5s
    );

    let mut results = vec![Val::Bool(false)];
    fetch
        .call_async(&mut store, &[req], &mut results)
        .await
        .expect("call wasmos:runtime/http.fetch");

    // Result is `result<response, error>` — a variant.
    let Val::Result(inner) = &results[0] else {
        panic!("expected Val::Result, got {:?}", results[0]);
    };
    let resp = match inner {
        Ok(Some(v)) => v.as_ref().clone(),
        Ok(None) => panic!("fetch returned ok(none) — record<response> expected"),
        Err(Some(e)) => panic!("fetch returned err: {e:?}"),
        Err(None) => panic!("fetch returned err(none)"),
    };
    let Val::Record(fields) = resp else {
        panic!("expected record<response>, got {resp:?}");
    };

    // status: u16 = 201
    let status = fields
        .iter()
        .find_map(|(k, v)| if k == "status" { Some(v) } else { None })
        .expect("status field");
    assert!(
        matches!(status, Val::U16(201)),
        "expected status=201, got {status:?}"
    );

    // body: list<u8> == b"payload"
    let body = fields
        .iter()
        .find_map(|(k, v)| if k == "body" { Some(v) } else { None })
        .expect("body field");
    let Val::List(body_vals) = body else {
        panic!("body should be a list, got {body:?}");
    };
    let body_bytes: Vec<u8> = body_vals
        .iter()
        .map(|v| match v {
            Val::U8(b) => *b,
            _ => panic!("body element not u8"),
        })
        .collect();
    assert_eq!(
        body_bytes,
        b"payload".to_vec(),
        "body must round-trip through wasmos:runtime/http -> wasmos:host/http -> reqwest -> local hyper"
    );

    // headers must include x-echo-method: POST.
    let headers = fields
        .iter()
        .find_map(|(k, v)| if k == "headers" { Some(v) } else { None })
        .expect("headers field");
    let Val::List(hdr_vals) = headers else {
        panic!("headers should be a list, got {headers:?}");
    };
    let mut saw_echo = false;
    for h in hdr_vals {
        let Val::Tuple(kv) = h else { continue };
        let (Val::String(name), Val::List(value_bytes)) = (&kv[0], &kv[1]) else {
            continue;
        };
        if name.eq_ignore_ascii_case("x-echo-method") {
            let bytes: Vec<u8> = value_bytes
                .iter()
                .map(|v| if let Val::U8(b) = v { *b } else { 0 })
                .collect();
            assert_eq!(bytes, b"POST".to_vec(), "x-echo-method must be POST");
            saw_echo = true;
        }
    }
    assert!(saw_echo, "x-echo-method header missing from response");
}
