//! Phase-4 finale, browser lane: browser (chromium via Playwright)
//! source → Wasmtime destination cross-runtime freeze/restore handoff.
//!
//! The same counter component boots on the browser's built-in
//! `WebAssembly` (V8), the same wasmos-host-js provider classes drive
//! it to a known value, the same wasm-continuity `ContinuityEnvelope`
//! wire flies across HTTP, and the same Wasmtime destination restores
//! and re-observes the counter — proving that the workload's logical
//! identity survives an execution-substrate change on both the Node
//! and browser JS lanes.
//!
//! # Orchestration
//!
//! Sibling to `tests/e2e_node_to_wasmtime.rs`, with the extra job of
//! serving the fixture directory over HTTP so the browser can `fetch()`
//! the raw runtime-guest .wasm, the counter guest .wasm, the bundled
//! JS entry, and the harness page. Two hyper listeners:
//!
//!   * "Handoff server" — `wasm_continuity_transport_http::HttpServer::serve_one`
//!     on 127.0.0.1:0 accepts the envelope the browser POSTs at `/handoff`.
//!     Same handler shape as `e2e_node_to_wasmtime.rs`; reused verbatim.
//!   * "Static server" — a tiny hyper svc on 127.0.0.1:0 serves
//!     `application/wasm` for `.wasm`, `application/javascript` for
//!     `.mjs` / `.js`, `text/html` for `.html`. Rooted at
//!     `tests/fixtures/e2e-browser-to-wasmtime/`. Auxiliary route:
//!     `/wasm/wasmcm_runtime_guest.wasm` and
//!     `/wasm/guest_continuity_counter.wasm` — served straight from
//!     their build output paths on disk (the fixture doesn't own a
//!     copy).
//!
//! # Preflight
//!
//! 1. `runtime-guest.wasm` present at the sibling wasm-cm path.
//! 2. `guest_continuity_counter.wasm` present (env-override → scratchpad
//!    → cargo-component build), same resolver as
//!    `e2e_node_to_wasmtime.rs`.
//! 3. `node_modules/` populated (npm install idempotent + slow first
//!    time).
//! 4. `dist/bundle.mjs` present (esbuild bundle; always rebuilt because
//!    bundling is fast and staleness is silent).
//! 5. Playwright chromium installed
//!    (`~/Library/Caches/ms-playwright/chromium*/…/Chromium.app` on
//!    macOS — probed via `npx playwright install chromium` which is
//!    idempotent + slow first time only; the download is ~180 MB so
//!    the preflight prints a clear message before starting).

#![allow(deprecated)]

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::service::service_fn;
use hyper::{Method as HyperMethod, Request as HyperReq, Response as HyperResp, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Builder as TokioRuntimeBuilder;
use uuid::Uuid;

use wasm_continuity::{
    CapabilityRequirement as WcCapabilityRequirement,
    CompatibilityRequirement as WcCompatibilityRequirement,
    ComponentDigest as WcComponentDigest, ComponentIdentity as WcComponentIdentity,
    ContinuityEnvelope as WcContinuityEnvelope, Disposition as WcDisposition,
    EffectState as WcEffectState, EffectStatus as WcEffectStatus, EnvelopeBody as WcEnvelopeBody,
    Generation as WcGeneration, Integrity as WcIntegrity, LogicalEncoding as WcLogicalEncoding,
    LogicalState as WcLogicalState, ReplayPolicy as WcReplayPolicy,
    ResourceState as WcResourceState, WorkloadId as WcWorkloadId,
};
use wasm_continuity_transport_http::{HandoffAck, HttpServer};

use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

use wasmos_runtime::continuity::ContinuityCtx;
use wasmos_runtime::internal::HostState;

// Bindgen for the guest-facing world — identical to the Node lane's
// test file. Gives typed helpers for calling the guest's `restore` +
// `counter.value` exports.
wasmtime::component::bindgen!({
    path: "wit",
    world: "wasmos:continuity/counter-workload",
});

use wasmos::continuity::types as counter_types;

// ---------------------------------------------------------------------------
// Guest .wasm resolution — copy of the resolver from
// e2e_node_to_wasmtime.rs. Cargo integration-test crates are separate,
// and factoring the shared bits out through a `mod common;` on both
// files means one added include compared to a straight duplication — a
// wash for the finale, so we duplicate for velocity.
// ---------------------------------------------------------------------------

const SCRATCHPAD_WASM: &str = "/private/tmp/claude-501/\
-Users-zacharywhitley-git-wasm-continuity/\
cfc16cbb-d91b-4986-8925-3acafe10fc5a/scratchpad/target-guest-counter/\
wasm32-unknown-unknown/release/guest_continuity_counter.wasm";

fn guest_wasm_path() -> &'static PathBuf {
    static CACHED: OnceLock<PathBuf> = OnceLock::new();
    CACHED.get_or_init(resolve_guest_wasm)
}

