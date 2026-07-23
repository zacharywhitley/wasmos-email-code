//! Embedded wasm-cm runtime-guest and its C ABI shape.
//!
//! Runtime-guest is compiled separately in the `wasm-cm` repo and copied
//! in as an `include_bytes!` blob. Fragile: the bytes must exist at
//! build time. If the artifact is missing, run:
//!
//!   cd /Users/zacharywhitley/git/wasm-cm
//!   cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release
//!
//! Long-term this should be a real build-time dep or a published npm/
//! crates.io artifact.

pub const RUNTIME_GUEST_WASM: &[u8] = include_bytes!(
    "../../../../wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm"
);

/// Runtime-guest C ABI names exposed as core exports.
/// See `/Users/zacharywhitley/git/wasm-cm/hosts/js/src/shim.mjs` for the
/// JS-side driver of the same ABI.
pub mod abi {
    pub const ALLOC: &str = "wasmcm_alloc";
    pub const FREE: &str = "wasmcm_free";
    pub const PARSE_V2: &str = "wasmcm_parse_v2";
    pub const INSTANTIATE_V2: &str = "wasmcm_instantiate_v2";
    pub const CALL_EXPORT_V2: &str = "wasmcm_call_export_v2";
    pub const ABI_VERSION: &str = "wasmcm_abi_version";
}
