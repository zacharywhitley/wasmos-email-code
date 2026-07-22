//! `CanonOpts` and spill-detection helpers.
//!
//! Covers:
//!   - [`CanonOpts::default`] and its field defaults.
//!   - [`ParamMode`] behaviour of [`flat_or_memory_params`] /
//!     [`flat_or_memory_results`] around the `MAX_FLAT_PARAMS` /
//!     `MAX_FLAT_RESULTS` boundary.
//!   - `Debug` shape of `CanonOpts` (no closure introspection).

use wasmcm_canonical::{
    flat_or_memory_params, flat_or_memory_results, CanonOpts, CoreFlatType, ParamMode,
    StringEncoding, MAX_FLAT_PARAMS, MAX_FLAT_RESULTS,
};

// -- CanonOpts default ---------------------------------------------

#[test]
fn canon_opts_default_encoding_is_utf8() {
    let opts = CanonOpts::default();
    assert_eq!(opts.string_encoding, StringEncoding::Utf8);
}

#[test]
fn canon_opts_default_has_no_memory() {
    let opts = CanonOpts::default();
    assert!(opts.memory.is_none());
}

#[test]
fn canon_opts_default_has_no_realloc() {
    let opts = CanonOpts::default();
    assert!(opts.realloc.is_none());
}

#[test]
fn canon_opts_default_has_no_post_return() {
    let opts = CanonOpts::default();
    assert!(opts.post_return.is_none());
}

#[test]
fn canon_opts_debug_hides_closures() {
    let opts = CanonOpts::default();
    let s = format!("{opts:?}");
    // The Debug impl should not attempt to print closure internals;
    // just record presence.
    assert!(s.contains("realloc_present"));
    assert!(s.contains("memory_present"));
    assert!(s.contains("post_return_present"));
    assert!(s.contains("Utf8"));
}

// -- ParamMode: flat vs memory params ------------------------------

#[test]
fn params_at_max_flat_ride_flat() {
    // Exactly MAX_FLAT_PARAMS slots — must ride flat.
    let flats: Vec<CoreFlatType> =
        (0..MAX_FLAT_PARAMS).map(|_| CoreFlatType::I32).collect();
    assert_eq!(flat_or_memory_params(&flats, 999, 4), ParamMode::Flat);
}

#[test]
fn params_over_max_flat_spill_to_memory() {
    let flats: Vec<CoreFlatType> =
        (0..=MAX_FLAT_PARAMS).map(|_| CoreFlatType::I32).collect();
    assert_eq!(
        flat_or_memory_params(&flats, 64, 4),
        ParamMode::Memory { size: 64, align: 4 }
    );
}

#[test]
fn empty_params_ride_flat() {
    assert_eq!(flat_or_memory_params(&[], 0, 1), ParamMode::Flat);
}

// -- ParamMode: flat vs memory results -----------------------------

#[test]
fn one_result_rides_flat() {
    let flats = [CoreFlatType::I32];
    assert_eq!(flat_or_memory_results(&flats, 4, 4), ParamMode::Flat);
}

#[test]
fn two_results_spill_to_memory() {
    // Current spec revision caps flat results at 1.
    let flats = [CoreFlatType::I32, CoreFlatType::I32];
    assert_eq!(
        flat_or_memory_results(&flats, 8, 4),
        ParamMode::Memory { size: 8, align: 4 }
    );
    assert_eq!(MAX_FLAT_RESULTS, 1);
}

#[test]
fn empty_results_ride_flat() {
    assert_eq!(flat_or_memory_results(&[], 0, 1), ParamMode::Flat);
}
