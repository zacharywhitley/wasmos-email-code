//! Embedded Tegmentum `binaryen-wasm` component bytes.
//!
//! Ships `binaryen_component.wasm` (the composed component,
//! ~8.4 MB) as a compile-time constant, so downstream
//! tooling using `wasmos-component-opt`'s `binaryen-component`
//! backend can obtain the artifact by adding this crate as a dep
//! instead of setting the `BINARYEN_COMPONENT` env var at runtime.
//!
//! Pairing:
//! ```ignore
//! use wasmos_binaryen_component_embed::BYTES;
//! let opt = wasmos_component_opt::Optimizer::new()
//!     .binaryen_component_from_bytes(BYTES)?
//!     .level(OptLevel::O2);
//! ```
//!
//! The vendored artifact is committed under `vendor/`. Rebuild via
//! `~/git/binaryen-wasm/scripts/build.sh` in the sibling repo when
//! Binaryen's version bumps and copy the resulting
//! `build/binaryen_component.wasm` back into
//! `vendor/binaryen_component.wasm` here. The optimizer's exposed
//! interface (`tegmentum:binaryen/optimizer@0.1.0`) is stable per
//! upstream's semver policy; downstream code doesn't need
//! coordinated changes for a Binaryen version bump alone.

/// Raw component bytes — feed into
/// `wasmos_component_opt::Optimizer::binaryen_component_from_bytes`
/// or `wasmos_component_opt::core_opt::BinaryenComponentOptimizer::
/// from_bytes` directly.
pub const BYTES: &[u8] =
    include_bytes!("../vendor/binaryen_component.wasm");

/// Sanity check — the vendored artifact is a Wasm binary (magic +
/// version), and it's a component-model artifact (layer=1 in the
/// version field). Trivial by construction, but the runtime check
/// catches a silently-broken vendor copy.
#[inline]
pub fn is_component_binary() -> bool {
    BYTES.len() >= 8
        && &BYTES[..4] == b"\0asm"
        // Layer 1 (component) uses version bytes `0x0d 0x00 0x01 0x00`;
        // core module layer 0 uses `0x01 0x00 0x00 0x00`. Match on
        // layer specifically so future core-only artifacts fail the
        // check.
        && BYTES[6..8] == [0x01, 0x00]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendored_bytes_look_like_a_component() {
        assert!(BYTES.len() > 1_000_000, "vendor artifact seems truncated");
        assert!(
            is_component_binary(),
            "vendor bytes don't have the component-model wasm magic"
        );
    }
}