fn resolve_guest_wasm() -> PathBuf {
    if let Ok(p) = std::env::var("GUEST_CONTINUITY_COUNTER_WASM") {
        let path = PathBuf::from(p);
        assert!(
            path.exists(),
            "GUEST_CONTINUITY_COUNTER_WASM={} does not exist",
            path.display()
        );
        return path;
    }

    let scratchpad = PathBuf::from(SCRATCHPAD_WASM);
    if scratchpad.exists() {
        return scratchpad;
    }

    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let guest_dir = workspace_root.join("examples/guest-continuity-counter");
    assert!(
        guest_dir.exists(),
        "guest crate directory missing: {}",
        guest_dir.display()
    );

    let status = Command::new("cargo")
        .args(["component", "build", "--profile", "wasm-release"])
        .current_dir(&guest_dir)
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "failed to spawn `cargo component build`: {e}. \
                 Is cargo-component installed? Try `cargo install cargo-component`."
            )
        });
    assert!(
        status.success(),
        "`cargo component build` failed for guest-continuity-counter"
    );

    let mut candidates: Vec<PathBuf> = Vec::new();
    // The recipe (`just build-continuity-counter`) builds under the
    // workspace `[profile.wasm-release]`, so `wasm-release/` is the
    // canonical output dir. The `release/` fallback covers users with
    // a stale pre-profile build still on disk.
    if let Some(t) = std::env::var_os("CARGO_TARGET_DIR") {
        candidates.push(
            PathBuf::from(&t)
                .join("wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm"),
        );
        candidates.push(
            PathBuf::from(t)
                .join("wasm32-unknown-unknown/release/guest_continuity_counter.wasm"),
        );
    }
    candidates.push(
        guest_dir.join("target/wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm"),
    );
    candidates.push(
        guest_dir.join("target/wasm32-unknown-unknown/release/guest_continuity_counter.wasm"),
    );
    candidates.push(
        workspace_root
            .join("target/wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm"),
    );
    candidates.push(
        workspace_root.join("target/wasm32-unknown-unknown/release/guest_continuity_counter.wasm"),
    );

    for c in &candidates {
        if c.exists() {
            return c.clone();
        }
    }
    panic!("built guest but couldn't find output in any of these candidates: {candidates:#?}");
}

fn runtime_guest_wasm_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm")
}

// ---------------------------------------------------------------------------
// WIT / wire converters — pulled from e2e_node_to_wasmtime.rs verbatim.
// ---------------------------------------------------------------------------

fn wc_generation_to_wit(g: WcGeneration) -> counter_types::Generation {
    counter_types::Generation { value: g.get() }
}

fn wc_workload_id_to_wit(w: &WcWorkloadId) -> counter_types::WorkloadId {
    let bytes = *w.as_uuid().as_bytes();
    let mut high = [0u8; 8];
    let mut low = [0u8; 8];
    high.copy_from_slice(&bytes[..8]);
    low.copy_from_slice(&bytes[8..]);
    counter_types::WorkloadId {
        high: u64::from_be_bytes(high),
        low: u64::from_be_bytes(low),
    }
}

fn wc_component_digest_to_wit(d: &WcComponentDigest) -> counter_types::ComponentDigest {
    match d {
        WcComponentDigest::Blake3(bytes) => counter_types::ComponentDigest::Blake3(bytes.to_vec()),
    }
}

fn wc_component_identity_to_wit(c: &WcComponentIdentity) -> counter_types::ComponentIdentity {
    counter_types::ComponentIdentity {
        name: c.name.clone(),
        version: c.version.clone(),
        digest: wc_component_digest_to_wit(&c.digest),
    }
}

