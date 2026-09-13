//! `host:wasmtime/{linker,wasi,component}` Host trait impls, plus the
//! ComponentVal arena helpers that only the component-model surface
//! touches.
//!
//! Contents:
//!
//! - `HostLinker` — wasmtime `Linker<GuestStoreState>` construction +
//!   the `alias_module` / `func_new_typed` / `define` shims that
//!   translate WIT-shaped calls into linker mutations.
//! - `HostWasiCtxBuilder` + `Host for HostWasi` — pref-carrying
//!   wasi-ctx builder resource (both `wasi_snapshot_preview1` and
//!   `wasi:cli/environment` etc. drive off the same struct).
//! - Component-model helpers (`wit_to_comp_val`, `comp_to_wit_arena`,
//!   `fast_list_to_wit`, `wt_type_to_kind`, `offset_root_indices`).
//! - `HostComponent`, `HostComponentLinker` (which itself hosts the
//!   nested `wasmtime::component::Linker<GuestStoreState>` and re-
//!   registers every Layer-1 / bootstrap-infra interface via
//!   `crate::internal::caps::*` and the bindgen `add_to_linker`
//!   entry points), `HostComponentInstance`, `HostComponentFunc`, and
//!   the interface-level `Host` marker.
//!
//! Extracted verbatim from `lib.rs`. Every identifier resolves through
//! crate-root aliases + `crate::conversions::*` + `crate::internal::*`.

use wasmtime::component::Resource;

use crate::conversions::{err, wt_err};
use crate::host;
use crate::host::wasmtime as w;
use crate::internal::{GuestData, GuestStoreState, HostState};
use crate::{
    HostComponent, HostComponentFunc, HostComponentInstance, HostComponentLinker, HostEngine,
    HostInstance, HostLinker, HostModule, HostSharedMemory, HostStore, HostWasiCtxBuilder,
    HostWasmFunc, HostWasmGlobal, HostWasmMemory, HostWasmTable,
};
use w::component::{ComponentVal, RecordField, VariantNode};
use w::types::Error;

impl w::linker::HostLinker for HostState {
    async fn new(&mut self, engine: Resource<HostEngine>) -> Resource<HostLinker> {
        let engine = self.table.get(&engine).expect("engine lookup").clone();
        let mut linker: wasmtime::Linker<GuestStoreState> = wasmtime::Linker::new(&engine);
        // Pre-register wasi_snapshot_preview1.* so any module the guest
        // instantiates against this linker can import WASI. If linking fails
        // (e.g. wasi feature was disabled), swallow — guests that don't use
        // wasi are unaffected.
        let _ = wasmtime_wasi::p1::add_to_linker_sync(&mut linker, |s| &mut s.wasi);
        self.linker_table.push(linker).expect("linker table push")
    }

    async fn define_instance(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module_name: String,
        instance: Resource<HostInstance>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let instance = *table.get(&instance).map_err(err)?;
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        linker
            .instance(&mut *s, &module_name, instance)
            .map_err(err)?;
        Ok(())
    }

    async fn define_func(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        func: Resource<HostWasmFunc>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let f = *table.get(&func).map_err(err)?;
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        linker.define(&*s, &module, &name, f).map_err(err)?;
        Ok(())
    }

    async fn define_memory(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        memory: Resource<HostWasmMemory>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let m = *table.get(&memory).map_err(err)?;
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        linker.define(&*s, &module, &name, m).map_err(err)?;
        Ok(())
    }

