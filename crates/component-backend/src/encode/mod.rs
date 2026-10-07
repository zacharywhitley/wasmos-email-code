//! Real `wasm-encoder`-driven emission for edited CSIR (Phase 11,
//! roadmap §11 remaining work).
//!
//! When `Program::is_edited()` is true, the backend cannot use the
//! Phase 2.3 pass-through emission (which returns the original
//! `BinaryComponent.bytes` verbatim) because the CSIR arena no longer
//! matches those bytes. Instead we build a fresh `wasm_encoder::Component`
//! from the CSIR root and emit its wasm.
//!
//! Scope of Phase 11 encoder: the subset of the Component Model the
//! Phase 1 front-end actually recognizes — type section, import section,
//! export section, instance section (both Instantiate and FromExports
//! shapes), canonical function section, nested components via
//! BinaryComponent passthrough, start section. Features we don't yet
//! encode (full component-type declarations, aliases through outer
//! scopes, async intrinsics beyond what the Phase 1 corpus uses) are
//! captured as `EncodeError::Unsupported` with a diagnostic naming
//! the exact construct, so the pipeline can fall back cleanly.

mod aliases;
mod canonical;
mod component;
mod component_types;
mod instances;
mod types;

pub use component::encode as encode_edited;

#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error("program has no root component to encode")]
    NoRoot,
    #[error("unsupported CSIR construct for Phase 11 encoder: {detail}")]
    Unsupported { detail: String },
}
