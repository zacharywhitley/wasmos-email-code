//! ADR-0029 Slice 3a: `wasmtime`-free in-process host for the
//! `tegmentum:tpm/ephemeral-tpm` world.
//!
//! Runtime injection via
//! `wasmos_runtime_wasmtime_v48::SyncRuntime` (sync-facade feature);
//! guest calls dispatched via `SyncInstance::call_export` returning
//! `Vec<Value>`, lifted through the hand-written mirrors in
//! `bindings.rs` (`TpmVersion`, `StateType`, `TpmProperty`, `BlobType`,
//! `StateValidationFlags`, `InfoFlags`, `BufferSizeInfo`).
//!
//! The `ephemeral-tpm` world imports nothing beyond WASI; the WASI
//! environment is `sandboxed().inherit_stderr()` — mirroring the
//! pre-migration `WasiCtxBuilder::new().inherit_stderr().build()` used
//! by the wasmtime engine.

use std::path::Path;

use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, HostImports, RuntimeConfig, Value, WasiEnvironment,
    WitBridge,
};
use wasmos_runtime_wasmtime_v48::{SyncInstance, SyncRuntime};

use crate::bindings::{
    BlobType, BufferSizeInfo, InfoFlags, StateType, StateValidationFlags, TpmProperty, TpmVersion,
};
use crate::error::VtpmError;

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
        let env = WasiEnvironment::sandboxed().inherit_stderr();
        let instance = runtime.instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(env)
                .with_host_imports(HostImports::new()),
        )?;
        Ok(Self { runtime, instance })
    }

    // ─── invocation helpers ─────────────────────────────────────

    fn call(&mut self, iface: &str, method: &str, args: &[Value]) -> Result<Vec<Value>, VtpmError> {
        let name = format!("{iface}#{method}");
        self.instance.call_export(&name, args).map_err(Into::into)
    }

    fn lift_unit(&self, results: Vec<Value>, ctx: &'static str) -> Result<(), VtpmError> {
        match results.first() {
            None => Ok(()),
            Some(Value::Unit) => Ok(()),
            Some(other) => Err(VtpmError::Protocol(format!(
                "{ctx}: expected unit, got {}",
                other.kind()
            ))),
        }
    }

    fn lift_bool(&self, results: Vec<Value>, ctx: &'static str) -> Result<bool, VtpmError> {
        match results.into_iter().next() {
            Some(Value::Bool(b)) => Ok(b),
            other => Err(VtpmError::Protocol(format!(
                "{ctx}: expected bool, got {}",
                other.as_ref().map(|v| v.kind()).unwrap_or("nothing")
            ))),
        }
    }

    fn lift_u32(&self, results: Vec<Value>, ctx: &'static str) -> Result<u32, VtpmError> {
        match results.into_iter().next() {
            Some(Value::U32(n)) => Ok(n),
            other => Err(VtpmError::Protocol(format!(
                "{ctx}: expected u32, got {}",
                other.as_ref().map(|v| v.kind()).unwrap_or("nothing")
            ))),
        }
    }

    fn lift_string(&self, results: Vec<Value>, ctx: &'static str) -> Result<String, VtpmError> {
        match results.into_iter().next() {
            Some(Value::String(s)) => Ok(s),
            other => Err(VtpmError::Protocol(format!(
                "{ctx}: expected string, got {}",
                other.as_ref().map(|v| v.kind()).unwrap_or("nothing")
            ))),
        }
    }

    fn lift_bytes(&self, value: Value, ctx: &'static str) -> Result<Vec<u8>, VtpmError> {
        match value {
            Value::Bytes(b) => Ok(b.to_vec()),
            Value::List(xs) => xs
                .into_iter()
                .map(|x| match x {
                    Value::U8(b) => Ok(b),
                    other => Err(VtpmError::Protocol(format!(
                        "{ctx}: expected u8 in list, got {}",
                        other.kind()
                    ))),
                })
                .collect(),
            other => Err(VtpmError::Protocol(format!(
                "{ctx}: expected list<u8>, got {}",
                other.kind()
            ))),
        }
    }

    fn lift_result_unit_u32(
        &self,
        results: Vec<Value>,
        ctx: &'static str,
    ) -> Result<(), VtpmError> {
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
    ) -> Result<Vec<u8>, VtpmError> {
        let r = self.expect_result(results, ctx)?;
        match r {
            Ok(Some(inner)) => self.lift_bytes(*inner, ctx),
            Ok(None) => Err(VtpmError::Protocol(format!(
                "{ctx}: expected Ok(list<u8>), got Ok(_)"
            ))),
            Err(payload) => Err(self.lift_tpm_error(payload, ctx)),
        }
    }

    fn lift_result_bool_u32(
        &self,
        results: Vec<Value>,
        ctx: &'static str,
    ) -> Result<bool, VtpmError> {
        let r = self.expect_result(results, ctx)?;
        match r {
            Ok(Some(inner)) => match *inner {
                Value::Bool(b) => Ok(b),
                other => Err(VtpmError::Protocol(format!(
                    "{ctx}: expected Ok(bool), got Ok({})",
                    other.kind()
                ))),
            },
            Ok(None) => Err(VtpmError::Protocol(format!(
                "{ctx}: expected Ok(bool), got Ok(_)"
            ))),
            Err(payload) => Err(self.lift_tpm_error(payload, ctx)),
        }
    }

    fn lift_result_i32_u32(
        &self,
        results: Vec<Value>,
        ctx: &'static str,
    ) -> Result<i32, VtpmError> {
        let r = self.expect_result(results, ctx)?;
        match r {
            Ok(Some(inner)) => match *inner {
                Value::S32(n) => Ok(n),
                other => Err(VtpmError::Protocol(format!(
                    "{ctx}: expected Ok(s32), got Ok({})",
                    other.kind()
                ))),
            },
            Ok(None) => Err(VtpmError::Protocol(format!(
                "{ctx}: expected Ok(s32), got Ok(_)"
            ))),
            Err(payload) => Err(self.lift_tpm_error(payload, ctx)),
        }
    }

    fn lift_result_record_u32<T: WitBridge>(
        &self,
        results: Vec<Value>,
        ctx: &'static str,
    ) -> Result<T, VtpmError> {
        let r = self.expect_result(results, ctx)?;
        match r {
            Ok(Some(inner)) => T::from_value(*inner).map_err(VtpmError::Runtime),
            Ok(None) => Err(VtpmError::Protocol(format!(
                "{ctx}: expected Ok(record), got Ok(_)"
            ))),
            Err(payload) => Err(self.lift_tpm_error(payload, ctx)),
        }
    }

    fn expect_result(
        &self,
        results: Vec<Value>,
        ctx: &'static str,
    ) -> Result<Result<Option<Box<Value>>, Option<Box<Value>>>, VtpmError> {
        match results.into_iter().next() {
            Some(Value::Result(r)) => Ok(r),
            other => Err(VtpmError::Protocol(format!(
                "{ctx}: expected result, got {}",
                other.as_ref().map(|v| v.kind()).unwrap_or("nothing")
            ))),
        }
    }

    fn lift_tpm_error(&self, payload: Option<Box<Value>>, ctx: &'static str) -> VtpmError {
        match payload.as_deref() {
            Some(Value::U32(code)) => VtpmError::Tpm(*code),
            Some(other) => VtpmError::Protocol(format!(
                "{ctx}: expected u32 tpm-error payload, got {}",
                other.kind()
            )),
            None => VtpmError::Protocol(format!(
                "{ctx}: result Err payload missing (expected u32 tpm-error)"
            )),
        }
    }

    // ─── lifecycle ─────────────────────────────────────────────

    /// Get the packed version of the TPM implementation.
    pub fn get_version(&mut self) -> Result<u32, VtpmError> {
        let r = self.call(LIFECYCLE_IFACE, "get-version", &[])?;
        self.lift_u32(r, "get-version")
    }

    /// Select the TPM specification version before init.
    pub fn choose_version(&mut self, version: TpmVersion) -> Result<(), VtpmError> {
        let r = self.call(LIFECYCLE_IFACE, "choose-version", &[version.to_value()])?;
        self.lift_result_unit_u32(r, "choose-version")
    }

    /// Initialize the TPM after choose-version and state setup.
    pub fn init_tpm(&mut self) -> Result<(), VtpmError> {
        let r = self.call(LIFECYCLE_IFACE, "init", &[])?;
        self.lift_result_unit_u32(r, "init")
    }

    /// Shutdown and release TPM resources.
    pub fn terminate(&mut self) -> Result<(), VtpmError> {
        let r = self.call(LIFECYCLE_IFACE, "terminate", &[])?;
        self.lift_unit(r, "terminate")
    }

    /// Returns true if the TPM has valid permanent state.
    pub fn was_manufactured(&mut self) -> Result<bool, VtpmError> {
        let r = self.call(LIFECYCLE_IFACE, "was-manufactured", &[])?;
        self.lift_bool(r, "was-manufactured")
    }

    /// Decode a base64-encoded state blob to raw binary.
    pub fn decode_blob(&mut self, data: &str, blob_type: BlobType) -> Result<Vec<u8>, VtpmError> {
        let r = self.call(
            LIFECYCLE_IFACE,
            "decode-blob",
            &[Value::String(data.to_string()), blob_type.to_value()],
        )?;
        self.lift_result_bytes_u32(r, "decode-blob")
    }

    // ─── commands ──────────────────────────────────────────────

    /// Submit a raw TPM command and receive the response.
    pub fn process(&mut self, command: &[u8]) -> Result<Vec<u8>, VtpmError> {
        let r = self.call(
            COMMANDS_IFACE,
            "process",
            &[Value::Bytes(command.to_vec().into())],
        )?;
        self.lift_result_bytes_u32(r, "process")
    }

    /// Request cancellation of the currently executing command.
    pub fn cancel_command(&mut self) -> Result<(), VtpmError> {
        let r = self.call(COMMANDS_IFACE, "cancel-command", &[])?;
        self.lift_result_unit_u32(r, "cancel-command")
    }

    // ─── state ─────────────────────────────────────────────────

    /// Retrieve a TPM state blob.
    pub fn get_state(&mut self, st: StateType) -> Result<Vec<u8>, VtpmError> {
        let r = self.call(STATE_IFACE, "get-state", &[st.to_value()])?;
        self.lift_result_bytes_u32(r, "get-state")
    }

    /// Load a state blob before init.
    pub fn set_state(&mut self, st: StateType, data: &[u8]) -> Result<(), VtpmError> {
        let r = self.call(
            STATE_IFACE,
            "set-state",
            &[st.to_value(), Value::Bytes(data.to_vec().into())],
        )?;
        self.lift_result_unit_u32(r, "set-state")
    }

    /// Validate state blob compatibility before init.
    pub fn validate_state(
        &mut self,
        flags: StateValidationFlags,
        extra: u32,
    ) -> Result<(), VtpmError> {
        let r = self.call(
            STATE_IFACE,
            "validate-state",
            &[flags.to_value(), Value::U32(extra)],
        )?;
        self.lift_result_unit_u32(r, "validate-state")
    }

    /// Store all volatile state in a single blob for migration.
    pub fn volatile_all_store(&mut self) -> Result<Vec<u8>, VtpmError> {
        let r = self.call(STATE_IFACE, "volatile-all-store", &[])?;
        self.lift_result_bytes_u32(r, "volatile-all-store")
    }

    // ─── config ────────────────────────────────────────────────

    /// Query a TPM property value.
    pub fn get_property(&mut self, prop: TpmProperty) -> Result<i32, VtpmError> {
        let r = self.call(CONFIG_IFACE, "get-property", &[prop.to_value()])?;
        self.lift_result_i32_u32(r, "get-property")
    }

    /// Set the command/response buffer size.
    pub fn set_buffer_size(&mut self, wanted: u32) -> Result<BufferSizeInfo, VtpmError> {
        let r = self.call(CONFIG_IFACE, "set-buffer-size", &[Value::U32(wanted)])?;
        self.lift_result_record_u32::<BufferSizeInfo>(r, "set-buffer-size")
    }

    /// Set the operational profile (JSON string).
    pub fn set_profile(&mut self, profile: &str) -> Result<(), VtpmError> {
        let r = self.call(
            CONFIG_IFACE,
            "set-profile",
            &[Value::String(profile.to_string())],
        )?;
        self.lift_result_unit_u32(r, "set-profile")
    }

    /// Query TPM info as JSON.
    pub fn get_info(&mut self, flags: InfoFlags) -> Result<String, VtpmError> {
        let r = self.call(CONFIG_IFACE, "get-info", &[flags.to_value()])?;
        self.lift_string(r, "get-info")
    }

    /// Set debug verbosity (0 disables).
    pub fn set_debug_level(&mut self, level: u32) -> Result<(), VtpmError> {
        let r = self.call(CONFIG_IFACE, "set-debug-level", &[Value::U32(level)])?;
        self.lift_unit(r, "set-debug-level")
    }

    /// Set a prefix for debug messages.
    pub fn set_debug_prefix(&mut self, prefix: &str) -> Result<(), VtpmError> {
        let r = self.call(
            CONFIG_IFACE,
            "set-debug-prefix",
            &[Value::String(prefix.to_string())],
        )?;
        self.lift_result_unit_u32(r, "set-debug-prefix")
    }

    // ─── tis ───────────────────────────────────────────────────

    /// Begin hash sequence for extend-to-PCR-17 at locality 4.
    pub fn hash_start(&mut self) -> Result<(), VtpmError> {
        let r = self.call(TIS_IFACE, "hash-start", &[])?;
        self.lift_result_unit_u32(r, "hash-start")
    }

    /// Feed data into the active hash.
    pub fn hash_data(&mut self, data: &[u8]) -> Result<(), VtpmError> {
        let r = self.call(
            TIS_IFACE,
            "hash-data",
            &[Value::Bytes(data.to_vec().into())],
        )?;
        self.lift_result_unit_u32(r, "hash-data")
    }

    /// Complete hash and extend PCR 17.
    pub fn hash_end(&mut self) -> Result<(), VtpmError> {
        let r = self.call(TIS_IFACE, "hash-end", &[])?;
        self.lift_result_unit_u32(r, "hash-end")
    }

    /// Query TPM Established bit.
    pub fn tpm_established_get(&mut self) -> Result<bool, VtpmError> {
        let r = self.call(TIS_IFACE, "tpm-established-get", &[])?;
        self.lift_result_bool_u32(r, "tpm-established-get")
    }

    /// Reset TPM Established bit (only from locality 3–4).
    pub fn tpm_established_reset(&mut self) -> Result<(), VtpmError> {
        let r = self.call(TIS_IFACE, "tpm-established-reset", &[])?;
        self.lift_result_unit_u32(r, "tpm-established-reset")
    }
}