fn wc_logical_encoding_to_wit(e: &WcLogicalEncoding) -> counter_types::LogicalEncoding {
    match e {
        WcLogicalEncoding::Opaque => counter_types::LogicalEncoding::Opaque,
        WcLogicalEncoding::Json => counter_types::LogicalEncoding::Json,
        WcLogicalEncoding::Postcard => counter_types::LogicalEncoding::Postcard,
        WcLogicalEncoding::Bincode => counter_types::LogicalEncoding::Bincode,
        WcLogicalEncoding::Cbor => counter_types::LogicalEncoding::Cbor,
        WcLogicalEncoding::Custom(s) => counter_types::LogicalEncoding::Custom(s.clone()),
    }
}

fn wc_logical_state_to_wit(s: &WcLogicalState) -> counter_types::LogicalState {
    counter_types::LogicalState {
        encoding: wc_logical_encoding_to_wit(&s.encoding),
        bytes: s.bytes.clone(),
    }
}

fn wc_disposition_to_wit(d: WcDisposition) -> counter_types::Disposition {
    match d {
        WcDisposition::Revalidate => counter_types::Disposition::Revalidate,
        WcDisposition::Recreate => counter_types::Disposition::Recreate,
        WcDisposition::Reconnect => counter_types::Disposition::Reconnect,
        WcDisposition::Reject => counter_types::Disposition::Reject,
        WcDisposition::Reauthorize => counter_types::Disposition::Reauthorize,
    }
}

fn wc_resource_state_to_wit(r: &WcResourceState) -> counter_types::ResourceState {
    counter_types::ResourceState {
        profile: r.profile.clone(),
        logical_id: r.logical_id.clone(),
        disposition: wc_disposition_to_wit(r.disposition),
        profile_state: r.profile_state.clone(),
    }
}

fn wc_effect_status_to_wit(s: WcEffectStatus) -> counter_types::EffectStatus {
    match s {
        WcEffectStatus::NotStarted => counter_types::EffectStatus::NotStarted,
        WcEffectStatus::InFlight => counter_types::EffectStatus::InFlight,
        WcEffectStatus::Completed => counter_types::EffectStatus::Completed,
        WcEffectStatus::Failed => counter_types::EffectStatus::Failed,
        WcEffectStatus::Indeterminate => counter_types::EffectStatus::Indeterminate,
    }
}

fn wc_replay_policy_to_wit(p: WcReplayPolicy) -> counter_types::ReplayPolicy {
    match p {
        WcReplayPolicy::Idempotent => counter_types::ReplayPolicy::Idempotent,
        WcReplayPolicy::Query => counter_types::ReplayPolicy::Query,
        WcReplayPolicy::Compensate => counter_types::ReplayPolicy::Compensate,
        WcReplayPolicy::Never => counter_types::ReplayPolicy::Never,
    }
}

fn wc_effect_state_to_wit(e: &WcEffectState) -> counter_types::EffectState {
    counter_types::EffectState {
        operation_id: e.operation_id.clone(),
        profile: e.profile.clone(),
        resource_id: e.resource.clone(),
        status: wc_effect_status_to_wit(e.status),
        idempotency_key: e.idempotency_key.clone(),
        replay_policy: wc_replay_policy_to_wit(e.replay_policy),
        payload: e.payload.clone(),
    }
}

fn wc_capability_to_wit(c: &WcCapabilityRequirement) -> counter_types::CapabilityRequirement {
    let claims_json = if c.claims.is_null() {
        String::new()
    } else {
        serde_json::to_string(&c.claims).expect("claims value serialisable as JSON")
    };
    counter_types::CapabilityRequirement {
        name: c.name.clone(),
        scope: c.scope.clone(),
        claims_json,
    }
}

fn wc_compatibility_to_wit(
    c: &WcCompatibilityRequirement,
) -> counter_types::CompatibilityRequirement {
    counter_types::CompatibilityRequirement {
        feature: c.feature.clone(),
        minimum_version: c.minimum_version.clone(),
        reason: c.reason.clone(),
    }
}

