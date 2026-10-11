//! HTTP transport wiring — Phase 1 of
//! `docs/spec/cognition-inference-continuity.md`.
//!
//! Thin wrappers around `wasm_continuity_transport_http` that
//! plug the Cognition-side [`SourceBridge`](crate::SourceBridge)
//! + [`DestinationBridge`](crate::DestinationBridge) into the
//! POST `/handoff` wire.
//!
//! Feature-gated behind `transport-http` (on by default). A
//! deployment that plugs its own transport — iroh, WebSocket,
//! BroadcastChannel — disables this feature and implements its
//! own [`ContinuityTransport`].

use std::net::SocketAddr;
use std::thread::JoinHandle;

use wasm_continuity::{ContinuityEnvelope, Generation};
use wasm_continuity_transport::HandoffAck;
use wasm_continuity_transport_http::{
    HttpClient, HttpServer, HttpTransportError,
};

use crate::{
    bridge::DestinationBridge, error::RestoreError, HydratedSession,
};

// Re-export the `HandoffAck` shape from the transport crate so
// callers of this crate don't need a direct dep on
// `wasm-continuity-transport`.
pub use wasm_continuity_transport::HandoffAck as ContinuityHandoffAck;

/// Errors from the HTTP transport wrapper.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("http transport: {0}")]
    Http(#[from] HttpTransportError),
    #[error("destination rejected envelope: {0}")]
    DestinationRejected(String),
    #[error("destination did not activate — no valid ack")]
    NoActivation,
}

/// Source-side sender — POSTs an envelope to a destination
/// URL and returns the [`HandoffAck`].
///
/// A source's freeze path calls `send` right after
/// [`SourceBridge::freeze`](crate::SourceBridge::freeze). On
/// `Activated`, the substrate has already committed the fence;
/// on `Rejected`, the caller retries against a different
/// destination or resumes local operation.
pub struct HttpSourceSender {
    client: HttpClient,
}

impl HttpSourceSender {
    /// Build a sender pointed at `endpoint` (e.g.
    /// `http://backend.example:8080/handoff`).
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            client: HttpClient::new(endpoint),
        }
    }

    /// Override the request-body cap. Envelopes carrying large
    /// engine snapshots (KV cache for a 32k prompt) may need
    /// this bumped; the default is the crate's own
    /// `DEFAULT_MAX_BODY_BYTES`.
    #[must_use]
    pub fn with_max_body_bytes(mut self, cap: usize) -> Self {
        self.client = self.client.with_max_body_bytes(cap);
        self
    }

    /// Ship `envelope` to the destination and block for its
    /// ack.
    pub fn send(
        &self,
        envelope: &ContinuityEnvelope,
    ) -> Result<HandoffAck, TransportError> {
        Ok(self.client.source_handoff(envelope)?)
    }
}

/// Destination-side one-shot server — binds a `SocketAddr`,
/// waits for one envelope, hands it to the bridge, replies
/// with `Activated`/`Rejected`.
///
/// Mirrors `HttpServer::serve_one`'s single-handoff shape —
/// serving multiple handoffs is a loop of `serve_one` calls
/// on the caller's side, matching the substrate's design
/// where each handoff advances the generation counter.
pub struct HttpDestinationServer;

impl HttpDestinationServer {
    /// Bind on `addr`, wait for one `POST /handoff`, run the
    /// closure over the parsed + integrity-verified envelope,
    /// reply. Returns the actual bound address (so callers can
    /// pass `127.0.0.1:0`) plus a join handle whose result is
    /// the ack delivered to the source and the hydrated
    /// session (if activation happened).
    ///
    /// The `handle_envelope` closure receives the envelope and
    /// runs `DestinationBridge::restore` against it. It's a
    /// closure rather than a direct bridge reference because
    /// the bridge itself borrows from its `Substrate` +
    /// `EngineModel`, and threading those borrows into a
    /// `Send + 'static` closure is the caller's job.
    ///
    /// Callers who want the hydrated session BACK after the
    /// join have to plumb it through a channel — the closure
    /// runs on the server thread and can't return arbitrary
    /// non-`Send` state.
    pub fn serve_one<F>(
        addr: SocketAddr,
        handle_envelope: F,
    ) -> Result<
        (SocketAddr, JoinHandle<Result<HandoffAck, HttpTransportError>>),
        TransportError,
    >
    where
        F: FnOnce(&ContinuityEnvelope) -> Result<Generation, RestoreError>
            + Send
            + 'static,
    {
        Ok(HttpServer::serve_one(addr, move |env| {
            match handle_envelope(env) {
                Ok(gen) => HandoffAck::Activated {
                    activated_generation: gen,
                },
                Err(e) => HandoffAck::Rejected {
                    reason: e.to_string(),
                },
            }
        })?)
    }
}

/// Convenience wrapper: `DestinationBridge::restore` is the
/// canonical envelope handler; this helper closes over a
/// `DestinationBridge` and returns just the activated
/// generation (throwing away the hydrated session) so
/// `serve_one` can consume it directly.
///
/// A real deployment WILL want the hydrated session (it's what
/// resumes generation), so it plumbs it through a
/// caller-provided channel. This helper is for the smoke-test
/// case where the destination just wants to prove restore
/// succeeded.
pub fn ack_only_handler<'a>(
    bridge: DestinationBridge<'a>,
    destination_generation: Generation,
) -> impl FnOnce(&ContinuityEnvelope) -> Result<Generation, RestoreError> + Send + 'a
{
    move |env: &ContinuityEnvelope| {
        let HydratedSession {
            activated_generation,
            ..
        } = bridge.restore(env, destination_generation)?;
        Ok(activated_generation)
    }
}
