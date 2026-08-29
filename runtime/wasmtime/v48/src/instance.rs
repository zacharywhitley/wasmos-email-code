//! Adapter-side [`wasmos_runtime_api::InstanceImpl`] backed by a
//! wasmtime `Store` + a raw `wasmtime::component::Instance` + a
//! lazily-populated wasip2 `Command` binding.

use async_trait::async_trait;

use wasmos_runtime_api::error::MissingImportError;
use wasmos_runtime_api::runtime::{InstanceImpl, ModuleInstanceImpl};
use wasmos_runtime_api::{CoreValue, RuntimeError, RuntimeResult, Value};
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

/// Phase 6.5 — core-module direct-call instance. Analogous to the
/// component `WasmtimeInstance` above but for the core-Wasm path;
/// no AdapterHostState, no ResourceTable, no WASI. Store data is
/// `()` — the first slice supports import-free modules only.
///
/// Consumer entry via [`wasmos_runtime_api::Runtime::instantiate_module`]
/// → returns [`wasmos_runtime_api::ModuleInstance`] wrapping this
/// type behind the opaque handle.
pub(crate) struct WasmtimeModuleInstance {
    pub(crate) name: String,
    pub(crate) store: Store<()>,
    pub(crate) instance: wasmtime::Instance,
}

#[async_trait]
impl ModuleInstanceImpl for WasmtimeModuleInstance {
    fn name(&self) -> &str {
        &self.name
    }

    async fn call_function(
        &mut self,
        name: &str,
        args: &[CoreValue],
    ) -> RuntimeResult<Vec<CoreValue>> {
        let func = self.instance.get_func(&mut self.store, name).ok_or_else(|| {
            RuntimeError::MissingImport(MissingImportError::interface(name.to_string()))
        })?;
        let ty = func.ty(&self.store);

        // Marshal args CoreValue → wasmtime::Val.
        let params: Vec<wasmtime::Val> = args.iter().map(core_value_to_wasmtime).collect();
        // Validate arg-count matches signature; wasmtime's call_async
        // will also validate, but a clean up-front error is friendlier.
        if params.len() != ty.params().len() {
            return Err(RuntimeError::msg(format!(
                "core function {name:?} expects {} args, got {}",
                ty.params().len(),
                params.len()
            )));
        }

        // Prepare results buffer sized per signature.
        let mut results: Vec<wasmtime::Val> = ty
            .results()
            .map(|vt| default_val_for(vt))
            .collect();

        func.call_async(&mut self.store, &params, &mut results)
            .await
            .map_err(|e| internal(e, Some("call_function")))?;

        // Marshal results back.
        results.iter().map(wasmtime_val_to_core).collect()
    }
}

pub(crate) fn core_value_to_wasmtime(v: &CoreValue) -> wasmtime::Val {
    match v {
        CoreValue::I32(x) => wasmtime::Val::I32(*x),
        CoreValue::I64(x) => wasmtime::Val::I64(*x),
        CoreValue::F32(x) => wasmtime::Val::F32(x.to_bits()),
        CoreValue::F64(x) => wasmtime::Val::F64(x.to_bits()),
    }
}

pub(crate) fn wasmtime_val_to_core(v: &wasmtime::Val) -> RuntimeResult<CoreValue> {
    match v {
        wasmtime::Val::I32(x) => Ok(CoreValue::I32(*x)),
        wasmtime::Val::I64(x) => Ok(CoreValue::I64(*x)),
        wasmtime::Val::F32(bits) => Ok(CoreValue::F32(f32::from_bits(*bits))),
        wasmtime::Val::F64(bits) => Ok(CoreValue::F64(f64::from_bits(*bits))),
        other => Err(RuntimeError::msg(format!(
            "core function returned unsupported wasmtime::Val variant: {other:?} \
             (Phase 6.5 supports I32/I64/F32/F64 only — reference types + V128 land \
             with a workload asking)"
        ))),
    }
}

fn default_val_for(vt: wasmtime::ValType) -> wasmtime::Val {
    match vt {
        wasmtime::ValType::I32 => wasmtime::Val::I32(0),
        wasmtime::ValType::I64 => wasmtime::Val::I64(0),
        wasmtime::ValType::F32 => wasmtime::Val::F32(0),
        wasmtime::ValType::F64 => wasmtime::Val::F64(0),
        // For unsupported types, use i32 zero as a placeholder; the
        // actual result is discarded via wasmtime_val_to_core's
        // error path.
        _ => wasmtime::Val::I32(0),
    }
}
