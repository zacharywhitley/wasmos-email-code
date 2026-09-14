//! Core module + core-type section handling.
//!
//! Core modules (component section id 1) are stored opaquely as
//! `Arc<[u8]>` — the runtime hands the bytes back to a core engine. We
//! capture the raw window via `Payload::ModuleSection`'s
//! `unchecked_range` and stash it on the enclosing component.
//!
//! Core type entries (component section id 3) grow the
//! `core_types_by_idx` resolution table *and* their bodies are now
//! captured on `Component::core_types` (parser review finding #6). The
//! v0.1 IR models the functype rec-group case verbatim; module types
//! and non-func rec-group entries collapse to [`CoreType::Other`] —
//! the runtime still hands core-module bytes to its core engine.

use alloc::sync::Arc;
use core::ops::Range;

use wasmcm_ir::{CoreModule, CoreType};
use wasmcm_loc::Location;

use crate::decoder::ComponentBuilder;
use crate::helpers::u32_index;
use crate::ParseResult;

/// Store a raw core-module window (from
/// `Payload::ModuleSection { unchecked_range, .. }`) into the
/// enclosing component's `core_modules` vector, and grow the
/// `core_modules_by_idx` resolution table.
///
/// Returns the module ordinal we just assigned.
///
/// # Errors
///
/// Returns [`crate::ParseError`] if the core-modules index space would
/// overflow `u32` (finding #4).
pub(crate) fn absorb_core_module(
    all_bytes: &[u8],
    range: Range<usize>,
    builder: &mut ComponentBuilder,
    loc: &Location,
) -> ParseResult<u32> {
    use wasmcm_ir::instances::{Origin, ResolvedRef};

    let ordinal = u32_index(builder.core_modules.len(), "core modules", loc)?;
    let slice = all_bytes.get(range).unwrap_or(&[]);
    let bytes: Arc<[u8]> = Arc::from(slice);
    builder.core_modules.push(CoreModule { bytes });
    builder
        .core_modules_by_idx
        .push(ResolvedRef::new(Origin::Definition(ordinal)));
    Ok(ordinal)
}

/// Absorb one core-type-section entry: push its translated body onto
/// `core_types`, and grow the `core_types_by_idx` resolution table so
/// `CoreTypeIdx(N)` resolves to the entry we just stored.
///
/// The two vectors stay in lock-step for `Origin::Definition` entries;
/// alias-introduced coretype indices continue to be added to
/// `core_types_by_idx` alone (via `grow_alias_index_space`) and are
/// resolved through their aliases.
///
/// # Errors
///
/// Returns [`crate::ParseError`] if the core-type index space would
/// overflow `u32` (finding #4).
pub(crate) fn absorb_core_type(
    builder: &mut ComponentBuilder,
    body: CoreType,
    loc: &Location,
) -> ParseResult<()> {
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    let ordinal = u32_index(builder.core_types.len(), "core types", loc)?;
    builder.core_types.push(body);
    builder
        .core_types_by_idx
        .push(ResolvedRef::new(Origin::Definition(ordinal)));
    Ok(())
}
