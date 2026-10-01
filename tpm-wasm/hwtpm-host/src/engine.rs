//! ADR-0029 Slice 3b: `wasmtime`-free in-process host for the
//! `tegmentum:tpm/hardware-tpm` world.
//!
//! Runtime injection via
//! `wasmos_runtime_select::SelectedSyncRuntime` (sync-facade feature);
//! the imported `tegmentum:tpm/device` interface is satisfied by
//! [`crate::DeviceHost`] via `install_on(HostImports)`.
//!
//! Guest exports dispatched via
//! `SyncInstance::call_typed_export<Args, Ret>` — typed lifting
//! through `WitEnum`-derived `TpmVersion`/`BlobType` mirrors plus
//! wasmos-runtime-api's built-in `Result<T, E>` / `Vec<u8>` /
//! primitive impls. Each method body is 2-3 lines; every lift error
//! surfaces as `HwTpmError::Runtime` (naming the actual shape seen).

use std::path::Path;

use wasmos_runtime_api::{
    impl_typed_host_for_wit_bridge, Bytes, ComponentSource, ExecutionContext, HostImports,
    RuntimeConfig, WasiEnvironment,
};
use wasmos_runtime_select::{
    SelectedSyncInstance as SyncInstance, SelectedSyncRuntime as SyncRuntime,
};

use crate::bindings::{BlobType, TpmVersion};
use crate::device::{DeviceHandler, LinuxTpmDevice};
use crate::error::HwTpmError;
use crate::wasmos_install::DeviceHost;

// Opt the two WIT-mirroring enums into typed-export dispatch. The
// primitives / tuples / `Result<T, E>` / `Vec<T>` impls that ship in
// wasmos-runtime-api handle the rest of the surface.
impl_typed_host_for_wit_bridge!(TpmVersion);
impl_typed_host_for_wit_bridge!(BlobType);

const LIFECYCLE_IFACE: &str = "tegmentum:tpm/lifecycle@0.1.0";
const COMMANDS_IFACE: &str = "tegmentum:tpm/commands@0.1.0";
const TIS_IFACE: &str = "tegmentum:tpm/tis@0.1.0";

/// In-process host for the `tegmentum:tpm/hardware-tpm` component.
/// Owns a pluggable [`DeviceHandler`] backend and exposes every
/// WIT-defined lifecycle/commands/tis function as a typed Rust method.
///
/// All methods take `&mut self` — callers synchronize if shared across
/// threads. A real TPM is a shared single-instance resource, so most
/// callers keep one engine behind a mutex for the process lifetime.
pub struct HwTpmEngine {
    #[allow(dead_code)] // owns the private tokio runtime the SyncInstance shares
    runtime: SyncRuntime,
    instance: SyncInstance,
}

impl HwTpmEngine {
    /// Load a hardware-tpm WASM component from disk, using the Linux
    /// resource-manager device (`/dev/tpmrm0`).
    pub fn new(component_path: &Path) -> Result<Self, HwTpmError> {
        Self::new_with_device(component_path, Box::new(LinuxTpmDevice::resource_manager()))
    }

    /// Load a hardware-tpm WASM component from disk with a custom
    /// device handler (e.g. `/dev/tpm0`, swtpm socket, Windows TBS
    /// shim, test fake).
    pub fn new_with_device(
        component_path: &Path,
        device: Box<dyn DeviceHandler>,
    ) -> Result<Self, HwTpmError> {
        let bytes = std::fs::read(component_path).map_err(|e| {
            HwTpmError::Protocol(format!("reading {}: {e}", component_path.display()))
        })?;
        Self::from_bytes(&bytes, device)
    }

