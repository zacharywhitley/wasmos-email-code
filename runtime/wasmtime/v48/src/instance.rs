//! Adapter-side [`wasmos_runtime_api::InstanceImpl`] backed by a
//! wasmtime `Store` + the wasip2 `Command` binding.

use async_trait::async_trait;

use wasmos_runtime_api::error::MissingImportError;
use wasmos_runtime_api::runtime::InstanceImpl;
use wasmos_runtime_api::{RuntimeError, RuntimeResult};
use wasmtime::Store;
use wasmtime_wasi::p2::bindings::Command;

use crate::error::internal;
use crate::host_state::AdapterHostState;

/// The `WasmtimeV48Runtime`'s concrete [`InstanceImpl`]. Owns the
/// per-instantiation `wasmtime::Store<AdapterHostState>` plus a
/// lazily-populated Command binding (populated only if the guest
/// component actually exports the wasip2 Command world).
pub(crate) struct WasmtimeInstance {
    pub(crate) name: String,
    pub(crate) store: Store<AdapterHostState>,
    /// Present only when the guest exports the wasip2 Command world.
    /// Populated at instantiation time so `call_wasi_command` can
    /// surface a MissingImport error cleanly if the guest doesn't
    /// implement the Command world.
    pub(crate) command: Option<Command>,
}

#[async_trait]
impl InstanceImpl for WasmtimeInstance {
    fn name(&self) -> &str {
        &self.name
    }

    async fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>> {
        // If the guest doesn't expose the Command world, surface a
        // MissingImport error rather than crashing at call time.
        let command = self.command.as_ref().ok_or_else(|| {
            RuntimeError::MissingImport(MissingImportError::method(
                "wasi:cli/run@0.2.0",
                "run",
            ))
        })?;

        let result = command
            .wasi_cli_run()
            .call_run(&mut self.store)
            .await
            .map_err(|e| internal(e, Some("wasi:cli/run.run")))?;

        // wasmtime's binding returns `Result<Result<(), ()>>` — outer
        // for host-side plumbing failures, inner for guest-side
        // success/failure. Preserve the inner result as-is.
        Ok(result)
    }
}
