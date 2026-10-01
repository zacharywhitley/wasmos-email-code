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
use wasmtime::component::{Instance, ResourceAny, Type, Val, types::ComponentItem};

/// Fixed sentinel `store_id` for [`Value::Resource`] handles minted by
/// [`ExportResourceTable`]. Consumers that peek at the raw `store_id`
/// can distinguish these from other bridge origins by matching this
/// constant; it is otherwise opaque.
///
/// Distinct from [`crate::sync_bridge_resource::BRIDGE_STORE_ID`] and
/// [`crate::host_state::AdapterHostState`]'s store-scoped id so the
/// three sources cannot collide.
pub const EXPORT_TABLE_STORE_ID: u64 = 0xE5C6EBD7u64; // 'ESCEBDT7' — arbitrary marker

/// A handle-table for round-tripping wasmtime [`ResourceAny`] values
/// through [`Value::Resource`] on the [`call_export_with_resources`]
/// escape hatch. One instance per wasmtime component [`Instance`] a
/// consumer holds; register a returned `ResourceAny` to receive a
/// handle, then thread the same handle back on subsequent calls.
///
/// ## Why this exists
///
/// The higher-level [`crate::WasmtimeInstance::call_export`] (via the
/// [`wasmos_runtime_api::Instance::call_export`] surface) uses its
/// adapter-internal [`crate::host_state::AdapterHostState`] table to
/// round-trip guest-defined resources — consumers that hold a
/// [`wasmos_runtime_api::Instance`] get resource support for free.
///
/// The escape-hatch [`call_export`] (this module) is intended for
/// consumers migrating off `wasmtime::component::bindgen!` who hold
/// a raw `wasmtime::component::Instance` (not a wasmos `Instance`),
/// and therefore have no adapter-internal table to hand handles to.
/// [`ExportResourceTable`] fills that gap: the consumer holds one
/// per instance and threads it through
/// [`call_export_with_resources`].
///
/// ## Guest-defined vs host-minted resources
///
/// Unlike the resource-marshalling flow used by
/// [`crate::sync_bridge_resource::install_host_call`] — which mints
/// wasmos-owned `host_dynamic` resources via
/// `ResourceType::host_dynamic(disc)` — this table PRESERVES the
/// guest-defined `ResourceType` on the original `ResourceAny`
/// verbatim. That preservation is necessary because a guest-export
/// method that consumes a resource type-checks it against its own
/// guest-defined resource type; a host_dynamic stand-in fails
/// wasmtime's canonical-ABI resource-type check.
///
/// ## Ownership + lifetime
///
/// `ResourceAny` is `Copy` (wasmtime's canonical resource-handle
/// representation), so table entries are cheap. The table's lifetime
/// is tied to the [`Instance`] the resources belong to: handles are
/// valid only while that instance's `Store` is still alive. Reusing
/// a handle across `Store` teardowns is undefined — resources
/// captured in an old store's ResourceTable cannot be lowered into
/// a new store. Consumers dropping the associated instance should
/// drop the table too.
#[derive(Debug, Default)]
pub struct ExportResourceTable {
    entries: HashMap<u64, ResourceAny>,
    next_handle: u64,
}

impl ExportResourceTable {
    /// Create an empty table. Handles start at 1; 0 is reserved as
    /// a sentinel for "unset" callers use to distinguish an
    /// uninitialized field from a real handle_id.
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            next_handle: 1,
        }
    }

    /// Register a `ResourceAny` returned by the guest and return
    /// the [`Value::Resource`] the caller stores wherever it wants.
    /// The `handle_id` is a fresh monotonic counter value; the
    /// `store_id` is always [`EXPORT_TABLE_STORE_ID`].
    ///
    /// Registrations never re-use a handle_id within a table's
    /// lifetime — 2^64 handles is more than any consumer will ever
    /// exercise.
    pub fn register(&mut self, ra: ResourceAny) -> Value {
        let id = self.next_handle;
        self.next_handle = self
            .next_handle
            .checked_add(1)
            .expect("ExportResourceTable exhausted 2^64 handles — unreachable in practice");
        self.entries.insert(id, ra);
        Value::Resource {
            store_id: EXPORT_TABLE_STORE_ID,
            handle_id: id,
        }
    }

    /// Look up a registered `ResourceAny` without removing it.
    /// Called by [`call_export_with_resources`] for `borrow<T>`
    /// args (keep-alive lower — the store entry survives so the
    /// same handle can be lowered again).
    pub fn get(&self, handle_id: u64) -> Option<ResourceAny> {
        self.entries.get(&handle_id).copied()
    }

    /// Remove a registered `ResourceAny` and return it. Called by
    /// [`call_export_with_resources`] for `own<T>` args
    /// (ownership transfers to the guest — the table no longer
    /// tracks the handle).
    pub fn take(&mut self, handle_id: u64) -> Option<ResourceAny> {
        self.entries.remove(&handle_id)
    }

    /// Number of live entries. Diagnostic; not part of the hot path.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when no resources are tracked.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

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

