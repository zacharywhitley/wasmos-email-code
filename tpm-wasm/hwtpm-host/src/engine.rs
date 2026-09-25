use std::path::Path;

use wasmtime::component::Component;
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::bindings::tegmentum::tpm::types::{BlobType, TpmVersion};
use crate::bindings::HardwareTpm;
use crate::device::{DeviceHandler, LinuxTpmDevice};
use crate::error::HwTpmError;

struct WasmState {
    wasi: WasiCtx,
    table: wasmtime::component::ResourceTable,
    device: Box<dyn DeviceHandler>,
}

impl WasiView for WasmState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

// The types interface is data-only; the Host trait is empty but still
// required to satisfy add_to_linker's bounds.
impl crate::bindings::tegmentum::tpm::types::Host for WasmState {}

// Wire the imported device interface: guest calls -> host DeviceHandler.
impl crate::bindings::tegmentum::tpm::device::Host for WasmState {
    fn open(&mut self) -> Result<(), u32> {
        self.device.open()
    }

    fn send(&mut self, command: Vec<u8>) -> Result<Vec<u8>, u32> {
        self.device.send(&command)
    }

    fn close(&mut self) {
        self.device.close();
    }
}

/// In-process host for the `tegmentum:tpm/hardware-tpm` component. Owns a
/// pluggable [`DeviceHandler`] backend and exposes the WIT-defined lifecycle,
/// commands, and TIS surface as typed Rust methods.
///
/// All methods take `&mut self` — callers synchronize if shared across
/// threads. A real TPM is a shared single-instance resource, so most callers
/// will keep one engine behind a mutex for the process lifetime.
pub struct HwTpmEngine {
    store: Store<WasmState>,
    instance: HardwareTpm,
}

impl HwTpmEngine {
    /// Load a hardware-tpm WASM component from disk, using the Linux
    /// resource-manager device (`/dev/tpmrm0`).
    pub fn new(component_path: &Path) -> Result<Self, HwTpmError> {
        Self::new_with_device(component_path, Box::new(LinuxTpmDevice::resource_manager()))
    }

    /// Load a hardware-tpm WASM component from disk with a custom device
    /// handler (e.g. `/dev/tpm0`, swtpm socket, Windows TBS shim, test fake).
    pub fn new_with_device(
        component_path: &Path,
        device: Box<dyn DeviceHandler>,
    ) -> Result<Self, HwTpmError> {
        let engine = Self::make_engine()?;
        let component = Component::from_file(&engine, component_path).map_err(HwTpmError::Runtime)?;
        Self::instantiate(engine, component, device)
    }

    /// Load a hardware-tpm WASM component from raw bytes.
    pub fn from_bytes(bytes: &[u8], device: Box<dyn DeviceHandler>) -> Result<Self, HwTpmError> {
        let engine = Self::make_engine()?;
        let component = Component::from_binary(&engine, bytes).map_err(HwTpmError::Runtime)?;
        Self::instantiate(engine, component, device)
    }