    async fn define_table(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        table: Resource<HostWasmTable>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table: tab,
            linker_table,
            stores,
            ..
        } = self;
        let t = *tab.get(&table).map_err(err)?;
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        // Bug fix (discovered by F-Wasmos-Guest-JIT-Loader r.5 2026-07-27):
        // stores live in `stores`, not `tab`. Prior code called
        // `tab.get_mut(&store)` which resolved to a mismatched slot at
        // best, error at worst — surfaced as define-table failure in
        // guest-demo-jit-loader.
        let s = stores.get_mut(&store).map_err(err)?;
        linker.define(&*s, &module, &name, t).map_err(err)?;
        Ok(())
    }

    async fn define_shared_memory(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        memory: Resource<HostSharedMemory>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        // SharedMemory is Clone (Arc-backed), so clone from the table and hand
        // the clone to the linker without moving the resource out.
        let sm = table.get(&memory).map_err(err)?.clone();
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        linker.define(&*s, &module, &name, sm).map_err(err)?;
        Ok(())
    }

    async fn define_global(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        global: Resource<HostWasmGlobal>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let g = *table.get(&global).map_err(err)?;
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        linker.define(&*s, &module, &name, g).map_err(err)?;
        Ok(())
    }

    async fn alias(
        &mut self,
        self_: Resource<HostLinker>,
        module: String,
        name: String,
        as_module: String,
        as_name: String,
    ) -> std::result::Result<(), Error> {
        let linker = self.linker_table.get_mut(&self_).map_err(err)?;
        linker
            .alias(&module, &name, &as_module, &as_name)
            .map_err(err)?;
        Ok(())
    }

    async fn instantiate(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: Resource<HostModule>,
    ) -> std::result::Result<Resource<HostInstance>, Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let module = table.get(&module).map_err(err)?.clone();
        let linker = linker_table.get(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        let instance = linker.instantiate_async(s, &module).await.map_err(err)?;
        table.push(instance).map_err(err)
    }

    async fn drop(&mut self, rep: Resource<HostLinker>) -> wasmtime::Result<()> {
        self.linker_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::linker::Host for HostState {}

/// ADR-0031 Revision 3 — cancel-token resource. Wraps an
/// Arc<AtomicBool> that both the recipient's is_cancelled poll and
/// the registrar's cancel-inflight-callback path can reach.
pub struct HostCancelToken {
    pub flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl w::linker_callback::HostCancelToken for HostState {
    fn is_cancelled(&mut self, tok: Resource<HostCancelToken>) -> bool {
        match self.table.get(&tok) {
            Ok(t) => t.flag.load(std::sync::atomic::Ordering::Acquire),
            Err(_) => false,
        }
    }

    fn drop(&mut self, tok: Resource<HostCancelToken>) -> wasmtime::Result<()> {
        self.table.delete(tok).map(|_| ()).map_err(Into::into)
    }
}

/// ADR-0031 §Invocation slice — canonical-ABI codec + async dispatch.
///
/// Async path: uses `wasmtime::component::Func::call_async` since wasmos's
/// wasmtime engine is configured with async support.
///
/// Reaches the outer Store<HostState> via a fresh TLS reborrow — the
/// caller (callback_body_async) has already validated cap presence but
/// released its own reborrow before awaiting. This function re-acquires
/// via install_raw's TLS entry for the sync portion of dispatch, then
/// holds a raw pointer across the await inside `Func::call_async`.
///
/// # Safety of the raw-pointer-across-await
///
/// Wasmtime's per-Instance reentrancy check (see
/// `src/runtime/vm/instance.rs:284-340`) prevents the recipient
/// Instance from being called concurrently on the same store. The
/// two-component-model ensures the recipient is a distinct instance
/// from the registrar. Wasmtime's own async machinery handles the
/// store's cross-poll borrow internally via its `component::
/// concurrent::tls` module for the recipient's own execution. This
/// function bridges only the outer edge — invoking Func::call_async
/// with the store — then relies on wasmtime's internal machinery
/// during the actual poll cycles.
///
/// Runtime failure modes:
/// - Recipient doesn't export the interface → Err("interface export missing")
/// - Recipient's method returns `Err(msg)` → Err(msg) propagated as trap
/// - Lift/lower type mismatch → Err with diagnostic
async fn dispatch_to_recipient_async(
    recipient: wasmtime::component::Instance,
    callback_id: u64,
    wt_args: &[wasmtime::Val],
    wt_results: &mut [wasmtime::Val],
    uses_ext: bool,
    substrate_store_rep: Option<u32>,
    sub_memory: Option<wasmtime::Memory>,
    sub_table: Option<wasmtime::Table>,
    sub_engine: wasmtime::Engine,
) -> Result<(), String> {
    // Acquire a raw pointer to the outer store via TLS. Held across
    // the .await below — SEE §Safety comment above the function.
    let store_ptr: core::ptr::NonNull<wasmtime::Store<HostState>> =
        crate::callback_dispatch_tls::try_get(|access| match access {
            crate::callback_dispatch_tls::TryGet::Some(store) => Ok(core::ptr::NonNull::from(store)),
            crate::callback_dispatch_tls::TryGet::None => {
                Err("TLS not set at dispatch time".to_string())
            }
            crate::callback_dispatch_tls::TryGet::Taken => {
                Err("TLS Taken at dispatch time".to_string())
            }
        })?;
    // SAFETY: see §Safety on this function. store_ptr is valid for the
    // outer invoke_with_scope's lifetime; wasmtime handles reentrancy
    // per-Instance; the recipient is a distinct Instance from the
    // registrar per ADR-0031 rev 2 two-component model.
    let outer_store: &mut wasmtime::Store<HostState> = unsafe { store_ptr.as_ptr().as_mut().unwrap() };
    dispatch_to_recipient(
        outer_store,
        recipient,
        callback_id,
        wt_args,
        wt_results,
        uses_ext,
        substrate_store_rep,
        sub_memory,
        sub_table,
        sub_engine,
    )
    .await
}

async fn dispatch_to_recipient(
    outer_store: &mut wasmtime::Store<HostState>,
    recipient: wasmtime::component::Instance,
    callback_id: u64,
    wt_args: &[wasmtime::Val],
    wt_results: &mut [wasmtime::Val],
    uses_ext: bool,
    substrate_store_rep: Option<u32>,
    sub_memory: Option<wasmtime::Memory>,
    sub_table: Option<wasmtime::Table>,
    sub_engine: wasmtime::Engine,
) -> Result<(), String> {
    use wasmtime::component::Val;

    // Marshal args: [Val::U64(id), Val::List([Val::Variant("v-*", …), …])]
    let mut cb_val_list: Vec<Val> = Vec::with_capacity(wt_args.len());
    for (i, v) in wt_args.iter().enumerate() {
        cb_val_list.push(match v {
            wasmtime::Val::I32(x) => Val::Variant("v-i32".to_string(), Some(Box::new(Val::S32(*x)))),
            wasmtime::Val::I64(x) => Val::Variant("v-i64".to_string(), Some(Box::new(Val::S64(*x)))),
            wasmtime::Val::F32(bits) => Val::Variant(
                "v-f32".to_string(),
                Some(Box::new(Val::Float32(f32::from_bits(*bits)))),
            ),
            wasmtime::Val::F64(bits) => Val::Variant(
                "v-f64".to_string(),
                Some(Box::new(Val::Float64(f64::from_bits(*bits)))),
            ),
            other => {
                return Err(format!(
                    "linker-callback arg[{i}] is {other:?} but ABI is numeric-only \
                     (register-time check should have rejected this)"
                ));
            }
        });
    }
    // ADR-0031 Revision 3 — allocate a cancel-token for this dispatch,
    // register it in HostState.in_flight_cancel_tokens so
    // cancel_inflight_callback can trip it, convert Resource ->
    // ResourceAny, add as the 3rd arg.
    let cancel_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_res = outer_store
        .data_mut()
        .table
        .push(HostCancelToken {
            flag: cancel_flag.clone(),
        })
        .map_err(|e| format!("cancel-token table push: {e}"))?;
    outer_store
        .data_mut()
        .in_flight_cancel_tokens
        .insert(callback_id, cancel_flag);
    let cancel_any = wasmtime::component::ResourceAny::try_from_resource(cancel_res, &mut *outer_store)
        .map_err(|e| format!("Resource -> ResourceAny: {e}"))?;

    // Build the args list. Plain: 3 args [id, list<val>, cancel].
    // Ext (Rev 4 Path D-atomic): 4 args [id, list<val>, cancel, caller].
    let mut args: Vec<Val> = vec![
        Val::U64(callback_id),
        Val::List(cb_val_list),
        Val::Resource(cancel_any),
    ];
    let mut caller_any: Option<wasmtime::component::ResourceAny> = None;
    if uses_ext {
        let store_rep = substrate_store_rep.ok_or_else(|| {
            "ext callback registered without substrate store rep (internal bug)".to_string()
        })?;
        let caller_res = outer_store
            .data_mut()
            .table
            .push(HostCaller {
                memory: sub_memory,
                table: sub_table,
                engine: sub_engine,
                substrate_store_rep: store_rep,
            })
            .map_err(|e| format!("caller table push: {e}"))?;
        let any = wasmtime::component::ResourceAny::try_from_resource(caller_res, &mut *outer_store)
            .map_err(|e| format!("caller Resource -> ResourceAny: {e}"))?;
        caller_any = Some(any);
        args.push(Val::Resource(any));
    }
    let mut results: [Val; 1] = [Val::Bool(false)];

    // Look up the recipient's handle-linker-callback[-ext] export.
    // Path: host:wasmtime/callback-recipient@0.10.0 (interface) →
    //       handle-linker-callback[-ext] (method).
    let iface_name = "host:wasmtime/callback-recipient@0.10.0";
    let (iface_item, iface_idx) = recipient
        .get_export(&mut *outer_store, None, iface_name)
        .ok_or_else(|| {
            format!("recipient does not export interface {iface_name:?}")
        })?;
    if !matches!(iface_item, wasmtime::component::types::ComponentItem::ComponentInstance(_)) {
        return Err(format!("recipient's {iface_name:?} export is not an instance"));
    }
    let method_name = if uses_ext {
        "handle-linker-callback-ext"
    } else {
        "handle-linker-callback"
    };
    let (method_item, method_idx) = recipient
        .get_export(&mut *outer_store, Some(&iface_idx), method_name)
        .ok_or_else(|| {
            format!("recipient interface {iface_name:?} does not export {method_name:?}")
        })?;
    if !matches!(method_item, wasmtime::component::types::ComponentItem::ComponentFunc(_)) {
        return Err(format!(
            "recipient's {iface_name:?}/{method_name:?} export is not a function"
        ));
    }
    let func = recipient
        .get_func(&mut *outer_store, &method_idx)
        .ok_or_else(|| {
            format!("recipient get_func for {iface_name:?}/{method_name:?} returned None")
        })?;

    // Async dispatch — wasmos's engine has async support enabled, so
    // `Func::call` errors with "store configuration requires that
    // `*_async` functions are used instead". call_async performs the
    // canonical numeric-ABI invocation without introducing
    // futures/streams into the ABI itself.
    let call_res = func.call_async(&mut *outer_store, &args, &mut results).await;
    // Async post-return cleanup required by wasmtime for call_async
    // (even on error path).
    let post_res = func.post_return_async(&mut *outer_store).await;

    // Remove the in-flight cancel token registration regardless of
    // success/failure so cancel_inflight_callback doesn't hit a
    // stale entry.
    outer_store
        .data_mut()
        .in_flight_cancel_tokens
        .remove(&callback_id);
    // Drop the ResourceAny for the cancel-token borrow that was
    // handed to the recipient. Extract it from args by taking
    // ownership out of args[2].
    if let Val::Resource(any) = &args[2] {
        let any = *any;
        any.resource_drop_async(&mut *outer_store).await.ok();
    }
    // Rev 4 — drop the caller ResourceAny (if any).
    if let Some(any) = caller_any {
        any.resource_drop_async(&mut *outer_store).await.ok();
    }

    call_res.map_err(|e| format!("handle-linker-callback call failed: {e}"))?;
    post_res.map_err(|e| format!("handle-linker-callback post_return failed: {e}"))?;

    // Lift result: Val::Result(Ok(Some(Val::List(...)))) or Val::Result(Err(Some(Val::String(msg)))).
    let ret_list = match &results[0] {
        Val::Result(Ok(Some(inner))) => match inner.as_ref() {
            Val::List(items) => items,
            other => {
                return Err(format!(
                    "handle-linker-callback Ok payload expected List, got {other:?}"
                ));
            }
        },
        Val::Result(Ok(None)) => {
            return Err("handle-linker-callback Ok payload was None (expected List)".to_string());
        }
        Val::Result(Err(Some(err_val))) => match err_val.as_ref() {
            Val::String(msg) => return Err(format!("recipient trap: {msg}")),
            other => return Err(format!("recipient err payload expected String, got {other:?}")),
        },
        Val::Result(Err(None)) => return Err("recipient trap: (no message)".to_string()),
        other => return Err(format!("handle-linker-callback returned {other:?} (expected Result)")),
    };

    // Lower results into wt_results.
    if ret_list.len() != wt_results.len() {
        return Err(format!(
            "handle-linker-callback returned {} results, callback signature expects {}",
            ret_list.len(),
            wt_results.len()
        ));
    }
    for (i, cb_val) in ret_list.iter().enumerate() {
        match cb_val {
            Val::Variant(name, Some(payload)) => match (name.as_str(), payload.as_ref()) {
                ("v-i32", Val::S32(x)) => wt_results[i] = wasmtime::Val::I32(*x),
                ("v-i64", Val::S64(x)) => wt_results[i] = wasmtime::Val::I64(*x),
                ("v-f32", Val::Float32(x)) => wt_results[i] = wasmtime::Val::F32(x.to_bits()),
                ("v-f64", Val::Float64(x)) => wt_results[i] = wasmtime::Val::F64(x.to_bits()),
                (n, p) => {
                    return Err(format!(
                        "recipient result[{i}]: unexpected variant \"{n}\" with payload {p:?}"
                    ));
                }
            },
            other => {
                return Err(format!("recipient result[{i}] is {other:?} (expected Variant)"));
            }
        }
    }
    Ok(())
}

// ADR-0031 prototype: Linker host-callback primitive.
//
// The WIT is landed and this trait impl proves the wire-up point. The
// FULL implementation of `define_func_with_callback` needs to:
//
//   1. Verify the registering component exports
//      `callback-recipient/handle-linker-callback`. If not, return
//      `error::callback-recipient-missing`.
//   2. Validate `param_types` and `result_types` are numeric val-types
//      only (i32/i64/f32/f64). Reject reference types + v128 with
//      `unsupported-val-type`.
//   3. Build a wasmtime FuncType from the sig.
//   4. On the specified linker, register `(module, name)` via
//      `linker.func_new` (sync) or `func_new_async` (async), with a
//      closure that:
//        a. Lifts wasmtime `Val` args → `callback-val`.
//        b. Dispatches to the registering component's
//           `handle-linker-callback` export with (callback_id, args).
//           Uses the existing sync_export_bridge / async_bridge
//           machinery in runtime/wasmtime/v48/src/{sync,async}_bridge*.
//        c. Lowers returned `callback-val` → wasmtime `Val` results.
//        d. Propagates `err(msg)` as a `wasmtime::Trap` carrying
//           `LinkerCallbackError { msg }`.
//   5. Store the registering component's identity in the store's
//      HostState so dispatches always route to the correct component
//      even after linker sharing (ADR-0022).
//
// The bridge machinery for #4b is nontrivial: dispatching to a
// component-level export from inside a wasmtime linker callback needs
// yielding through the async runtime + reacquiring the store lock.
// runtime/wasmtime/v48/src/sync_export_bridge.rs is the closest
// existing pattern; extending it to accept an arbitrary export identity
// (rather than a fixed one) is the next slice of work.
//
// For the prototype's initial commit this returns
// `error::not-implemented`, letting consumers verify the interface is
// reachable and that their bindgen picks up the new WIT. Follow-up
// slice implements the real dispatch.
impl w::linker_callback::Host for HostState {
    /// ADR-0031 §Decision — register a linker host-callback import.
    ///
    /// This slice validates the registration path end-to-end:
    ///
    /// 1. Look up the recipient by cap (rejects invalid caps).
    /// 2. Validate `param-types` + `result-types` are numeric-only.
    /// 3. Build a `wasmtime::FuncType`.
    /// 4. Register on the linker via `linker.func_new` with a closure
    ///    that TRAPS with a descriptive error on invocation. The
    ///    cross-store dispatch slice (nested-wasm → outer-store
    ///    component-export via async yield) is a follow-up; the
    ///    closure at this slice proves the linker-mechanic works and
    ///    surfaces the correct recipient + callback-id at trap time
    ///    for debugging.
    ///
    /// A wasm module importing the callback name that never invokes
    /// it instantiates cleanly — proves the register-time type
    /// admission succeeds.
    fn define_func_with_callback(
        &mut self,
        linker: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        param_types: Vec<w::types::ValType>,
        result_types: Vec<w::types::ValType>,
        recipient_cap: u64,
        callback_id: u64,
    ) -> std::result::Result<(), Error> {
        // Step 1 — recipient lookup.
        if !self.callback_recipients.contains_key(&recipient_cap) {
            return Err(Error {
                message: format!(
                    "ADR-0031 linker-callback: recipient-cap {recipient_cap} not found in \
                     registry — embedder must call HostState::with_callback_recipient before \
                     guest can register (module={module:?}, name={name:?})"
                ),
                trap_code: None,
                wasm_backtrace: None,
            });
        }

        // Step 2 — signature validation. Numeric val-types only at
        // v0.11; reference types and v128 rejected per ADR-0031 §ABI.
        fn numeric_only(vt: &w::types::ValType) -> Result<wasmtime::ValType, String> {
            match vt {
                w::types::ValType::I32 => Ok(wasmtime::ValType::I32),
                w::types::ValType::I64 => Ok(wasmtime::ValType::I64),
                w::types::ValType::F32 => Ok(wasmtime::ValType::F32),
                w::types::ValType::F64 => Ok(wasmtime::ValType::F64),
                other => Err(format!("{other:?} not permitted in callback ABI")),
            }
        }
        let mut wt_params: Vec<wasmtime::ValType> = Vec::with_capacity(param_types.len());
        for vt in &param_types {
            wt_params.push(numeric_only(vt).map_err(|msg| Error {
                message: format!(
                    "ADR-0031 linker-callback: unsupported-val-type in param-types \
                     (module={module:?}, name={name:?}): {msg}"
                ),
                trap_code: None,
                wasm_backtrace: None,
            })?);
        }
        let mut wt_results: Vec<wasmtime::ValType> = Vec::with_capacity(result_types.len());
        for vt in &result_types {
            wt_results.push(numeric_only(vt).map_err(|msg| Error {
                message: format!(
                    "ADR-0031 linker-callback: unsupported-val-type in result-types \
                     (module={module:?}, name={name:?}): {msg}"
                ),
                trap_code: None,
                wasm_backtrace: None,
            })?);
        }

        // Step 3 — build wasmtime::FuncType.
        let store_ref = self.stores.get_mut(&store).map_err(err)?;
        let engine = store_ref.engine().clone();
        let ft = wasmtime::FuncType::new(&engine, wt_params, wt_results);

        // Step 4 — register on the linker.
        //
        // The closure captures module/name/recipient_cap/callback_id
        // so trap messages identify which registration fired.
        //
        // Slice status: register-time + marshalling done; cross-store
        // dispatch to recipient's `handle-linker-callback` export is
        // the last piece. Analysis in the ADR §Invocation slice recon:
        // wasmtime's `Caller<'_, GuestStoreState>` gives access to
        // nested-store state only. Reaching the recipient (which
        // lives in the outer `Store<HostState>`) from inside the
        // closure requires either:
        //   (a) unsafe raw-pointer capture of the outer store (with
        //       lifetime invariants enforced by the sync host-call
        //       chain being on-stack when the closure fires), or
        //   (b) an async-yield architecture where the closure runs
        //       under `func_new_async`, yields to a wasmos-provided
        //       "outer-store dispatcher" future, and resumes with
        //       the recipient's returned values, or
        //   (c) recipient collapses to a wasm-func handle in the
        //       nested store (recipient is a wasm module the
        //       registrar pre-instantiated), which reduces the
        //       primitive to `linker.define-func` and eliminates
        //       the cross-store problem entirely — but the recipient
        //       loses access to `host:wasmtime` since raw wasm can't
        //       reach component-model imports.
        //
        // The marshalling below (wasmtime::Val -> callback-val)
        // proves the arg-lift path works and gives integrations
        // concrete data in trap messages. The final dispatch call
        // is one of (a/b/c) once ADR-0031 review picks the direction.
        let mod_owned = module.clone();
        let name_owned = name.clone();
        let linker_ref = self.linker_table.get_mut(&linker).map_err(err)?;
        linker_ref
            .func_new_async(
                &module,
                &name,
                ft,
                move |mut caller: wasmtime::Caller<'_, GuestStoreState>,
                      wt_args: &[wasmtime::Val],
                      wt_results: &mut [wasmtime::Val]| {
                    // ADR-0031 Revision 4 (Path D-atomic) — extract caller-scoped
                    // handles synchronously (they're not Send across the .await).
                    // Substrate re-export convention: memory as "memory",
                    // indirect table as "__indirect_function_table".
                    let sub_memory = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory());
                    let sub_table = caller
                        .get_export("__indirect_function_table")
                        .and_then(|e| e.into_table());
                    let sub_engine = caller.engine().clone();
                    let mod_owned = mod_owned.clone();
                    let name_owned = name_owned.clone();
                    let wt_args: Vec<wasmtime::Val> = wt_args.to_vec();
                    let wt_results_slice = wt_results as *mut [wasmtime::Val];
                    let (ptr_addr, ptr_len) = (
                        wt_results_slice as *mut wasmtime::Val as usize,
                        wt_results.len(),
                    );
                    Box::new(async move {
                        let wt_results: &mut [wasmtime::Val] = unsafe {
                            core::slice::from_raw_parts_mut(
                                ptr_addr as *mut wasmtime::Val,
                                ptr_len,
                            )
                        };
                        callback_body_async(
                            &wt_args,
                            wt_results,
                            recipient_cap,
                            callback_id,
                            &mod_owned,
                            &name_owned,
                            sub_memory,
                            sub_table,
                            sub_engine,
                        )
                        .await
                    })
                },
            )
            .map_err(err)?;
        Ok(())
    }

    /// ADR-0031 §Recipient identity — look up a cap by well-known URI.
    /// Real: returns whatever the embedder registered via
    /// `HostState::with_callback_recipient`.
    fn resolve_callback_recipient(&mut self, component_uri: String) -> Option<u64> {
        self.callback_recipient_uris.get(&component_uri).copied()
    }

    /// ADR-0031 Revision 3 — trip an in-flight callback's cancel
    /// token by callback_id. Idempotent; safe to call whether or
    /// not a callback is currently in flight for that id.
    ///
    /// Owner-check (rejection with `callback-not-owned` for callers
    /// other than the registrar) is deferred to a follow-up; the
    /// prototype allows any caller.
    fn cancel_inflight_callback(
        &mut self,
        _store: Resource<HostStore>,
        callback_id: u64,
    ) -> std::result::Result<(), Error> {
        if let Some(flag) = self.in_flight_cancel_tokens.get(&callback_id) {
            flag.store(true, std::sync::atomic::Ordering::Release);
        }
        // Idempotent — no error if the callback isn't in flight.
        Ok(())
    }

    /// ADR-0031 Revision 4 (Path D-atomic) — mark callback as
    /// caller-shaped. Delegates the linker registration itself to
    /// `define_func_with_callback`; adds `callback_id` to
    /// `callback_uses_ext` so the dispatch closure routes through
    /// `handle-linker-callback-ext` with a fresh caller resource.
    /// Records the substrate store's rep so `install-jit-func` can
    /// reach it from inside the caller's trait impl.
    fn define_func_with_callback_ext(
        &mut self,
        linker: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        param_types: Vec<w::types::ValType>,
        result_types: Vec<w::types::ValType>,
        recipient_cap: u64,
        callback_id: u64,
    ) -> std::result::Result<(), Error> {
        self.callback_uses_ext.insert(callback_id);
        self.callback_substrate_store_rep
            .insert(callback_id, store.rep());
        self.define_func_with_callback(
            linker,
            store,
            module,
            name,
            param_types,
            result_types,
            recipient_cap,
            callback_id,
        )
    }
}

/// ADR-0031 Revision 4 (Path D-atomic) — dispatch-scoped caller resource.
/// Holds pre-extracted handles from `wasmtime::Caller<'_, GuestStoreState>`
/// (Memory + Table by Fiji-convention names, Engine) plus the nested-store
/// resource rep so `install-jit-func` can reach the substrate's store from
/// inside the recipient's trait impl.
///
/// Lifetime: one per callback dispatch, dropped when the ResourceAny handed
/// to the recipient is dropped after `handle-linker-callback-ext` returns.
pub struct HostCaller {
    /// The substrate's default memory export (name `"memory"`).
    /// `None` if the calling instance doesn't export that name.
    pub memory: Option<wasmtime::Memory>,
    /// The substrate's indirect table export (name `"__indirect_function_table"`).
    /// `None` if the calling instance doesn't export that name.
    pub table: Option<wasmtime::Table>,
    /// Engine the substrate runs in. Cheap-clone handle.
    pub engine: wasmtime::Engine,
    /// Resource rep of the substrate's nested `Store<GuestStoreState>`
    /// in `HostState.stores`. Used to reach `&mut Store<GuestStoreState>`
    /// at `install-jit-func` time via `stores.get_mut(&Resource::new_borrow(rep))`.
    pub substrate_store_rep: u32,
}

impl w::caller::Host for HostState {}

impl w::caller::HostCaller for HostState {
    async fn install_jit_func(
        &mut self,
        caller: Resource<HostCaller>,
        bytes_offset: u64,
        bytes_length: u64,
        func_name: String,
    ) -> std::result::Result<u64, Error> {
        // Snapshot the caller's fields (they're Copy) so we can release
        // the caller borrow before taking &mut on stores.
        let (memory, table, engine, store_rep) = {
            let c = self.table.get(&caller).map_err(err)?;
            (c.memory, c.table, c.engine.clone(), c.substrate_store_rep)
        };

        let memory = memory.ok_or_else(|| Error {
            message: "ADR-0031 install-jit-func: calling instance does not export a memory \
                      named \"memory\" (Fiji containment invariant expects substrate memory \
                      to be exported under that conventional name)".to_string(),
            trap_code: None,
            wasm_backtrace: None,
        })?;
        let table = table.ok_or_else(|| Error {
            message: "ADR-0031 install-jit-func: calling instance does not export a table \
                      named \"__indirect_function_table\"".to_string(),
            trap_code: None,
            wasm_backtrace: None,
        })?;

        let substrate_store_res: Resource<HostStore> = Resource::new_borrow(store_rep);
        let store = self.stores.get_mut(&substrate_store_res).map_err(err)?;

        // Step 1 — compile the JIT-emitted module.
        let bytes_len = bytes_length as usize;
        let mut bytes = vec![0u8; bytes_len];
        memory
            .read(&*store, bytes_offset as usize, &mut bytes)
            .map_err(|e| Error {
                message: format!(
                    "ADR-0031 install-jit-func: memory.read({bytes_offset}, {bytes_len}) failed: {e}"
                ),
                trap_code: None,
                wasm_backtrace: None,
            })?;

        let module = wasmtime::Module::new(&engine, &bytes).map_err(|e| Error {
            message: format!("ADR-0031 install-jit-func: Module::new failed: {e}"),
            trap_code: None,
            wasm_backtrace: None,
        })?;

        // Step 2 — Fiji containment invariant check. Emitted module
        // must import only (env.memory, env.__indirect_function_table).
        // Anything else fails NOW rather than at instantiate time, so
        // the trap message is diagnostic.
        for imp in module.imports() {
            match (imp.module(), imp.name()) {
                ("env", "memory") | ("env", "__indirect_function_table") => {}
                (m, n) => {
                    return Err(Error {
                        message: format!(
                            "ADR-0031 install-jit-func: Fiji containment invariant violation — \
                             emitted module imports ({m:?}, {n:?}); permitted imports are \
                             (\"env\", \"memory\") and (\"env\", \"__indirect_function_table\") only"
                        ),
                        trap_code: None,
                        wasm_backtrace: None,
                    });
                }
            }
        }

        // Step 3 — instantiate the module with the substrate's memory + table.
        let mut linker: wasmtime::Linker<GuestStoreState> = wasmtime::Linker::new(&engine);
        linker
            .define(&*store, "env", "memory", memory)
            .map_err(|e| Error {
                message: format!("ADR-0031 install-jit-func: linker.define(env.memory) failed: {e}"),
                trap_code: None,
                wasm_backtrace: None,
            })?;
        linker
            .define(&*store, "env", "__indirect_function_table", table)
            .map_err(|e| Error {
                message: format!(
                    "ADR-0031 install-jit-func: linker.define(env.__indirect_function_table) failed: {e}"
                ),
                trap_code: None,
                wasm_backtrace: None,
            })?;
        let jit_instance = linker
            .instantiate_async(&mut *store, &module)
            .await
            .map_err(|e| Error {
                message: format!("ADR-0031 install-jit-func: instantiate failed: {e}"),
                trap_code: None,
                wasm_backtrace: None,
            })?;

        // Step 4 — grow the table by 1 with a funcref to func_name.
        let jit_func = jit_instance
            .get_func(&mut *store, &func_name)
            .ok_or_else(|| Error {
                message: format!(
                    "ADR-0031 install-jit-func: emitted module does not export function {func_name:?}"
                ),
                trap_code: None,
                wasm_backtrace: None,
            })?;
        let install_idx = table
            .grow(&mut *store, 1, wasmtime::Ref::Func(Some(jit_func)))
            .map_err(|e| Error {
                message: format!("ADR-0031 install-jit-func: table.grow failed: {e}"),
                trap_code: None,
                wasm_backtrace: None,
            })?;

        Ok(install_idx)
    }

    async fn drop(&mut self, rep: Resource<HostCaller>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(Into::into)
    }
}

/// Send-marked pointer wrapper. Wasmtime's `func_new_async` requires
/// the returned future be Send + 'static; raw pointers aren't Send by
/// default. This wrapper marks it Send under the invariant documented
/// in the closure body: the pointer is only dereferenced while the
/// wasmtime call that owns the storage is on the callstack.
struct SendPtr<T: ?Sized>(*mut T);
unsafe impl<T: ?Sized> Send for SendPtr<T> {}

/// Async closure body for the ADR-0031 linker-callback. Split out from
/// `define_func_with_callback` so the `func_new_async` closure can
/// return a boxed future that captures only owned state.
async fn callback_body_async(
    wt_args: &[wasmtime::Val],
    wt_results: &mut [wasmtime::Val],
    recipient_cap: u64,
    callback_id: u64,
    mod_owned: &str,
    name_owned: &str,
    sub_memory: Option<wasmtime::Memory>,
    sub_table: Option<wasmtime::Table>,
    sub_engine: wasmtime::Engine,
) -> Result<(), wasmtime::Error> {
    // Validate arg types up front (numeric-only per ADR-0031 §ABI).
    for (i, v) in wt_args.iter().enumerate() {
        match v {
            wasmtime::Val::I32(_)
            | wasmtime::Val::I64(_)
            | wasmtime::Val::F32(_)
            | wasmtime::Val::F64(_) => {}
            other => {
                return Err(wasmtime::Error::msg(format!(
                    "ADR-0031 linker-callback: arg[{i}] is {other:?} but ABI is numeric-only \
                     (register-time check should have rejected this signature — internal bug)"
                )));
            }
        }
    }

    // ADR-0031 §Invocation slice — scoped-TLS reborrow. Reach the outer
    // Store<HostState> that the embedder placed into TLS via
    // `callback_dispatch_tls::install_raw` at the guest-invocation frame.
    // Extract recipient + delegate to dispatch_to_recipient which performs
    // the codec + Func::call_async work.
    //
    // We collect the recipient handle and the store pointer under the
    // try_get closure, then release it (Drop of ResetStorage) BEFORE
    // awaiting the async dispatch — the async dispatch needs to reborrow
    // the store via a separate try_get inside `dispatch_to_recipient`.
    let dispatch_outcome = crate::callback_dispatch_tls::try_get(|access| match access {
        crate::callback_dispatch_tls::TryGet::Some(outer_store) => {
            let host_state: &mut HostState = outer_store.data_mut();
            let inst = match host_state.callback_recipients.get(&recipient_cap) {
                Some(inst) => *inst,
                None => {
                    return Err(format!(
                        "recipient cap {recipient_cap} disappeared from registry"
                    ));
                }
            };
            let uses_ext = host_state.callback_uses_ext.contains(&callback_id);
            let substrate_store_rep = host_state
                .callback_substrate_store_rep
                .get(&callback_id)
                .copied();
            Ok((inst, uses_ext, substrate_store_rep))
        }
        crate::callback_dispatch_tls::TryGet::None => Err(format!(
            "ADR-0031 callback-dispatch TLS not set — embedder must wrap wasmtime call with \
             callback_dispatch_tls::install_raw. recipient cap={recipient_cap} \
             callback-id={callback_id} module={mod_owned:?} name={name_owned:?}"
        )),
        crate::callback_dispatch_tls::TryGet::Taken => Err(format!(
            "ADR-0031 callback-dispatch TLS Taken — nested dispatch not permitted. \
             recipient cap={recipient_cap} callback-id={callback_id}"
        )),
    });

    let (recipient_instance, uses_ext, substrate_store_rep) = match dispatch_outcome {
        Ok(t) => t,
        Err(msg) => return Err(wasmtime::Error::msg(msg)),
    };

    // Now do the actual codec + async dispatch. Reborrows TLS again
    // separately (the initial try_get scope has released), invokes
    // either handle-linker-callback or handle-linker-callback-ext
    // depending on `uses_ext`.
    dispatch_to_recipient_async(
        recipient_instance,
        callback_id,
        wt_args,
        wt_results,
        uses_ext,
        substrate_store_rep,
        sub_memory,
        sub_table,
        sub_engine,
    )
    .await
    .map_err(wasmtime::Error::msg)
}

impl w::wasi::HostWasiCtxBuilder for HostState {
    fn new(&mut self) -> Resource<HostWasiCtxBuilder> {
        self.table
            .push(HostWasiCtxBuilder::default())
            .expect("wasi builder push")
    }

    fn inherit_stdin(&mut self, self_: Resource<HostWasiCtxBuilder>) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.inherit_stdin = true;
        }
    }
    fn inherit_stdout(&mut self, self_: Resource<HostWasiCtxBuilder>) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.inherit_stdout = true;
        }
    }
    fn inherit_stderr(&mut self, self_: Resource<HostWasiCtxBuilder>) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.inherit_stderr = true;
        }
    }
    fn inherit_env(&mut self, self_: Resource<HostWasiCtxBuilder>) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.inherit_env = true;
        }
    }

    fn arg(&mut self, self_: Resource<HostWasiCtxBuilder>, value: String) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.args.push(value);
        }
    }

    fn env(&mut self, self_: Resource<HostWasiCtxBuilder>, key: String, value: String) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.envs.push((key, value));
        }
    }

    /// Build both a preview-1 ctx (for nested core-wasm modules) and a
    /// preview-2 ctx (for nested components) from the same builder state,
    /// and install both into `store`.
    fn attach_to(
        &mut self,
        self_: Resource<HostWasiCtxBuilder>,
        store: Resource<HostStore>,
    ) -> std::result::Result<(), Error> {
        let prefs = self.table.get(&self_).map_err(err)?;
        let p1 = prefs.to_wasmtime_builder().build_p1();
        let p2 = prefs.to_wasmtime_builder().build();
        let s = self.stores.get_mut(&store).map_err(err)?;
        let data = s.data_mut();
        data.wasi = p1;
        data.wasi_p2 = p2;
        Ok(())
    }

    fn drop(&mut self, rep: Resource<HostWasiCtxBuilder>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::wasi::Host for HostState {}

// ---------------------------------------------------------------------------
// Component model
// ---------------------------------------------------------------------------

/// Lower one arena node to a `wasmtime::component::Val`, recursing through
/// child indices for container cases.
fn wit_to_comp_val(
    v: &ComponentVal,
    arena: &[ComponentVal],
) -> std::result::Result<wasmtime::component::Val, Error> {
    use wasmtime::component::Val as C;
    let idx = |i: u32| -> std::result::Result<&ComponentVal, Error> {
        arena.get(i as usize).ok_or_else(|| {
            err(wasmtime::Error::msg(format!(
                "component-val: arena index {i} out of range (len {})",
                arena.len(),
            )))
        })
    };
    Ok(match v {
        ComponentVal::CvBool(x) => C::Bool(*x),
        ComponentVal::CvS8(x) => C::S8(*x),
        ComponentVal::CvS16(x) => C::S16(*x),
        ComponentVal::CvS32(x) => C::S32(*x),
        ComponentVal::CvS64(x) => C::S64(*x),
        ComponentVal::CvU8(x) => C::U8(*x),
        ComponentVal::CvU16(x) => C::U16(*x),
        ComponentVal::CvU32(x) => C::U32(*x),
        ComponentVal::CvU64(x) => C::U64(*x),
        ComponentVal::CvF32(x) => C::Float32(*x),
        ComponentVal::CvF64(x) => C::Float64(*x),
        ComponentVal::CvChar(x) => C::Char(*x),
        ComponentVal::CvString(x) => C::String(x.clone()),

        ComponentVal::CvListU8(xs) => C::List(xs.iter().copied().map(C::U8).collect()),
        ComponentVal::CvListS32(xs) => C::List(xs.iter().copied().map(C::S32).collect()),
        ComponentVal::CvListU32(xs) => C::List(xs.iter().copied().map(C::U32).collect()),
        ComponentVal::CvListS64(xs) => C::List(xs.iter().copied().map(C::S64).collect()),
        ComponentVal::CvListU64(xs) => C::List(xs.iter().copied().map(C::U64).collect()),
        ComponentVal::CvListString(xs) => C::List(xs.iter().cloned().map(C::String).collect()),

        ComponentVal::CvKvStrings(flat) => C::List(
            flat.chunks_exact(2)
                .map(|kv| C::Tuple(vec![C::String(kv[0].clone()), C::String(kv[1].clone())]))
                .collect(),
        ),

        ComponentVal::CvList(children) => {
            let mut out = Vec::with_capacity(children.len());
            for c in children {
                out.push(wit_to_comp_val(idx(*c)?, arena)?);
            }
            C::List(out)
        }
        ComponentVal::CvTuple(children) => {
            let mut out = Vec::with_capacity(children.len());
            for c in children {
                out.push(wit_to_comp_val(idx(*c)?, arena)?);
            }
            C::Tuple(out)
        }
        ComponentVal::CvRecord(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for RecordField { name, value } in fields {
                out.push((name.clone(), wit_to_comp_val(idx(*value)?, arena)?));
            }
            C::Record(out)
        }
        ComponentVal::CvVariant(v) => {
            let payload = match v.payload {
                None => None,
                Some(i) => Some(Box::new(wit_to_comp_val(idx(i)?, arena)?)),
            };
            C::Variant(v.case.clone(), payload)
        }
        ComponentVal::CvOption(o) => {
            let inner = match o {
                None => None,
                Some(i) => Some(Box::new(wit_to_comp_val(idx(*i)?, arena)?)),
            };
            C::Option(inner)
        }
        ComponentVal::CvResultOk(o) => C::Result(Ok(match o {
            None => None,
            Some(i) => Some(Box::new(wit_to_comp_val(idx(*i)?, arena)?)),
        })),
        ComponentVal::CvResultErr(o) => C::Result(Err(match o {
            None => None,
            Some(i) => Some(Box::new(wit_to_comp_val(idx(*i)?, arena)?)),
        })),
        ComponentVal::CvEnum(name) => C::Enum(name.clone()),
        ComponentVal::CvFlags(names) => C::Flags(names.clone()),
    })
}

/// Lift a `wasmtime::component::Val` into the arena, returning the arena
/// index where the value was placed. Recursively pushes children first for
/// container cases; the final index of the value itself is the last push.
fn comp_to_wit_arena(
    v: &wasmtime::component::Val,
    arena: &mut Vec<ComponentVal>,
) -> std::result::Result<u32, Error> {
    use wasmtime::component::Val as C;
    let leaf = |x: ComponentVal, arena: &mut Vec<ComponentVal>| -> u32 {
        arena.push(x);
        (arena.len() - 1) as u32
    };
    match v {
        C::Bool(x) => Ok(leaf(ComponentVal::CvBool(*x), arena)),
        C::S8(x) => Ok(leaf(ComponentVal::CvS8(*x), arena)),
        C::S16(x) => Ok(leaf(ComponentVal::CvS16(*x), arena)),
        C::S32(x) => Ok(leaf(ComponentVal::CvS32(*x), arena)),
        C::S64(x) => Ok(leaf(ComponentVal::CvS64(*x), arena)),
        C::U8(x) => Ok(leaf(ComponentVal::CvU8(*x), arena)),
        C::U16(x) => Ok(leaf(ComponentVal::CvU16(*x), arena)),
        C::U32(x) => Ok(leaf(ComponentVal::CvU32(*x), arena)),
        C::U64(x) => Ok(leaf(ComponentVal::CvU64(*x), arena)),
        C::Float32(x) => Ok(leaf(ComponentVal::CvF32(*x), arena)),
        C::Float64(x) => Ok(leaf(ComponentVal::CvF64(*x), arena)),
        C::Char(x) => Ok(leaf(ComponentVal::CvChar(*x), arena)),
        C::String(x) => Ok(leaf(ComponentVal::CvString(x.clone()), arena)),

        C::List(items) => {
            // Fast paths for primitive lists match phase-5.4 shapes so guest
            // code that only knows the monomorphic cases still reads results.
            if let Some(fast) = fast_list_to_wit(items) {
                return Ok(leaf(fast, arena));
            }
            let mut child_idx = Vec::with_capacity(items.len());
            for it in items {
                child_idx.push(comp_to_wit_arena(it, arena)?);
            }
            Ok(leaf(ComponentVal::CvList(child_idx), arena))
        }
        C::Tuple(items) => {
            let mut child_idx = Vec::with_capacity(items.len());
            for it in items {
                child_idx.push(comp_to_wit_arena(it, arena)?);
            }
            Ok(leaf(ComponentVal::CvTuple(child_idx), arena))
        }
        C::Record(fields) => {
            let mut wit_fields = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                let v_idx = comp_to_wit_arena(val, arena)?;
                wit_fields.push(RecordField {
                    name: name.clone(),
                    value: v_idx,
                });
            }
            Ok(leaf(ComponentVal::CvRecord(wit_fields), arena))
        }
        C::Variant(case, payload) => {
            let payload_idx = match payload {
                None => None,
                Some(p) => Some(comp_to_wit_arena(p, arena)?),
            };
            Ok(leaf(
                ComponentVal::CvVariant(VariantNode {
                    case: case.clone(),
                    payload: payload_idx,
                }),
                arena,
            ))
        }
        C::Option(o) => {
            let inner = match o {
                None => None,
                Some(p) => Some(comp_to_wit_arena(p, arena)?),
            };
            Ok(leaf(ComponentVal::CvOption(inner), arena))
        }
        C::Result(Ok(o)) => {
            let inner = match o {
                None => None,
                Some(p) => Some(comp_to_wit_arena(p, arena)?),
            };
            Ok(leaf(ComponentVal::CvResultOk(inner), arena))
        }
        C::Result(Err(o)) => {
            let inner = match o {
                None => None,
                Some(p) => Some(comp_to_wit_arena(p, arena)?),
            };
            Ok(leaf(ComponentVal::CvResultErr(inner), arena))
        }
        C::Enum(name) => Ok(leaf(ComponentVal::CvEnum(name.clone()), arena)),
        C::Flags(names) => Ok(leaf(ComponentVal::CvFlags(names.clone()), arena)),
        other => Err(err(wasmtime::Error::msg(format!(
            "component result type not yet supported by phase-7.2 surface: {other:?}"
        )))),
    }
}