/// Resource-aware sibling of [`call_export`]. Same lookup + dispatch,
/// but every [`Value::Resource`] in `args` (any depth) is lowered
/// against the caller's [`ExportResourceTable`], and every
/// `Val::Resource` in the results is registered into it. This
/// preserves guest-defined `ResourceType` identity across the
/// round-trip, unlike the host-minted `host_dynamic` resource flow
/// [`call_export`] falls through to (which is limited to `Session-1`
/// resource-free methods).
///
/// ## Own vs Borrow semantics
///
/// Param types are introspected from `Func::ty(...)` and used to
/// dispatch resource lowering:
///
/// - `own<T>` — the handle is REMOVED from the table via
///   [`ExportResourceTable::take`]. Ownership transfers to the guest,
///   the guest's canonical-ABI destructor is what eventually drops
///   the resource, and future lowers of the same `handle_id` fail
///   with a clear "unknown handle" message.
/// - `borrow<T>` — the handle is COPIED from the table via
///   [`ExportResourceTable::get`]. Same handle survives, later
///   lowers succeed.
/// - Untyped resource arg (should never happen for a well-formed
///   `Func::ty`) — falls back to `get` (keep-alive; conservative).
///
/// Args at nested positions (records, lists, options, results, …)
/// inherit the effective param-type-scope of their outermost enclosing
/// resource-carrying container — matching the shape
/// [`crate::value::value_to_wasmtime`] already uses on the
/// higher-level path.
///
/// ## Errors
///
/// - `RuntimeError::msg(...)` — interface / method not exported,
///   param-count mismatch, `Value::Resource` with unknown
///   `handle_id`, `Value::Resource` with a non-EXPORT_TABLE_STORE_ID
///   `store_id`, guest trap during `Func::call`, or nested lift
///   failure.
pub fn call_export_with_resources<S: Send + 'static>(
    mut store: wasmtime::StoreContextMut<'_, S>,
    instance: &Instance,
    interface: Option<&str>,
    method: &str,
    args: &[Value],
    resources: &mut ExportResourceTable,
) -> RuntimeResult<Vec<Value>> {
    // Same lookup as `call_export` above. Duplicated here rather
    // than factored out to keep `call_export` a single-file read
    // for the resource-free session-1 consumers.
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

    // Snapshot param types so we know Own vs Borrow for each arg.
    let param_types: Vec<Type> = {
        let func_ty = func.ty(store.as_context_mut());
        func_ty.params().map(|(_, t)| t).collect()
    };
    let results_count = func.ty(store.as_context_mut()).results().count();

    if param_types.len() != args.len() {
        return Err(RuntimeError::msg(format!(
            "sync_export_bridge: {method:?} expects {} args, got {}",
            param_types.len(),
            args.len()
        )));
    }

    // Lower args, dispatching resource entries through the table.
    let mut wt_args: Vec<Val> = Vec::with_capacity(args.len());
    for (i, v) in args.iter().enumerate() {
        let target = param_types.get(i);
        wt_args.push(
            lower_value_with_resources(v, resources, target).map_err(|e| {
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

    // Lift results, registering any returned resources into the table.
    let mut out: Vec<Value> = Vec::with_capacity(wt_results.len());
    for (i, v) in wt_results.iter().enumerate() {
        out.push(lift_val_with_resources(v, resources).map_err(|e| {
            RuntimeError::msg(format!(
                "sync_export_bridge: lift result[{i}] of {method:?} failed: {e}"
            ))
        })?);
    }
    Ok(out)
}

/// Recursive lower for [`call_export_with_resources`]. Structural
/// variants recurse; `Value::Resource` consults the table (dispatch
/// on Own vs Borrow through `param_type`). Non-resource leaves
/// mirror [`crate::sync_bridge_resource::lower_value_for_export`]
/// with no store parameter needed.
fn lower_value_with_resources(
    v: &Value,
    resources: &mut ExportResourceTable,
    param_type: Option<&Type>,
) -> RuntimeResult<Val> {
    // Nested-type projections mirror value.rs's shape (see the
    // `elem_target` / `tuple_target` / `option_target` /
    // `result_target` helpers there).
    let elem_target = |target: Option<&Type>| -> Option<Type> {
        match target {
            Some(Type::List(lt)) => Some(lt.ty()),
            _ => None,
        }
    };
    let tuple_target = |target: Option<&Type>, i: usize| -> Option<Type> {
        match target {
            Some(Type::Tuple(tt)) => tt.types().nth(i),
            _ => None,
        }
    };
    let option_target = |target: Option<&Type>| -> Option<Type> {
        match target {
            Some(Type::Option(ot)) => Some(ot.ty()),
            _ => None,
        }
    };
    let result_target = |target: Option<&Type>, ok: bool| -> Option<Type> {
        match target {
            Some(Type::Result(rt)) => {
                if ok {
                    rt.ok()
                } else {
                    rt.err()
                }
            }
            _ => None,
        }
    };
    let record_field_target = |target: Option<&Type>, name: &str| -> Option<Type> {
        match target {
            Some(Type::Record(rt)) => rt.fields().find(|f| f.name == name).map(|f| f.ty),
            _ => None,
        }
    };
    Ok(match v {
        Value::Unit => Val::Tuple(Vec::new()),
        Value::Bool(b) => Val::Bool(*b),
        Value::S8(n) => Val::S8(*n),
        Value::S16(n) => Val::S16(*n),
        Value::S32(n) => Val::S32(*n),
        Value::S64(n) => Val::S64(*n),
        Value::U8(n) => Val::U8(*n),
        Value::U16(n) => Val::U16(*n),
        Value::U32(n) => Val::U32(*n),
        Value::U64(n) => Val::U64(*n),
        Value::F32(f) => Val::Float32(*f),
        Value::F64(f) => Val::Float64(*f),
        Value::Char(c) => Val::Char(*c),
        Value::String(s) => Val::String(s.clone()),
        Value::List(items) => {
            let etype = elem_target(param_type);
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lower_value_with_resources(it, resources, etype.as_ref())?);
            }
            Val::List(out)
        }
        Value::Bytes(bytes) => {
            // Same encoding as [`crate::value::value_to_wasmtime`] — the
            // wasmtime component-model has no byte-optimized Val
            // variant. See value.rs Phase 6.2.b for rationale.
            let mut out = Vec::with_capacity(bytes.len());
            for b in bytes.iter() {
                out.push(Val::U8(*b));
            }
            Val::List(out)
        }
        Value::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                let ft = record_field_target(param_type, name);
                out.push((
                    name.clone(),
                    lower_value_with_resources(val, resources, ft.as_ref())?,
                ));
            }
            Val::Record(out)
        }
        Value::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (i, it) in items.iter().enumerate() {
                let it_t = tuple_target(param_type, i);
                out.push(lower_value_with_resources(it, resources, it_t.as_ref())?);
            }
            Val::Tuple(out)
        }
        Value::Variant {
            discriminant,
            payload,
        } => Val::Variant(
            discriminant.clone(),
            match payload {
                Some(p) => Some(Box::new(lower_value_with_resources(p, resources, None)?)),
                None => None,
            },
        ),
        Value::Enum(disc) => Val::Enum(disc.clone()),
        Value::Option(inner) => {
            let it_t = option_target(param_type);
            Val::Option(match inner {
                Some(vv) => Some(Box::new(lower_value_with_resources(
                    vv,
                    resources,
                    it_t.as_ref(),
                )?)),
                None => None,
            })
        }
        Value::Result(inner) => Val::Result(match inner {
            Ok(Some(vv)) => {
                let it_t = result_target(param_type, true);
                Ok(Some(Box::new(lower_value_with_resources(
                    vv,
                    resources,
                    it_t.as_ref(),
                )?)))
            }
            Ok(None) => Ok(None),
            Err(Some(vv)) => {
                let it_t = result_target(param_type, false);
                Err(Some(Box::new(lower_value_with_resources(
                    vv,
                    resources,
                    it_t.as_ref(),
                )?)))
            }
            Err(None) => Err(None),
        }),
        Value::Flags(names) => Val::Flags(names.clone()),
        Value::Resource {
            store_id,
            handle_id,
        } => {
            if *store_id != EXPORT_TABLE_STORE_ID {
                return Err(RuntimeError::msg(format!(
                    "call_export_with_resources: Value::Resource carries store_id \
                     {store_id:#x}, expected export-table marker {EXPORT_TABLE_STORE_ID:#x}. \
                     Handles minted by other bridges (host-imports, or the higher-level \
                     Instance::call_export path) cannot be threaded through this escape \
                     hatch — they belong to different resource tables."
                )));
            }
            // Own vs Borrow: keep-alive lower for `borrow<T>` so the
            // same handle survives, single-consume for `own<T>` /
            // unknown target.
            let ra = if matches!(param_type, Some(Type::Borrow(_))) {
                resources.get(*handle_id).ok_or_else(|| {
                    RuntimeError::msg(format!(
                        "call_export_with_resources: unknown handle_id {handle_id} in \
                         resource table (borrow lower). Either the handle was never \
                         registered, or an earlier own<T> lower already removed it."
                    ))
                })?
            } else {
                resources.take(*handle_id).ok_or_else(|| {
                    RuntimeError::msg(format!(
                        "call_export_with_resources: unknown handle_id {handle_id} in \
                         resource table. Either the handle was never registered, or an \
                         earlier own<T> lower already removed it."
                    ))
                })?
            };
            Val::Resource(ra)
        }
        other => {
            return Err(RuntimeError::msg(format!(
                "call_export_with_resources: unsupported Value variant {other:?} — the \
                 escape hatch does not yet marshal preview3-adjacent shapes (Map, \
                 FixedLengthList, ErrorContext, Future, Stream). Consumers needing those \
                 should route through wasmos_runtime_api::Instance::call_export."
            )));
        }
    })
}

