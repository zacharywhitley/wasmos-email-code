//! Library surface for `cognition-continuity-cli`.
//!
//! The CLI binary in `src/main.rs` prints one of two JSON
//! shapes per handoff round-trip — an activated ack or a
//! rejected ack. Downstream tooling parses that JSON; the
//! wire shape is a public contract documented under
//! `docs/ack-json-schema.md`.
//!
//! This module ships the shape as a Rust type (`AckReport`)
//! with `#[derive(schemars::JsonSchema)]`, so:
//!
//!   * A machine-readable JSON Schema can be emitted (see the
//!     `gen_schemas` example).
//!   * A drift-guard test validates that the schema stays in
//!     sync with the type.
//!
//! `AckReport` matches the JSON `main.rs` currently
//! hand-builds via `serde_json::json!({...})`. Keeping it
//! local (vs deriving on `wasm_continuity_transport::
//! HandoffAck` upstream) avoids a cross-repo dep bump for a
//! small consumer-facing schema.

use serde::Serialize;

/// The JSON shape both `cognition-continuity handoff` and
/// `cognition-continuity serve` print. Externally-tagged on
/// the `ack` field so the two shapes discriminate cleanly
/// without an enum wrapper on the wire.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(tag = "ack", rename_all = "lowercase")]
pub enum AckReport {
    /// Destination accepted the envelope. `activated_generation`
    /// is the successor `wasm_continuity::Generation` value.
    Activated {
        /// u64. The generation the destination advanced to.
        activated_generation: u64,
    },
    /// Destination rejected the envelope. `reason` is
    /// free-text diagnostic — consumers show it to operators
    /// but must NOT branch on its content (the string is not
    /// stable across releases).
    Rejected {
        /// Free-text diagnostic from the destination.
        reason: String,
    },
}

/// Return a pretty-printed JSON Schema (draft 2020-12 via
/// schemars 0.8) for the ack wire shape.
pub fn ack_json_schema() -> String {
    let schema = schemars::schema_for!(AckReport);
    serde_json::to_string_pretty(&schema)
        .expect("schemars-generated schema serializes to JSON")
}
