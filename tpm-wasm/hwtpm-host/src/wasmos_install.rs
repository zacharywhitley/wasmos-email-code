//! ADR-0029 Slice 1 pilot — wasmos-native host binding for
//! `tegmentum:tpm/device@0.1.0`.
//!
//! Parallel to the `impl crate::bindings::tegmentum::tpm::device::Host
//! for WasmState` block in `engine.rs`. The wasmtime bindgen impl there
//! stays live for now — engine.rs still constructs `Engine`/`Store` and
//! drives the guest exports via `HardwareTpm::instantiate`. This
//! module proves the tpm-wit → `#[host_iface(sync)]` + `HostImports`
//! path compiles and the type shapes are right, ahead of the Slice 3
//! full engine retirement.
//!
//! The eventual caller wires the host onto any wasmos runtime (v48,
//! edge, WAMR, browser) by calling
//! [`DeviceHost::install_on`] on a [`wasmos_runtime_api::HostImports`].
//!
//! Template: `fortunecookie/runtime/crates/fc-broker-attenuation-host/src/lib.rs`.

use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{host_iface, HostCallContext, HostImports, RuntimeResult};

use crate::device::DeviceHandler;

/// Canonical wasmos interface identity — matches the WIT
/// `package:iface@version` path `tegmentum:tpm/device@0.1.0` from
/// `tpm-wasm/tpm-wit/wit/device.wit`.
pub const INTERFACE_NAME: &str = "tegmentum:tpm/device@0.1.0";

/// Wasmos-native host side of the `tegmentum:tpm/device` interface.
///
/// Owns a [`DeviceHandler`] backend (the same trait the wasmtime engine
/// consumes; see `crate::device::LinuxTpmDevice`). Interior mutability
/// (`Arc<Mutex<…>>`) because `#[host_iface(sync)]` methods take
/// `&self`, unlike the `&mut self` bindgen trait signatures.
pub struct DeviceHost {
    inner: Arc<Mutex<Box<dyn DeviceHandler>>>,
}

impl DeviceHost {
    /// Wrap a device backend.
    pub fn new(device: Box<dyn DeviceHandler>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(device)),
        }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    /// Returns the updated `HostImports` for the standard
    /// chained-registration style. See
    /// [`wasmos_runtime_api::HostImports::register_sync`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

// ─── #[host_iface(sync)] — the wasmos-native lift ──────────────

#[host_iface(sync)]
impl DeviceHost {
    /// `open() -> result<_, tpm-error>`.
    fn open(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Result<(), u32>> {
        let mut guard = self
            .inner
            .lock()
            .expect("hwtpm-host device mutex poisoned");
        Ok(guard.open())
    }

    /// `send(command: list<u8>) -> result<list<u8>, tpm-error>`.
    fn send(
        &self,
        _ctx: &mut HostCallContext<'_>,
        command: Vec<u8>,
    ) -> RuntimeResult<Result<Vec<u8>, u32>> {
        let mut guard = self
            .inner
            .lock()
            .expect("hwtpm-host device mutex poisoned");
        Ok(guard.send(&command))
    }

    /// `close()`.
    fn close(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<()> {
        let mut guard = self
            .inner
            .lock()
            .expect("hwtpm-host device mutex poisoned");
        guard.close();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_name_pins_the_wit_package_version() {
        // Downstream `HostImports` consumers key on this exact
        // string; a rename here is a wire-form break.
        assert_eq!(INTERFACE_NAME, "tegmentum:tpm/device@0.1.0");
    }

    struct FakeDevice {
        opened: bool,
        last_command: Vec<u8>,
    }

    impl DeviceHandler for FakeDevice {
        fn open(&mut self) -> Result<(), u32> {
            self.opened = true;
            Ok(())
        }
        fn send(&mut self, command: &[u8]) -> Result<Vec<u8>, u32> {
            self.last_command = command.to_vec();
            Ok(vec![0x80, 0x01])
        }
        fn close(&mut self) {
            self.opened = false;
        }
    }

    #[test]
    fn device_host_wraps_a_backend() {
        // Smoke: the ctor accepts a Box<dyn DeviceHandler> and the
        // host is installable on a fresh HostImports (verifies the
        // #[host_iface(sync)] macro output compiled).
        let dev: Box<dyn DeviceHandler> = Box::new(FakeDevice {
            opened: false,
            last_command: Vec::new(),
        });
        let host = DeviceHost::new(dev);
        let _imports = host.install_on(HostImports::new());
    }
}