/// If `items` is a monomorphic list of a primitive type, return the
/// corresponding `cv-list-*` variant. Fast path so `list<u32>` results don't
/// have to walk the arena.
fn fast_list_to_wit(items: &[wasmtime::component::Val]) -> Option<ComponentVal> {
    use wasmtime::component::Val as C;
    if items.is_empty() {
        return Some(ComponentVal::CvListString(vec![]));
    }
    // KV
    if items.iter().all(|it| {
        matches!(it, C::Tuple(pair) if pair.len() == 2
        && matches!(&pair[0], C::String(_)) && matches!(&pair[1], C::String(_)))
    }) {
        let flat = items
            .iter()
            .flat_map(|it| {
                let C::Tuple(pair) = it else { unreachable!() };
                let (C::String(k), C::String(v)) = (&pair[0], &pair[1]) else {
                    unreachable!()
                };
                [k.clone(), v.clone()]
            })
            .collect();
        return Some(ComponentVal::CvKvStrings(flat));
    }
    macro_rules! collect_copy {
        ($case:ident, $variant:ident) => {{
            if items.iter().all(|it| matches!(it, C::$variant(_))) {
                let xs = items
                    .iter()
                    .map(|it| match it {
                        C::$variant(x) => *x,
                        _ => unreachable!(),
                    })
                    .collect();
                return Some(ComponentVal::$case(xs));
            }
        }};
    }
    collect_copy!(CvListU8, U8);
    collect_copy!(CvListS32, S32);
    collect_copy!(CvListU32, U32);
    collect_copy!(CvListS64, S64);
    collect_copy!(CvListU64, U64);
    if items.iter().all(|it| matches!(it, C::String(_))) {
        let xs = items
            .iter()
            .map(|it| match it {
                C::String(x) => x.clone(),
                _ => unreachable!(),
            })
            .collect();
        return Some(ComponentVal::CvListString(xs));
    }
    None
}

