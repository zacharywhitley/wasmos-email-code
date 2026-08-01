//! Portable counter state — compiled on both native and wasm targets.
//!
//! Mirrors [`crates/wasm-continuity-example-counter`](../../wasm-continuity-example-counter)
//! for its Girder-hosted twin. Same semantics; the WIT guest carries
//! its state through the `wasm-continuity:actor/lifecycle` freeze /
//! restore exports the Girder host drives, rather than through the
//! richer `wasmos:continuity` substrate. There is no KV / effects /
//! reconciliation for this actor — Girder's runtime is a plain
//! actor model and the counter's `value` is the whole state.
//!
//! Kept outside the `#[cfg(target_family = "wasm")] mod component`
//! gate so `cargo build --workspace` on a native host still exercises
//! the serialization logic and the guest-side tests can run without a
//! wasm toolchain.

use serde::{Deserialize, Serialize};

/// Portable logical state — serialized into the `list<u8>` the WIT
/// `lifecycle.freeze` export returns. The host does not interpret
/// these bytes; they flow verbatim from the source's `freeze` into
/// the destination's `restore`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CounterState {
    /// The counter's committed value — the whole workload state.
    pub value: u64,
}

impl CounterState {
    /// A fresh counter starting at zero.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a counter already seeded with `value`. Used by the
    /// destination-side restore path and by tests.
    #[must_use]
    pub fn with_value(value: u64) -> Self {
        Self { value }
    }

    /// Encode the state to the byte form that flows through the WIT
    /// contract. `serde_json` matches the sibling
    /// `wasm-continuity-example-counter` and is diagnosable from the
    /// host without loading the guest — a debug convenience.
    pub fn to_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode bytes produced by [`Self::to_bytes`] on a source. Used
    /// by both the wasm `lifecycle.restore` export and by the native
    /// tests below.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }
}