    fn make_engine() -> Result<Engine, HwTpmError> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        Engine::new(&config).map_err(HwTpmError::Runtime)
    }

    fn instantiate(
        engine: Engine,
        component: Component,
        device: Box<dyn DeviceHandler>,
    ) -> Result<Self, HwTpmError> {
        let wasi = WasiCtxBuilder::new().inherit_stderr().build();
        let state = WasmState {
            wasi,
            table: wasmtime::component::ResourceTable::new(),
            device,
        };
        let mut store = Store::new(&engine, state);

        let mut linker = wasmtime::component::Linker::<WasmState>::new(&engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(HwTpmError::Runtime)?;
        HardwareTpm::add_to_linker::<_, wasmtime::component::HasSelf<WasmState>>(
            &mut linker,
            |state| state,
        )
        .map_err(HwTpmError::Runtime)?;

        let instance = HardwareTpm::instantiate(&mut store, &component, &linker)
            .map_err(HwTpmError::Runtime)?;

        Ok(Self { store, instance })
    }

    // -- lifecycle --

    pub fn get_version(&mut self) -> Result<u32, HwTpmError> {
        self.instance
            .tegmentum_tpm_lifecycle()
            .call_get_version(&mut self.store)
            .map_err(Into::into)
    }

    pub fn choose_version(&mut self, version: TpmVersion) -> Result<(), HwTpmError> {
        self.instance
            .tegmentum_tpm_lifecycle()
            .call_choose_version(&mut self.store, version)
            .map_err(HwTpmError::Runtime)?
            .map_err(HwTpmError::Tpm)
    }

    /// Open the underlying TPM device via the DeviceHandler.
    pub fn init_tpm(&mut self) -> Result<(), HwTpmError> {
        self.instance
            .tegmentum_tpm_lifecycle()
            .call_init(&mut self.store)
            .map_err(HwTpmError::Runtime)?
            .map_err(HwTpmError::Tpm)
    }

    /// Close the underlying TPM device via the DeviceHandler.
    pub fn terminate(&mut self) -> Result<(), HwTpmError> {
        self.instance
            .tegmentum_tpm_lifecycle()
            .call_terminate(&mut self.store)
            .map_err(Into::into)
    }

    pub fn was_manufactured(&mut self) -> Result<bool, HwTpmError> {
        self.instance
            .tegmentum_tpm_lifecycle()
            .call_was_manufactured(&mut self.store)
            .map_err(Into::into)
    }

    pub fn decode_blob(&mut self, data: &str, blob_type: BlobType) -> Result<Vec<u8>, HwTpmError> {
        self.instance
            .tegmentum_tpm_lifecycle()
            .call_decode_blob(&mut self.store, data, blob_type)
            .map_err(HwTpmError::Runtime)?
            .map_err(HwTpmError::Tpm)
    }

    // -- commands --

    /// Submit a raw TPM command; the guest forwards it to the DeviceHandler.
    pub fn process(&mut self, command: &[u8]) -> Result<Vec<u8>, HwTpmError> {
        self.instance
            .tegmentum_tpm_commands()
            .call_process(&mut self.store, command)
            .map_err(HwTpmError::Runtime)?
            .map_err(HwTpmError::Tpm)
    }

    pub fn cancel_command(&mut self) -> Result<(), HwTpmError> {
        self.instance
            .tegmentum_tpm_commands()
            .call_cancel_command(&mut self.store)
            .map_err(HwTpmError::Runtime)?
            .map_err(HwTpmError::Tpm)
    }

    // -- tis --

    pub fn hash_start(&mut self) -> Result<(), HwTpmError> {
        self.instance
            .tegmentum_tpm_tis()
            .call_hash_start(&mut self.store)
            .map_err(HwTpmError::Runtime)?
            .map_err(HwTpmError::Tpm)
    }

    pub fn hash_data(&mut self, data: &[u8]) -> Result<(), HwTpmError> {
        self.instance
            .tegmentum_tpm_tis()
            .call_hash_data(&mut self.store, data)
            .map_err(HwTpmError::Runtime)?
            .map_err(HwTpmError::Tpm)
    }

    pub fn hash_end(&mut self) -> Result<(), HwTpmError> {
        self.instance
            .tegmentum_tpm_tis()
            .call_hash_end(&mut self.store)
            .map_err(HwTpmError::Runtime)?
            .map_err(HwTpmError::Tpm)
    }

    pub fn tpm_established_get(&mut self) -> Result<bool, HwTpmError> {
        self.instance
            .tegmentum_tpm_tis()
            .call_tpm_established_get(&mut self.store)
            .map_err(HwTpmError::Runtime)?
            .map_err(HwTpmError::Tpm)
    }

    pub fn tpm_established_reset(&mut self) -> Result<(), HwTpmError> {
        self.instance
            .tegmentum_tpm_tis()
            .call_tpm_established_reset(&mut self.store)
            .map_err(HwTpmError::Runtime)?
            .map_err(HwTpmError::Tpm)
    }
}
