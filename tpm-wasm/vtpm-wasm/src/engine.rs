//! ADR-0029 Slice 3a: `wasmtime`-free in-process host for the
//! `tegmentum:tpm/ephemeral-tpm` world.
//!
//! Runtime injection via
//! `wasmos_runtime_select::SelectedSyncRuntime` (sync-facade feature);
//! guest exports dispatched via
//! `SyncInstance::call_typed_export<Args, Ret>` — typed lifting
//! through `WitEnum`/`WitFlags`/`WitRecord`-derived mirrors
//! (`TpmVersion`, `StateType`, `TpmProperty`, `BlobType`,
//! `StateValidationFlags`, `InfoFlags`, `BufferSizeInfo`) plus
//! wasmos-runtime-api's built-in `Result<T, E>` / `Vec<u8>` /
//! primitive impls. Each method body is 2-3 lines.
//!
//! The `ephemeral-tpm` world imports nothing beyond WASI; the WASI
//! environment is `sandboxed().inherit_stderr()`.

use std::path::Path;

use wasmos_runtime_api::{
    impl_typed_host_for_wit_bridge, Bytes, ComponentSource, ExecutionContext, HostImports,
    RuntimeConfig, WasiEnvironment,
};
use wasmos_runtime_select::{
    SelectedSyncInstance as SyncInstance, SelectedSyncRuntime as SyncRuntime,
};

use crate::bindings::{
    BlobType, BufferSizeInfo, InfoFlags, StateType, StateValidationFlags, TpmProperty, TpmVersion,
};
use crate::error::VtpmError;

// Opt WIT-mirroring types into typed-export dispatch. The
// primitives / tuples / `Result<T, E>` / `Vec<T>` impls that ship in
// wasmos-runtime-api cover the rest of the surface.
impl_typed_host_for_wit_bridge!(TpmVersion);
impl_typed_host_for_wit_bridge!(StateType);
impl_typed_host_for_wit_bridge!(TpmProperty);
impl_typed_host_for_wit_bridge!(BlobType);
impl_typed_host_for_wit_bridge!(StateValidationFlags);
impl_typed_host_for_wit_bridge!(InfoFlags);
impl_typed_host_for_wit_bridge!(BufferSizeInfo);

const LIFECYCLE_IFACE: &str = "tegmentum:tpm/lifecycle@0.1.0";
const COMMANDS_IFACE: &str = "tegmentum:tpm/commands@0.1.0";
const STATE_IFACE: &str = "tegmentum:tpm/state@0.1.0";
const CONFIG_IFACE: &str = "tegmentum:tpm/config@0.1.0";
const TIS_IFACE: &str = "tegmentum:tpm/tis@0.1.0";

/// In-process virtual TPM engine backed by a WASM component that
/// implements the `tegmentum:tpm/ephemeral-tpm` world.
///
/// All methods take `&mut self` — callers are responsible for
/// synchronization if shared across threads.
pub struct VtpmEngine {
    #[allow(dead_code)] // owns the private tokio runtime the SyncInstance shares
    runtime: SyncRuntime,
    instance: SyncInstance,
}

impl VtpmEngine {
    /// Load an ephemeral-tpm WASM component from disk.
    pub fn new(component_path: &Path) -> Result<Self, VtpmError> {
        let bytes = std::fs::read(component_path).map_err(|e| {
            VtpmError::Protocol(format!("reading {}: {e}", component_path.display()))
        })?;
        Self::from_bytes(&bytes)
    }

