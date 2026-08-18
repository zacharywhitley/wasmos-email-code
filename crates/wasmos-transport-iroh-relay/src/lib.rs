//! wasmos-transport-iroh-relay — ADR-0025 §Wasm-hosted relay / §S7.
//!
//! Ships (eventually) a `wasm32-wasip2` cdylib that implements the
//! iroh DERP relay protocol as an ordinary wasmos guest. The relay
//! runs on any wasmos instance the fabric elects — browser tabs,
//! edge nodes, or dedicated relay nodes — so the mesh's relay tier
//! is itself a wasmos scheduling problem rather than an
//! infrastructure one. See
//! [`docs/adr/ADR-0025-identity-addressed-transport.md`] §Wasm-hosted
//! relay for the full rationale.
//!
//! # S7 status: native path landed, wasm-guest path still gated
//!
//! ## Native (this file's `native` module, feature `iroh-relay`)
//!
//! `iroh-relay 1.0.3` cleared the earlier native-compile blocker
//! (`curve25519-dalek 5.0.0-pre.1` → `digest::crypto_common` missing);
//! the [`RelayCore::run`] wire-up now spawns a real
//! `iroh_relay::server::Server`, stamps `started_monotonic_ns` on the
//! stats snapshot, and races the supervisor's `join()` against a
//! `tokio::sync::Notify` shutdown signal via `tokio::select!`. A
//! native embedder holding a `RelayCore` can start / stop the relay
//! cooperatively; the underlying `Server` accepts DERP-framed peer
//! connections and forwards without further glue here. Two in-process
//! smoke tests (see the `tests` module at the bottom of `native`)
//! exercise spawn+shutdown and idempotent-shutdown on a random
//! loopback port.
//!
//! Deliberately kept minimal: no TLS, no QUIC, no rate-limits, no
//! custom access control. Embedders wanting a hardened relay wrap
//! [`RelayCore::run`] and pass a customised `ServerConfig` themselves
//! (this crate is the composition seam, not the config surface).
//!
//! ## Wasm-guest (this file's `component` module)
//!
//! Still gated. `iroh-relay`'s transitive `quinn` + `rustls` +
//! `tokio-multi-thread` graph does not compile for `wasm32-wasip2`,
//! and no upstream branch attempts that rebuild. When it clears,
//! the guest module can call the same [`RelayCore`] verbatim — the
//! spawn/select shape is portable. See the crate `Cargo.toml`
//! top-of-file comment §Blocker 2 for the specifics.
//!
//! # What is wired
//!
//! - The `[workspace]` isolation pattern (own workspace root +
//!   top-level `exclude` entry) so `cargo check --workspace`
//!   ignores this crate the same way it ignores
//!   `wasmos-chronos-guest` and `wasmos-audit-provider`.
//! - The WIT world (`wit/world.wit`) declaring the three imports and
//!   the one export the ADR calls out.
//! - The exported control interface WIT
//!   (`wit/deps/wasmos-transport/relay-control.wit`), authored fresh
//!   in this crate. Fields cover the operational surface chronos's
//!   elastic relay tier needs: `stats()`, `shutdown()`,
//!   `active-peer-count()`.
//! - The native-only [`RelayCore`] scaffold (below) that would host
//!   `iroh-relay`'s server in a native embedder — useful as a
//!   stepping stone for a native-relay embedder that predates the
//!   wasm-guest rebuild.
//!
//! # What is NOT wired
//!
//! - `wit_bindgen::generate!` — the world imports `wasi:sockets/tcp`
//!   which is not vendored under `wit/deps/`. Vendoring the full
//!   wasi-sockets tree is a follow-up; until it lands, bindgen would
//!   fail to resolve the import. The world file is otherwise complete
//!   and matches the ADR shape verbatim.
//! - The actual DERP framing forwarder. `iroh-relay::server::Server`
//!   is the intended anchor point; on native it accepts peer
//!   connections and forwards DERP-framed bytes without further
//!   glue. On wasm-guest the accept surface is the imported
//!   `wasmos:host/network.connection` resource — the loop would
//!   `recv()` DERP-framed chunks, parse the destination peer
//!   identifier, and `send()` on the outbound connection. That loop
//!   is `todo!()` here.
//! - Keepalive scheduling via the imported `wasmos:host/timers`.
//!   Sketch: a per-peer wake-up wheel driven by
//!   `wait-until-nanos(now + keepalive_interval)`; on wake, emit a
//!   DERP ping frame and reschedule.
//! - Pure-TCP DERP fallback via `wasi:sockets/tcp`. The upstream
//!   `iroh-relay` crate exposes no public entry point that lets an
//!   external listener hand raw TCP bytes into the relay's protocol
//!   state machine — the server owns its own listener. Until that
//!   surface exists (or a fork exposes it), the wasm-guest side
//!   returns "unsupported" for the fallback path. See
//!   [`RelayCore::accept_tcp_fallback`].
//!
//! # Deliberately NOT depending on `iroh` (client surface)
//!
//! Per ADR-0025 §Wasm-hosted relay §Dependency shape, this crate
//! depends on `iroh-relay` (the server-only surface) and **NOT** on
//! `iroh` (the client surface with `iroh-net`, hole-punching, QUIC
//! endpoint, etc.). A relay's job is bounded: accept, forward, ping.
//! It does not initiate connections, does not discover peers, does
//! not maintain a NodeId of its own beyond an ephemeral session
//! identifier for peers to address each other with.
//!
//! Keeping the dep graph strictly server-only means this workload's
//! `cargo build --target wasm32-wasip2` graph is a proper subset of
//! `wasmos-transport-iroh`'s (the S2 client-side provider crate) —
//! whatever platform work makes the relay build for wasm also makes
//! the client build for wasm.

