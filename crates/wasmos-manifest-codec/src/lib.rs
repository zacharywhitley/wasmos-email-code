//! `wasmos-manifest-codec` — Phase D2 (Rust side) of the WasmOS
//! delivery layer.
//!
//! Accepted in [ADR-0017]. Full design in
//! [docs/design/wasmos-delivery.md]. This crate is the JSON codec
//! over the `wasmos:manifest@0.1.0` `deployment-manifest` record
//! type declared in `wit/deps/wasmos-manifest/types.wit:153-201`.
//!
//! [ADR-0017]: ../../../docs/adr/ADR-0017-wasmos-delivery.md
//! [docs/design/wasmos-delivery.md]: ../../../docs/design/wasmos-delivery.md
//!
//! ## Encoding conventions
//!
//! - Field names use kebab-case in JSON, matching the WIT.
//! - `option<T>` is `T | null`, with absent fields treated as `null`
//!   (safe defaults per the WIT documentation).
//! - `list<T>` is a JSON array.
//! - `tuple<string, string>` is a two-element JSON array.
//! - `variant composition-step` uses serde's default external
//!   tagging: `{"plug": {...}}`. Adding new arms (`compose`,
//!   `transform` per the WIT comment at types.wit:102-104) is
//!   forward-compatible under this encoding.
//!
//! The Rust structs are the WIT record definitions mirrored one to
//! one. Any drift from the WIT is a bug; new fields land in the
//! WIT first, then here.
//!
//! ## Scope
//!
//! D2's Rust half: types + JSON parse/serialize + digest walk. The
//! JWS signature envelope (`wasmos:manifest.json.sig`) and trust-root
//! plumbing land in a follow-up. The manifest itself is unsigned in
//! this scaffold.

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

pub mod bundles;
pub mod error;
pub mod signature;
pub mod types;
mod walk;

pub use bundles::{expand_bundles, Bundle, BundleError, BundleRegistry};
pub use error::CodecError;
pub use signature::{sign, verify, Envelope, SignatureError, TrustRoot};
pub use types::{
    Capability, ComponentRef, CompositionStep, DeploymentManifest, PlugStep, Preopen, WorkloadRef,
};
pub use walk::walk_digests;

/// Parse a `deployment-manifest` from a JSON byte slice.
///
/// # Errors
///
/// [`CodecError::Json`] on any deserialization failure — malformed
/// JSON, missing required fields (`control-plane`, `controller`,
/// `target`), or type mismatches.
pub fn parse(bytes: &[u8]) -> Result<DeploymentManifest, CodecError> {
    serde_json::from_slice(bytes).map_err(CodecError::Json)
}

/// Serialize a `deployment-manifest` to canonical JSON.
///
/// The output uses `serde_json`'s pretty printer for readability;
/// canonical byte-for-byte encoding for signature purposes is a D2
/// follow-up (RFC 8785 JCS or similar).
///
/// # Errors
///
/// [`CodecError::Json`] on any serialization failure (very unlikely
/// for these types).
pub fn to_json_pretty(manifest: &DeploymentManifest) -> Result<Vec<u8>, CodecError> {
    serde_json::to_vec_pretty(manifest).map_err(CodecError::Json)
}
