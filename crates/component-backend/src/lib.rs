//! Component binary emission.
//!
//! Phase 2.3 scope: byte-identical pass-through for a `Program` whose
//! root component is `ComponentImplementation::Binary` and whose CSIR
//! was not edited after decode. Phase 11 scope: real `wasm-encoder`-
//! driven emission for programs where any pass has called
//! `Program::touch_root()`.
//!
//! The pass-through path remains the default when `!program.is_edited()`,
//! so the Phase 2.4 round-trip harness still validates byte-identity
//! on unoptimized inputs. The encoder path is engaged automatically
//! for edited programs.

use component_ir::{ComponentImplementation, Program};
use component_middle::CeirProgram;

pub mod emit;
pub mod encode;

pub use emit::{emit_program, EmitError, EmitOptions};
pub use encode::EncodeError;

/// Convenience: emit the program's root component as a byte vector.
pub fn emit(program: &Program) -> Result<Vec<u8>, EmitError> {
    emit_program(program, &EmitOptions::default())
}

/// Convenience: emit with an already-lowered CEIR program.
/// Phase 2.3 does not consume CEIR yet — the pass-through path reads
/// directly from the CSIR `BinaryComponent`. The CEIR argument is held
/// for future slices where edited components reach the backend.
pub fn emit_from_ceir(
    program: &Program,
    _ceir: &CeirProgram,
) -> Result<Vec<u8>, EmitError> {
    emit_program(program, &EmitOptions::default())
}

/// Expose a `.bytes` accessor so the harness can compare pass-through
/// output to source without re-reading the file.
pub fn root_binary_bytes(program: &Program) -> Result<&[u8], EmitError> {
    let root = program.root().ok_or(EmitError::NoRoot)?;
    let impl_ = &program.components[root].implementation;
    match impl_ {
        ComponentImplementation::Binary(bin_id) => Ok(&program.binaries[*bin_id].bytes),
        _ => Err(EmitError::NonBinaryRoot),
    }
}
