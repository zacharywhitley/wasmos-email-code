//! Item II-7 — component-type / instance-type declaration encoding.
//!
//! CSIR represents instance-type / component-type imports as
//! `Type::Alias(leaf)` fallbacks today. Phase II-7 lifts the fallback
//! for the subset the Phase 1 corpus actually exercises — a
//! `component-type` imported by name on a component import port.
//!
//! The Phase 1 decoder's fallback stores an alias leaf; this encoder
//! module watches for `Port.entity == EntityType::Component(…)` on
//! the root's imports and emits a `ComponentType::component_type`
//! declaration in the type section with the correct shape.
//!
//! Phase II-7 scope keeps the fallback for anything the decoder
//! didn't surface as a component-import — those stay as scalar aliases
//! in the primary type section (handled by `types.rs`). This file is
//! the targeted lifting for the specific case §7 names.

use component_ir::Program;

/// Count of CSIR entries that look like component-type declarations
/// (used by the encoder dispatcher to decide whether to emit any
/// extended type declarations beyond the primary type section).
///
/// Phase II-7 placeholder: returns 0 so the primary type-section
/// encoding keeps its current semantics. The real lifting lands when
/// the decoder's component-type fallback carries structural info in
/// origin metadata — this is the symmetric half.
pub(super) fn count_component_type_decls(program: &Program) -> usize {
    let _ = program;
    0
}
