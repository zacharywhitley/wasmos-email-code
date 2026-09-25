//! Guest-side WASM component that exposes a real hardware TPM through the
//! `tegmentum:tpm/hardware-tpm` world.
//!
//! The guest is a thin pass-through: `commands.process` forwards straight to
//! the host-provided `device.send`, which in turn talks to `/dev/tpmrm0` (or
//! equivalent). Everything TPM-protocol lives in the caller and in the
//! hardware itself; this crate only bridges the WIT contract to the device.

wit_bindgen::generate!({
    path: "../tpm-wit/wit",
    world: "hardware-tpm",
});

use exports::tegmentum::tpm::commands::Guest as CommandsGuest;
use exports::tegmentum::tpm::lifecycle::Guest as LifecycleGuest;
use exports::tegmentum::tpm::tis::Guest as TisGuest;
use tegmentum::tpm::device;
use tegmentum::tpm::types::{BlobType, TpmError, TpmVersion};

/// TPM_RC_COMMAND_CODE — returned for anything a hardware TPM cannot honor
/// through the resource-manager device (state blobs, buffer sizing, locality-4
/// hashing, cancel, etc.).
const TPM_RC_COMMAND_CODE: TpmError = 0x0000_0143;

/// Component version, packed as major.minor.micro per lifecycle.get-version.
const HWTPM_VERSION: u32 = 0x00_00_01;

struct Component;

impl LifecycleGuest for Component {
    fn get_version() -> u32 {
        HWTPM_VERSION
    }

    fn choose_version(version: TpmVersion) -> Result<(), TpmError> {
        // A real TPM already is what it is. We only accept TPM 2.0, since
        // /dev/tpmrm0 (the kernel resource manager) is TPM 2.0-only.
        match version {
            TpmVersion::Tpm20 => Ok(()),
            TpmVersion::Tpm12 => Err(TPM_RC_COMMAND_CODE),
        }
    }

    fn init() -> Result<(), TpmError> {
        device::open()
    }

    fn terminate() {
        device::close();
    }

    fn was_manufactured() -> bool {
        // A physical TPM is always "manufactured" by definition.
        true
    }

    fn decode_blob(_data: String, _blob_type: BlobType) -> Result<Vec<u8>, TpmError> {
        // Blob decoding is a libtpms concept; no equivalent on hardware.
        Err(TPM_RC_COMMAND_CODE)
    }
}

impl CommandsGuest for Component {
    fn process(command: Vec<u8>) -> Result<Vec<u8>, TpmError> {
        device::send(&command)
    }

    fn cancel_command() -> Result<(), TpmError> {
        // /dev/tpmrm0 has no in-band cancel; the TIS cancel register is not
        // reachable through the resource manager.
        Err(TPM_RC_COMMAND_CODE)
    }
}

impl TisGuest for Component {
    fn hash_start() -> Result<(), TpmError> {
        Err(TPM_RC_COMMAND_CODE)
    }

    fn hash_data(_data: Vec<u8>) -> Result<(), TpmError> {
        Err(TPM_RC_COMMAND_CODE)
    }

    fn hash_end() -> Result<(), TpmError> {
        Err(TPM_RC_COMMAND_CODE)
    }

    fn tpm_established_get() -> Result<bool, TpmError> {
        // Reachable only from locality 3/4, which /dev/tpmrm0 does not expose.
        Err(TPM_RC_COMMAND_CODE)
    }

    fn tpm_established_reset() -> Result<(), TpmError> {
        Err(TPM_RC_COMMAND_CODE)
    }
}

export!(Component);
