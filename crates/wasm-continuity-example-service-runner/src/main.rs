//! Envelope receiver binary — the smallest composition that turns
//! `wasm-continuity-transport-http` + `EnvelopeSink` + `JsonlAuditSink`
//! into a long-running service you can `docker compose up` or drop under
//! `systemd`.
//!
//! Configuration is entirely environment-driven so container/unit files
//! do not need a bespoke config format:
//!
//! * `WCS_BIND_ADDR`       — socket to listen on for handoffs.
//!   Default `0.0.0.0:8080`.
//! * `WCS_ADMIN_BIND_ADDR` — socket for `/healthz` and `/metrics`.
//!   Default `0.0.0.0:9090`.
//! * `WCS_ENVELOPE_DIR`    — directory sealed envelopes are persisted
//!   into. Default `./envelopes`.
//! * `WCS_AUDIT_PATH`      — JSONL audit log path.
//!   Default `./audit.jsonl`.
//!
//! The binary loops on [`HttpServer::serve_one`] — the underlying HTTP
//! transport is single-shot per bind (see the crate-level notes on
//! `wasm-continuity-transport-http`). Between iterations the server
//! rebinds the same socket; because the server always sends its response
//! before the client closes, the socket does not linger in `TIME_WAIT`
//! on the listen side and the rebind succeeds on all mainstream
//! platforms. Concurrency is one handoff at a time — this is a
//! demonstration receiver, not a production event ingestor.
//!
//! What this binary does per accepted envelope:
//!
//! 1. `wasm-continuity-transport-http` verifies the envelope integrity
//!    digest before invoking the handler closure.
//! 2. The handler writes the sealed envelope atomically to
//!    `<envelope_dir>/<workload_id>.envelope` via
//!    [`EnvelopeSink`].
//! 3. The handler returns `HandoffAck::Activated { activated_generation
//!    = source_generation + 1 }` so source-side callers see a canonical
//!    ack shape and can commit their fence.
//! 4. The metrics counters are updated based on the outcome of the
//!    handoff — see the `metrics` module for the exposed families.
//!
//! Alongside the handoff loop the binary spins up a small blocking
//! admin server ([`admin`]) that answers `GET /healthz` and
//! `GET /metrics`. It runs on its own port so that
//! `wasm-continuity-transport-http` — which is single-shot per bind and
//! only knows `/handoff` — does not have to grow multiplexing logic.
//!
//! TLS on `/handoff` is enabled when both `WCS_TLS_CERT_PATH` and
//! `WCS_TLS_KEY_PATH` point at PEM files (see [`TlsConfig`]). Setting
//! exactly one of the two is a boot-time error — this binary refuses
//! to start plaintext when a partial TLS config is present, on the
//! theory that "I asked for TLS and got HTTP" is the worst failure
//! mode. The admin endpoints (`/healthz`, `/metrics`) still run
//! plaintext today because they use a hand-rolled std-only HTTP
//! server; put them behind a firewall or a TLS-terminating proxy.
//!
//! Deliberately not included: the full driver-side restore path (the
//! binary does not know which `ResourceProfile`s to construct for
//! arbitrary workloads), TLS on the admin endpoint (separate crate
//! refactor), and any multi-tenant hardening. All three are called
//! out in `docs/deployment.md`.

#![forbid(unsafe_code)]

mod admin;
mod metrics;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use wasm_continuity::Generation;
use wasm_continuity_driver::JsonlAuditSink;
use wasm_continuity_example_durable_continuation::EnvelopeSink;
use wasm_continuity_transport_http::{
    tls_config_from_env, HandoffAck, HttpServer, HttpTransportError, TlsConfig,
};

use crate::metrics::{Metrics, RejectReason};

const DEFAULT_BIND_ADDR: &str = "0.0.0.0:8080";
const DEFAULT_ADMIN_BIND_ADDR: &str = "0.0.0.0:9090";
const DEFAULT_ENVELOPE_DIR: &str = "./envelopes";
const DEFAULT_AUDIT_PATH: &str = "./audit.jsonl";

