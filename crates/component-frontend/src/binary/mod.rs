//! Binary front-end: WebAssembly Component Model binary → CSIR.
//!
//! Driver mirrors the proven `Parser::new(0).parse_all(bytes)` + `Payload`
//! match shape used by `wasmos-component-opt`'s single-IR reader, but
//! produces [`component_ir::Program`] rather than the legacy IR, and
//! recursively decodes nested components so each embedded component gets
//! its own CSIR [`component_ir::Component`] entry (one of the key fixes
//! Phase 1 ships).

use thiserror::Error;

use component_ir::Program;

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("wasmparser rejected the input: {0}")]
    Wasmparser(#[from] wasmparser::BinaryReaderError),
    #[error("input is not a WebAssembly component (encoding = {encoding:?})")]
    NotAComponent { encoding: &'static str },
    #[error("unsupported in Phase 1: {0}")]
    Unsupported(String),
}

/// Decode a WebAssembly Component Model binary into CSIR.
///
/// Phase 1 behavior: structural capture of every top-level and nested
/// component in the input, with full type-system coverage, canonical-
/// option preservation, and eager alias resolution. No optimization,
/// no lowering, no emission.
pub fn decode_component(bytes: &[u8], source_name: &str) -> Result<Program, DecodeError> {
    driver::decode(bytes, source_name)
}

mod aliases;
mod canonical;
mod context;
mod driver;
mod exports;
mod imports;
mod instances;
mod nested;
mod types;
