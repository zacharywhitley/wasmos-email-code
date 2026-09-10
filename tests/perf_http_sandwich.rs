//! Perf measurement for the Layer-2 HTTP sandwich path.
//!
//! Measures three things against a local hyper echo server:
//!
//! 1. `native_baseline` — reqwest::blocking direct, no wasm. This is
//!    the theoretical floor: the HTTP transaction itself.
//! 2. `sandwich_fetch` — adapter-wasm-cm's `wasmos:runtime/http.fetch`
//!    driven from the host via dynamic component Val. This exercises
//!    adapter-wasm-cm's HttpGuest -> wasmos:host/http -> wasmos-runtime's
//!    reqwest impl end-to-end through real WIT boundaries.
//! 3. `sandwich_instantiate` — one-shot cost to spin up
//!    adapter-wasm-cm in a wasmtime store, so per-call and startup
//!    numbers are cleanly separable.
//!
//! Delta between (1) and (2) is the maximum overhead a Layer-3
//! adapter-wasmtime could reclaim, per ADR-0004: since a revived
//! Layer-3 adapter must also consume `wasmos:host/http` verbatim, its
//! own dispatch cost sets a lower bound on the "savings" of removing
//! Layer-2.
//!
//! Output is a table of per-call min/mean/median/p95 in microseconds.
//! Set `PERF_ITERATIONS=N` to override the default per-phase iteration
//! count (default 100).

use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Full};
use hyper::service::service_fn;
use hyper::{Request as HyperReq, Response as HyperResp};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use wasmos_runtime::{caps, HostState};
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};

// -----------------------------------------------------------------
// Artefact discovery — mirrors e2e_sandwich_http.rs
// -----------------------------------------------------------------