#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![cfg_attr(target_family = "wasm", allow(dead_code))]

// -----------------------------------------------------------------
// Native relay scaffold.
//
// Gated on the off-by-default `iroh-relay` feature so a plain
// `cargo check` (no features) succeeds even when the current
// iroh-relay/curve25519-dalek pair fails to compile (see Cargo.toml
// top-of-file "S7 reality-check status" block). Enable via
// `--features iroh-relay` once a downstream embedder pins a working
// iroh-relay minor.
//
// On wasm32-wasip2 this whole module is elided regardless of
// features; the wasm side lives in the sibling `component` module
// below.
// -----------------------------------------------------------------

#[cfg(all(not(target_family = "wasm"), feature = "iroh-relay"))]
mod native {
    use std::{net::SocketAddr, sync::Arc};

    use iroh_relay::server::{RelayConfig, Server, ServerConfig};
    use thiserror::Error;
    use tokio::sync::Notify;

    /// Structured error returned by the native relay orchestrator.
    ///
    /// The wasm-guest surface (once wired) will surface these as
    /// runtime traps or as `wasmos:host/network.network-error`
    /// variants depending on where they surface — the native side
    /// simply propagates them for the embedder to log.
    #[derive(Debug, Error)]
    pub enum RelayError {
        /// Underlying `iroh-relay` server produced an error the
        /// orchestrator has no policy for. String is opaque; do not
        /// pattern-match on it. Feeds `RelayStats::last_error`
        /// once that field is added.
        #[error("iroh-relay server failure: {0}")]
        Server(String),

        /// The pure-TCP fallback path (`wasi:sockets/tcp` on the
        /// wasm side; a plain `TcpListener` here) hit a case
        /// upstream `iroh-relay` does not expose an entry point
        /// for. See `RelayCore::accept_tcp_fallback` for the exact
        /// blocker.
        #[error("pure-TCP DERP fallback is unsupported in the S7 scaffold: {reason}")]
        TcpFallbackUnsupported {
            /// Human-readable description of the specific missing
            /// entry point.
            reason: &'static str,
        },

        /// A `shutdown()` request arrived while the server was
        /// still initializing. Idempotent: safe to retry once
        /// `RelayCore::run` has emitted the "ready" signal.
        #[error("relay not yet ready — retry after start-up completes")]
        NotReady,
    }

    /// Snapshot of live relay state. Mirrors the WIT
    /// `wasmos:transport/relay-control.relay-stats` record field-
    /// for-field so the wasm-guest export code (once wired) can
    /// map it with a straight `From` impl.
    ///
    /// Held behind an `Arc<Mutex<RelayStats>>` inside
    /// [`RelayCore`]; the bookkeeping loop mutates in place under
    /// the lock, and `stats()` clones for callers.
    #[derive(Debug, Default, Clone)]
    pub struct RelayStats {
        /// See WIT `relay-stats.active-peers`.
        pub active_peers: u32,

        /// See WIT `relay-stats.total-connects-since-start`.
        pub total_connects_since_start: u64,

