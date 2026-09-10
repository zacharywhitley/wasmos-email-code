//! ADR-0029 Phase 6.2.i.2 — sync export bridge from a consumer's
//! own `wasmtime::component::Instance` into value-marshalled dispatch
//! against a wasmos `SyncHostCall`-style handler shape (`Vec<Value>` in,
//! `Vec<Value>` out).
//!
//! Companion of [`crate::sync_bridge`] + [`crate::sync_bridge_resource`]
//! but in the reverse direction: those wire wasmos-native handlers
//! INTO a consumer's wasmtime linker (so guest → host imports flow
//! through wasmos types); this dispatches from a consumer's Rust code
//! OUT to guest exports (so host → guest calls flow through wasmos
//! types too).
//!
//! ## Why this exists
//!
//! Consumers migrating off wit-bindgen (ADR-0029 Phase 6.2.i / "Option
//! A") have ~68 callsites like:
//!
//! ```rust,ignore
//! bindings.duckdb_extension_guest().call_load(store.as_context_mut())?
//! ```
//!
//! Each embeds a wit-bindgen-generated typed dispatcher
//! (`DuckdbExtension`, `DuckdbExtensionCallbackDispatch`, …). Retiring
//! wit-bindgen means each callsite becomes:
//!
//! ```rust,ignore
//! let out = sync_export_bridge::call_export(
//!     store.as_context_mut(),
//!     &instance,
//!     Some("duckdb:extension/guest@5.0.0"),
//!     "load",
//!     &[],
//! )?;
//! ```
//!
//! No typed dispatcher struct; no wit-bindgen macro-generated Rust
//! code; consumers marshal args + returns via `wasmos_runtime_api::
//! Value`.
//!
//! ## Session-1 scope
//!
//! - Resource-free method signatures work end-to-end
//!   (`load: func() -> result<_, string>` — the initial migration
//!   target).
//! - Resource-carrying method signatures use the same
//!   [`crate::sync_bridge_resource`] marshallers — this bridge
//!   defers to those directly, so once a resource-aware discriminant
//!   map is threaded through (Phase 6.2.i follow-up), consumers get
//!   parity with the import path.
//! - Async engines / `call_async` deferred — sync flavor only for now
//!   (matches consumer's sync store).
//!
//! ## Public-API implications
//!
//! Same escape-hatch status as the sync bridges — this file exposes
//! wasmtime types in its public API by design. Documented in the
//! ADR-0029 §27 scan test's `V48_ADAPTER_ESCAPE_HATCH_FILES`
//! allowlist.

use std::collections::HashMap;

use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value};
use wasmtime::AsContextMut;
use wasmtime::component::{Instance, Val, types::ComponentItem};