fn main() -> ExitCode {
    let bind_addr: SocketAddr = match parse_addr("WCS_BIND_ADDR", DEFAULT_BIND_ADDR) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let admin_bind_addr: SocketAddr =
        match parse_addr("WCS_ADMIN_BIND_ADDR", DEFAULT_ADMIN_BIND_ADDR) {
            Ok(a) => a,
            Err(code) => return code,
        };
    let envelope_dir: PathBuf = std::env::var("WCS_ENVELOPE_DIR")
        .unwrap_or_else(|_| DEFAULT_ENVELOPE_DIR.to_string())
        .into();
    let audit_path: PathBuf = std::env::var("WCS_AUDIT_PATH")
        .unwrap_or_else(|_| DEFAULT_AUDIT_PATH.to_string())
        .into();

    if let Err(e) = std::fs::create_dir_all(&envelope_dir) {
        eprintln!(
            "cannot create envelope directory {}: {e}",
            envelope_dir.display()
        );
        return ExitCode::from(2);
    }
    if let Some(parent) = audit_path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!(
                    "cannot create audit log directory {}: {e}",
                    parent.display()
                );
                return ExitCode::from(2);
            }
        }
    }
    // Opening the audit sink up front proves the log destination is
    // writable before the service accepts its first handoff. This binary
    // does not itself invoke the driver's freeze/restore path (which is
    // where lifecycle events are emitted); embedders that wire a
    // `Substrate` inside a real workload should pass the same sink into
    // `Substrate::with_audit`.
    let _audit = match JsonlAuditSink::open(&audit_path) {
        Ok(sink) => sink,
        Err(e) => {
            eprintln!("cannot open audit log {}: {e}", audit_path.display());
            return ExitCode::from(2);
        }
    };

    let metrics = Metrics::new();
    // TLS is opt-in via matched env vars — see the crate-level docs.
    // A partial config (exactly one of the two set) is rejected at
    // boot so operators don't accidentally serve plaintext when they
    // asked for TLS.
    let tls = match tls_config_from_env("WCS_TLS_CERT_PATH", "WCS_TLS_KEY_PATH") {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("TLS config invalid: {e}");
            return ExitCode::from(2);
        }
    };

    // Spin the admin surface up on its own thread before we start
    // accepting handoffs. If the admin bind fails, log the reason and
    // continue: metrics are useful but not load-bearing for correctness.
    {
        let metrics = metrics.clone();
        std::thread::Builder::new()
            .name("wcs-admin".into())
            .spawn(move || {
                if let Err(e) = admin::serve_forever(admin_bind_addr, &metrics) {
                    eprintln!("admin endpoint on {admin_bind_addr} failed: {e}");
                }
            })
            .expect("failed to spawn admin thread");
    }

    let handoff_scheme = if tls.is_some() { "https" } else { "http" };
    eprintln!(
        "wasm-continuity-service-runner ready\n  \
         handoff : {handoff_scheme}://{bind_addr}/handoff{tls_note}\n  \
         admin   : http://{admin_bind_addr}/healthz\n  \
                   http://{admin_bind_addr}/metrics\n  \
         envelopes: {}\n  \
         audit    : {}",
        envelope_dir.display(),
        audit_path.display(),
        tls_note = if tls.is_some() { " (TLS)" } else { "" },
    );

    let metrics = Arc::new(metrics);
    run_handoff_loop(bind_addr, &envelope_dir, &metrics, tls.as_ref())
}

/// Loop forever accepting one handoff at a time. Extracted from `main`
/// so `main` stays under the workspace's clippy line-count budget and
/// so the two error surfaces (bind failure vs handoff outcome) can be
/// reasoned about in isolation.
fn run_handoff_loop(
    bind_addr: SocketAddr,
    envelope_dir: &std::path::Path,
    metrics: &Arc<Metrics>,
    tls: Option<&TlsConfig>,
) -> ExitCode {
    loop {
        let dir = envelope_dir.to_path_buf();
        let handler_metrics = Arc::clone(metrics);
        let handler = move |envelope: &wasm_continuity::ContinuityEnvelope| {
            handle_envelope(envelope, &dir, &handler_metrics)
        };
        let serve_result = match tls {
            Some(cfg) => HttpServer::serve_one_with_tls(bind_addr, cfg, handler),
            None => HttpServer::serve_one(bind_addr, handler),
        };
        let (_bound, join) = match serve_result {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("bind on {bind_addr} failed: {e}");
                return ExitCode::from(1);
            }
        };
        match join.join() {
            Ok(Ok(HandoffAck::Activated {
                activated_generation,
            })) => {
                eprintln!(
                    "handoff acked: Activated {{ activated_generation: {activated_generation:?} }}"
                );
            }
            Ok(Ok(ack @ HandoffAck::Rejected { .. })) => {
                // Handler ran and returned Rejected — e.g. sink write
                // failed. Different bucket from integrity failures
                // (which never invoke the handler).
                metrics.record_rejected(RejectReason::Other);
                eprintln!("handoff acked: {ack:?}");
            }
            Ok(Err(HttpTransportError::IntegrityFailure)) => {
                metrics.record_rejected(RejectReason::IntegrityMismatch);
                eprintln!("handoff failed: envelope integrity check failed");
            }
            Ok(Err(e)) => {
                metrics.record_rejected(RejectReason::Other);
                eprintln!("handoff failed: {e}");
            }
            Err(_) => {
                metrics.record_rejected(RejectReason::Other);
                eprintln!("handoff worker panicked");
            }
        }
    }
}

/// Persist one envelope and return the ack shape the transport should
/// send back. Extracted from the closure passed to `serve_one` so both
/// the successful-persist metric bump and the error-shaped rejection
/// live in one place.
fn handle_envelope(
    envelope: &wasm_continuity::ContinuityEnvelope,
    envelope_dir: &std::path::Path,
    metrics: &Metrics,
) -> HandoffAck {
    let workload_id = envelope.body.workload_id;
    let next_gen = envelope
        .body
        .source_generation
        .next()
        .unwrap_or_else(|| Generation::new(1));
    let path = envelope_dir.join(format!("{workload_id}.envelope"));
    let sink = EnvelopeSink::new(&path);
    match sink.write(envelope) {
        Ok(()) => {
            // Read back the on-disk size for the histogram — that is
            // what a scraper cares about and it avoids pulling in
            // serde_json just for a byte count. If the metadata call
            // races (someone rotated the file), fall back to zero so
            // metrics never crash the handler.
            let bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
            metrics.record_persisted(&workload_id.to_string(), bytes);
            HandoffAck::Activated {
                activated_generation: next_gen,
            }
        }
        Err(e) => HandoffAck::Rejected {
            reason: format!("could not persist envelope: {e}"),
        },
    }
}

/// Parse a socket-address env var, printing a caller-friendly error and
/// returning the exit code to propagate on failure. Kept out of `main`
/// so the top-level flow doesn't repeat the same 8-line match twice.
fn parse_addr(var: &str, default: &str) -> Result<SocketAddr, ExitCode> {
    let raw = std::env::var(var).unwrap_or_else(|_| default.to_string());
    raw.parse().map_err(|e| {
        eprintln!("{var} is not a valid socket address: {e}");
        ExitCode::from(2)
    })
}