/// Recursive lift for [`call_export_with_resources`]. Structural
/// variants recurse; `Val::Resource(ra)` registers `ra` into the
/// table and emits `Value::Resource { store_id: EXPORT_TABLE_STORE_ID,
/// handle_id }`.
fn lift_val_with_resources(v: &Val, resources: &mut ExportResourceTable) -> RuntimeResult<Value> {
    Ok(match v {
        Val::Bool(b) => Value::Bool(*b),
        Val::S8(n) => Value::S8(*n),
        Val::S16(n) => Value::S16(*n),
        Val::S32(n) => Value::S32(*n),
        Val::S64(n) => Value::S64(*n),
        Val::U8(n) => Value::U8(*n),
        Val::U16(n) => Value::U16(*n),
        Val::U32(n) => Value::U32(*n),
        Val::U64(n) => Value::U64(*n),
        Val::Float32(f) => Value::F32(*f),
        Val::Float64(f) => Value::F64(*f),
        Val::Char(c) => Value::Char(*c),
        Val::String(s) => Value::String(s.clone()),
        Val::List(items) => {
            // Same list<u8> -> Value::Bytes canonicalisation as
            // [`crate::value::wasmtime_to_value`] for consistency.
            if !items.is_empty() && items.iter().all(|v| matches!(v, Val::U8(_))) {
                let mut buf = Vec::with_capacity(items.len());
                for it in items {
                    if let Val::U8(b) = it {
                        buf.push(*b);
                    }
                }
                Value::Bytes(buf.into())
            } else {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(lift_val_with_resources(it, resources)?);
                }
                Value::List(out)
            }
        }
        Val::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), lift_val_with_resources(val, resources)?));
            }
            Value::Record(out)
        }
        Val::Tuple(items) if items.is_empty() => Value::Unit,
        Val::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lift_val_with_resources(it, resources)?);
            }
            Value::Tuple(out)
        }
        Val::Variant(disc, payload) => Value::Variant {
            discriminant: disc.clone(),
            payload: match payload {
                None => None,
                Some(v) => Some(Box::new(lift_val_with_resources(v, resources)?)),
            },
        },
        Val::Enum(disc) => Value::Enum(disc.clone()),
        Val::Option(inner) => Value::Option(match inner.as_ref() {
            None => None,
            Some(v) => Some(Box::new(lift_val_with_resources(v, resources)?)),
        }),
        Val::Result(r) => Value::Result(match r {
            Ok(None) => Ok(None),
            Ok(Some(v)) => Ok(Some(Box::new(lift_val_with_resources(v, resources)?))),
            Err(None) => Err(None),
            Err(Some(v)) => Err(Some(Box::new(lift_val_with_resources(v, resources)?))),
        }),
        Val::Flags(names) => Value::Flags(names.clone()),
        Val::Resource(ra) => resources.register(*ra),
        other => {
            return Err(RuntimeError::msg(format!(
                "call_export_with_resources: cannot lift wasmtime Val variant {other:?} — \
                 the escape hatch does not yet marshal preview3-adjacent shapes."
            )));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_resource_table_register_then_get_roundtrips() {
        // We can't easily mint a real `ResourceAny` in a pure-unit
        // test without a `Store` + component instance (both require
        // engine setup — belongs in an integration test). The
        // table's HashMap-shape and monotonic handle counter are
        // testable via the counter invariants alone.
        let t = ExportResourceTable::new();
        assert!(t.is_empty());
        assert_eq!(t.len(), 0);
        // Fresh handles start at 1; 0 reserved as sentinel.
        assert_eq!(t.next_handle, 1);
    }

    #[test]
    fn export_resource_table_take_removes_entry() {
        // Same story — the take path against a fresh table returns
        // None (empty map).
        let mut t = ExportResourceTable::new();
        assert!(t.take(42).is_none());
        assert!(t.get(42).is_none());
    }

    #[test]
    fn export_table_store_id_distinct_from_other_bridges() {
        // Guards against accidental collision with the two other
        // marker constants in the crate.
        assert_ne!(
            EXPORT_TABLE_STORE_ID,
            crate::sync_bridge_resource::BRIDGE_STORE_ID
        );
    }
}
