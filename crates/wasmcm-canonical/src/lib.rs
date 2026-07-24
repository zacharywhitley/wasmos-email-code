//! Canonical ABI runtime.
//!
//! Implements the CanonicalABI.md algorithms: lift, lower, load, store,
//! flat-lift, flat-lower, and the per-type marshalling for bool /
//! integers / floats / char / string / list / record / tuple / variant /
//! option / result / flags / enum / own / borrow.
//!
//! Execution modes (plan §13):
//!   - Interpreter / reference mode — this crate, initially.
//!   - Generated adapter mode — WasmCM synthesizes core-Wasm adapter
//!     modules. Milestone 10 work; lives in a sibling crate later.
//!   - Fused adapters — combined lift-then-lower for adjacent
//!     components. Post-Milestone-10 optimization.
//!
//! # Milestone 4 scope
//!
//! Scalar arms (M3) plus the fixed-shape aggregate types
//! (`record`, `tuple`, `flags`, `enum`) and — from the parallel M4
//! agent — `string` and `list<T>`. Variant / option / result land in
//! M5. Resources land in M6. Async, streams, and futures are deferred
//! entirely per the M1 [`wasmcm_ir::FeatureSet`] story.
//!
//! # Structure
//!
//! - [`layout`] — [`alignment`], [`size_of`], [`flatten`], plus the
//!   aggregate math ([`alignment_of_record`], [`size_of_record`],
//!   [`flatten_record`], and the tuple / flags / enum analogues) and
//!   the flat-parameter / result caps.
//! - [`core_ty`] — [`CoreFlatType`] and [`CoreValue`], the crate-local
//!   flat vocabulary that the Canonical ABI actually uses (a
//!   four-arm subset of the seven-arm core-Wasm value set exposed by
//!   `wasmcm-host-api`).
//! - [`value`] — [`ComponentValue`], the lifted Component-Model value
//!   with scalar + aggregate arms; `#[non_exhaustive]` for M5 growth.
//! - [`flat`] — [`flat_lift`] / [`flat_lower`] for scalars, plus
//!   [`flat_lift_record`] / [`flat_lower_record`] and the tuple /
//!   flags / enum analogues.
//! - [`mem`] — [`load_scalar`] / [`store_scalar`], plus
//!   [`load_record`] / [`store_record`] / [`load_tuple`] /
//!   [`store_tuple`] / [`load_flags`] / [`store_flags`] /
//!   [`load_enum`] / [`store_enum`].
//! - [`error`] — [`CanonError`].
//!
//! # `no_std`
//!
//! Compiles under `#![no_std]` with `extern crate alloc`. Only depends
//! on `wasmcm-ir` (types) and `thiserror` (error derive).

#![no_std]

extern crate alloc;

pub mod canon;
pub mod core_ty;
pub mod error;
pub mod flat;
pub mod layout;
pub mod mem;
pub mod resource;
pub mod value;

pub use crate::canon::{CanonOpts, PostReturnFn, ReallocFn, StringEncoding};
pub use crate::core_ty::{CoreFlatType, CoreValue};
pub use crate::error::CanonError;
pub use crate::flat::{
    coerce_lift, coerce_lower, enum_to_variant, flat_lift, flat_lift_borrow, flat_lift_enum,
    flat_lift_flags, flat_lift_option, flat_lift_own, flat_lift_record, flat_lift_result,
    flat_lift_tuple, flat_lift_variant, flat_lower, flat_lower_borrow, flat_lower_enum,
    flat_lower_flags, flat_lower_option, flat_lower_own, flat_lower_record,
    flat_lower_result, flat_lower_tuple, flat_lower_variant, flat_or_memory_params,
    flat_or_memory_results, option_to_variant, result_to_variant, validate_char,
    variant_to_option, variant_to_result, ParamMode,
};
pub use crate::layout::{
    align_up, alignment, alignment_list, alignment_of_enum, alignment_of_flags,
    alignment_of_record, alignment_of_tuple, alignment_of_variant, discriminant_size,
    flatten, flatten_enum, flatten_flags, flatten_list, flatten_record, flatten_tuple,
    flatten_variant, join_types, max_alignment_of_payloads, num_i32_flags, size_of,
    size_of_enum, size_of_flags, size_of_list, size_of_record, size_of_tuple,
    size_of_variant, variant_payload_offset, FieldLayout, CANON_ABI_MAX_STRING_BYTES,
    MAX_FLAT_PARAMS, MAX_FLAT_RESULTS,
};
pub use crate::mem::{
    load_borrow, load_enum, load_flags, load_list, load_option, load_own, load_record,
    load_result, load_scalar, load_string, load_tuple, load_variant, store_borrow,
    store_enum, store_flags, store_list, store_option, store_own, store_record,
    store_result, store_scalar, store_string, store_tuple, store_variant, UTF16_TAG,
};
pub use crate::resource::ResourceHandle;
pub use crate::value::ComponentValue;