fn wc_integrity_to_wit(i: &WcIntegrity) -> counter_types::Integrity {
    match i {
        WcIntegrity::Blake3(bytes) => counter_types::Integrity::Blake3(bytes.to_vec()),
    }
}

fn wc_envelope_body_to_wit(b: &WcEnvelopeBody) -> counter_types::EnvelopeBody {
    counter_types::EnvelopeBody {
        envelope_version: b.envelope_version,
        profile_version: counter_types::ProfileVersion {
            value: b.profile_version.0,
        },
        workload_id: wc_workload_id_to_wit(&b.workload_id),
        source_generation: wc_generation_to_wit(b.source_generation),
        component: wc_component_identity_to_wit(&b.component),
        graph_id: b.graph_id.clone(),
        logical_state: wc_logical_state_to_wit(&b.logical_state),
        resource_state: b.resource_state.iter().map(wc_resource_state_to_wit).collect(),
        effect_state: b.effect_state.iter().map(wc_effect_state_to_wit).collect(),
        capability_requirements: b
            .capability_requirements
            .iter()
            .map(wc_capability_to_wit)
            .collect(),
        compatibility_requirements: b
            .compatibility_requirements
            .iter()
            .map(wc_compatibility_to_wit)
            .collect(),
    }
}

fn wc_envelope_to_wit(e: &WcContinuityEnvelope) -> counter_types::ContinuityEnvelope {
    counter_types::ContinuityEnvelope {
        body: wc_envelope_body_to_wit(&e.body),
        integrity: wc_integrity_to_wit(&e.integrity),
    }
}

// ---------------------------------------------------------------------------
// Preflight — fixture npm install, esbuild bundle, playwright browsers.
// ---------------------------------------------------------------------------

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/e2e-browser-to-wasmtime")
}

fn ensure_node_modules_installed(fixture: &Path) {
    let node_modules = fixture.join("node_modules");
    // Sentinels: the wasmos-host-js file: dep + the two dev deps
    // (esbuild + @playwright/test). Any of them missing means the last
    // install attempt was incomplete.
    let sentinels = [
        node_modules
            .join("@tegmentum")
            .join("wasmos-host-js")
            .join("package.json"),
        node_modules.join("esbuild").join("package.json"),
        node_modules.join("@playwright").join("test").join("package.json"),
    ];
    if sentinels.iter().all(|p| p.exists()) {
        return;
    }
    eprintln!(
        "[e2e_browser_to_wasmtime] installing Node dependencies in {}...",
        fixture.display()
    );
    let status = Command::new("npm")
        .arg("install")
        .arg("--no-audit")
        .arg("--no-fund")
        .arg("--silent")
        .current_dir(fixture)
        .status()
        .unwrap_or_else(|e| panic!("failed to spawn `npm install`: {e}"));
    assert!(
        status.success(),
        "`npm install` failed in fixture dir {} — see stderr above",
        fixture.display()
    );
    for sentinel in &sentinels {
        assert!(
            sentinel.exists(),
            "after `npm install`, expected {} to exist",
            sentinel.display()
        );
    }
}

fn ensure_runtime_guest_present() {
    let path = runtime_guest_wasm_path();
    if path.exists() {
        return;
    }
    panic!(
        "missing raw wasmcm_runtime_guest.wasm at {}. \
         Build the sibling wasm-cm checkout with:\n  \
         cargo build -p wasmcm-runtime-guest --release --target wasm32-unknown-unknown \
         --manifest-path /Users/zacharywhitley/git/wasm-cm/Cargo.toml",
        path.display()
    );
}

/// Always run the esbuild bundle before serving — the pipeline is
/// millisecond-fast (~200ms on developer hardware) and staleness
/// otherwise is silent (a source edit that never rebuilds produces a
/// green test that ran the old bundle).
fn ensure_bundle_built(fixture: &Path) {
    let build_script = fixture.join("src").join("build.mjs");
    assert!(
        build_script.exists(),
        "missing bundle build script at {}",
        build_script.display()
    );
    let status = Command::new("node")
        .arg(&build_script)
        .current_dir(fixture)
        .status()
        .unwrap_or_else(|e| panic!("failed to spawn `node src/build.mjs`: {e}"));
    assert!(
        status.success(),
        "esbuild bundle failed in {} — see stderr above",
        fixture.display()
    );
    let bundle = fixture.join("dist").join("bundle.mjs");
    assert!(
        bundle.exists(),
        "after `node src/build.mjs`, expected {} to exist",
        bundle.display()
    );
}