fn adapter_wasm_cm_path() -> PathBuf {
    if let Ok(v) = std::env::var("WASMOS_ADAPTER_WASM_CM") {
        return PathBuf::from(v);
    }
    // Post-ADR-0003 path — see the note in tests/e2e_sandwich_http.rs.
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
// Local echo server (same as e2e_sandwich_http.rs)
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
                let body_bytes = req
                    .into_body()
                    .collect()
                    .await
                    .map(|c| c.to_bytes())
                    .unwrap_or_default();
                let resp = HyperResp::builder()
                    .status(200)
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

// -----------------------------------------------------------------
// Val request builder (matches e2e_sandwich_http.rs)
// -----------------------------------------------------------------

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

// -----------------------------------------------------------------
// Stats
// -----------------------------------------------------------------

struct Stats {
    label: &'static str,
    samples: Vec<Duration>,
}

impl Stats {
    fn new(label: &'static str, capacity: usize) -> Self {
        Self {
            label,
            samples: Vec::with_capacity(capacity),
        }
    }
    fn push(&mut self, d: Duration) {
        self.samples.push(d);
    }
    fn summary(&self) -> String {
        let mut xs: Vec<Duration> = self.samples.clone();
        xs.sort();
        let n = xs.len();
        if n == 0 {
            return format!("{}: no samples", self.label);
        }
        let min = xs[0];
        let max = xs[n - 1];
        let median = xs[n / 2];
        let p95 = xs[((n * 95) / 100).min(n - 1)];
        let sum: Duration = xs.iter().sum();
        let mean = sum / (n as u32);
        format!(
            "{:24} n={:4}  min={:>8.1}us  mean={:>8.1}us  median={:>8.1}us  p95={:>8.1}us  max={:>8.1}us",
            self.label,
            n,
            min.as_secs_f64() * 1e6,
            mean.as_secs_f64() * 1e6,
            median.as_secs_f64() * 1e6,
            p95.as_secs_f64() * 1e6,
            max.as_secs_f64() * 1e6,
        )
    }
    fn mean(&self) -> Duration {
        if self.samples.is_empty() {
            return Duration::ZERO;
        }
        let sum: Duration = self.samples.iter().sum();
        sum / (self.samples.len() as u32)
    }
    fn median(&self) -> Duration {
        if self.samples.is_empty() {
            return Duration::ZERO;
        }
        let mut xs: Vec<Duration> = self.samples.clone();
        xs.sort();
        xs[xs.len() / 2]
    }
}

// -----------------------------------------------------------------
// The perf test
// -----------------------------------------------------------------

// Perf measurement, not a correctness test. Ignored by default so
// `cargo test` stays fast + green. Run manually with:
//   cargo test --release --test perf_http_sandwich -- --ignored --nocapture
//
// Also `#[ignore]` because `reqwest::blocking::Client` internally
// creates a tokio Runtime; when it drops inside this test's own
// `#[tokio::test]` async context, tokio panics with "Cannot drop a
// runtime in a context where blocking is not allowed". Running the
// test under `--ignored` on its own works because the perf harness
// then runs single-threaded, but the panic reliably fires when the
// test executes alongside other integration tests.
#[ignore = "perf measurement — run manually with --ignored"]
#[tokio::test(flavor = "multi_thread")]
async fn perf_http_sandwich_vs_native() {
    let adapter = adapter_wasm_cm_path();
    if skip_if_missing(
        &adapter,
        "adapter_wasm_cm.component.wasm",
        "just build-adapter-wasm-cm",
    ) {
        return;
    }

    let iters: usize = std::env::var("PERF_ITERATIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100);
    let warmup: usize = 5;

    let addr = spawn_echo_server().await;
    let url = format!("http://{addr}/echo");

    // ---------------- native reqwest baseline ----------------
    // Reuse ONE blocking client for connection pooling — same
    // strategy as wasmos-runtime's `http_client()` OnceLock. This
    // makes the comparison apples-to-apples.
    let native_client = reqwest::blocking::Client::builder()
        .build()
        .expect("build reqwest client");

    let native_url = url.clone();
    let native_body: Vec<u8> = b"payload".to_vec();
    let native_stats = tokio::task::spawn_blocking({
        let client = native_client.clone();
        let url = native_url.clone();
        let body = native_body.clone();
        move || -> Stats {
            // Warmup
            for _ in 0..warmup {
                let _ = client
                    .post(&url)
                    .header("x-test", "hello")
                    .body(body.clone())
                    .send()
                    .expect("warmup send")
                    .bytes()
                    .expect("warmup bytes");
            }
            let mut stats = Stats::new("native_reqwest", iters);
            for _ in 0..iters {
                let t = Instant::now();
                let resp = client
                    .post(&url)
                    .header("x-test", "hello")
                    .body(body.clone())
                    .send()
                    .expect("send");
                let _bytes = resp.bytes().expect("bytes");
                stats.push(t.elapsed());
            }
            stats
        }
    })
    .await
    .expect("native task");

    // ---------------- sandwich instantiation ----------------
    // Measure one-shot instantiate cost.
    let engine = Engine::default();
    let component = Component::from_file(&engine, &adapter).expect("load adapter-wasm-cm");

    let mut inst_stats = Stats::new("sandwich_instantiate", 5);
    for _ in 0..5 {
        let mut linker: Linker<HostState> = Linker::new(&engine);
        linker.allow_shadowing(true);
        linker
            .define_unknown_imports_as_traps(&component)
            .expect("trap-stub imports (baseline)");
        wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s)
            .expect("wire wasmos:host/*");
        let _ = caps::wasi_p2(&mut linker);

        let state = HostState::new().with_engine(engine.clone());
        let mut store = Store::new(&engine, state);

        let t = Instant::now();
        let _instance = linker
            .instantiate_async(&mut store, &component)
            .await
            .expect("instantiate");
        inst_stats.push(t.elapsed());
    }

    // ---------------- sandwich per-call ----------------
    let mut linker: Linker<HostState> = Linker::new(&engine);
    linker.allow_shadowing(true);
    linker
        .define_unknown_imports_as_traps(&component)
        .expect("trap-stub imports (baseline)");
    wasmos_runtime::internal::add_all_to_linker(&mut linker, |s| s).expect("wire wasmos:host/*");
    let _ = caps::wasi_p2(&mut linker);

    let state = HostState::new().with_engine(engine.clone());
    let mut store = Store::new(&engine, state);
    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate adapter-wasm-cm");

    let http_idx = instance
        .get_export_index(&mut store, None, "wasmos:runtime/http@0.3.0")
        .expect("find wasmos:runtime/http@0.3.0");
    let fetch_idx = instance
        .get_export_index(&mut store, Some(&http_idx), "fetch")
        .expect("find fetch");
    let fetch = instance
        .get_func(&mut store, fetch_idx)
        .expect("get fetch func");

    let req = build_val_request(
        "POST",
        &url,
        vec![("x-test", b"hello")],
        b"payload",
        5_000_000_000,
    );

    // Warmup — wasmtime 47's `call_async` already handles post-return
    // internally; `post_return_async` is a deprecated no-op (see
    // wasmtime/runtime/component/func.rs line 546).
    for _ in 0..warmup {
        let mut out = vec![Val::Bool(false)];
        fetch
            .call_async(&mut store, &[req.clone()], &mut out)
            .await
            .expect("warmup fetch");
    }

    let mut sandwich_stats = Stats::new("sandwich_fetch", iters);
    for _ in 0..iters {
        let mut out = vec![Val::Bool(false)];
        let t = Instant::now();
        fetch
            .call_async(&mut store, &[req.clone()], &mut out)
            .await
            .expect("fetch");
        sandwich_stats.push(t.elapsed());
    }

    // ---------------- report ----------------
    eprintln!();
    eprintln!("=========== HTTP sandwich perf ===========");
    eprintln!("{}", native_stats.summary());
    eprintln!("{}", sandwich_stats.summary());
    eprintln!("{}", inst_stats.summary());

    let native_mean = native_stats.mean();
    let sandwich_mean = sandwich_stats.mean();
    let native_median = native_stats.median();
    let sandwich_median = sandwich_stats.median();

    let overhead_us_mean = sandwich_mean.as_secs_f64() * 1e6 - native_mean.as_secs_f64() * 1e6;
    let overhead_us_median =
        sandwich_median.as_secs_f64() * 1e6 - native_median.as_secs_f64() * 1e6;
    let overhead_pct_mean = (overhead_us_mean / (native_mean.as_secs_f64() * 1e6)) * 100.0;
    let overhead_pct_median = (overhead_us_median / (native_median.as_secs_f64() * 1e6)) * 100.0;

    eprintln!();
    eprintln!(
        "Layer-2 overhead vs native (mean):   +{:.1} us  ({:+.1}%)",
        overhead_us_mean, overhead_pct_mean
    );
    eprintln!(
        "Layer-2 overhead vs native (median): +{:.1} us  ({:+.1}%)",
        overhead_us_median, overhead_pct_median
    );
    eprintln!("==========================================");
    eprintln!();

    // Sanity: fetch actually worked (non-zero latency, sub-second).
    assert!(
        sandwich_mean > Duration::from_micros(1),
        "unrealistically fast"
    );
    assert!(
        sandwich_mean < Duration::from_secs(1),
        "unrealistically slow"
    );
}
