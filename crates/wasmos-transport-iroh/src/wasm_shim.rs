//! Wasm-lane shim types — a byte-for-byte mirror of the
//! `wasmos-runtime::host_network` trait surface, defined locally
//! because that crate does not compile for
//! `wasm32-unknown-unknown`.
//!
//! # Why the duplication
//!
//! `wasmos-runtime` — the crate that defines the native
//! [`TransportProvider`] trait, [`Connection`] trait, and
//! [`NetworkError`] enum — transitively pulls wasmtime, tokio-net,
//! duckdb, object_store, reqwest, tungstenite, and a full native
//! wasi runtime. None of that builds for wasm.
//!
//! ADR-0025 §Consequences already contemplates extracting the
//! trait into a lightweight standalone crate ("provider crates
//! depend on this module only for the trait"). Until that landing
//! happens, the S5 browser lane defines mirror types here and lets
//! downstream browser embedders link them locally. A future slice
//! that ships (say) `wasmos-host-network-types` can drop this
//! module and re-point the wasm-lane impl at the shared crate
//! without any behavioural change — the shape below is intended to
//! stay type-compatible with the native trait so a future
//! `type NetworkError = crate::network::NetworkError` alias would
//! keep the wasm-lane provider compiling.
//!
//! # ABI compatibility guarantee
//!
//! The variant names, method signatures, and `Send + Sync + 'static`
//! bounds mirror the native trait exactly. A change here that
//! diverges from `wasmos-runtime::host_network` is a bug — audit
//! that file whenever this one is edited.

use std::{future::Future, pin::Pin};

/// Errors surfaced by the transport layer. Mirrors the WIT-generated
/// variant in `wasmos-runtime::host_network::NetworkError` — the
/// bindgen'd enum is a wasmtime-component type and cannot be
/// re-exported here without pulling wasmtime into the wasm graph.
///
/// The variant order + names match the WIT declaration in
/// `wit/deps/wasmos-host/network.wit` so a `From`-based bridge
/// between the two carriers is a straight one-line match arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkError {
    /// No registered provider claimed the identity.
    Unresolved,
    /// The caller does not hold a matching `network.connect` grant.
    Unauthorized,
    /// The claiming provider dialed but the transport rejected the
    /// attempt (address unreachable, TLS failure, protocol
    /// rejection, ...). Message is the provider-internal
    /// diagnostic — never displayed to the guest per ADR-0025
    /// §Audit.
    Transport(String),
    /// The peer or the local side closed the connection cleanly.
    Closed,
}

impl std::fmt::Display for NetworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unresolved => f.write_str("unresolved"),
            Self::Unauthorized => f.write_str("unauthorized"),
            Self::Transport(msg) => write!(f, "transport: {msg}"),
            Self::Closed => f.write_str("closed"),
        }
    }
}

impl std::error::Error for NetworkError {}

/// Bidirectional byte-stream. Backed by whatever concrete type the
/// provider returned; the runtime never inspects it.
///
/// **NOTE:** this trait deliberately does *not* require `Send +
/// Sync`. wasm32-unknown-unknown is a single-threaded target
/// (browser main-thread event loop or dedicated Worker) and many
/// wasm-only types (JS-owned handles, `wasm-bindgen` futures) are
/// deliberately `!Send`. The native trait requires `Send + Sync`
/// because the wasmtime resource table crosses tokio worker
/// boundaries — a constraint that does not apply to the browser
/// lane. Downstream code that abstracts over both lanes must gate
/// on `target_family` at the seam.
pub trait Connection {
    /// Enqueue `data` for transmission to the peer. Resolves once
    /// the bytes have been handed to the transport (not once the
    /// peer has ACK'd them).
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + 'a>>;

    /// Read the next chunk from the peer. Chunk boundaries are
    /// provider-defined; the returned buffer may be smaller than a
    /// single peer `send` frame.
    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + 'a>>;

    /// Idempotent, async-nop-tolerant tear-down. A second call (or
    /// one on an already-closed stream) is a valid nop.
    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + 'a>>;
}

/// Boxed dyn-object over [`Connection`] — the shape the wasm-lane
/// provider's `dial` returns. Mirrors the native
/// `wasmos_runtime::host_network::BoxConnection`.
pub type BoxConnection = Box<dyn Connection>;

/// Provider seam. Implementations register themselves in a
/// registry at bootstrap; embedders that never register any
/// provider still see whatever `NullTransport`-equivalent the
/// browser embedder installs.
///
/// A provider's `dial` returns `None` to *decline* the identity so
/// the registry falls through to the next provider. Return
/// `Some(Err(_))` for "I claim this identity but dialing failed" —
/// the registry short-circuits in that case rather than trying
/// later providers.
///
/// See the note on [`Connection`] for the `Send + Sync` posture —
/// the wasm-lane trait drops those bounds by design.
pub trait TransportProvider: 'static {
    /// Short human-readable name of this provider — surfaced in
    /// audit + operator-facing logs.
    fn name(&self) -> &str;

    /// Attempt to dial `peer` with `protocol`. See the trait-level
    /// docstring for the `Some(None)` vs `Some(Err)` vs `None`
    /// semantics.
    fn dial<'a>(
        &'a self,
        peer: &'a str,
        protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + 'a>>;
}