        /// See WIT `relay-stats.total-disconnects-since-start`.
        pub total_disconnects_since_start: u64,

        /// See WIT `relay-stats.bytes-forwarded-since-start`.
        pub bytes_forwarded_since_start: u64,

        /// See WIT `relay-stats.started-monotonic-ns`.
        pub started_monotonic_ns: u64,
    }

    /// The native relay's orchestration handle. Owns:
    ///
    /// - the `iroh-relay` server instance (once wired) that runs
    ///   the DERP wire protocol;
    /// - the per-peer bookkeeping map that backs
    ///   [`active_peer_count`](Self::active_peer_count);
    /// - the shutdown signal the exported `shutdown` verb triggers.
    ///
    /// The wasm-guest side (see the `component` module below)
    /// re-uses this type verbatim once `iroh-relay` compiles for
    /// `wasm32-wasip2` — every `todo!()` there gets replaced with a
    /// call through this handle.
    pub struct RelayCore {
        /// Shared, lock-protected stats snapshot. Cloned on every
        /// `stats()` call; the lock is held only for the clone.
        stats: Arc<std::sync::Mutex<RelayStats>>,
        /// Shutdown signal — `run()` awaits `notified()`; `shutdown()`
        /// calls `notify_one()`. tokio's `Notify::notify_one` buffers
        /// one permit if no waiter is listening yet, so calling
        /// `shutdown()` before `run()` starts is a valid start-then-
        /// stop pattern and yields immediately when `run()` reaches
        /// its select.
        shutdown_signal: Arc<Notify>,
    }

    impl RelayCore {
        /// Construct a fresh, un-started relay core. Bookkeeping
        /// starts at zero; `started_monotonic_ns` is stamped by
        /// [`Self::run`] when `iroh-relay`'s `Server::spawn` returns.
        #[must_use]
        pub fn new() -> Self {
            Self {
                stats: Arc::new(std::sync::Mutex::new(RelayStats::default())),
                shutdown_signal: Arc::new(Notify::new()),
            }
        }

        /// Spawn the relay's HTTP-only DERP server bound to
        /// `http_bind_addr` and drive it to completion. Returns when
        /// either (a) [`Self::shutdown`] fires the shutdown signal or
        /// (b) the underlying `iroh-relay` supervisor exits on its own.
        ///
        /// # ADR-0025 §S7 landing
        ///
        /// This is the S7 native wire-up. `iroh-relay 1.0.3` cleared
        /// the earlier native-compile blocker (transitive
        /// `curve25519-dalek 5.0.0-pre.1` → `digest::crypto_common`
        /// missing); we now build a real `Server` and race its
        /// supervisor against our shutdown signal via `tokio::select!`.
        /// TLS + QUIC + rate limits + access control are left at the
        /// crate defaults (`AllowAll`, no TLS, no QUIC) — embedders
        /// wanting a hardened relay wrap this call and pass a
        /// customised `ServerConfig` themselves; the wire-up here is
        /// the smallest thing that actually forwards DERP frames.
        ///
        /// The wasm-guest side stays `todo!()` — `iroh-relay`'s
        /// `quinn` + `rustls` + `tokio-multi-thread` dep graph does
        /// not build for `wasm32-wasip2`, and the S7 §Blocker 2 in
        /// this crate's `Cargo.toml` header holds. When that clears,
        /// the guest module can call this same [`RelayCore`] verbatim.
        ///
        /// # Errors
        ///
        /// - `Server::spawn` failed (bind conflict, TLS misconfig if
        ///   an embedder passed one, …) — mapped to
        ///   [`RelayError::Server`].
        /// - Supervisor task exited with an error — same mapping.
        pub async fn run(&self, http_bind_addr: SocketAddr) -> Result<(), RelayError> {
            // `ServerConfig` is `#[non_exhaustive]` on the iroh-relay
            // side, so the struct literal path is closed to us —
            // Default::default() + field assignment is the sanctioned
            // construction shape. Leaves `metrics_addr` (gated behind
            // iroh-relay's own `metrics` feature) untouched at its
            // default `None`, and stays forward-compatible if future
            // iroh-relay minors add more fields.
            let mut cfg = ServerConfig::default();
            cfg.relay = Some(RelayConfig::new(http_bind_addr));
            cfg.quic = None;
            let mut server = Server::spawn(cfg)
                .await
                .map_err(|e| RelayError::Server(format!("spawn: {e}")))?;

            // Stamp start-time on stats. Use wall-clock ns since
            // wasmos has no ambient monotonic-epoch handle here; the
            // WIT field is documented as "wall-clock ns since Unix
            // epoch" on this crate's `relay-control.wit`.
            if let Ok(mut s) = self.stats.lock() {
                s.started_monotonic_ns = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| {
                        u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
                    });
            }