    /// Load an ephemeral-tpm WASM component from raw bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VtpmError> {
        let runtime = SyncRuntime::new(RuntimeConfig::default())?;
        let component = runtime.compile_component(
            ComponentSource::Bytes {
                bytes: bytes.to_vec().into(),
                name: Some("vtpm-wasm".into()),
            },
            Default::default(),
        )?;
        // wasi-libc's __wasilibc_init_environ + argv setup expects a
        // program name in argv[0]. Empty args triggers a subtle
        // wasi-libc code path that on some WAMR builds can trip an
        // unreachable during ctor init. Providing a canonical name is
        // free on wasmtime and defensive on wamr-cm.
        let env = WasiEnvironment::sandboxed()
            .inherit_stderr()
            .with_arg("vtpm-wasm");
        let instance = runtime.instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(env)
                .with_host_imports(HostImports::new()),
        )?;
        Ok(Self { runtime, instance })
    }

    fn export(&self, iface: &str, method: &str) -> String {
        format!("{iface}#{method}")
    }

    // ─── lifecycle ─────────────────────────────────────────────

    /// Get the packed version of the TPM implementation.
    pub fn get_version(&mut self) -> Result<u32, VtpmError> {
        let name = self.export(LIFECYCLE_IFACE, "get-version");
        Ok(self.instance.call_typed_export::<_, u32>(&name, ())?)
    }

    /// Select the TPM specification version before init.
    pub fn choose_version(&mut self, version: TpmVersion) -> Result<(), VtpmError> {
        let name = self.export(LIFECYCLE_IFACE, "choose-version");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, (version,))?;
        r.map_err(VtpmError::Tpm)
    }

    /// Initialize the TPM after choose-version and state setup.
    pub fn init_tpm(&mut self) -> Result<(), VtpmError> {
        let name = self.export(LIFECYCLE_IFACE, "init");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(VtpmError::Tpm)
    }

    /// Shutdown and release TPM resources.
    pub fn terminate(&mut self) -> Result<(), VtpmError> {
        let name = self.export(LIFECYCLE_IFACE, "terminate");
        self.instance.call_typed_export::<_, ()>(&name, ())?;
        Ok(())
    }

    /// Returns true if the TPM has valid permanent state.
    pub fn was_manufactured(&mut self) -> Result<bool, VtpmError> {
        let name = self.export(LIFECYCLE_IFACE, "was-manufactured");
        Ok(self.instance.call_typed_export::<_, bool>(&name, ())?)
    }

    /// Decode a base64-encoded state blob to raw binary.
    pub fn decode_blob(&mut self, data: &str, blob_type: BlobType) -> Result<Vec<u8>, VtpmError> {
        let name = self.export(LIFECYCLE_IFACE, "decode-blob");
        // `list<u8>` returns canonicalise to Value::Bytes; lift as Bytes
        // and materialize as Vec<u8> at the caller boundary.
        let r: Result<Bytes, u32> = self
            .instance
            .call_typed_export(&name, (data.to_string(), blob_type))?;
        r.map(|b| b.to_vec()).map_err(VtpmError::Tpm)
    }

    // ─── commands ──────────────────────────────────────────────

    /// Submit a raw TPM command and receive the response.
    pub fn process(&mut self, command: &[u8]) -> Result<Vec<u8>, VtpmError> {
        let name = self.export(COMMANDS_IFACE, "process");
        let r: Result<Bytes, u32> = self
            .instance
            .call_typed_export(&name, (command.to_vec(),))?;
        r.map(|b| b.to_vec()).map_err(VtpmError::Tpm)
    }

    /// Request cancellation of the currently executing command.
    pub fn cancel_command(&mut self) -> Result<(), VtpmError> {
        let name = self.export(COMMANDS_IFACE, "cancel-command");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(VtpmError::Tpm)
    }

    // ─── state ─────────────────────────────────────────────────

    /// Retrieve a TPM state blob.
    pub fn get_state(&mut self, st: StateType) -> Result<Vec<u8>, VtpmError> {
        let name = self.export(STATE_IFACE, "get-state");
        let r: Result<Bytes, u32> = self.instance.call_typed_export(&name, (st,))?;
        r.map(|b| b.to_vec()).map_err(VtpmError::Tpm)
    }

    /// Load a state blob before init.
    pub fn set_state(&mut self, st: StateType, data: &[u8]) -> Result<(), VtpmError> {
        let name = self.export(STATE_IFACE, "set-state");
        let r: Result<(), u32> = self
            .instance
            .call_typed_export(&name, (st, data.to_vec()))?;
        r.map_err(VtpmError::Tpm)
    }

    /// Validate state blob compatibility before init.
    pub fn validate_state(
        &mut self,
        flags: StateValidationFlags,
        extra: u32,
    ) -> Result<(), VtpmError> {
        let name = self.export(STATE_IFACE, "validate-state");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, (flags, extra))?;
        r.map_err(VtpmError::Tpm)
    }

    /// Store all volatile state in a single blob for migration.
    pub fn volatile_all_store(&mut self) -> Result<Vec<u8>, VtpmError> {
        let name = self.export(STATE_IFACE, "volatile-all-store");
        let r: Result<Bytes, u32> = self.instance.call_typed_export(&name, ())?;
        r.map(|b| b.to_vec()).map_err(VtpmError::Tpm)
    }

    // ─── config ────────────────────────────────────────────────

    /// Query a TPM property value.
    pub fn get_property(&mut self, prop: TpmProperty) -> Result<i32, VtpmError> {
        let name = self.export(CONFIG_IFACE, "get-property");
        let r: Result<i32, u32> = self.instance.call_typed_export(&name, (prop,))?;
        r.map_err(VtpmError::Tpm)
    }

    /// Set the command/response buffer size.
    pub fn set_buffer_size(&mut self, wanted: u32) -> Result<BufferSizeInfo, VtpmError> {
        let name = self.export(CONFIG_IFACE, "set-buffer-size");
        let r: Result<BufferSizeInfo, u32> = self.instance.call_typed_export(&name, (wanted,))?;
        r.map_err(VtpmError::Tpm)
    }

    /// Set the operational profile (JSON string).
    pub fn set_profile(&mut self, profile: &str) -> Result<(), VtpmError> {
        let name = self.export(CONFIG_IFACE, "set-profile");
        let r: Result<(), u32> = self
            .instance
            .call_typed_export(&name, (profile.to_string(),))?;
        r.map_err(VtpmError::Tpm)
    }

    /// Query TPM info as JSON.
    pub fn get_info(&mut self, flags: InfoFlags) -> Result<String, VtpmError> {
        let name = self.export(CONFIG_IFACE, "get-info");
        Ok(self
            .instance
            .call_typed_export::<_, String>(&name, (flags,))?)
    }

    /// Set debug verbosity (0 disables).
    pub fn set_debug_level(&mut self, level: u32) -> Result<(), VtpmError> {
        let name = self.export(CONFIG_IFACE, "set-debug-level");
        self.instance.call_typed_export::<_, ()>(&name, (level,))?;
        Ok(())
    }

    /// Set a prefix for debug messages.
    pub fn set_debug_prefix(&mut self, prefix: &str) -> Result<(), VtpmError> {
        let name = self.export(CONFIG_IFACE, "set-debug-prefix");
        let r: Result<(), u32> = self
            .instance
            .call_typed_export(&name, (prefix.to_string(),))?;
        r.map_err(VtpmError::Tpm)
    }

    // ─── tis ───────────────────────────────────────────────────

    /// Begin hash sequence for extend-to-PCR-17 at locality 4.
    pub fn hash_start(&mut self) -> Result<(), VtpmError> {
        let name = self.export(TIS_IFACE, "hash-start");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(VtpmError::Tpm)
    }

    /// Feed data into the active hash.
    pub fn hash_data(&mut self, data: &[u8]) -> Result<(), VtpmError> {
        let name = self.export(TIS_IFACE, "hash-data");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, (data.to_vec(),))?;
        r.map_err(VtpmError::Tpm)
    }

    /// Complete hash and extend PCR 17.
    pub fn hash_end(&mut self) -> Result<(), VtpmError> {
        let name = self.export(TIS_IFACE, "hash-end");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(VtpmError::Tpm)
    }

    /// Query TPM Established bit.
    pub fn tpm_established_get(&mut self) -> Result<bool, VtpmError> {
        let name = self.export(TIS_IFACE, "tpm-established-get");
        let r: Result<bool, u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(VtpmError::Tpm)
    }

    /// Reset TPM Established bit (only from locality 3–4).
    pub fn tpm_established_reset(&mut self) -> Result<(), VtpmError> {
        let name = self.export(TIS_IFACE, "tpm-established-reset");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(VtpmError::Tpm)
    }
}
