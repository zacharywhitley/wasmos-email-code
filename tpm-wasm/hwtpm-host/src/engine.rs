//! ADR-0029 Slice 3b: `wasmtime`-free in-process host for the
//! `tegmentum:tpm/hardware-tpm` world.
//!
//! Runtime injection via
//! `wasmos_runtime_wasmtime_v48::SyncRuntime` (sync-facade feature);
//! the imported `tegmentum:tpm/device` interface is satisfied by
//! [`crate::DeviceHost`] (Slice 1 pilot) — the wasmtime bindgen impl
//! that previously did the same job is gone.
//!
//! Guest exports dispatched via `SyncInstance::call_export` returning
//! `Vec<Value>`, lifted through per-shape helpers. The `hardware-tpm`
//! world exports the `lifecycle`, `commands`, and `tis` interfaces
//! (a subset of the software-tpm world — no state/config surface).

use std::path::Path;

use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, HostImports, RuntimeConfig, Value, WasiEnvironment,
    WitBridge,
};
use wasmos_runtime_wasmtime_v48::{SyncInstance, SyncRuntime};

use crate::bindings::{BlobType, TpmVersion};
use crate::device::{DeviceHandler, LinuxTpmDevice};
use crate::error::HwTpmError;
use crate::wasmos_install::DeviceHost;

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
            ExecutionContext::new().with_wasi(env).with_host_imports(imports),
        )?;
        Ok(Self { runtime, instance })
    }

    // ─── invocation helpers ─────────────────────────────────────

    fn call(&mut self, iface: &str, method: &str, args: &[Value]) -> Result<Vec<Value>, HwTpmError> {
        let name = format!("{iface}#{method}");
        self.instance.call_export(&name, args).map_err(Into::into)
    }

    fn lift_unit(&self, results: Vec<Value>, ctx: &'static str) -> Result<(), HwTpmError> {
        match results.first() {
            None => Ok(()),
            Some(Value::Unit) => Ok(()),
            Some(other) => Err(HwTpmError::Protocol(format!(
                "{ctx}: expected unit, got {}",
                other.kind()
            ))),
        }
    }

    fn lift_bool(&self, results: Vec<Value>, ctx: &'static str) -> Result<bool, HwTpmError> {
        match results.into_iter().next() {
            Some(Value::Bool(b)) => Ok(b),
            other => Err(HwTpmError::Protocol(format!(
                "{ctx}: expected bool, got {}",
                other.as_ref().map(|v| v.kind()).unwrap_or("nothing")
            ))),
        }
    }

    fn lift_u32(&self, results: Vec<Value>, ctx: &'static str) -> Result<u32, HwTpmError> {
        match results.into_iter().next() {
            Some(Value::U32(n)) => Ok(n),
            other => Err(HwTpmError::Protocol(format!(
                "{ctx}: expected u32, got {}",
                other.as_ref().map(|v| v.kind()).unwrap_or("nothing")
            ))),
        }
    }

    fn lift_bytes(&self, value: Value, ctx: &'static str) -> Result<Vec<u8>, HwTpmError> {
        match value {
            Value::Bytes(b) => Ok(b.to_vec()),
            Value::List(xs) => xs
                .into_iter()
                .map(|x| match x {
                    Value::U8(b) => Ok(b),
                    other => Err(HwTpmError::Protocol(format!(
                        "{ctx}: expected u8 in list, got {}",
                        other.kind()
                    ))),
                })
                .collect(),
            other => Err(HwTpmError::Protocol(format!(
                "{ctx}: expected list<u8>, got {}",
                other.kind()
            ))),
        }
    }

    fn lift_result_unit_u32(&self, results: Vec<Value>, ctx: &'static str) -> Result<(), HwTpmError> {
        let r = self.expect_result(results, ctx)?;
        match r {
            Ok(_) => Ok(()),
            Err(payload) => Err(self.lift_tpm_error(payload, ctx)),
        }
    }

    fn lift_result_bytes_u32(
        &self,
        results: Vec<Value>,
        ctx: &'static str,
    ) -> Result<Vec<u8>, HwTpmError> {
        let r = self.expect_result(results, ctx)?;
        match r {
            Ok(Some(inner)) => self.lift_bytes(*inner, ctx),
            Ok(None) => Err(HwTpmError::Protocol(format!(
                "{ctx}: expected Ok(list<u8>), got Ok(_)"
            ))),
            Err(payload) => Err(self.lift_tpm_error(payload, ctx)),
        }
    }

    fn lift_result_bool_u32(
        &self,
        results: Vec<Value>,
        ctx: &'static str,
    ) -> Result<bool, HwTpmError> {
        let r = self.expect_result(results, ctx)?;
        match r {
            Ok(Some(inner)) => match *inner {
                Value::Bool(b) => Ok(b),
                other => Err(HwTpmError::Protocol(format!(
                    "{ctx}: expected Ok(bool), got Ok({})",
                    other.kind()
                ))),
            },
            Ok(None) => Err(HwTpmError::Protocol(format!(
                "{ctx}: expected Ok(bool), got Ok(_)"
            ))),
            Err(payload) => Err(self.lift_tpm_error(payload, ctx)),
        }
    }

    fn expect_result(
        &self,
        results: Vec<Value>,
        ctx: &'static str,
    ) -> Result<Result<Option<Box<Value>>, Option<Box<Value>>>, HwTpmError> {
        match results.into_iter().next() {
            Some(Value::Result(r)) => Ok(r),
            other => Err(HwTpmError::Protocol(format!(
                "{ctx}: expected result, got {}",
                other.as_ref().map(|v| v.kind()).unwrap_or("nothing")
            ))),
        }
    }

    fn lift_tpm_error(&self, payload: Option<Box<Value>>, ctx: &'static str) -> HwTpmError {
        match payload.as_deref() {
            Some(Value::U32(code)) => HwTpmError::Tpm(*code),
            Some(other) => HwTpmError::Protocol(format!(
                "{ctx}: expected u32 tpm-error payload, got {}",
                other.kind()
            )),
            None => HwTpmError::Protocol(format!(
                "{ctx}: result Err payload missing (expected u32 tpm-error)"
            )),
        }
    }

    // ─── lifecycle ─────────────────────────────────────────────

    pub fn get_version(&mut self) -> Result<u32, HwTpmError> {
        let r = self.call(LIFECYCLE_IFACE, "get-version", &[])?;
        self.lift_u32(r, "get-version")
    }

    pub fn choose_version(&mut self, version: TpmVersion) -> Result<(), HwTpmError> {
        let r = self.call(LIFECYCLE_IFACE, "choose-version", &[version.to_value()])?;
        self.lift_result_unit_u32(r, "choose-version")
    }

    /// Open the underlying TPM device via the DeviceHandler.
    pub fn init_tpm(&mut self) -> Result<(), HwTpmError> {
        let r = self.call(LIFECYCLE_IFACE, "init", &[])?;
        self.lift_result_unit_u32(r, "init")
    }

    /// Close the underlying TPM device via the DeviceHandler.
    pub fn terminate(&mut self) -> Result<(), HwTpmError> {
        let r = self.call(LIFECYCLE_IFACE, "terminate", &[])?;
        self.lift_unit(r, "terminate")
    }

    pub fn was_manufactured(&mut self) -> Result<bool, HwTpmError> {
        let r = self.call(LIFECYCLE_IFACE, "was-manufactured", &[])?;
        self.lift_bool(r, "was-manufactured")
    }

    pub fn decode_blob(&mut self, data: &str, blob_type: BlobType) -> Result<Vec<u8>, HwTpmError> {
        let r = self.call(
            LIFECYCLE_IFACE,
            "decode-blob",
            &[Value::String(data.to_string()), blob_type.to_value()],
        )?;
        self.lift_result_bytes_u32(r, "decode-blob")
    }

    // ─── commands ──────────────────────────────────────────────

    /// Submit a raw TPM command; the guest forwards it to the DeviceHandler.
    pub fn process(&mut self, command: &[u8]) -> Result<Vec<u8>, HwTpmError> {
        let r = self.call(
            COMMANDS_IFACE,
            "process",
            &[Value::Bytes(command.to_vec().into())],
        )?;
        self.lift_result_bytes_u32(r, "process")
    }

    pub fn cancel_command(&mut self) -> Result<(), HwTpmError> {
        let r = self.call(COMMANDS_IFACE, "cancel-command", &[])?;
        self.lift_result_unit_u32(r, "cancel-command")
    }

    // ─── tis ───────────────────────────────────────────────────

    pub fn hash_start(&mut self) -> Result<(), HwTpmError> {
        let r = self.call(TIS_IFACE, "hash-start", &[])?;
        self.lift_result_unit_u32(r, "hash-start")
    }

    pub fn hash_data(&mut self, data: &[u8]) -> Result<(), HwTpmError> {
        let r = self.call(TIS_IFACE, "hash-data", &[Value::Bytes(data.to_vec().into())])?;
        self.lift_result_unit_u32(r, "hash-data")
    }

    pub fn hash_end(&mut self) -> Result<(), HwTpmError> {
        let r = self.call(TIS_IFACE, "hash-end", &[])?;
        self.lift_result_unit_u32(r, "hash-end")
    }

    pub fn tpm_established_get(&mut self) -> Result<bool, HwTpmError> {
        let r = self.call(TIS_IFACE, "tpm-established-get", &[])?;
        self.lift_result_bool_u32(r, "tpm-established-get")
    }

    pub fn tpm_established_reset(&mut self) -> Result<(), HwTpmError> {
        let r = self.call(TIS_IFACE, "tpm-established-reset", &[])?;
        self.lift_result_unit_u32(r, "tpm-established-reset")
    }
}