            // Race: explicit shutdown signal vs. supervisor exit.
            // `Server::join(&mut self)` mutably borrows for the await;
            // when the shutdown arm wins, `select!` cancels the join
            // future, releasing the borrow so the follow-up
            // `server.shutdown()` can move `server`.
            let join_outcome: Option<Result<Result<(), _>, _>> = tokio::select! {
                () = self.shutdown_signal.notified() => None,
                r = server.join() => Some(r),
            };
            // Always call `Server::shutdown` — idempotent if the
            // supervisor already exited; requests cleanup otherwise.
            let shutdown_res = server
                .shutdown()
                .await
                .map_err(|e| RelayError::Server(format!("shutdown: {e}")));
            match join_outcome {
                None => shutdown_res,
                Some(Ok(Ok(()))) => Ok(()),
                Some(Ok(Err(e))) => Err(RelayError::Server(format!("supervisor: {e}"))),
                Some(Err(e)) => Err(RelayError::Server(format!("join: {e}"))),
            }
        }

        /// Signal cooperative shutdown. Idempotent — successive calls
        /// each queue one wake-up on the shutdown notify; the first
        /// one drains the `run()` loop's `select!`, the rest sit
        /// harmlessly until the next `run()` (if any) drains them.
        ///
        /// # Errors
        ///
        /// Currently infallible in the S7 wire-up — the `Result`
        /// return is kept for future callers that might, e.g., fail
        /// if `run()` was never started and the embedder wants that
        /// signal. If we ever need [`RelayError::NotReady`], this is
        /// the surface it will thread through.
        pub fn shutdown(&self) -> Result<(), RelayError> {
            self.shutdown_signal.notify_one();
            Ok(())
        }

        /// Accept a raw TCP connection speaking the pure-TCP DERP
        /// fallback profile. Returns
        /// [`RelayError::TcpFallbackUnsupported`] in the S7
        /// scaffold.
        ///
        /// # S7 status
        ///
        /// Upstream `iroh-relay` exposes no public entry point that
        /// hands raw bytes into the relay's protocol state
        /// machine — the server owns its own listeners. Until an
        /// upstream API exists (or a fork exposes one), this path
        /// returns unsupported. Peers that speak only pure-TCP
        /// DERP get dropped at the boundary.
        ///
        /// # Errors
        ///
        /// Always returns [`RelayError::TcpFallbackUnsupported`].
        #[allow(clippy::unused_self)] // Deliberate: shape mirrors the wired version.
        pub fn accept_tcp_fallback(&self) -> Result<(), RelayError> {
            Err(RelayError::TcpFallbackUnsupported {
                reason: "iroh-relay exposes no public entry point for external TCP bytes",
            })
        }

        /// Current active peer count. Cheap — one lock, one field
        /// read, one clone of a `u32`.
        #[must_use]
        pub fn active_peer_count(&self) -> u32 {
            self.stats
                .lock()
                .map(|s| s.active_peers)
                .unwrap_or_default()
        }

        /// Full stats snapshot. Cheap — one lock, one clone of the
        /// (small) `RelayStats` value.
        #[must_use]
        pub fn stats(&self) -> RelayStats {
            self.stats.lock().map(|s| s.clone()).unwrap_or_default()
        }

        /// Bump the `total_connects_since_start` counter and the
        /// `active_peers` gauge. Called from the (`todo!()`) accept
        /// loop on every new peer stream.
        #[allow(dead_code)] // Called by the wired accept loop once it lands.
        fn bump_connects(&self) {
            if let Ok(mut s) = self.stats.lock() {
                s.total_connects_since_start = s.total_connects_since_start.saturating_add(1);
                s.active_peers = s.active_peers.saturating_add(1);
            }
        }

