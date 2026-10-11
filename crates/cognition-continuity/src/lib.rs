//! Cognition inference continuity — Phase 0 bridge crate.
//!
//! Wires `cognition_llm::Session` (via §1.7's `snapshot` /
//! `restore` primitives) to `wasm_continuity`'s freeze / hydrate
//! substrate so a mid-flight LLM decode can be sealed into a
//! versioned envelope, moved across a wasm host boundary, and
//! resumed with byte-identical determinism.
//!
//! Design: `docs/spec/cognition-inference-continuity.md`. This
//! crate ships the shape §5.2 sketches — [`SourceBridge`] /
//! [`DestinationBridge`] on top of a [`CognitionSessionState`]
//! projection that flows through
//! [`wasm_continuity::LogicalState`].
//!
//! # Phase 0 scope
//!
//! - `Snapshotable` impl on a projection wrapper —
//!   [`CognitionSessionSnapshot`].
//! - Same-host round-trip (freeze → serialize → deserialize →
//!   restore) via `Substrate::freeze_and_commit` +
//!   `verify_integrity` + `hydrate`.
//! - Determinism conformance test against a deterministic mock
//!   engine (see `tests/determinism.rs`): tokens[0..N] +
//!   tokens[N..2N] via handoff MUST match tokens[0..2N] via a
//!   single-shot reference.
//!
//! Phase 1+ (HTTP transport, browser lane, manifest
//! `[continuity]` section, resolver policy) are queued but not
//! implemented here.

pub mod batch;
pub mod bridge;
pub mod error;
pub mod pipeline;
pub mod policy;
pub mod prng;
pub mod state;
#[cfg(feature = "transport-http")]
pub mod transport;

pub use bridge::{DestinationBridge, HydratedSession, SourceBridge};
pub use error::{FreezeError, PreflightError, RestoreError};
pub use policy::ContinuityPolicy;
pub use state::{
    CognitionSessionSnapshot, CognitionSessionState, PrefixHint,
    SemanticState, StopCheckerSnapshot,
};
#[cfg(feature = "transport-http")]
pub use transport::{ack_only_handler, HttpDestinationServer, HttpSourceSender, TransportError};

/// Schema version of the on-wire [`CognitionSessionState`]. Bump
/// when the shape changes; older versions run through the
/// version-aware `hydrate` chain per §6.
pub const CONTINUITY_SCHEMA_V1: u32 = 1;

/// Component identity the source and destination bridges seal
/// with. Same value on both sides so
/// [`wasm_continuity::ComponentIdentity`] preflight matches. The
/// digest is a stable BLAKE3 of the crate name + version — not
/// the destination component's binary hash. Actual
/// package-binary matching happens at the manifest level (§7.1
/// of the design).
pub fn bridge_component_identity() -> wasm_continuity::ComponentIdentity {
    let tag = format!(
        "cognition-continuity@{}",
        env!("CARGO_PKG_VERSION")
    );
    wasm_continuity::ComponentIdentity {
        name: "cognition-continuity".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        digest: wasm_continuity::ComponentDigest::blake3_of(tag.as_bytes()),
    }
}