/// Playwright browsers live under `~/Library/Caches/ms-playwright/` on
/// macOS. First-time install downloads ~180 MB; subsequent runs are
/// no-ops. Rather than probing the cache path (fragile across
/// playwright releases — the folder name embeds the browser build id),
/// invoke `npx playwright install chromium` unconditionally: the CLI
/// itself is idempotent and cheap when the binary is already present.
/// We do print a heads-up before the first-run download so the caller
/// doesn't think the test is stuck.
fn ensure_playwright_browsers(fixture: &Path) {
    eprintln!(
        "[e2e_browser_to_wasmtime] ensuring Playwright chromium is installed \
         (first-time download is ~180 MB; subsequent runs are no-ops)..."
    );
    let status = Command::new("npx")
        .arg("--no-install")
        .arg("playwright")
        .arg("install")
        .arg("chromium")
        .current_dir(fixture)
        .status()
        .unwrap_or_else(|e| panic!("failed to spawn `npx playwright install chromium`: {e}"));
    assert!(
        status.success(),
        "`npx playwright install chromium` failed — see stderr above"
    );
}

// ---------------------------------------------------------------------------
// Static file server — tiny hyper listener that serves the fixture
// directory + the two .wasm blobs from their canonical locations.
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct StaticServerRoots {
    fixture: PathBuf,
    runtime_guest_wasm: PathBuf,
    guest_counter_wasm: PathBuf,
    /// The `wasm-continuity` HttpServer::serve_one bind address the
    /// static server proxies POST /handoff to. Same-origin proxy is the
    /// simplest way to sidestep the browser's cross-origin restriction
    /// without teaching the wasm-continuity transport crate to emit
    /// CORS headers (which is out of scope for this fixture).
    handoff_addr: SocketAddr,
}

/// Bind and spawn the static-file server on 127.0.0.1:0. Returns
/// (bound-addr, tokio Runtime handle) — the runtime is owned by the
/// caller so it lives until the test completes; dropping it stops the
/// server.
fn spawn_static_server(roots: StaticServerRoots) -> (SocketAddr, tokio::runtime::Runtime) {
    let runtime = TokioRuntimeBuilder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build static-server tokio runtime");

    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let bound = runtime.block_on(async move {
        let listener = TcpListener::bind(addr).await.expect("bind static server");
        let local = listener.local_addr().expect("local_addr");
        tokio::spawn(async move {
            loop {
                let (stream, _) = match listener.accept().await {
                    Ok(x) => x,
                    Err(_) => return,
                };
                let io = TokioIo::new(stream);
                let roots = roots.clone();
                let svc = service_fn(move |req: HyperReq<hyper::body::Incoming>| {
                    let roots = roots.clone();
                    async move {
                        let resp = serve_route(&roots, req).await;
                        Ok::<_, Infallible>(resp)
                    }
                });
                tokio::spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(io, svc)
                        .await;
                });
            }
        });
        local
    });
    (bound, runtime)
}

/// CORS + COOP/COEP headers added to every response. Wide-open CORS
/// (`*` origin + all methods + all headers) is fine here because the
/// server only ever runs on 127.0.0.1 during a single test — production
/// deployment would tighten these to the site origin.
fn with_common_headers(mut builder: hyper::http::response::Builder) -> hyper::http::response::Builder {
    builder = builder
        .header("access-control-allow-origin", "*")
        .header("access-control-allow-methods", "GET, POST, OPTIONS")
        .header("access-control-allow-headers", "content-type")
        .header("access-control-max-age", "600")
        .header("cross-origin-opener-policy", "same-origin")
        .header("cross-origin-embedder-policy", "require-corp");
    builder
}

