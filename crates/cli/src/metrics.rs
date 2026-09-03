//! Prometheus metrics exporter for `wasmos http serve`.
//!
//! Deliberately small: a `Metrics` struct holds a handful of
//! `AtomicU64` counters plus a fixed-bucket histogram of `AtomicU64`s
//! (no locks, no interior mutability beyond atomics), and
//! [`serve_metrics`] runs a bare hyper HTTP/1 listener that dispatches
//! two routes:
//!
//!   * `GET /metrics` — Prometheus text-exposition v0.0.4.
//!   * `GET /health` — literal `"ok"`, so orchestrators (k8s, etc.)
//!     can distinguish process-alive from application-serving.
//!
//! Everything is intentionally reusing the hyper / tokio / http-body-util
//! versions already pinned in `crates/cli/Cargo.toml` — no new deps.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::fmt::Write as _;

use anyhow::{Context, Result};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use tokio::net::TcpListener;
use tracing::{error, info, warn};
use wasmtime_wasi_http::io::TokioIo;

/// Histogram bucket upper bounds (`le`), in milliseconds. Fixed at compile
/// time to keep [`Metrics`] a plain-old-fields struct with zero
/// runtime configuration. `+Inf` is implicit and rendered separately.
const BUCKETS_MS: [u64; 11] = [1, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000];

/// All counters + one fixed-bucket histogram. Cheap to `Arc::clone`.
///
/// Every field is an `AtomicU64` and every mutation goes through
/// `Relaxed` — the metrics snapshot is a best-effort observation, not a
/// synchronization point.
pub struct Metrics {
    requests_total: AtomicU64,
    in_flight: AtomicU64,
    status_2xx: AtomicU64,
    status_4xx: AtomicU64,
    status_5xx: AtomicU64,
    /// Cumulative bucket counts aligned with [`BUCKETS_MS`].
    bucket_counts: [AtomicU64; 11],
    /// `+Inf` bucket: total observations. Also equals `duration_count`.
    bucket_inf: AtomicU64,
    /// Sum of every recorded duration, in whole milliseconds.
    duration_sum_ms: AtomicU64,
    /// Number of observations recorded.
    duration_count: AtomicU64,
    // -----------------------------------------------------------------
    // Gateway-specific session metrics. On `wasmos http serve` these
    // stay at zero (nothing in serve.rs touches them); on
    // `wasmos http gateway` they track the warm-session lifecycle.
    // -----------------------------------------------------------------
    /// Currently-warm sessions. A gauge — set from the registry after
    /// every insert/evict.
    sessions_live: AtomicU64,
    /// Monotonic count of sessions ever created (get_or_create insert).
    sessions_created_total: AtomicU64,
    /// Sessions evicted because they went idle past
    /// `--session-idle-timeout-secs`.
    sessions_evicted_idle_total: AtomicU64,
    /// Sessions evicted to make room under `--max-sessions` (LRU).
    sessions_evicted_lru_total: AtomicU64,
    /// Session ids minted by the gateway (no Cookie / X-Session-Id
    /// present, so we `Set-Cookie` a fresh id back). Distinct from
    /// `sessions_created_total`: a mint that happens to collide with an
    /// existing session would still be counted here.
    session_mint_total: AtomicU64,
}

impl Metrics {
    pub fn new() -> Self {
        Self {
            requests_total: AtomicU64::new(0),
            in_flight: AtomicU64::new(0),
            status_2xx: AtomicU64::new(0),
            status_4xx: AtomicU64::new(0),
            status_5xx: AtomicU64::new(0),
            bucket_counts: [
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
            ],
            bucket_inf: AtomicU64::new(0),
            duration_sum_ms: AtomicU64::new(0),
            duration_count: AtomicU64::new(0),
            sessions_live: AtomicU64::new(0),
            sessions_created_total: AtomicU64::new(0),
            sessions_evicted_idle_total: AtomicU64::new(0),
            sessions_evicted_lru_total: AtomicU64::new(0),
            session_mint_total: AtomicU64::new(0),
        }
    }

    /// Bump `wasmos_sessions_created_total`. Called from
    /// `SessionRegistry::get_or_create` right after a fresh session is
    /// inserted (does NOT fire when an existing session is returned).
    pub fn record_session_created(&self) {
        self.sessions_created_total.fetch_add(1, Ordering::Relaxed);
    }