impl w::component::HostComponent for HostState {
    async fn from_binary(
        &mut self,
        engine: Resource<HostEngine>,
        bytes: Vec<u8>,
    ) -> std::result::Result<Resource<HostComponent>, Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        let c = wasmtime::component::Component::from_binary(&engine, &bytes).map_err(err)?;
        self.table.push(c).map_err(err)
    }

    async fn from_wat(
        &mut self,
        engine: Resource<HostEngine>,
        wat: String,
    ) -> std::result::Result<Resource<HostComponent>, Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        // `wat::parse_str` handles both core modules and components.
        let bytes = wat::parse_str(&wat).map_err(err)?;
        let c = wasmtime::component::Component::from_binary(&engine, &bytes).map_err(err)?;
        self.table.push(c).map_err(err)
    }

    async fn drop(&mut self, rep: Resource<HostComponent>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::component::HostComponentLinker for HostState {
    async fn new(&mut self, engine: Resource<HostEngine>) -> Resource<HostComponentLinker> {
        let engine = self.table.get(&engine).expect("engine lookup").clone();
        let mut linker: wasmtime::component::Linker<GuestStoreState> =
            wasmtime::component::Linker::new(&engine);
        // Pre-register wasi:cli/*, wasi:io/*, wasi:filesystem/*, wasi:sockets/*
        // etc. so a component built with cargo-component (or any wit-bindgen)
        // can import them and link against this linker. Async variant — the
        // linker is driven from the outer async runtime, and the sync
        // variant would `Handle::block_on` inside wasi I/O paths and
        // deadlock. Also grant-cap "wasi-p2" is a no-op in apply_named_cap
        // to avoid double-registering the same instance.
        let _ = wasmtime_wasi::p2::add_to_linker_async(&mut linker);
        // Also pre-register the "bootstrap" surface — host:bootstrap,
        // host:caps, and host:wasmtime/runtime-info (both LTS 0.10.0
        // and latest 0.11.0). Any target instantiated through this
        // linker gets those imports satisfied against the inner
        // GuestStoreState, which inherits the outer HostState's ctx
        // at store creation.
        //
        // Without this a target that imported host:bootstrap (like
        // portable-run-composed or compose-consumer) failed the
        // CP-routed path and fell back to the ambient wasmtime
        // linker. That "fell back" log was noise; this fixes the
        // underlying gap.
        //
        // Swallow errors here for the same reason as the wasi call
        // above — if a downstream stripped a feature we still want
        // the linker to be usable.
        let _ = host::bootstrap::bootstrap::add_to_linker::<GuestStoreState, GuestData>(
            &mut linker,
            |s| s,
        );
        let _ = host::caps::caps::add_to_linker::<GuestStoreState, GuestData>(&mut linker, |s| s);
        let _ =
            host::grants::grants::add_to_linker::<GuestStoreState, GuestData>(&mut linker, |s| s);
        let _ = host::wasmtime::runtime_info::add_to_linker::<GuestStoreState, GuestData>(
            &mut linker,
            |s| s,
        );
        let _ = crate::latest::host::wasmtime::runtime_info::add_to_linker::<
            GuestStoreState,
            GuestData,
        >(&mut linker, |s| s);
        // ADR 0004 Layer-1 — `wasmos:host/timers` + `wasmos:host/http`.
        // adapter-wasm-cm and any perf-native adapter that consumes
        // the same primitives may be routed through this inner
        // linker. Register unconditionally so their Layer-2 impls
        // always resolve — capability semantics live in the wasm
        // adapter above; the host owes the raw primitive.
        let _ = crate::wasmos::host::timers::add_to_linker::<GuestStoreState, GuestData>(
            &mut linker,
            |s| s,
        );
        let _ = crate::wasmos::host::http::add_to_linker::<GuestStoreState, GuestData>(
            &mut linker,
            |s| s,
        );
        // ADR-0003 §Streaming Layer-1 nested-store lane.  The real
        // pump lives on the outer `HostData` (which has the wasmtime
        // concurrent-event-loop the stream producers/consumers need);
        // this nested registration wires the interface so nested
        // components that import it link cleanly, and delegates each
        // call to `http_streaming_unsupported_err()`.  See the
        // `impl HostWithStore<T> for GuestData` block for the
        // unsupported-return body.
        let _ = crate::wasmos::host::http_streaming::add_to_linker::<GuestStoreState, GuestData>(
            &mut linker,
            |s| s,
        );
        let _ = crate::wasmos::host::websocket::add_to_linker::<GuestStoreState, GuestData>(
            &mut linker,
            |s| s,
        );
        // A component linker gets its own table entry — reuse `linker_table`
        // for the same reason as the core linker: prevents borrow conflicts
        // between linker and store on instantiate.
        self.linker_table
            .push(linker)
            .expect("component linker table push")
    }

    /// Grant a named cap's imports to the linker. Cap names are the
    /// same ones a native embedder or `manifest-runner` accepts on
    /// `--cap` — `"wasi-p2"`, `"wasi-p2-pure"`, and the host:wasmtime
    /// sub-surfaces. `scope` is currently accepted but unused; future
    /// caps that need narrowing (filesystem preopens, network
    /// allow-lists) will consume it.
    ///
    /// This is what makes wasmos:runtime-shaped frontends
    /// (adapter-wasmtime.wasm and future adapter-wamr, etc.)
    /// portable — they receive a `list<capability>` on
    /// `instance.from-component` and translate each into a
    /// `linker.grant-cap` call. The frontend never needs to know what
    /// wasi:cli/environment is.
    async fn grant_cap(
        &mut self,
        self_: Resource<HostComponentLinker>,
        name: String,
        _scope: Option<String>,
    ) -> std::result::Result<(), Error> {
        let linker = self.linker_table.get_mut(&self_).map_err(err)?;
        apply_named_cap(linker, &name).map_err(|e| Error {
            message: format!("grant-cap {name:?}: {e}"),
            trap_code: None,
            wasm_backtrace: None,
        })
    }

    async fn instantiate(
        &mut self,
        self_: Resource<HostComponentLinker>,
        store: Resource<HostStore>,
        comp: Resource<HostComponent>,
    ) -> std::result::Result<Resource<HostComponentInstance>, Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let comp = table.get(&comp).map_err(err)?.clone();
        let linker = linker_table.get(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        let inst = linker.instantiate_async(s, &comp).await.map_err(err)?;
        table.push(inst).map_err(err)
    }

    async fn drop(&mut self, rep: Resource<HostComponentLinker>) -> wasmtime::Result<()> {
        self.linker_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

/// Dispatch a cap NAME to the corresponding linker registration.
/// Authoritative post-reorg registry — every name a frontend
/// (adapter-js / adapter-wamr / adapter-wasmtime) hands to
/// `grant_cap` must appear here or be rejected.
///
/// Browser and Workers-runtime caps (`browser:*`, `workers:*`) are
/// accepted as no-ops on the native wasmtime backend because they
/// have no in-process analogue. Actual dispatch happens JS-side —
/// wasmbrowsers wires wasi-polyfill's `browser/*` import bundles,
/// wasmworkers wires Workers bindings via `host:js/workers`.
/// Accepting the names here keeps a single portable control plane's
/// manifest valid across all backends (e.g. a CI cross-target check
/// parsing the same manifest under adapter-wasmtime).
fn apply_named_cap(
    _linker: &mut wasmtime::component::Linker<GuestStoreState>,
    name: &str,
) -> wasmtime::Result<()> {
    // NOTE: GuestStoreState doesn't currently implement WasiView
    // beyond what add_to_linker_async needs. Adding new caps here
    // (host:bootstrap, host:caps) is straightforward — dispatch by
    // name and call the matching add_to_linker helper from
    // wit-generated code.
    match name {
        // wasi:p2 and the host:wasmtime bootstrap surface are already
        // pre-registered on any linker built via
        // `HostComponentLinker::new`. Accepting the cap names here as
        // no-ops keeps `grant_cap` idempotent — a caller who says
        // "wasi-p2" again after HostComponentLinker::new does the
        // right thing (silently) rather than double-registering.
        "wasi-p2" | "wasi" | "wasi-p2-pure" => Ok(()),
        "component"
        | "cache"
        | "logging"
        | "compiler"
        | "profiling"
        | "debug"
        | "gc"
        | "threads"
        | "module-compile"
        | "trap-unknown-imports" => Ok(()),
        // Cloudflare-Workers-specific caps. Dispatch happens JS-side
        // (via `host:js/workers`); the wasmtime backend accepts the
        // name as a no-op so a manifest that grants `workers:kv` for
        // a Worker deployment stays valid when the same manifest is
        // parsed by the wasmtime host (e.g. a CI cross-target check).
        // The Workers runtime is the only backend that can honor it.
        "workers:kv" => Ok(()),
        // Browser Web API caps — MVP slice (console + fetch + storage).
        // No-op on native wasmtime; wasmbrowsers dispatches to
        // wasi-polyfill/browser/* getters at nested-instantiate time.
        "browser:console" | "browser:fetch" | "browser:storage" => Ok(()),
        other => Err(wasmtime::Error::msg(format!("unknown cap {other:?}"))),
    }
}

impl w::component::HostComponentInstance for HostState {
    async fn get_func(
        &mut self,
        self_: Resource<HostComponentInstance>,
        store: Resource<HostStore>,
        name: String,
    ) -> Option<Resource<HostComponentFunc>> {
        let inst = *self.table.get(&self_).ok()?;
        let s = self.stores.get_mut(&store).ok()?;
        let f = inst.get_func(s, &name)?;
        self.table.push(f).ok()
    }

    async fn get_func_in_interface(
        &mut self,
        self_: Resource<HostComponentInstance>,
        store: Resource<HostStore>,
        iface_name: String,
        func_name: String,
    ) -> Option<Resource<HostComponentFunc>> {
        let inst = *self.table.get(&self_).ok()?;
        let s = self.stores.get_mut(&store).ok()?;
        // Two-hop lookup: wasmtime::component::Instance::get_export_index
        // walks interface subinstances via a (parent-index, child-name)
        // pair. First hop: None + iface name → interface's export index.
        // Second hop: Some(iface) + func name → the func's export index.
        // Then the function itself.
        let iface_idx = inst.get_export_index(&mut *s, None, &iface_name)?;
        let func_idx = inst.get_export_index(&mut *s, Some(&iface_idx), &func_name)?;
        let f = inst.get_func(s, &func_idx)?;
        self.table.push(f).ok()
    }

    async fn drop(&mut self, rep: Resource<HostComponentInstance>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::component::HostComponentFunc for HostState {
    async fn call(
        &mut self,
        self_: Resource<HostComponentFunc>,
        store: Resource<HostStore>,
        args: Vec<ComponentVal>,
    ) -> std::result::Result<Vec<ComponentVal>, Error> {
        let f = *self.table.get(&self_).map_err(err)?;
        let s = self.stores.get_mut(&store).map_err(err)?;
        let ty = f.ty(&*s);
        let param_count = ty.params().len();
        let result_count = ty.results().len();

        if args.len() < param_count {
            return Err(err(wasmtime::Error::msg(format!(
                "component-func.call: arena has {} nodes but function expects {} args as roots",
                args.len(),
                param_count,
            ))));
        }

        // Roots are the first `param_count` entries of the arena; container
        // cases anywhere in the arena may reference other arena indices.
        let mut params: Vec<wasmtime::component::Val> = Vec::with_capacity(param_count);
        for i in 0..param_count {
            params.push(wit_to_comp_val(&args[i], &args)?);
        }

        let mut results = vec![wasmtime::component::Val::Bool(false); result_count];
        f.call_async(&mut *s, &params, &mut results)
            .await
            .map_err(err)?;

        // Build a return arena: roots at the front (positions 0..result_count),
        // then any sub-nodes container cases pushed while flattening.
        //
        // Two-pass strategy so root ordering is deterministic:
        //   1. For each result, recursively lift into `sub` (children only),
        //      remembering the root's own ComponentVal + its child indices.
        //   2. Concatenate the roots (with all sub-indices offset by
        //      result_count) followed by the sub-node arena.
        let mut sub: Vec<ComponentVal> = Vec::new();
        let mut roots: Vec<ComponentVal> = Vec::with_capacity(result_count);
        for r in &results {
            let root_idx = comp_to_wit_arena(r, &mut sub)?;
            // The pushed root is at the top of `sub`. Pop it out into `roots`.
            let popped = sub
                .pop()
                .expect("comp_to_wit_arena pushed at least one node");
            debug_assert_eq!(root_idx as usize, sub.len(), "popped index matches");
            roots.push(popped);
        }
        // The sub-arena has result_count fewer entries than we pushed; container
        // roots may have referenced them via their popped root_idx (which was
        // sub.len() at push time). Offset any indices in the roots that
        // referenced arena positions >= 0 by result_count (they now live
        // starting at result_count in the concatenated arena).
        offset_root_indices(&mut roots, result_count as u32);

        let mut out = roots;
        out.extend(sub);
        Ok(out)
    }

    async fn param_kinds(
        &mut self,
        self_: Resource<HostComponentFunc>,
        store: Resource<HostStore>,
    ) -> Vec<w::component::ValueKind> {
        let f = match self.table.get(&self_) {
            Ok(f) => *f,
            Err(_) => return Vec::new(),
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        f.ty(&*s)
            .params()
            .map(|(_, t)| wt_type_to_kind(&t))
            .collect()
    }

    async fn result_kinds(
        &mut self,
        self_: Resource<HostComponentFunc>,
        store: Resource<HostStore>,
    ) -> Vec<w::component::ValueKind> {
        let f = match self.table.get(&self_) {
            Ok(f) => *f,
            Err(_) => return Vec::new(),
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        f.ty(&*s).results().map(|t| wt_type_to_kind(&t)).collect()
    }

    async fn drop(&mut self, rep: Resource<HostComponentFunc>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }

    /// Sibling of `call` with a distinct link name. Body delegates to
    /// `call` — under this interface's `bindgen!` `async` config,
    /// `call` already runs on `wasmtime::component::Func::call_async`,
    /// so the wasmos host thread never blocks. The WIT surface exposes
    /// two entry points so an adapter can advertise async intent to
    /// the guest without changing dispatch semantics; a real
    /// guest-observable subtask path lands when wit-bindgen +
    /// wasm-tools converge on a canonical-ABI-legal async-method
    /// encoding (see `wit/component.wit` docstring on this method).
    async fn call_async(
        &mut self,
        self_: Resource<HostComponentFunc>,
        store: Resource<HostStore>,
        args: Vec<ComponentVal>,
    ) -> std::result::Result<Vec<ComponentVal>, Error> {
        self.call(self_, store, args).await
    }
}

fn wt_type_to_kind(t: &wasmtime::component::Type) -> w::component::ValueKind {
    use w::component::ValueKind as K;
    use wasmtime::component::Type;
    match t {
        Type::Bool => K::KindBool,
        Type::S8 => K::KindS8,
        Type::U8 => K::KindU8,
        Type::S16 => K::KindS16,
        Type::U16 => K::KindU16,
        Type::S32 => K::KindS32,
        Type::U32 => K::KindU32,
        Type::S64 => K::KindS64,
        Type::U64 => K::KindU64,
        Type::Float32 => K::KindF32,
        Type::Float64 => K::KindF64,
        Type::Char => K::KindChar,
        Type::String => K::KindString,
        _ => K::KindOther,
    }
}

/// Shift every arena-index inside a root's container payload by `by`.
/// Called after `comp_to_wit_arena` populates a shared sub-arena so the
/// root positions line up in the concatenated `[roots ++ sub]` output.
fn offset_root_indices(roots: &mut [ComponentVal], by: u32) {
    fn bump(x: &mut u32, by: u32) {
        *x += by;
    }
    fn bump_opt(o: &mut Option<u32>, by: u32) {
        if let Some(x) = o {
            *x += by;
        }
    }
    for r in roots {
        match r {
            ComponentVal::CvList(xs) => xs.iter_mut().for_each(|x| bump(x, by)),
            ComponentVal::CvTuple(xs) => xs.iter_mut().for_each(|x| bump(x, by)),
            ComponentVal::CvRecord(fs) => fs.iter_mut().for_each(|f| bump(&mut f.value, by)),
            ComponentVal::CvVariant(v) => bump_opt(&mut v.payload, by),
            ComponentVal::CvOption(o)
            | ComponentVal::CvResultOk(o)
            | ComponentVal::CvResultErr(o) => bump_opt(o, by),
            _ => {}
        }
    }
}

impl w::component::Host for HostState {}

// -----------------------------------------------------------------------------
// Guest-observable CM async — deferred (spec/tooling not yet convergent)
// -----------------------------------------------------------------------------
//
// Earlier revisions of this file carried
// `HostComponentFuncWithStore<T>` stub impls for `HostData` + `GuestData`
// to satisfy wasmtime bindgen's `HostWithStore` requirement when
// `call-async` was declared `async func(...)` in `wit/component.wit`.
// Those impls have been removed alongside the WIT-level `async` marker:
//
// wit-bindgen 0.41's `[async method]…` encoding for WIT `async func`
// on a resource is rejected by the current canonical-ABI validator
// (wasm-tools 1.254+) as non-kebab-case, so components carrying that
// export failed `wasm-tools validate`. The interface's own
// `bindgen!` `async` config on the runtime-host world means the
// sync-WIT `call_async` sibling still runs on
// `wasmtime::component::Func::call_async`; the wasmos host thread
// never blocks. What's genuinely deferred is *guest-observable*
// CM async (subtask / waitable-set from the adapter side), which is
// waiting on TWO independent unblocks:
//
//   1. wit-bindgen + wasm-tools convergence on a canonical-ABI-legal
//      async-method name encoding.
//   2. A wasmtime primitive that either makes `AccessorTask` /
//      `JoinHandle` value-returning, or lets a Host trait impl
//      `.await` a nested `Func::call_async(&mut store, …)` on the
//      current store's concurrent lane. Wasmtime 48 offers neither
//      (verified 2026-09-08 by reading `runtime/component/concurrent.rs`);
//      `Accessor::with` explicitly disallows persisting store borrows
//      across await points.
//
// No wasmos workload today asks for adapter-side concurrency.
// Revisit at the `edge` adapter's next major bump. See
// docs/wasip3-plan.md §7 for the roadmap.
