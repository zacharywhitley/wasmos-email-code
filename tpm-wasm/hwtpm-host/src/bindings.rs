//! WIT-mirroring Rust types for the `tegmentum:tpm@0.1.0` types
//! interface — the subset used by the `hardware-tpm` world. Post-
//! ADR-0029: hand-authored with wasmos-runtime-api's `WitEnum` derive
//! instead of `wasmtime::component::bindgen!`-generated bindings.

use wasmos_runtime_api::WitEnum;

/// A TPM result code. Non-zero values are TPM-version-specific error
/// codes.
pub type TpmError = u32;

/// TPM implementation version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum TpmVersion {
    /// TPM 1.2 specification
    Tpm12,
    /// TPM 2.0 specification
    Tpm20,
}

/// Blob encoding types for decode-blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum BlobType {
    /// Base64-encoded init state blob with BEGIN/END markers.
    Initstate,
}
