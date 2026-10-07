//! Pass-through emission from CSIR back to wasm bytes.

use component_ir::{ComponentImplementation, Program};

#[derive(Debug, thiserror::Error)]
pub enum EmitError {
    #[error("program has no root component")]
    NoRoot,
    #[error("root component has no binary form (synthetic/adapter/external)")]
    NonBinaryRoot,
    #[error("binary component has no bytes recorded")]
    EmptyBytes,
    #[error("encoder: {0}")]
    Encode(String),
}

#[derive(Debug, Clone, Default)]
pub struct EmitOptions {
    /// Reserved for later slices (e.g. "re-encode via wasm-encoder even
    /// if the IR is unedited"). Phase 2.3 ignores it.
    pub force_reencode: bool,
}

pub fn emit_program(
    program: &Program,
    options: &EmitOptions,
) -> Result<Vec<u8>, EmitError> {
    // Phase 11 safety-net: when any mutating pass has edited the
    // program, prefer the encoder path. If the encoder's output
    // validates, use it. If not (encoder shape subset doesn't cover
    // the fixture's features yet), fall back to pass-through so
    // observable behavior stays monotonic — a Phase 11 encoder gap
    // becomes "optimization doesn't reach emitted bytes yet", not
    // "optimized component is invalid wasm".
    if program.is_edited() || options.force_reencode {
        if let Ok(bytes) = crate::encode::encode_edited(program) {
            if validates(&bytes) {
                return Ok(bytes);
            }
        }
        // Fall through to pass-through below.
    }
    let root = program.root().ok_or(EmitError::NoRoot)?;
    let component = &program.components[root];
    match component.implementation {
        ComponentImplementation::Binary(bin_id) => {
            let bytes = &program.binaries[bin_id].bytes;
            if bytes.is_empty() {
                return Err(EmitError::EmptyBytes);
            }
            Ok(bytes.clone())
        }
        // Synthetic / Adapter / External roots have no bytes to pass
        // through — route them to the encoder with no safety-net
        // (the encoder is the only option).
        _ => crate::encode::encode_edited(program).map_err(|e| EmitError::Encode(e.to_string())),
    }
}

fn validates(bytes: &[u8]) -> bool {
    wasmparser::Validator::new().validate_all(bytes).is_ok()
}