    /// Bump the appropriate `wasmos_sessions_evicted_total{reason=…}`
    /// counter. `reason` must be `"idle"` or `"lru"`; any other value
    /// is silently ignored (kept `&'static str` to keep the call site
    /// mistake-resistant).
    pub fn record_session_evicted(&self, reason: &'static str) {
        match reason {
            "idle" => {
                self.sessions_evicted_idle_total.fetch_add(1, Ordering::Relaxed);
            }
            "lru" => {
                self.sessions_evicted_lru_total.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }

    /// Bump `wasmos_session_mint_total`. Called every time the gateway
    /// mints a fresh session id (no Cookie / no X-Session-Id).
    pub fn record_session_mint(&self) {
        self.session_mint_total.fetch_add(1, Ordering::Relaxed);
    }

    /// Overwrite the `wasmos_sessions_live` gauge. Called from the
    /// registry after any operation that changes the live-session map
    /// (insert, idle-evict, LRU-evict).
    pub fn set_sessions_live(&self, n: u64) {
        self.sessions_live.store(n, Ordering::Relaxed);
    }

    /// Bump `requests_total` and `requests_in_flight`. Call once at the
    /// top of every dispatched request.
    pub fn record_request_start(&self) {
        self.requests_total.fetch_add(1, Ordering::Relaxed);
        self.in_flight.fetch_add(1, Ordering::Relaxed);
    }

    /// Balance a [`record_request_start`] on the return path: decrement
    /// `requests_in_flight`, bump the appropriate status-class counter,
    /// and record `duration_ms` into the histogram. Statuses outside
    /// 2xx/4xx/5xx (1xx/3xx) intentionally don't map to a labeled
    /// counter — the histogram + `requests_total` still see them.
    pub fn record_request_end(&self, status: u16, duration_ms: u64) {
        self.in_flight.fetch_sub(1, Ordering::Relaxed);
        match status {
            200..=299 => {
                self.status_2xx.fetch_add(1, Ordering::Relaxed);
            }
            400..=499 => {
                self.status_4xx.fetch_add(1, Ordering::Relaxed);
            }
            500..=599 => {
                self.status_5xx.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }

        // Cumulative histogram: every bucket whose upper bound (`le`)
        // is >= the observation gets bumped.
        for (slot, &le) in self.bucket_counts.iter().zip(BUCKETS_MS.iter()) {
            if duration_ms <= le {
                slot.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.bucket_inf.fetch_add(1, Ordering::Relaxed);
        self.duration_sum_ms.fetch_add(duration_ms, Ordering::Relaxed);
        self.duration_count.fetch_add(1, Ordering::Relaxed);
    }

    /// Render the current snapshot in Prometheus text-exposition v0.0.4
    /// format. See
    /// <https://prometheus.io/docs/instrumenting/exposition_formats/>.
    pub fn render_prometheus(&self) -> String {
        let mut out = String::with_capacity(1024);

        // Snapshot atomics up front so the rendered numbers are internally
        // as consistent as we can make them without a lock.
        let requests_total = self.requests_total.load(Ordering::Relaxed);
        let in_flight = self.in_flight.load(Ordering::Relaxed);
        let s2 = self.status_2xx.load(Ordering::Relaxed);
        let s4 = self.status_4xx.load(Ordering::Relaxed);
        let s5 = self.status_5xx.load(Ordering::Relaxed);

        let _ = writeln!(
            out,
            "# HELP wasmos_requests_total Total requests handled by wasmos http serve."
        );
        let _ = writeln!(out, "# TYPE wasmos_requests_total counter");
        let _ = writeln!(out, "wasmos_requests_total {}", requests_total);

        let _ = writeln!(
            out,
            "# HELP wasmos_requests_in_flight Requests currently being handled."
        );
        let _ = writeln!(out, "# TYPE wasmos_requests_in_flight gauge");
        let _ = writeln!(out, "wasmos_requests_in_flight {}", in_flight);

        let _ = writeln!(
            out,
            "# HELP wasmos_response_status_total Responses by HTTP status class."
        );
        let _ = writeln!(out, "# TYPE wasmos_response_status_total counter");
        let _ = writeln!(out, "wasmos_response_status_total{{class=\"2xx\"}} {}", s2);
        let _ = writeln!(out, "wasmos_response_status_total{{class=\"4xx\"}} {}", s4);
        let _ = writeln!(out, "wasmos_response_status_total{{class=\"5xx\"}} {}", s5);

        let _ = writeln!(
            out,
            "# HELP wasmos_request_duration_millis Request duration in milliseconds."
        );
        let _ = writeln!(out, "# TYPE wasmos_request_duration_millis histogram");
        for (slot, le) in self.bucket_counts.iter().zip(BUCKETS_MS.iter()) {
            let n = slot.load(Ordering::Relaxed);
            let _ = writeln!(
                out,
                "wasmos_request_duration_millis_bucket{{le=\"{}\"}} {}",
                le, n
            );
        }
        let inf = self.bucket_inf.load(Ordering::Relaxed);
        let _ = writeln!(
            out,
            "wasmos_request_duration_millis_bucket{{le=\"+Inf\"}} {}",
            inf
        );
        let sum = self.duration_sum_ms.load(Ordering::Relaxed);
        let count = self.duration_count.load(Ordering::Relaxed);
        let _ = writeln!(out, "wasmos_request_duration_millis_sum {}", sum);
        let _ = writeln!(out, "wasmos_request_duration_millis_count {}", count);

        // -------------------------------------------------------------
        // Gateway session lifecycle. Always emitted — on `serve` these
        // are structural zeros (nothing bumps them), on `gateway`
        // they're the interesting numbers.
        // -------------------------------------------------------------
        let sessions_live = self.sessions_live.load(Ordering::Relaxed);
        let sessions_created = self.sessions_created_total.load(Ordering::Relaxed);
        let evicted_idle = self.sessions_evicted_idle_total.load(Ordering::Relaxed);
        let evicted_lru = self.sessions_evicted_lru_total.load(Ordering::Relaxed);
        let mints = self.session_mint_total.load(Ordering::Relaxed);

        let _ = writeln!(
            out,
            "# HELP wasmos_sessions_live Currently-warm gateway sessions."
        );
        let _ = writeln!(out, "# TYPE wasmos_sessions_live gauge");
        let _ = writeln!(out, "wasmos_sessions_live {}", sessions_live);

        let _ = writeln!(
            out,
            "# HELP wasmos_sessions_created_total Total gateway sessions created."
        );
        let _ = writeln!(out, "# TYPE wasmos_sessions_created_total counter");
        let _ = writeln!(out, "wasmos_sessions_created_total {}", sessions_created);

        let _ = writeln!(
            out,
            "# HELP wasmos_sessions_evicted_total Gateway sessions evicted, by reason."
        );
        let _ = writeln!(out, "# TYPE wasmos_sessions_evicted_total counter");
        let _ = writeln!(
            out,
            "wasmos_sessions_evicted_total{{reason=\"idle\"}} {}",
            evicted_idle
        );
        let _ = writeln!(
            out,
            "wasmos_sessions_evicted_total{{reason=\"lru\"}} {}",
            evicted_lru
        );

        let _ = writeln!(
            out,
            "# HELP wasmos_session_mint_total Gateway session ids minted (Set-Cookie)."
        );
        let _ = writeln!(out, "# TYPE wasmos_session_mint_total counter");
        let _ = writeln!(out, "wasmos_session_mint_total {}", mints);

        out
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

/// Bind `addr` and serve `GET /metrics` + `GET /health` on it, forever.
///
/// Runs its own hyper HTTP/1 accept loop — deliberately separate from
/// the app listener so a hung request-handling thread can't stop
/// scrape traffic. Errors on individual connections are logged at
/// `warn`; a bind failure surfaces to the caller.
pub async fn serve_metrics(addr: SocketAddr, metrics: Arc<Metrics>) -> Result<()> {
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding metrics listener {addr}"))?;
    let local = listener.local_addr().unwrap_or(addr);
    info!(%local, "wasmos metrics listening");
    loop {
        let (socket, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                error!(error = %e, "metrics accept failed");
                continue;
            }
        };
        let metrics = metrics.clone();
        tokio::spawn(async move {
            let io = TokioIo::new(socket);
            let svc = service_fn(move |req| {
                let metrics = metrics.clone();
                async move { Ok::<_, Infallible>(handle(req, metrics)) }
            });
            if let Err(e) = http1::Builder::new().serve_connection(io, svc).await {
                warn!(%peer, error = %e, "metrics connection failed");
            }
        });
    }
}

fn handle(
    req: hyper::Request<hyper::body::Incoming>,
    metrics: Arc<Metrics>,
) -> hyper::Response<Full<Bytes>> {
    let method = req.method();
    let path = req.uri().path();
    match (method, path) {
        (&hyper::Method::GET, "/metrics") => {
            // Prometheus text format v0.0.4 — see
            // https://prometheus.io/docs/instrumenting/exposition_formats/.
            let body = metrics.render_prometheus();
            hyper::Response::builder()
                .status(200)
                .header(
                    "content-type",
                    "text/plain; version=0.0.4; charset=utf-8",
                )
                .body(Full::new(Bytes::from(body)))
                .expect("valid response")
        }
        (&hyper::Method::GET, "/health") => hyper::Response::builder()
            .status(200)
            .header("content-type", "text/plain; charset=utf-8")
            .body(Full::new(Bytes::from_static(b"ok")))
            .expect("valid response"),
        _ => hyper::Response::builder()
            .status(404)
            .header("content-type", "text/plain; charset=utf-8")
            .body(Full::new(Bytes::from_static(b"not found")))
            .expect("valid response"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_start_at_zero_and_render() {
        let m = Metrics::new();
        let out = m.render_prometheus();
        assert!(out.contains("wasmos_requests_total 0"));
        assert!(out.contains("wasmos_requests_in_flight 0"));
        assert!(out.contains("wasmos_response_status_total{class=\"2xx\"} 0"));
        assert!(out.contains("wasmos_request_duration_millis_bucket{le=\"1\"} 0"));
        assert!(out.contains("wasmos_request_duration_millis_bucket{le=\"+Inf\"} 0"));
        assert!(out.contains("wasmos_request_duration_millis_sum 0"));
        assert!(out.contains("wasmos_request_duration_millis_count 0"));
    }

    #[test]
    fn start_end_pairing_updates_gauge_and_counters() {
        let m = Metrics::new();
        m.record_request_start();
        m.record_request_start();
        assert_eq!(m.in_flight.load(Ordering::Relaxed), 2);
        m.record_request_end(200, 3);
        m.record_request_end(404, 12);
        assert_eq!(m.in_flight.load(Ordering::Relaxed), 0);
        assert_eq!(m.requests_total.load(Ordering::Relaxed), 2);
        assert_eq!(m.status_2xx.load(Ordering::Relaxed), 1);
        assert_eq!(m.status_4xx.load(Ordering::Relaxed), 1);
        assert_eq!(m.status_5xx.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn histogram_buckets_are_cumulative() {
        let m = Metrics::new();
        // 3ms → 5, 10, 25, ..., +Inf
        m.record_request_end(200, 3);
        // 300ms → 500, 1000, 2500, 5000, +Inf
        m.record_request_end(200, 300);
        // 10000ms → only +Inf
        m.record_request_end(500, 10_000);

        let idx = |le: u64| BUCKETS_MS.iter().position(|&b| b == le).unwrap();
        assert_eq!(m.bucket_counts[idx(1)].load(Ordering::Relaxed), 0);
        assert_eq!(m.bucket_counts[idx(5)].load(Ordering::Relaxed), 1);
        assert_eq!(m.bucket_counts[idx(10)].load(Ordering::Relaxed), 1);
        assert_eq!(m.bucket_counts[idx(250)].load(Ordering::Relaxed), 1);
        assert_eq!(m.bucket_counts[idx(500)].load(Ordering::Relaxed), 2);
        assert_eq!(m.bucket_counts[idx(5000)].load(Ordering::Relaxed), 2);
        assert_eq!(m.bucket_inf.load(Ordering::Relaxed), 3);
        assert_eq!(m.duration_count.load(Ordering::Relaxed), 3);
        assert_eq!(m.duration_sum_ms.load(Ordering::Relaxed), 3 + 300 + 10_000);
    }

    // -----------------------------------------------------------------
    // Gateway session metrics — added when `wasmos http gateway` gained
    // a `--metrics-listen` flag. These pin the naming, per-reason label
    // shape, and gauge semantics so the gateway wiring can't silently
    // regress the shape of what a Prometheus scrape sees.
    // -----------------------------------------------------------------

    #[test]
    fn fresh_metrics_render_includes_session_names_at_zero() {
        // A brand-new Metrics must emit every session-metric line so
        // scrapers (and dashboards / alerts) don't have to distinguish
        // "metric absent" from "metric zero" on gateway startup.
        let m = Metrics::new();
        let out = m.render_prometheus();
        assert!(out.contains("wasmos_sessions_live 0"), "missing gauge: {out}");
        assert!(
            out.contains("wasmos_sessions_created_total 0"),
            "missing counter: {out}"
        );
        assert!(
            out.contains("wasmos_sessions_evicted_total{reason=\"idle\"} 0"),
            "missing idle-evict counter: {out}"
        );
        assert!(
            out.contains("wasmos_sessions_evicted_total{reason=\"lru\"} 0"),
            "missing lru-evict counter: {out}"
        );
        assert!(
            out.contains("wasmos_session_mint_total 0"),
            "missing mint counter: {out}"
        );
        assert!(out.contains("# TYPE wasmos_sessions_live gauge"));
        assert!(out.contains("# TYPE wasmos_sessions_created_total counter"));
        assert!(out.contains("# TYPE wasmos_sessions_evicted_total counter"));
        assert!(out.contains("# TYPE wasmos_session_mint_total counter"));
    }

    #[test]
    fn record_session_created_and_set_sessions_live_update_correctly() {
        // `record_session_created` is monotonic; `set_sessions_live` is
        // an overwrite (a gauge). Two creates + a live count of 2 is
        // the expected shape after inserting two sessions.
        let m = Metrics::new();
        m.record_session_created();
        m.record_session_created();
        m.set_sessions_live(2);
        assert_eq!(m.sessions_created_total.load(Ordering::Relaxed), 2);
        assert_eq!(m.sessions_live.load(Ordering::Relaxed), 2);

        // Simulate one eviction: created stays at 2, live drops to 1.
        m.set_sessions_live(1);
        assert_eq!(m.sessions_created_total.load(Ordering::Relaxed), 2);
        assert_eq!(m.sessions_live.load(Ordering::Relaxed), 1);

        let out = m.render_prometheus();
        assert!(out.contains("wasmos_sessions_created_total 2"));
        assert!(out.contains("wasmos_sessions_live 1"));
    }

    #[test]
    fn record_session_evicted_labels_are_per_reason() {
        // "idle" and "lru" are the only two accepted reasons; anything
        // else (defensive `_ => {}` arm) is silently dropped so a typo
        // in a call site can't corrupt an unrelated counter.
        let m = Metrics::new();
        m.record_session_evicted("idle");
        m.record_session_evicted("idle");
        m.record_session_evicted("lru");
        m.record_session_evicted("bogus"); // ignored
        assert_eq!(m.sessions_evicted_idle_total.load(Ordering::Relaxed), 2);
        assert_eq!(m.sessions_evicted_lru_total.load(Ordering::Relaxed), 1);

        let out = m.render_prometheus();
        assert!(out.contains("wasmos_sessions_evicted_total{reason=\"idle\"} 2"));
        assert!(out.contains("wasmos_sessions_evicted_total{reason=\"lru\"} 1"));
    }

    #[test]
    fn record_session_mint_is_separate_from_request_counters() {
        // A mint is a session-id-generation event, not a request
        // event; the two must not share a counter or a shared
        // increment path (a regression here would over- or
        // under-count depending on which counter the shared code
        // touched).
        let m = Metrics::new();
        m.record_session_mint();
        m.record_session_mint();
        m.record_session_mint();
        assert_eq!(m.session_mint_total.load(Ordering::Relaxed), 3);
        // Request counters MUST remain untouched by mints.
        assert_eq!(m.requests_total.load(Ordering::Relaxed), 0);
        assert_eq!(m.in_flight.load(Ordering::Relaxed), 0);
        assert_eq!(m.sessions_created_total.load(Ordering::Relaxed), 0);

        let out = m.render_prometheus();
        assert!(out.contains("wasmos_session_mint_total 3"));
        assert!(out.contains("wasmos_requests_total 0"));
    }

    #[test]
    fn render_shape_looks_like_prometheus_text() {
        let m = Metrics::new();
        m.record_request_start();
        m.record_request_end(200, 7);
        let out = m.render_prometheus();
        assert!(out.contains("# HELP wasmos_requests_total"));
        assert!(out.contains("# TYPE wasmos_requests_total counter"));
        assert!(out.contains("wasmos_requests_total 1"));
        assert!(out.contains("wasmos_request_duration_millis_count 1"));
        assert!(out.contains("wasmos_request_duration_millis_sum 7"));
        // Every histogram bucket line must be `_bucket{le="..."} N` — no
        // stray `le=` labels sneaking into counters.
        for line in out.lines() {
            if line.contains("wasmos_request_duration_millis_bucket") {
                assert!(line.contains("le=\""));
            }
        }
    }
}