/// Dispatch an exported function on `instance` by name, with wasmos
/// `Value` args + returns.
///
/// ## Naming
///
/// - `interface = None`: the function is exported at the ROOT of the
///   component (rare for extension-shaped guests; more common in
///   top-level command components).
/// - `interface = Some(iface_name)`: the function is exported from a
///   named interface — e.g. `Some("duckdb:extension/guest@5.0.0")` +
///   `method = "load"` for ducklink's extension `load()` export. The
///   qualified name follows the wasmtime component-model export tree:
///   the interface name is a NESTED instance export, and the method
///   is looked up inside it.
///
/// Version tags matter: `duckdb:extension/guest@5.0.0` and
/// `duckdb:extension/guest` are DIFFERENT export names to wasmtime's
/// lookup. Match verbatim what the guest declares (see Phase 6.2.h.8
/// for the same lesson on the import side).
///
/// ## Args + returns
///
/// Args are lifted through the sync bridge's resource-aware marshaller
/// (empty `HashMap` + empty name_map when no resources cross — the
/// common case for lift/lower without host-minted resources). Session
/// 1 threads empty maps; Session-N follow-ups plumb the caller's
/// resource-discriminant map through for methods that pass or return
/// `Resource<T>`.
///
/// Returns are sized from the wasmtime `Func::ty(store).results()`
/// iterator + filled by `Func::call`, then lifted back to wasmos
/// `Value`.
pub fn call_export<S: Send + 'static>(
    mut store: wasmtime::StoreContextMut<'_, S>,
    instance: &Instance,
    interface: Option<&str>,
    method: &str,
    args: &[Value],
) -> RuntimeResult<Vec<Value>> {
    // Look up the function via the interface's nested export map.
    // Two-step lookup for interfaced exports; one-step for root.
    let func = match interface {
        Some(iface_name) => {
            let (item, iface_idx) = instance
                .get_export(store.as_context_mut(), None, iface_name)
                .ok_or_else(|| {
                    RuntimeError::msg(format!(
                        "sync_export_bridge: interface {iface_name:?} not exported by the \
                         component"
                    ))
                })?;
            if !matches!(item, ComponentItem::ComponentInstance(_)) {
                return Err(RuntimeError::msg(format!(
                    "sync_export_bridge: {iface_name:?} export is not an instance"
                )));
            }
            let (item, method_idx) = instance
                .get_export(store.as_context_mut(), Some(&iface_idx), method)
                .ok_or_else(|| {
                    RuntimeError::msg(format!(
                        "sync_export_bridge: method {method:?} not exported by \
                         interface {iface_name:?}"
                    ))
                })?;
            if !matches!(item, ComponentItem::ComponentFunc(_)) {
                return Err(RuntimeError::msg(format!(
                    "sync_export_bridge: {iface_name:?}/{method:?} export is not a function"
                )));
            }
            instance
                .get_func(store.as_context_mut(), &method_idx)
                .ok_or_else(|| {
                    RuntimeError::msg(format!(
                        "sync_export_bridge: get_func for {iface_name:?}/{method:?} \
                     returned None despite export lookup succeeding — internal bug"
                    ))
                })?
        }
        None => instance
            .get_func(store.as_context_mut(), method)
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "sync_export_bridge: method {method:?} not exported by the component root"
                ))
            })?,
    };

    // Size the results slot from the func's declared results count.
    // Canonical ABI allows 0-1 for now; introspection is cheap and
    // matches future multi-return support if it lands.
    let (params_count, results_count) = {
        let func_ty = func.ty(store.as_context_mut());
        (func_ty.params().count(), func_ty.results().count())
    };

    if params_count != args.len() {
        return Err(RuntimeError::msg(format!(
            "sync_export_bridge: {method:?} expects {} args, got {}",
            params_count,
            args.len()
        )));
    }

    // Lower args: wasmos Value → wasmtime Val. Reuses the resource-
    // aware bridge's lower_value for parity with the import path; an
    // empty resource-discs map + empty name_map suffices for
    // resource-free methods. Resource-carrying methods (future
    // sessions) plumb the caller's discriminant map through this
    // function's signature.
    let empty_discs: HashMap<String, u32> = HashMap::new();
    let empty_name_map: Vec<String> = Vec::new();
    let mut wt_args: Vec<Val> = Vec::with_capacity(args.len());
    for (i, v) in args.iter().enumerate() {
        wt_args.push(
            crate::sync_bridge_resource::lower_value_for_export(
                v,
                store.as_context_mut(),
                &empty_discs,
                &empty_name_map,
            )
            .map_err(|e| {
                RuntimeError::msg(format!(
                    "sync_export_bridge: lower arg[{i}] of {method:?} failed: {e}"
                ))
            })?,
        );
    }

    // Call the function synchronously.
    let mut wt_results: Vec<Val> = vec![Val::Bool(false); results_count];
    func.call(store.as_context_mut(), &wt_args, &mut wt_results)
        .map_err(|e| {
            RuntimeError::msg(format!("sync_export_bridge: {method:?} call failed: {e}"))
        })?;

    // Lift results: wasmtime Val → wasmos Value.
    let mut out: Vec<Value> = Vec::with_capacity(wt_results.len());
    for (i, v) in wt_results.iter().enumerate() {
        out.push(
            crate::sync_bridge_resource::lift_val_for_export(v, store.as_context_mut()).map_err(
                |e| {
                    RuntimeError::msg(format!(
                        "sync_export_bridge: lift result[{i}] of {method:?} failed: {e}"
                    ))
                },
            )?,
        );
    }
    Ok(out)
}