    /// Load a hardware-tpm WASM component from raw bytes.
    pub fn from_bytes(bytes: &[u8], device: Box<dyn DeviceHandler>) -> Result<Self, HwTpmError> {
        let runtime = SyncRuntime::new(RuntimeConfig::default())?;
        let component = runtime.compile_component(
            ComponentSource::Bytes {
                bytes: bytes.to_vec().into(),
                name: Some("hwtpm-host".into()),
            },
            Default::default(),
        )?;
        let env = WasiEnvironment::sandboxed().inherit_stderr();
        let imports = DeviceHost::new(device).install_on(HostImports::new());
        let instance = runtime.instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(env)
                .with_host_imports(imports),
        )?;
        Ok(Self { runtime, instance })
    }

    fn export(&self, iface: &str, method: &str) -> String {
        format!("{iface}#{method}")
    }

    // ─── lifecycle ─────────────────────────────────────────────

    pub fn get_version(&mut self) -> Result<u32, HwTpmError> {
        let name = self.export(LIFECYCLE_IFACE, "get-version");
        Ok(self.instance.call_typed_export::<_, u32>(&name, ())?)
    }

    pub fn choose_version(&mut self, version: TpmVersion) -> Result<(), HwTpmError> {
        let name = self.export(LIFECYCLE_IFACE, "choose-version");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, (version,))?;
        r.map_err(HwTpmError::Tpm)
    }

    /// Open the underlying TPM device via the DeviceHandler.
    pub fn init_tpm(&mut self) -> Result<(), HwTpmError> {
        let name = self.export(LIFECYCLE_IFACE, "init");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(HwTpmError::Tpm)
    }

    /// Close the underlying TPM device via the DeviceHandler.
    pub fn terminate(&mut self) -> Result<(), HwTpmError> {
        let name = self.export(LIFECYCLE_IFACE, "terminate");
        self.instance.call_typed_export::<_, ()>(&name, ())?;
        Ok(())
    }

    pub fn was_manufactured(&mut self) -> Result<bool, HwTpmError> {
        let name = self.export(LIFECYCLE_IFACE, "was-manufactured");
        Ok(self.instance.call_typed_export::<_, bool>(&name, ())?)
    }

    pub fn decode_blob(&mut self, data: &str, blob_type: BlobType) -> Result<Vec<u8>, HwTpmError> {
        let name = self.export(LIFECYCLE_IFACE, "decode-blob");
        // `list<u8>` returns canonicalise to Value::Bytes; lift as Bytes
        // then materialize as Vec<u8> at the caller boundary.
        let r: Result<Bytes, u32> = self
            .instance
            .call_typed_export(&name, (data.to_string(), blob_type))?;
        r.map(|b| b.to_vec()).map_err(HwTpmError::Tpm)
    }

    // ─── commands ──────────────────────────────────────────────

    /// Submit a raw TPM command; the guest forwards it to the DeviceHandler.
    pub fn process(&mut self, command: &[u8]) -> Result<Vec<u8>, HwTpmError> {
        let name = self.export(COMMANDS_IFACE, "process");
        let r: Result<Bytes, u32> = self
            .instance
            .call_typed_export(&name, (command.to_vec(),))?;
        r.map(|b| b.to_vec()).map_err(HwTpmError::Tpm)
    }

    pub fn cancel_command(&mut self) -> Result<(), HwTpmError> {
        let name = self.export(COMMANDS_IFACE, "cancel-command");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(HwTpmError::Tpm)
    }

    // ─── tis ───────────────────────────────────────────────────

    pub fn hash_start(&mut self) -> Result<(), HwTpmError> {
        let name = self.export(TIS_IFACE, "hash-start");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(HwTpmError::Tpm)
    }

    pub fn hash_data(&mut self, data: &[u8]) -> Result<(), HwTpmError> {
        let name = self.export(TIS_IFACE, "hash-data");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, (data.to_vec(),))?;
        r.map_err(HwTpmError::Tpm)
    }

    pub fn hash_end(&mut self) -> Result<(), HwTpmError> {
        let name = self.export(TIS_IFACE, "hash-end");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(HwTpmError::Tpm)
    }

    pub fn tpm_established_get(&mut self) -> Result<bool, HwTpmError> {
        let name = self.export(TIS_IFACE, "tpm-established-get");
        let r: Result<bool, u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(HwTpmError::Tpm)
    }

    pub fn tpm_established_reset(&mut self) -> Result<(), HwTpmError> {
        let name = self.export(TIS_IFACE, "tpm-established-reset");
        let r: Result<(), u32> = self.instance.call_typed_export(&name, ())?;
        r.map_err(HwTpmError::Tpm)
    }
}