/// Route a single request. `/handoff` is proxied to the wasm-continuity
/// HttpServer bound address (same-origin from the browser's POV).
/// Everything under `/wasm/…` maps to the two canonical .wasm blobs.
/// Everything else is a path-safe lookup under the fixture root.
async fn serve_route(
    roots: &StaticServerRoots,
    req: HyperReq<hyper::body::Incoming>,
) -> HyperResp<Full<Bytes>> {
    // OPTIONS preflight for cross-origin POST — respond 204 with CORS
    // headers and no body. Chrome refuses to send the real POST if the
    // preflight isn't handled correctly.
    if req.method() == HyperMethod::OPTIONS {
        return with_common_headers(HyperResp::builder().status(StatusCode::NO_CONTENT))
            .body(Full::new(Bytes::new()))
            .expect("build OPTIONS response");
    }

    let raw_path = req.uri().path().to_string();
    let path_stripped = raw_path.trim_start_matches('/');

    if path_stripped == "handoff" {
        return proxy_to_handoff(roots.handoff_addr, req).await;
    }

    let path = if path_stripped.is_empty() {
        "index.html"
    } else {
        path_stripped
    };

    let resolved: Option<PathBuf> = match path {
        "wasm/wasmcm_runtime_guest.wasm" => Some(roots.runtime_guest_wasm.clone()),
        "wasm/guest_continuity_counter.wasm" => Some(roots.guest_counter_wasm.clone()),
        _ => {
            if path.split('/').any(|c| c == ".." || c.is_empty()) {
                return not_found(&format!("invalid path: {raw_path}"));
            }
            Some(roots.fixture.join(path))
        }
    };

    let file_path = match resolved {
        Some(p) => p,
        None => return not_found(&format!("unmapped path: {raw_path}")),
    };

    match std::fs::read(&file_path) {
        Ok(bytes) => {
            let mime = mime_for(&file_path);
            with_common_headers(HyperResp::builder().status(StatusCode::OK))
                .header("content-type", mime)
                .header("cache-control", "no-store")
                .body(Full::new(Bytes::from(bytes)))
                .expect("build static response")
        }
        Err(e) => not_found(&format!("read {}: {e}", file_path.display())),
    }
}

fn not_found(reason: &str) -> HyperResp<Full<Bytes>> {
    with_common_headers(HyperResp::builder().status(StatusCode::NOT_FOUND))
        .header("content-type", "text/plain; charset=utf-8")
        .body(Full::new(Bytes::from(format!("404: {reason}"))))
        .expect("build 404 response")
}

/// Proxy the incoming POST /handoff to the wasm-continuity HttpServer.
/// Hand-rolled HTTP/1.1 client — the outbound request is a single POST
/// with a JSON body and a single JSON response back, so a full client
/// crate would be overkill. Sidesteps CORS by making the browser-side
/// request same-origin with the page (the wasm-continuity transport
/// doesn't emit CORS headers, and that's a separate crate we mustn't
/// touch here).
async fn proxy_to_handoff(
    handoff_addr: SocketAddr,
    req: HyperReq<hyper::body::Incoming>,
) -> HyperResp<Full<Bytes>> {
    if req.method() != HyperMethod::POST {
        return with_common_headers(HyperResp::builder().status(StatusCode::METHOD_NOT_ALLOWED))
            .body(Full::new(Bytes::from("expected POST")))
            .expect("build 405 response");
    }
    let body_bytes = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(e) => {
            return with_common_headers(
                HyperResp::builder().status(StatusCode::BAD_REQUEST),
            )
            .body(Full::new(Bytes::from(format!(
                "read request body: {e}"
            ))))
            .expect("build 400 response");
        }
    };

    // Build a minimal HTTP/1.1 request. Close on send so the server-side
    // HttpServer::serve_one's `serve_connection` future completes cleanly.
    let request = format!(
        "POST /handoff HTTP/1.1\r\n\
         Host: {host}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {len}\r\n\
         Connection: close\r\n\
         \r\n",
        host = handoff_addr,
        len = body_bytes.len(),
    );

    let mut stream = match TcpStream::connect(handoff_addr).await {
        Ok(s) => s,
        Err(e) => {
            return with_common_headers(
                HyperResp::builder().status(StatusCode::BAD_GATEWAY),
            )
            .body(Full::new(Bytes::from(format!(
                "connect handoff: {e}"
            ))))
            .expect("build 502 response");
        }
    };
    if let Err(e) = stream.write_all(request.as_bytes()).await {
        return with_common_headers(HyperResp::builder().status(StatusCode::BAD_GATEWAY))
            .body(Full::new(Bytes::from(format!("write header: {e}"))))
            .expect("build 502 response");
    }
    if let Err(e) = stream.write_all(&body_bytes).await {
        return with_common_headers(HyperResp::builder().status(StatusCode::BAD_GATEWAY))
            .body(Full::new(Bytes::from(format!("write body: {e}"))))
            .expect("build 502 response");
    }
    let _ = stream.flush().await;

    let mut raw = Vec::with_capacity(1024);
    if let Err(e) = stream.read_to_end(&mut raw).await {
        return with_common_headers(HyperResp::builder().status(StatusCode::BAD_GATEWAY))
            .body(Full::new(Bytes::from(format!("read response: {e}"))))
            .expect("build 502 response");
    }

    // Split status line + headers from body at the first \r\n\r\n.
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4);
    let (status_code, resp_body) = match split {
        Some(header_end) => {
            let header_bytes = &raw[..header_end];
            let body = raw[header_end..].to_vec();
            let status = parse_status(header_bytes).unwrap_or(StatusCode::BAD_GATEWAY);
            (status, body)
        }
        None => (StatusCode::BAD_GATEWAY, raw),
    };

    with_common_headers(HyperResp::builder().status(status_code))
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(resp_body)))
        .expect("build proxied response")
}

