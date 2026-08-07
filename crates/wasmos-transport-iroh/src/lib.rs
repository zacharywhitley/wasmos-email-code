//! `wasmos-transport-iroh` — ADR-0025 §Rollout **S2 landing**,
//! **S5 browser lane** extension.
//!
//! First non-HTTP implementation of the runtime-side
//! [`TransportProvider`] trait behind the identity-addressed
//! `wasmos:host/network` Layer-1 host capability. Guests never see
//! iroh vocabulary — the `EndpointId`, ALPN, and QUIC stream types
//! stay host-side per ADR-0004's Layer-1 uniform discipline.
//!
//! # Native vs browser lanes
//!
//! The crate compiles for two target families:
//!
//! - **Native** (`cfg(not(target_family = "wasm"))`): depends on
//!   `wasmos-runtime` (the outer workspace root) and implements
//!   [`wasmos_runtime::host_network::TransportProvider`] directly.
//!   `presets::N0` binds a real UDP socket, joins the n0 relay
//!   mesh, and attempts direct-QUIC hole-punching before falling
//!   back to DERP relay.
//! - **Browser** (`cfg(target_family = "wasm")`): the same
//!   `IrohTransportProvider` name, but the trait it implements is
//!   defined locally in [`wasm_shim`] (a byte-for-byte mirror of
//!   the native trait). `wasmos-runtime` is not available on
//!   `wasm32-unknown-unknown` — its transitive graph pulls
//!   wasmtime, tokio-net, duckdb, object_store, and other
//!   native-only substrates. The wasm-lane provider drives iroh's
//!   own browser support (`presets::N0` on wasm swaps direct UDP
//!   for PkarrResolver + n0 relay mesh — DERP-only). Downstream
//!   browser embedders that also need to interoperate with the
//!   native runtime's `TransportRegistry` will need the trait
//!   extracted into its own lightweight crate (ADR-0025
//!   §Consequences already contemplates the extraction).
//!
//! # Public surface (both lanes)
//!
//! - [`IrohTransportProvider`] — owns an [`iroh::Endpoint`] and
//!   implements the lane-appropriate `TransportProvider` trait.
//!   Constructors:
//!     - [`IrohTransportProvider::new`] wraps a pre-built endpoint an
//!       embedder has already configured (crypto provider, relays,
//!       address-lookup, custom ALPNs).
//!     - [`IrohTransportProvider::bind`] is a convenience that binds
//!       with `iroh::endpoint::presets::N0` — n0 relays + DNS-based
//!       address lookup on native, or n0 relays + Pkarr-only lookup
//!       on wasm (iroh's own gates handle the swap).
//! - [`IROH_URI_SCHEME`] — the cap-string prefix this provider
//!   claims. Any identity that does not start with `iroh://` is
//!   declined so the registry can fall through to the next
//!   provider (zenoh, wireguard, http-tunnel-fallback, ...).
//! - [`IROH_URI_SCHEME_WITH_SLASHES`] — same as [`IROH_URI_SCHEME`],
//!   kept as a `const` so downstream tests can build the canonical
//!   identity without depending on formatting.
//!
//! [`TransportProvider`]: wasmos_runtime::host_network::TransportProvider
//!
//! # Identity mapping (S2)
//!
//! The cap-string grammar (ADR-0012) is transport-agnostic;
//! individual providers pick a URI-scheme sub-space they own. This
//! crate claims `iroh://`:
//!
//! ```text
//! iroh://<endpoint-id>          # dialed via EndpointId (hex or
//!                               #   z-base-32; whatever
//!                               #   `iroh::EndpointId::from_str`
//!                               #   accepts)
//! iroh://<endpoint-id>/<path>   # `<path>` is ignored at S2 — the
//!                               #   protocol argument covers the
//!                               #   sub-resource dimension. Reserved
//!                               #   for a multi-stream follow-up
//!                               #   (see ADR-0025 §Open questions).
//! ```
//!
//! Anything that does not parse (missing `iroh://` prefix, malformed
//! endpoint id) returns `None` from `TransportProvider::dial` so
//! the registry falls through to the next registered provider. A
//! well-formed identity that iroh then fails to reach surfaces as
//! `NetworkError::Transport(<diagnostic>)` — the registry short-
//! circuits at that point per ADR-0025 §Decision.
//!
//! # Protocol argument (ALPN mapping)
//!
//! The `protocol` argument to
//! `wasmos::host::network::connect`
//! (see `../../wit/deps/wasmos-host/network.wit`)
//! is a free-form label the guest and its peer agree on
//! (`"chronos.replay/1"`, `"kv.stream/1"`, ...). This provider maps
//! it directly to iroh's ALPN — the bytes of the string become the
//! ALPN wire value. Peers using this provider on both sides therefore
//! see the guest's protocol label as-is.
//!
//! # Not yet wired
//!
//! - Grant check against `InvocationContext` (ADR-0018) — S3. The
//!   provider is called only after the runtime-side grant check
//!   passes, so grant semantics are enforced above this crate.
//! - Audit emission (ADR-0016) — S3. Similarly emitted from the
//!   runtime, not this provider.
//! - Multi-stream framing per `connection`. S2 uses a single
//!   `open_bi` stream per dial; the ADR-0025 §Open questions
//!   follow-up (`stream` sub-resource) lifts multi-stream to the
//!   WIT once a real consumer needs it.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

/// URI scheme this provider claims — `iroh://` (without the trailing
/// path). Every identity handed to `TransportProvider::dial` that
/// does not start with this prefix is declined so the registry can
/// fall through to the next provider.
pub const IROH_URI_SCHEME: &str = "iroh";

/// Full `"iroh://"` marker string — the scheme plus the URI's
/// authority separator. Callers embedding this in a formatted
/// identity can use this constant so a rename cascades in one place.
pub const IROH_URI_SCHEME_WITH_SLASHES: &str = "iroh://";

/// Chunk size for a single `recv` call. iroh's `RecvStream::read`
/// returns whatever is currently buffered up to the caller's slice
/// size — the ADR-0025 WIT explicitly documents that chunk
/// boundaries are provider-defined and MAY NOT correspond to peer
/// `send` boundaries, so this cap is a policy choice about how much
/// memory the runtime pins per `recv` call, not a semantic one.
const RECV_CHUNK_BYTES: usize = 64 * 1024;

// ─── Native lane ──────────────────────────────────────────────────
#[cfg(not(target_family = "wasm"))]
mod native;
#[cfg(not(target_family = "wasm"))]
pub use native::{IrohConnection, IrohTransportProvider};

// ─── Browser (wasm32-unknown-unknown) lane ────────────────────────
#[cfg(target_family = "wasm")]
pub mod wasm_shim;
#[cfg(target_family = "wasm")]
mod wasm;
#[cfg(target_family = "wasm")]
pub use wasm::{IrohConnection, IrohTransportProvider};