        /// Bump the `total_disconnects_since_start` counter and
        /// decrement the `active_peers` gauge. Called from the
        /// (`todo!()`) accept loop on every peer stream close.
        #[allow(dead_code)] // Called by the wired accept loop once it lands.
        fn bump_disconnects(&self) {
            if let Ok(mut s) = self.stats.lock() {
                s.total_disconnects_since_start =
                    s.total_disconnects_since_start.saturating_add(1);
                s.active_peers = s.active_peers.saturating_sub(1);
            }
        }
    }

    impl Default for RelayCore {
        fn default() -> Self {
            Self::new()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{
            net::{Ipv4Addr, SocketAddr, SocketAddrV4},
            time::Duration,
        };

        /// End-to-end smoke — spawn a real DERP relay on a random
        /// loopback port, verify `stats().started_monotonic_ns` gets
        /// stamped, then trigger `shutdown()` and observe `run()`
        /// exit cleanly. Actual DERP forwarding is exercised by
        /// iroh's own client crate in a separate integration; this
        /// test proves the wire-up: `Server::spawn` returns, the
        /// select-race pattern is well-formed, and `shutdown()`
        /// drains the run loop.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn native_relay_spawns_and_shuts_down() {
            // Bind to :0 so the kernel picks a free port — the test
            // does not need to know the address, only that spawn
            // succeeds and shutdown races cleanly.
            let bind = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
            let core = std::sync::Arc::new(RelayCore::new());
            let run_core = core.clone();
            let run_handle = tokio::spawn(async move { run_core.run(bind).await });

            // Give Server::spawn a moment to finish bind + populate
            // started_monotonic_ns. The stamp happens synchronously
            // after `spawn().await` returns, so any observable delay
            // is bind time (single-digit ms on loopback).
            for _ in 0..50 {
                if core.stats().started_monotonic_ns != 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(
                core.stats().started_monotonic_ns != 0,
                "started_monotonic_ns must be stamped once Server::spawn returns"
            );

            // Signal shutdown and expect run() to complete quickly.
            core.shutdown().expect("shutdown signal");
            let run_result =
                tokio::time::timeout(Duration::from_secs(5), run_handle)
                    .await
                    .expect("run() should exit within 5s of shutdown signal")
                    .expect("run task should not panic");
            assert!(
                run_result.is_ok(),
                "run() should return Ok after cooperative shutdown; got {run_result:?}"
            );
        }

        /// Idempotent shutdown — a second `shutdown()` after the run
        /// loop has already exited must still return Ok and not
        /// panic. Guards against a common shape-error where notify
        /// permits leak or a stored state machine rejects post-
        /// shutdown calls.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn shutdown_is_idempotent() {
            let bind = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
            let core = std::sync::Arc::new(RelayCore::new());
            let run_core = core.clone();
            let run_handle = tokio::spawn(async move { run_core.run(bind).await });
            // Await bind so shutdown is meaningful.
            for _ in 0..50 {
                if core.stats().started_monotonic_ns != 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            core.shutdown().expect("first shutdown");
            let _ = tokio::time::timeout(Duration::from_secs(5), run_handle).await;
            core.shutdown().expect("second shutdown is idempotent");
            core.shutdown().expect("third shutdown is idempotent");
        }
    }
}

#[cfg(all(not(target_family = "wasm"), feature = "iroh-relay"))]
pub use native::{RelayCore, RelayError, RelayStats};

// -----------------------------------------------------------------
// Wasm-guest cdylib entry.
//
// On wasm32-wasip2 this module is what `cargo build --target
// wasm32-wasip2` compiles. The whole thing is currently an empty
// cdylib — see the module-level docs above for why we can't invoke
// `wit_bindgen::generate!` yet.
//
// Once `wasi:sockets/tcp` is vendored under `wit/deps/`, and once
// `iroh-relay` (or a wasm-safe subset) compiles for wasm32-wasip2,
// this module grows a `wit_bindgen::generate!({ path: "wit",
// world: "iroh-relay", generate_all })` invocation, an
// `impl RelayControlGuest for Component` block that forwards to the
// native `RelayCore` scaffold above, and an `export!(Component)`
// macro call. Same shape `wasmos-chronos-guest` and
// `wasmos-audit-provider` already use.
// -----------------------------------------------------------------

#[cfg(target_family = "wasm")]
mod component {
    // Empty S7 scaffold. See the module-level docs at the top of
    // this file for the full "what is / isn't wired" breakdown. The
    // wasm build produces a zero-export cdylib; `wasm-tools
    // component new` will wrap it, but the resulting component has
    // no exported functions until this module grows the
    // `wit_bindgen::generate!` + `export!(Component)` pair.
}
