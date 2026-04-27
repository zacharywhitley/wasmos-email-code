//! WireGuard tunnel core — library interface.
//!
//! Re-exports the tunnel implementation from wireguard-wasm without
//! WIT bindings, so it can be used as a regular Rust dependency.

pub mod noise;
pub mod wireguard;

pub use wireguard::{Tunnel, TunnResult, AllowedIp, Peer};
pub use noise::HandshakeState;

// Re-export x25519 for callers that need to generate keys
pub use x25519_dalek;
