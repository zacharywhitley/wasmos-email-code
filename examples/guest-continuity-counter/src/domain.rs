//! Portable counter state — compiled on both native and wasm.
//!
//! Mirrors `crates/wasm-continuity-example-counter` in the sibling
//! `wasm-continuity` repo. Same semantics; the WIT guest reaches the KV
//! store through host imports rather than a Rust `Arc<KvResourceProfile>`.
//!
//! Kept outside the `#[cfg(target_family = "wasm")] mod component` gate so
//! `cargo build --workspace` on a native host still exercises the
//! serialization and reconciliation logic even though the WIT surface
//! itself isn't linkable off-wasm.

use serde::{Deserialize, Serialize};

pub const NAMESPACE: &str = "demo";
pub const COUNTER_KEY: &str = "counter";
pub const COMPONENT_NAME: &str = "kv-counter";
pub const COMPONENT_VERSION: &str = "0.1.0";
/// Marker bytes hashed into `component.digest`. Not the real wasm binary
/// hash — this guest has no way to look at its own bytes at runtime;
/// matches what the native counter puts in its envelope so a native-guest
/// round-trip test can compare envelopes byte-for-byte.
pub const COMPONENT_DIGEST_INPUT: &[u8] = b"kv-counter-component";

/// Fixed test workload id — the guest has no host clock, so `now_v7`
/// isn't available. UUID chosen once and hardcoded so envelopes produced
/// across runs are stable for tests. In a real deployment the substrate
/// would inject a workload id at bootstrap.
pub const WORKLOAD_ID_UUID: [u8; 16] = [
    0x01, 0x8f, 0x4a, 0x2b, 0xc7, 0x11, 0x7c, 0x0f,
    0x9a, 0x3e, 0x1b, 0x88, 0xd4, 0x5e, 0x60, 0xab,
];

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PendingOp {
    pub op_id: String,
    pub target_value: u64,
}

/// Portable logical state — serialized into the envelope's
/// `logical-state.bytes` as JSON.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CounterState {
    pub value: u64,
    pub pending: Option<PendingOp>,
}

impl CounterState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Big-endian u64 payload for the KV write that increments the counter.
    /// Matches the native counter's encoding so the underlying store sees
    /// identical bytes whether the workload is native or WIT.
    #[must_use]
    pub fn target_payload(target: u64) -> [u8; 8] {
        target.to_be_bytes()
    }
}
