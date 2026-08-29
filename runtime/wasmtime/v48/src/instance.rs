//! Adapter-side [`wasmos_runtime_api::InstanceImpl`] backed by a
//! wasmtime `Store` + a raw `wasmtime::component::Instance` + a
//! lazily-populated wasip2 `Command` binding.

use async_trait::async_trait;

use wasmos_runtime_api::error::MissingImportError;
use wasmos_runtime_api::runtime::InstanceImpl;
use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value};
use wasmtime::Store;
use wasmtime::component::Instance;
use wasmtime_wasi::p2::bindings::Command;

use crate::error::internal;
use crate::host_state::AdapterHostState;
use crate::value::{value_to_wasmtime, wasmtime_to_value};

/// The `WasmtimeV48Runtime`'s concrete [`InstanceImpl`]. Owns the
/// per-instantiation `wasmtime::Store<AdapterHostState>`, the raw
/// `wasmtime::component::Instance` (needed for arbitrary export
/// lookup via `call_export`), and a lazily-populated Command
/// binding (populated only if the guest exports the wasip2 Command
/// world).
pub(crate) struct WasmtimeInstance {
    pub(crate) name: String,
    pub(crate) store: Store<AdapterHostState>,
    /// The raw component instance. Used by [`Self::call_export`] for
    /// dynamic export lookup.
    pub(crate) raw: Instance,
    /// Handle to the background task that will fire
    /// `engine.increment_epoch()` when the caller's
    /// `ExecutionLimits::execution_deadline` elapses. `None` when no
    /// deadline was configured. The Drop impl aborts the task, so
    /// if the guest finishes normally before the deadline the timer
    /// never fires — no stray increments after the instance is
    /// gone.
    pub(crate) deadline_timer: Option<tokio::task::JoinHandle<()>>,
    /// Present only when the guest exports the wasip2 Command world.
    /// Populated at instantiation time so `call_wasi_command` can
    /// surface a MissingImport error cleanly if the guest doesn't
    /// implement the Command world.
    pub(crate) command: Option<Command>,
}

impl Drop for WasmtimeInstance {
    fn drop(&mut self) {
        if let Some(handle) = self.deadline_timer.take() {
            handle.abort();
        }
    }
}

#[async_trait]
impl InstanceImpl for WasmtimeInstance {
    fn name(&self) -> &str {
        &self.name
    }

    async fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>> {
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

        Ok(result)
    }

    async fn call_export(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> RuntimeResult<Vec<Value>> {
        // Look up the export by name. Two shapes today:
        //   * "foo"          — a root-level exported function
        //   * "iface#method" — the `#`-delimited path to a method
        //                      of an exported interface (Phase 5.2:
        //                      the `counters#make-counter` shape the
        //                      resource fixture uses; also the
        //                      wit-bindgen convention for exports
        //                      inside interfaces).
        // `get_func` returns Option — None means the export doesn't
        // exist. Surface as MissingImport per the trait's contract.
        let func = if let Some((iface, method)) = name.split_once('#') {
            let iface_idx = self
                .raw
                .get_export_index(&mut self.store, None, iface)
                .ok_or_else(|| {
                    RuntimeError::MissingImport(MissingImportError::interface(iface.to_string()))
                })?;
            let method_idx = self
                .raw
                .get_export_index(&mut self.store, Some(&iface_idx), method)
                .ok_or_else(|| {
                    RuntimeError::MissingImport(MissingImportError::interface(name.to_string()))
                })?;
            self.raw.get_func(&mut self.store, &method_idx).ok_or_else(|| {
                RuntimeError::MissingImport(MissingImportError::interface(name.to_string()))
            })?
        } else {
            self.raw.get_func(&mut self.store, name).ok_or_else(|| {
                RuntimeError::MissingImport(MissingImportError::interface(name.to_string()))
            })?
        };

        // Lower the Value args into wasmtime component Vals.
        // Phase 5.2 — pass &mut store.data_mut() through so
        // `Value::Resource { store_id, handle_id }` can single-
        // consume its entry from the per-store resource table.
        let mut wt_args: Vec<wasmtime::component::Val> = Vec::with_capacity(args.len());
        for v in args {
            wt_args.push(value_to_wasmtime(v, self.store.data_mut())?);
        }

        // Discover the results shape. The dynamic call requires a
        // pre-sized results buffer; use the func's declared return
        // arity + a placeholder Val::Bool that gets overwritten.
        let results_len = func.ty(&self.store).results().len();
        let mut wt_results: Vec<wasmtime::component::Val> =
            (0..results_len).map(|_| wasmtime::component::Val::Bool(false)).collect();

        func.call_async(&mut self.store, &wt_args, &mut wt_results)
            .await
            .map_err(|e| internal(e, Some("call_export")))?;

        // Post-return is a no-op in wasmtime 42+ (deprecated) — see
        // the 42.0.0 release notes: "The post_return-style functions
        // in Wasmtime's API are now noops and will be removed in the
        // future." Deliberately not called.

        // Lift results back into portable Values. Same &mut state
        // threading — every `Val::Resource(ra)` result registers a
        // fresh (store_id, handle_id) in the table so the caller
        // can pass it back later.
        let mut out = Vec::with_capacity(wt_results.len());
        for v in &wt_results {
            out.push(wasmtime_to_value(v, self.store.data_mut())?);
        }
        Ok(out)
    }
}
