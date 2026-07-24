//! Component validation — wraps [`wasmcm_validator::validate`] and
//! discards the successful [`wasmcm_validator::ValidationReport`] to
//! give a `Result<(), String>` that both the native CLI (`wasmcm
//! validate`) and the `wasmcm-tools-guest` component can present.
//!
//! The native CLI historically ran validate with a
//! [`wasmcm_validator::BailSink`] (abort on the first diagnostic).
//! This module preserves that posture — the first error surfaces via
//! the `Err` arm; the sink itself never keeps state so no accumulator
//! bleeds across calls.
//!
//! # Why `String`?
//!
//! `wasmcm_validator::ValidationError` is std-heavy internally
//! (wasmparser-derived spans). WIT can't carry it as a rich variant,
//! and the guest can't hand it back to the embedder any other way, so
//! we render at the boundary. The message text matches what the CLI
//! would print with `eprintln!("error: {e}")` today.

use wasmcm_validator::BailSink;

/// Validate a Component Model binary. Returns `Ok(())` on success,
/// `Err(<rendered diagnostic>)` on the first observed error.
///
/// The report body (per-section counts) is intentionally discarded —
/// both current consumers (CLI + guest) surface only pass/fail. If
/// the report becomes interesting to a caller later, promote this to
/// a richer return type; today it would be dead output.
///
/// # Errors
///
/// Returns the [`wasmcm_validator::ValidationError`] rendered via its
/// `Display` impl.
pub fn validate_bytes(bytes: &[u8]) -> Result<(), String> {
    let mut sink = BailSink;
    wasmcm_validator::validate(bytes, &mut sink)
        .map(|_report| ())
        .map_err(|e| format!("{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smallest possible component: magic bytes + component layer
    /// preamble. Should validate cleanly.
    ///
    /// `0x00 0x61 0x73 0x6d 0x0d 0x00 0x01 0x00` — the component
    /// preamble per the CM binary format spec (§ Binary Format /
    /// Preamble).
    #[test]
    fn empty_component_validates() {
        let bytes = [0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00];
        assert!(validate_bytes(&bytes).is_ok());
    }

    #[test]
    fn nonsense_bytes_are_rejected() {
        let bytes = [0xff, 0xff, 0xff, 0xff];
        let err = validate_bytes(&bytes).expect_err("garbage bytes must fail validation");
        assert!(!err.is_empty(), "diagnostic string must be non-empty");
    }
}