/// Parse a status line like `HTTP/1.1 200 OK\r\n...` — best-effort;
/// falls back to 502 on any surprise.
fn parse_status(header_bytes: &[u8]) -> Option<StatusCode> {
    let text = std::str::from_utf8(header_bytes).ok()?;
    let first_line = text.split("\r\n").next()?;
    let code_str = first_line.split(' ').nth(1)?;
    let code: u16 = code_str.parse().ok()?;
    StatusCode::from_u16(code).ok()
}

fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("wasm") => "application/wasm",
        Some("mjs") | Some("js") => "application/javascript; charset=utf-8",
        Some("html") => "text/html; charset=utf-8",
        Some("map") => "application/json",
        Some("css") => "text/css; charset=utf-8",
        _ => "application/octet-stream",
    }
}

// ---------------------------------------------------------------------------
// The test.
// ---------------------------------------------------------------------------

#[test]
fn cross_runtime_handoff_browser_to_wasmtime() {
    let expected_value: u64 = 5;
    let started = Instant::now();

    // Preflight — Node deps, esbuild bundle, playwright browsers, and
    // the two .wasm blobs the browser will fetch.
    let fixture = fixture_dir();
    assert!(
        fixture.join("index.html").exists(),
        "missing fixture index.html at {}",
        fixture.display()
    );
    ensure_runtime_guest_present();
    let _ = guest_wasm_path(); // triggers cargo-component build if needed
    ensure_node_modules_installed(&fixture);
    ensure_bundle_built(&fixture);
    ensure_playwright_browsers(&fixture);

    // Shared slot for the destination's post-restore counter observation.
    let observed_after_restore: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
    let observed_slot = Arc::clone(&observed_after_restore);
    let guest_wasm = guest_wasm_path().clone();

    // Handoff HTTP server — same shape as the Node lane.
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let (handoff_addr, server_join) = HttpServer::serve_one(addr, move |envelope| {
        match run_destination(&guest_wasm, envelope) {
            Ok(value_after_restore) => {
                *observed_slot.lock().unwrap() = Some(value_after_restore);
                let activated = envelope
                    .body
                    .source_generation
                    .next()
                    .expect("source generation overflowed u64");
                HandoffAck::Activated {
                    activated_generation: activated,
                }
            }
            Err(reason) => HandoffAck::Rejected { reason },
        }
    })
    .expect("bind HttpServer");

    // Static file server. Runtime kept in scope until the test ends —
    // dropping it terminates the accept loop. The static server also
    // proxies POST /handoff to the wasm-continuity handoff address so
    // the browser can hit it same-origin (avoiding a cross-origin
    // preflight the wasm-continuity transport doesn't answer).
    let (static_addr, _static_runtime) = spawn_static_server(StaticServerRoots {
        fixture: fixture.clone(),
        runtime_guest_wasm: runtime_guest_wasm_path(),
        guest_counter_wasm: guest_wasm_path().clone(),
        handoff_addr,
    });

    // The browser POSTs here (same-origin with the fixture page); the
    // static server proxies through to the wasm-continuity handoff.
    let browser_visible_handoff_url = format!("http://{static_addr}/handoff");
    eprintln!(
        "[e2e_browser_to_wasmtime] static server on http://{static_addr}, \
         handoff proxied to http://{handoff_addr}/handoff"
    );

    // Drive Playwright. Env-vars mirror what the .spec.mjs file reads.
    let output = Command::new("npx")
        .arg("--no-install")
        .arg("playwright")
        .arg("test")
        .arg("--reporter=list")
        .env("BROWSER_HANDOFF_STATIC_PORT", static_addr.port().to_string())
        .env("BROWSER_HANDOFF_URL", &browser_visible_handoff_url)
        .env("BROWSER_HANDOFF_EXPECTED", expected_value.to_string())
        .current_dir(&fixture)
        .output()
        .expect("spawn `npx playwright test`");

    let dump = || {
        eprintln!("---- playwright stdout ----");
        eprintln!("{}", String::from_utf8_lossy(&output.stdout));
        eprintln!("---- playwright stderr ----");
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
    };

    if !output.status.success() {
        dump();
        panic!(
            "playwright exited with status {:?} — see dumps above",
            output.status
        );
    }

    // Join the handoff server so we observe its outcome before asserting.
    let server_outcome = server_join.join().expect("handoff server panicked");
    let elapsed = started.elapsed();

    match &server_outcome {
        Ok(HandoffAck::Activated {
            activated_generation,
        }) => {
            assert_eq!(
                *activated_generation,
                WcGeneration::new(1),
                "unexpected activated generation on the ack"
            );
        }
        Ok(HandoffAck::Rejected { reason }) => {
            dump();
            panic!("destination rejected the envelope: {reason}");
        }
        Err(e) => {
            dump();
            panic!("handoff server task returned an error: {e}");
        }
    }

    let observed = observed_after_restore
        .lock()
        .unwrap()
        .expect("destination handler never recorded a post-restore counter value");
    assert_eq!(
        observed, expected_value,
        "counter value after restore does not match what the browser froze"
    );

    // Surfaced in --nocapture output for the next agent so future perf
    // baselines can compare against this run.
    eprintln!(
        "[e2e_browser_to_wasmtime] browser->wasmtime handoff completed in {:?} (observed={observed})",
        elapsed
    );
}

