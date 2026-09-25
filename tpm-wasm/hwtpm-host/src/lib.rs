//! In-process host for the `tegmentum:tpm/hardware-tpm` WASM component.
//!
//! Loads the guest component (built from `~/git/hwtpm-wasm`), fulfills its
//! `tegmentum:tpm/device` import via a pluggable [`DeviceHandler`], and
//! exposes every WIT export as a typed Rust method.
//!
//! The default handler talks to Linux's `/dev/tpmrm0`. Plug in your own
//! `DeviceHandler` to target `/dev/tpm0`, a swtpm socket, Windows TBS, or a
//! test fake — the guest surface stays identical.

mod bindings;
mod device;
mod engine;
mod error;
/// ADR-0029 Slice 1 pilot — wasmos-native host binding for the
/// imported `tegmentum:tpm/device` interface. Parallel to the
/// wasmtime bindgen impl in `engine`; the full engine migration
/// lands in Slice 3. See
/// `docs/design/runtime-abstraction/tpm-pkcs11-adr-0029-plan.md`.
pub mod wasmos_install;

pub use device::{DeviceHandler, LinuxTpmDevice, TPM_RC_FAILURE, TPM_RC_INITIALIZE};
pub use engine::HwTpmEngine;
pub use error::HwTpmError;
pub use wasmos_install::{DeviceHost, INTERFACE_NAME as DEVICE_INTERFACE_NAME};

// Re-export WIT-generated types that appear in the public API.
pub use bindings::tegmentum::tpm::types::{BlobType, TpmVersion};
