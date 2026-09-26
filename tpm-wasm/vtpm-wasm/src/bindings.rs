//! WIT-mirroring Rust types for `tegmentum:tpm@0.1.0` (the `types`
//! interface). Post-ADR-0029: hand-authored with wasmos-runtime-api's
//! `WitEnum`/`WitFlags`/`WitRecord` derives instead of
//! `wasmtime::component::bindgen!`-generated bindings.
//!
//! The derives auto-map Rust identifiers to their WIT kebab-case
//! equivalents (e.g. `SaveState` ↔ `save-state`) so these types
//! round-trip cleanly through `Value::Enum` / `Value::Flags` /
//! `Value::Record` when passed to `SyncInstance::call_export`.

use wasmos_runtime_api::{WitEnum, WitFlags, WitRecord};

/// A TPM result code. Non-zero values are TPM-version-specific error
/// codes. See TCG TPM 1.2 Part 2 Section 17 or TPM 2.0 Part 2
/// Section 6.6.3.
pub type TpmError = u32;

/// TPM implementation version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum TpmVersion {
    /// TPM 1.2 specification
    Tpm12,
    /// TPM 2.0 specification
    Tpm20,
}

/// Categories of persistent TPM state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum StateType {
    /// Permanent/NV state (endorsement hierarchy, owner auth, etc.)
    Permanent,
    /// Volatile state (PCR values, sessions, loaded keys, etc.)
    Volatile,
    /// Saved state for S3/suspend resume
    SaveState,
}

/// Bitmask of state types for validation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, WitFlags)]
pub struct StateValidationFlags {
    pub permanent: bool,
    pub volatile: bool,
    pub save_state: bool,
}

/// Informational query categories (can be combined).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, WitFlags)]
pub struct InfoFlags {
    /// TPM specification family, level, and revision
    pub tpm_specification: bool,
    /// Manufacturer, model, firmware version
    pub tpm_attributes: bool,
    /// Supported RSA key sizes and other feature info
    pub tpm_features: bool,
    /// Currently enabled algorithms and ECC curves
    pub runtime_algorithms: bool,
    /// Currently enabled command codes
    pub runtime_commands: bool,
    /// Active profile name and configuration
    pub active_profile: bool,
    /// All available profile definitions
    pub available_profiles: bool,
}

/// Well-known TPM property identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum TpmProperty {
    RsaKeyLengthMax,
    BufferMax,
    KeyHandles,
    OwnerEvictKeyHandles,
    MinAuthSessions,
    MinTransSessions,
    MinDaaSessions,
    MinSessionList,
    MinCounters,
    NumFamilyTableEntryMin,
    NumDelegateTableEntryMin,
    SpaceSafetyMargin,
    MaxNvSpace,
    MaxSavestateSpace,
    MaxVolatilestateSpace,
}

/// Blob encoding types for decode-blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum BlobType {
    /// Base64-encoded init state blob with BEGIN/END markers.
    Initstate,
}

/// Result of set-buffer-size, reporting actual and allowed range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitRecord)]
pub struct BufferSizeInfo {
    pub size: u32,
    pub min_size: u32,
    pub max_size: u32,
}