// ---------------------------------------------------------------------------
// Destination logic — bit-identical to the Node lane's `run_destination`.
// ---------------------------------------------------------------------------

fn run_destination(guest_wasm: &Path, envelope: &WcContinuityEnvelope) -> Result<u64, String> {
    eprintln!(
        "[e2e_browser_to_wasmtime] destination received source_generation={}",
        envelope.body.source_generation.get()
    );
    let engine = Engine::default();
    let component = Component::from_file(&engine, guest_wasm)
        .map_err(|e| format!("load guest component: {e}"))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::caps::continuity(&mut linker, |s| s)
        .map_err(|e| format!("wire wasmos:continuity/*: {e}"))?;

    let ctx = ContinuityCtx::bootstrap(WcWorkloadId::from_uuid(Uuid::nil()));
    let mut store = Store::new(&engine, HostState::new().with_continuity(ctx));

    let bindings = CounterWorkload::instantiate(&mut store, &component, &linker)
        .map_err(|e| format!("instantiate counter-workload: {e}"))?;

    let wit_envelope = wc_envelope_to_wit(envelope);
    let activated = counter_types::Generation {
        value: envelope
            .body
            .source_generation
            .next()
            .ok_or_else(|| "source generation overflowed u64".to_string())?
            .get(),
    };

    bindings
        .wasmos_continuity_restore()
        .call_restore(&mut store, &wit_envelope, activated)
        .map_err(|e| format!("host-side restore call failed: {e}"))?
        .map_err(|e| format!("guest-side restore returned err: {e:?}"))?;

    let value = bindings
        .wasmos_continuity_counter()
        .call_value(&mut store)
        .map_err(|e| format!("host-side counter.value failed: {e}"))?;
    Ok(value)
}
