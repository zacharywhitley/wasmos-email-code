//! wasmos-transport-iroh-relay — ADR-0025 §Wasm-hosted relay / §S7.
//!
//! Ships (eventually) a `wasm32-wasip2` cdylib that implements the
//! iroh DERP relay protocol as an ordinary wasmos guest. The relay
//! runs on any wasmos instance the fabric elects — browser tabs,
//! edge nodes, or dedicated relay nodes — so the mesh's relay tier
//! is itself a wasmos scheduling problem rather than an
//! infrastructure one. See
//! [`docs/adr/0025-identity-addressed-transport.md`] §Wasm-hosted
//! relay for the full rationale.
//!
//! # S7 status: shape only
//!
//! This crate lands the **scaffold** — Cargo manifest, WIT world,
//! exported control interface, module layout — with the actual DERP
//! forwarding logic stubbed out (`todo!()` at every wire-facing
//! entry point). The reason is spelled out at length in the crate
//! `Cargo.toml` top-of-file comment: `iroh-relay`'s transitive
//! `quinn` + `rustls` + `tokio-multi-thread` graph does not compile
//! for `wasm32-wasip2` today, and no upstream branch attempts that
//! rebuild. Landing shape + noting the gap is the S7 mandate; see
//! the crate README §S7 blockers.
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
    use std::sync::Arc;

    use thiserror::Error;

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
    }

    impl RelayCore {
        /// Construct a fresh, un-started relay core. Bookkeeping
        /// starts at zero; `started_monotonic_ns` is filled at the
        /// first accepted peer.
        ///
        /// # S7 status
        ///
        /// This constructor is real (allocates the shared stats
        /// container); the actual `iroh-relay::server::Server`
        /// spin-up is deferred to [`Self::run`], which is
        /// `todo!()`.
        #[must_use]
        pub fn new() -> Self {
            Self {
                stats: Arc::new(std::sync::Mutex::new(RelayStats::default())),
            }
        }

        /// Start the relay's accept loop. Blocks (native) or drives
        /// the ambient async executor to completion (wasm) until
        /// [`Self::shutdown`] is called.
        ///
        /// # S7 status
        ///
        /// `todo!()`. The intended wiring on native is:
        ///
        /// 1. `iroh_relay::server::ServerConfig::default()`
        ///    (or a configured variant).
        /// 2. `iroh_relay::server::Server::spawn(config).await?`.
        /// 3. Drive the returned handle to completion, wiring peer
        ///    accept / peer drop into `bump_connects` /
        ///    `bump_disconnects`.
        ///
        /// The wasm-guest side (once `iroh-relay` compiles for
        /// wasm) replaces steps 1-2 with a peer-stream accept loop
        /// on the imported `wasmos:host/network` cap; step 3 is
        /// identical.
        ///
        /// # Errors
        ///
        /// See [`RelayError`] for the enumerated failure modes.
        pub fn run(&self) -> Result<(), RelayError> {
            todo!(
                "ADR-0025 §S7 — wire iroh_relay::server::Server::spawn here. \
                 Blocker: iroh-relay pulls quinn+rustls+tokio-multi-thread; \
                 not wasm32-wasip2-buildable today. See README §S7 blockers."
            )
        }

        /// Signal cooperative shutdown. Idempotent.
        ///
        /// # S7 status
        ///
        /// `todo!()`. Intended to call
        /// `iroh_relay::server::Server::shutdown()` (or its
        /// handle-typed equivalent) and then wait for the accept
        /// loop in [`Self::run`] to return.
        pub fn shutdown(&self) -> Result<(), RelayError> {
            todo!(
                "ADR-0025 §S7 — call iroh_relay::server::Server::shutdown here. \
                 See RelayCore::run for the paired accept-loop wire-up."
            )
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
