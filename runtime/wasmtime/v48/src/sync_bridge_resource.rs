//! ADR-0029 Phase 6.2.h.4 — resource-aware sync bridge from
//! `SyncHostCall` handlers into a consumer's own
//! `wasmtime::component::Linker<S>` on a sync engine.
//!
//! Sibling of [`crate::sync_bridge::install_stateless_host_call`]: same
//! consumer-migration purpose, but supports interfaces that carry
//! `Resource<T>` in method signatures.
//!
//! ## Design pivot from the wasmos internal adapter
//!
//! The adapter's own [`crate::host_imports::wire_host_imports`] uses a
//! per-store [`crate::host_state::AdapterHostState::resources`] map to
//! round-trip `ResourceAny` instances between wasmtime and wasmos —
//! `new_host_resource` calls `try_into_resource_any(store)` and stashes
//! the returned handle; `resource_rep` looks it back up.
//!
//! This bridge takes a simpler route: since the wasmos `SyncHostCall`
//! surface treats `Resource<T>` as a bare u32 rep (via
//! [`wasmos_runtime_api::Resource::handle`] and
//! [`wasmos_runtime_api::Resource::from_raw`]), we don't need
//! per-store identity preservation of `ResourceAny` instances. Instead:
//!
//! - **Lower** (host → guest): `Value::Resource { handle_id }` encodes
//!   the rep directly in `handle_id as u32`. The bridge constructs a
//!   fresh `ResourceDynamic::new_own(rep, ty_disc)` and
//!   `try_into_resource_any(store)` per lower — the ownership handoff
//!   goes cleanly through wasmtime's canonical ABI and the guest sees
//!   a normal `Resource<T>`.
//!
//! - **Lift** (guest → host): `Val::Resource(ra)` becomes
//!   `ra.try_into_resource_dynamic(store)?.rep()`, encoded back as
//!   `Value::Resource { handle_id: rep as u64 }`.
//!
//! - **Type discriminant**: each `(iface, resource)` pair gets a unique
//!   32-bit discriminant from a per-invocation counter, registered with
//!   `linker_iface.resource(name, ResourceType::host_dynamic(N), dtor)`
//!   at wire time and baked into the method closures via a shared
//!   `Arc<HashMap<String, u32>>`. The discriminant only needs identity
//!   within one Linker's registrations — a per-invocation counter is
//!   sufficient.
//!
//! - **Destructor**: registered against the resource type dispatches to
//!   [`wasmos_runtime_api::SyncHostCall::on_resource_drop`] — the Phase
//!   6.2.f hook. Consumer's `#[method("[resource-drop]xxx")]` handler
//!   fires on scope-exit via the same routing the async wire_host_
//!   imports uses.
//!
//! ## What this doesn't do (yet)
//!
//! - Nested resources inside records / variants: the marshallers walk
//!   containers recursively, so a `record { r: resource<t> }` return
//!   works. `list<resource<t>>` works.
//!   `option<record { r: resource<t> }>` works. Anything the underlying
//!   `Value` tree can carry, the marshaler carries.
//! - `Stream<T>` / `Future<T>` / `ErrorContext`: still error cleanly at
//!   lift/lower time. Consumers wanting those wait for the async-runtime
//!   bridge.
//!
//! ## Public-API implications
//!
//! Same escape-hatch status as `sync_bridge.rs` — this file exposes
//! wasmtime types in its public API by design. Documented in the
//! ADR-0029 §27 scan test's `V48_ADAPTER_ESCAPE_HATCH_FILES` allowlist.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use wasmos_runtime_api::{
    HostCallContext, HostCallCtxImpl, RuntimeError, RuntimeResult, SyncHostCall, Value,
};
use wasmtime::AsContextMut;
use wasmtime::component::{
    Component, Linker, ResourceAny, ResourceDynamic, ResourceType, Val, types::ComponentItem,
};

use crate::error::instantiation;

/// Fixed sentinel store_id for `Value::Resource` handles that live
/// inside this bridge's dispatch. The stateless-no-resource sibling
/// uses a different fake ctx that errors on resources; this bridge
/// hands out real values whose `handle_id` IS the rep.
pub(crate) const BRIDGE_STORE_ID: u64 = 0xB61D6E00u64; // 'BRIDGE00' — arbitrary marker

/// Per-invocation counter for host-dynamic resource discriminants. The
/// discriminant only needs identity within one Linker's registration
/// set, so a monotonic counter is sufficient. Never wraps in practice
/// (2^32 registrations per process, a bridge invocation registers a
/// handful of resources).
static NEXT_RESOURCE_DISCRIMINANT: AtomicU32 = AtomicU32::new(0);

/// Wire a wasmos [`SyncHostCall`] handler into a consumer's own
/// `wasmtime::component::Linker<S>`, supporting `Resource<T>` args and
/// returns. This is the resource-aware sibling of
/// [`crate::sync_bridge::install_stateless_host_call`].
///
/// ## Behaviour
///
/// - Iface not imported by `component`: **no-op**.
/// - Each resource declared on the interface: registered via
///   `linker_iface.resource(name, ResourceType::host_dynamic(N),
///   destructor)` where the destructor calls
///   `handler.on_resource_drop(ctx, name, rep)`.
/// - Each method: registered via `linker_iface.func_new(...)` with a
///   closure that lifts args (Val → Value, threading store for
///   ResourceAny recovery), dispatches through `handler.call(...)`,
///   and lowers the return (Value → Val, threading store for
///   ResourceAny construction).
///
/// ## Cross-interface resource identity
///
/// Each `(iface, resource)` pair gets its OWN discriminant, so a
/// component that imports two interfaces both declaring a `resource
/// foo` gets distinct types — a `Resource<Foo>` from interface A can't
/// be passed where interface B expects one. Matches
/// `wire_host_imports` behaviour.
pub fn install_host_call<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    iface_name: &str,
    handler: Arc<dyn SyncHostCall>,
) -> RuntimeResult<InstalledResources> {
    install_host_call_multi(engine, linker, component, &[iface_name], handler)
}

/// Install one `handler` onto multiple interface aliases at once,
/// with **shared resource-type identity** across all of them.
///
/// Use when a WIT world exposes the same resource through multiple
/// interface re-export paths (a compat shim; a cycle-break shim
/// interface that redeclares a resource to avoid a package cycle in
/// wit-parser; two interfaces that legitimately name the same
/// resource). Guest components may import methods from any of the
/// listed interfaces; all must resolve to resources of the same
/// wasmtime [`ResourceType`], otherwise wasmtime rejects the handle
/// at dispatch time.
///
/// Semantics:
///
/// - Discriminants are allocated per **resource name**, not per
///   interface: every alias that declares a resource of the same
///   name gets the same discriminant.
/// - Any alias `component` does not import is a **no-op** for that
///   alias (the shape of the alias list is not required to match the
///   guest's imports 1:1).
/// - The returned [`InstalledResources`] covers every resource name
///   registered across the alias set — callers use it to mint
///   `ResourceAny` values that guests may pass through methods
///   imported from any of the interfaces.
/// - Method closures on every alias dispatch through the same
///   `handler`.
///
/// The single-interface [`install_host_call`] is a thin wrapper over
/// this: `install_host_call_multi(&[iface], handler)`.
///
/// # Errors
///
/// * Aliases declare the same resource name with incompatible shapes
///   — currently this is not diagnosed structurally, but shows up as
///   a wasmtime linker error when the second registration disagrees.
/// * Any wasmtime linker registration fails.
pub fn install_host_call_multi<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    iface_names: &[&str],
    handler: Arc<dyn SyncHostCall>,
) -> RuntimeResult<InstalledResources> {
    // Cross-alias shared disc allocator: resource `name` → disc. The
    // first alias to declare a given resource name mints the disc;
    // subsequent aliases reuse it, giving all aliases the same
    // wasmtime type identity for that resource.
    let mut shared_discs: HashMap<String, u32> = HashMap::new();
    for iface_name in iface_names {
        install_host_call_impl(
            engine,
            linker,
            component,
            iface_name,
            Arc::clone(&handler),
            &mut shared_discs,
        )?;
    }
    Ok(InstalledResources {
        resource_discs: shared_discs,
    })
}

fn install_host_call_impl<S: Send + 'static>(
    engine: &wasmtime::Engine,
    linker: &mut Linker<S>,
    component: &Component,
    iface_name: &str,
    handler: Arc<dyn SyncHostCall>,
    shared_discs: &mut HashMap<String, u32>,
) -> RuntimeResult<()> {
    let iface = match find_imported_interface(engine, component, iface_name) {
        Some(inst) => inst,
        None => return Ok(()),
    };

    let mut linker_iface = linker.instance(iface_name).map_err(instantiation)?;

    // First pass: register resource types + capture their discriminants
    // so the second pass (methods) can lower `Value::Resource` back to
    // `Val::Resource` via the correct wasmtime discriminant. The
    // name-based resolution (Phase 6.2.h.7) uses the ctx's name_map
    // populated at mint time — no need to introspect the guest's
    // ResourceType identity.
    let mut resource_discs: HashMap<String, u32> = HashMap::new();
    for (item_name, item) in iface.exports(engine) {
        if !matches!(item.ty, ComponentItem::Resource(_)) {
            continue;
        }
        let disc = *shared_discs
            .entry(item_name.to_string())
            .or_insert_with(|| NEXT_RESOURCE_DISCRIMINANT.fetch_add(1, Ordering::Relaxed));
        let ty = ResourceType::host_dynamic(disc);

        let dtor_handler = Arc::clone(&handler);
        let dtor_resource_name = item_name.to_string();
        linker_iface
            .resource(item_name, ty, move |mut store, rep: u32| {
                // Phase 6.2.h.5 — populate consumer_state so a bridged
                // wasmos-native drop handler (e.g. ducklink's
                // BridgedFileLockHost::lock_handle_drop) can pull
                // `&mut ExtensionStoreState` from ctx to release the
                // handle's side-table entry against the actual store
                // state.
                let mut stub =
                    BridgeCtx::new(Some(store.data_mut() as &mut (dyn std::any::Any + Send)));
                let mut ctx = HostCallContext::new(&mut stub);
                dtor_handler
                    .on_resource_drop(&mut ctx, &dtor_resource_name, rep)
                    .map_err(|e| {
                        wasmtime::Error::msg(format!(
                            "host drop handler for `{dtor_resource_name}` failed: {e}"
                        ))
                    })
            })
            .map_err(instantiation)?;
        resource_discs.insert(item_name.to_string(), disc);
    }
    // Freeze the per-alias discs map for the method closures.
    // Cross-alias sharing is handled by the caller (see
    // `install_host_call_multi`), which weaves `shared_discs` across
    // successive `install_host_call_impl` invocations.
    let resource_discs = Arc::new(resource_discs);

    // Second pass: register methods.
    for (method, method_extern) in iface.exports(engine) {
        if matches!(method_extern.ty, ComponentItem::Resource(_)) {
            continue;
        }
        if !matches!(method_extern.ty, ComponentItem::ComponentFunc(_)) {
            continue;
        }

        let handler = Arc::clone(&handler);
        let method_name = method.to_string();
        let iface_name_owned = iface_name.to_string();
        let discs = Arc::clone(&resource_discs);

        linker_iface
            .func_new(
                &method_name.clone(),
                move |mut store, _ty, wt_args: &[Val], wt_results: &mut [Val]| {
                    let args: Vec<Value> = wt_args
                        .iter()
                        .map(|v| lift_val(v, store.as_context_mut()))
                        .collect::<Result<_, _>>()
                        .map_err(|e| {
                            wasmtime::Error::msg(format!(
                                "host arg marshalling failed for {}.{}: {e}",
                                iface_name_owned, method_name
                            ))
                        })?;

                    // Phase 6.2.h.5 + h.7 — populate consumer_state
                    // with a pointer to the store's data (h.5), and
                    // stash a fresh name-map (h.7) that the ctx
                    // populates on each `new_host_resource` mint. The
                    // lower pass consults the name-map to resolve
                    // `Value::Resource { handle_id }` back to its
                    // resource-name and thence to the correct
                    // wasmtime discriminant — supports interfaces
                    // that mint multiple distinct resource types
                    // (Runtime's 5 XxxCallback constructors + the
                    // 5-arm capability variant).
                    //
                    // Handler runs inside a block scope so its
                    // borrow of `store.data_mut()` (via consumer_state)
                    // drops before the lower pass reclaims the store
                    // for `as_context_mut()`.
                    let mut stub =
                        BridgeCtx::new(Some(store.data_mut() as &mut (dyn std::any::Any + Send)));
                    let out = {
                        let mut ctx = HostCallContext::new(&mut stub);
                        handler.call(&mut ctx, &method_name, args).map_err(|e| {
                            wasmtime::Error::msg(format!(
                                "host handler for {}.{} failed: {e}",
                                iface_name_owned, method_name
                            ))
                        })?
                    };
                    // Move the name-map out of the ctx before dropping
                    // consumer_state's borrow of the store; the lower
                    // pass consults it below.
                    let name_map = std::mem::take(&mut stub.name_map);
                    drop(stub);

                    if out.len() != wt_results.len() {
                        return Err(wasmtime::Error::msg(format!(
                            "host handler for {}.{} returned {} values, component \
                             expects {}",
                            iface_name_owned,
                            method_name,
                            out.len(),
                            wt_results.len()
                        )));
                    }
                    for (i, v) in out.into_iter().enumerate() {
                        wt_results[i] = lower_value(&v, store.as_context_mut(), &discs, &name_map)
                            .map_err(|e| {
                                wasmtime::Error::msg(format!(
                                    "host return marshalling failed for {}.{}: {e}",
                                    iface_name_owned, method_name
                                ))
                            })?;
                    }
                    Ok(())
                },
            )
            .map_err(instantiation)?;
    }

    Ok(())
}

/// Handles the caller receives back from [`install_host_call`] so it
/// can mint host-owned `Resource<T>` instances whose type identity
/// matches the bridge's registrations.
///
/// ## Why this exists
///
/// The bridge internally allocates a `ResourceType::host_dynamic(disc)`
/// for each resource declared on the interface (see
/// [`sync_bridge_resource`](self)'s module comment on the design pivot).
/// Guests received from `Val::Resource` lifts and guests sent through
/// `Value::Resource` lowers are covered by the closures the bridge
/// registers. Any host-owned resource the *caller* wants to hand the
/// guest as a starting seed — for example a per-invocation ctx — must
/// carry the same discriminant, otherwise wasmtime rejects the
/// `Val::Resource(ResourceAny)` at call time with a type mismatch.
///
/// [`mint_resource_any`](Self::mint_resource_any) closes that gap:
/// given a `(resource_name, rep)` pair, it constructs a
/// `ResourceDynamic::new_own(rep, disc)` with the discriminant the
/// bridge registered and converts it into a `ResourceAny` on `store`.
/// Callers pass that `ResourceAny` verbatim into `Func::call` args.
///
/// The map exposed here is bridge-local: it names only the resources
/// this bridge invocation registered. Discriminants for other bridges
/// (or the guest's own state) are not in scope, matching the
/// per-invocation isolation the bridge already provides.
#[derive(Clone)]
pub struct InstalledResources {
    resource_discs: HashMap<String, u32>,
}

impl InstalledResources {
    /// Mint an owned `ResourceAny` whose type identity matches the
    /// bridge's registration for `resource_name`, wrapping the caller-
    /// provided `rep`. Returns:
    ///
    /// * `None` — the interface did not declare a resource by that name
    ///   (or the interface was not imported by the component). The
    ///   caller should treat this as "guest never actually asks for the
    ///   resource, nothing to hand it".
    /// * `Some(Ok(any))` — the resource was minted. Pass it into
    ///   `Func::call` args wrapped in
    ///   [`wasmtime::component::Val::Resource`].
    /// * `Some(Err(_))` — the underlying wasmtime conversion failed.
    ///
    /// # Errors
    ///
    /// Propagates the [`wasmtime::Error`] from
    /// [`ResourceDynamic::try_into_resource_any`].
    pub fn mint_resource_any(
        &self,
        resource_name: &str,
        rep: u32,
        mut store: impl AsContextMut,
    ) -> Option<Result<ResourceAny, wasmtime::Error>> {
        let disc = self.resource_discs.get(resource_name).copied()?;
        let rd = ResourceDynamic::new_own(rep, disc);
        Some(rd.try_into_resource_any(store.as_context_mut()))
    }

    /// True if the interface declared no resources (or was not imported
    /// by the component). Useful for callers that need to distinguish
    /// "nothing to install" from "installed but empty".
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.resource_discs.is_empty()
    }
}

/// Find `iface_name` among `component`'s imports.
fn find_imported_interface(
    engine: &wasmtime::Engine,
    component: &Component,
    iface_name: &str,
) -> Option<wasmtime::component::types::ComponentInstance> {
    for (name, extern_item) in component.component_type().imports(engine) {
        if name != iface_name {
            continue;
        }
        if let ComponentItem::ComponentInstance(inst) = extern_item.ty {
            return Some(inst);
        }
        return None;
    }
    None
}

/// Ctx for the resource-aware bridge.
///
/// - `new_host_resource` mints a fresh handle_id from a monotonic
///   counter, records `(handle_id → resource_name)` in `name_map`,
///   and encodes both the rep AND the handle_id in the returned
///   `Value::Resource`. The lower pass consults `name_map` to
///   recover the resource_name and thence the correct wasmtime
///   discriminant — supports interfaces that mint multiple distinct
///   resource types.
/// - `resource_rep` extracts the rep from a bridge-shaped
///   `Value::Resource`; the handle_id + name-map path lets the
///   lower distinguish which resource type it is.
/// - `BRIDGE_STORE_ID` marker distinguishes bridge-minted resource
///   values from anything else that might land in the same
///   dispatch (shouldn't happen — the whole bridge is closed —
///   but explicit is better than mystery bit patterns).
///
/// ## Encoding
///
/// `handle_id: u64` — the high 32 bits are a per-dispatch monotonic
/// counter (index into the ctx's `name_map` for looking up the
/// resource name at lower time); the low 32 bits are the rep the
/// handler passed. This lets `resource_rep` extract the rep with a
/// simple `handle_id as u32` (matching the Phase 6.2.h.4 shape)
/// while `lower_value` consults `name_map` via
/// `(handle_id >> 32) as usize`.
///
/// ## Phase 6.2.h.5 — consumer-state carry
///
/// Optionally carries a `&mut dyn Any` pointing at the consumer's own
/// store data (typically `&mut S` where `S = Store<S>::data`). The
/// resource-aware bridge populates this slot per-call so bridged
/// wasmos-native handlers can pull `ctx.consumer_state::<S>()` and
/// operate on the store's actual state instead of holding their own
/// `Arc<Mutex<...>>` clone.
struct BridgeCtx<'store> {
    /// `None` when the bridge doesn't have consumer state to expose
    /// (or the handler doesn't need it). `Some(&mut S as &mut dyn Any)`
    /// when populated by the per-call closure.
    consumer_state: Option<&'store mut (dyn std::any::Any + Send)>,
    /// Per-dispatch (handle_id-index → resource_name) mapping,
    /// populated by `new_host_resource`. `mem::take`-n out of the
    /// ctx after `handler.call` returns; the lower pass consults it
    /// to resolve `Value::Resource` back to its resource-name +
    /// discriminant.
    name_map: Vec<String>,
}

impl<'store> BridgeCtx<'store> {
    fn new(consumer_state: Option<&'store mut (dyn std::any::Any + Send)>) -> Self {
        Self {
            consumer_state,
            name_map: Vec::new(),
        }
    }
}

impl<'store> HostCallCtxImpl for BridgeCtx<'store> {
    fn new_host_resource(
        &mut self,
        _interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        // Assign a fresh name-index (also the mint counter). The
        // encoding packs (name_index << 32) | rep into handle_id so
        // resource_rep still returns `handle_id as u32 == rep`
        // (backward-compatible with the Phase 6.2.h.4 encoding) and
        // lower_value can recover the resource name via
        // `name_map[(handle_id >> 32) as usize]`.
        let name_index = self.name_map.len() as u64;
        self.name_map.push(resource_name.to_string());
        let handle_id = (name_index << 32) | (rep as u64);
        Ok(Value::Resource {
            store_id: BRIDGE_STORE_ID,
            handle_id,
        })
    }

    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        let Value::Resource {
            store_id,
            handle_id,
        } = value
        else {
            return Err(RuntimeError::msg(format!(
                "bridge resource_rep: expected Value::Resource, got {value:?}"
            )));
        };
        if *store_id != BRIDGE_STORE_ID {
            return Err(RuntimeError::msg(format!(
                "bridge resource_rep: cross-store Value::Resource (store_id={store_id:#x} \
                 vs bridge marker {BRIDGE_STORE_ID:#x}). The wasmos-native handler is \
                 receiving a Value::Resource from a different bridge or the wasmos \
                 adapter's own path — this is a wiring bug."
            )));
        }
        // Low 32 bits carry the rep; high 32 bits carry the name-index
        // (may be zero on lift-path values that came from the guest
        // without a name — that's fine, resource_rep doesn't need the
        // name).
        Ok(*handle_id as u32)
    }

    fn consumer_state(&mut self) -> Option<&mut (dyn std::any::Any + Send)> {
        // reborrow so the returned `&mut dyn Any` has the call site's
        // lifetime, not the ctx's owner lifetime — Rust needs this to
        // let the caller keep using `&mut self` after downcasting.
        self.consumer_state.as_deref_mut()
    }
}

// ─── Lift: wasmtime Val → wasmos Value (resources supported) ──────

/// Phase 6.2.i.2 — pub(crate) re-export for the sync export bridge.
/// Same body as the private `lift_val`; the export path lifts guest
/// return values through the same resource-aware marshaller the
/// import path uses.
pub(crate) fn lift_val_for_export<S: Send + 'static>(
    v: &Val,
    store: wasmtime::StoreContextMut<'_, S>,
) -> RuntimeResult<Value> {
    lift_val(v, store)
}

/// Phase 6.2.i.2 — pub(crate) re-export for the sync export bridge.
/// Same body as the private `lower_value`; the export path lowers
/// consumer-supplied args through the same resource-aware marshaller.
pub(crate) fn lower_value_for_export<S: Send + 'static>(
    v: &Value,
    store: wasmtime::StoreContextMut<'_, S>,
    resource_discs: &HashMap<String, u32>,
    name_map: &[String],
) -> RuntimeResult<Val> {
    lower_value(v, store, resource_discs, name_map)
}

fn lift_val<S: Send + 'static>(
    v: &Val,
    mut store: wasmtime::StoreContextMut<'_, S>,
) -> RuntimeResult<Value> {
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
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lift_val(it, store.as_context_mut())?);
            }
            Value::List(out)
        }
        Val::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), lift_val(val, store.as_context_mut())?));
            }
            Value::Record(out)
        }
        Val::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lift_val(it, store.as_context_mut())?);
            }
            Value::Tuple(out)
        }
        Val::Variant(disc, payload) => Value::Variant {
            discriminant: disc.clone(),
            payload: match payload.as_ref() {
                Some(p) => Some(Box::new(lift_val(p, store.as_context_mut())?)),
                None => None,
            },
        },
        Val::Enum(disc) => Value::Enum(disc.clone()),
        Val::Option(inner) => Value::Option(match inner.as_ref() {
            Some(v) => Some(Box::new(lift_val(v, store.as_context_mut())?)),
            None => None,
        }),
        Val::Result(inner) => Value::Result(match inner {
            Ok(Some(v)) => Ok(Some(Box::new(lift_val(v, store.as_context_mut())?))),
            Ok(None) => Ok(None),
            Err(Some(v)) => Err(Some(Box::new(lift_val(v, store.as_context_mut())?))),
            Err(None) => Err(None),
        }),
        Val::Flags(names) => Value::Flags(names.clone()),
        Val::Resource(ra) => {
            // Extract the rep by canonicalising to a ResourceDynamic
            // in the store's frame. `try_into_resource_dynamic` returns
            // the type + rep the guest last handed us.
            let rd = ra
                .try_into_resource_dynamic(store.as_context_mut())
                .map_err(|e| {
                    RuntimeError::msg(format!(
                        "bridge lift: try_into_resource_dynamic failed: {e}"
                    ))
                })?;
            Value::Resource {
                store_id: BRIDGE_STORE_ID,
                handle_id: rd.rep() as u64,
            }
        }
        other => {
            return Err(RuntimeError::msg(format!(
                "resource-aware bridge cannot lift wasmtime Val variant {other:?}"
            )));
        }
    })
}

// ─── Lower: wasmos Value → wasmtime Val (resources supported) ─────

fn lower_value<S: Send + 'static>(
    v: &Value,
    mut store: wasmtime::StoreContextMut<'_, S>,
    resource_discs: &HashMap<String, u32>,
    name_map: &[String],
) -> RuntimeResult<Val> {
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
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lower_value(
                    it,
                    store.as_context_mut(),
                    resource_discs,
                    name_map,
                )?);
            }
            Val::List(out)
        }
        Value::Bytes(bytes) => {
            let mut out = Vec::with_capacity(bytes.len());
            for b in bytes.iter() {
                out.push(Val::U8(*b));
            }
            Val::List(out)
        }
        Value::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((
                    name.clone(),
                    lower_value(val, store.as_context_mut(), resource_discs, name_map)?,
                ));
            }
            Val::Record(out)
        }
        Value::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(lower_value(
                    it,
                    store.as_context_mut(),
                    resource_discs,
                    name_map,
                )?);
            }
            Val::Tuple(out)
        }
        Value::Variant {
            discriminant,
            payload,
        } => Val::Variant(
            discriminant.clone(),
            match payload {
                Some(p) => Some(Box::new(lower_value(
                    p,
                    store.as_context_mut(),
                    resource_discs,
                    name_map,
                )?)),
                None => None,
            },
        ),
        Value::Enum(disc) => Val::Enum(disc.clone()),
        Value::Option(inner) => Val::Option(match inner {
            Some(v) => Some(Box::new(lower_value(
                v,
                store.as_context_mut(),
                resource_discs,
                name_map,
            )?)),
            None => None,
        }),
        Value::Result(inner) => Val::Result(match inner {
            Ok(Some(v)) => Ok(Some(Box::new(lower_value(
                v,
                store.as_context_mut(),
                resource_discs,
                name_map,
            )?))),
            Ok(None) => Ok(None),
            Err(Some(v)) => Err(Some(Box::new(lower_value(
                v,
                store.as_context_mut(),
                resource_discs,
                name_map,
            )?))),
            Err(None) => Err(None),
        }),
        Value::Flags(names) => Val::Flags(names.clone()),
        Value::Resource {
            store_id,
            handle_id,
        } => {
            if *store_id != BRIDGE_STORE_ID {
                return Err(RuntimeError::msg(format!(
                    "bridge lower: Value::Resource carries store_id {store_id:#x}, expected \
                     bridge marker {BRIDGE_STORE_ID:#x}. The handler is returning a resource \
                     from a different bridge or from the wasmos adapter — the bridge doesn't \
                     canonicalise across bridges."
                )));
            }
            // Phase 6.2.h.7 — multi-resource classification. handle_id
            // packs (name_index << 32) | rep. Extract both, resolve
            // name via the ctx's name_map, then discriminant via the
            // interface's resource_discs. Supports interfaces with
            // multiple resource types (Runtime: 10 resources).
            let name_index = (*handle_id >> 32) as usize;
            let rep = *handle_id as u32;
            let resource_name = name_map.get(name_index).ok_or_else(|| {
                RuntimeError::msg(format!(
                    "bridge lower: Value::Resource handle_id encodes name_index \
                     {name_index} but the ctx's name_map has only {} entries. This \
                     typically means the handler is returning a Value::Resource it \
                     didn't mint via ctx.new_typed_resource / ctx.new_host_resource \
                     — the bridge tracks resource-type identity through those mint \
                     calls only.",
                    name_map.len(),
                ))
            })?;
            let disc = resource_discs.get(resource_name).copied().ok_or_else(|| {
                RuntimeError::msg(format!(
                    "bridge lower: no discriminant registered for resource \
                     {resource_name:?}. Registered: {:?}",
                    resource_discs.keys().collect::<Vec<_>>()
                ))
            })?;
            let rd = ResourceDynamic::new_own(rep, disc);
            let ra: ResourceAny =
                rd.try_into_resource_any(store.as_context_mut())
                    .map_err(|e| {
                        RuntimeError::msg(format!(
                            "bridge lower: try_into_resource_any for {resource_name:?} \
                         failed: {e}"
                        ))
                    })?;
            Val::Resource(ra)
        }
        other => {
            return Err(RuntimeError::msg(format!(
                "resource-aware bridge cannot lower Value variant {other:?}"
            )));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_ctx_encodes_rep_and_name_index_in_handle_id() {
        // Phase 6.2.h.7 — handle_id packs (name_index << 32) | rep so
        // multi-resource interfaces can resolve which resource type a
        // returned Value::Resource belongs to via the ctx's name_map.
        // resource_rep still recovers the rep with a simple truncation
        // (backward-compat with the Phase 6.2.h.4 low-bits-only
        // encoding).
        let mut c = BridgeCtx::new(None);
        let mut ctx = HostCallContext::new(&mut c);
        let v = ctx
            .new_host_resource("duckdb:extension/file-lock", "lock-handle", 42)
            .expect("new_host_resource");
        match v {
            Value::Resource {
                store_id,
                handle_id,
            } => {
                assert_eq!(store_id, BRIDGE_STORE_ID);
                // First mint → name_index=0, rep=42 → handle_id=0x0000_0000_0000_002A.
                assert_eq!(handle_id, 42);
                assert_eq!((handle_id >> 32) as usize, 0);
                assert_eq!(handle_id as u32, 42);
            }
            other => panic!("expected Value::Resource, got {other:?}"),
        }
        // Second mint advances the name_index; rep in low 32 stays
        // recoverable, name_index in high 32 lets lower_value resolve
        // the resource type via name_map[1].
        let v2 = ctx
            .new_host_resource("duckdb:extension/runtime", "scalar-callback", 7)
            .expect("second mint");
        match v2 {
            Value::Resource { handle_id, .. } => {
                assert_eq!((handle_id >> 32) as usize, 1);
                assert_eq!(handle_id as u32, 7);
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn bridge_ctx_recovers_rep_from_handle_id() {
        // Legacy shape (name_index=0, rep in low 32) still works —
        // resource_rep returns handle_id as u32.
        let mut c = BridgeCtx::new(None);
        let mut ctx = HostCallContext::new(&mut c);
        let v = Value::Resource {
            store_id: BRIDGE_STORE_ID,
            handle_id: 99,
        };
        let rep = ctx.resource_rep(&v).expect("resource_rep");
        assert_eq!(rep, 99);
    }

    #[test]
    fn bridge_ctx_records_names_in_map_per_mint() {
        // Phase 6.2.h.7 — the ctx records resource_name at each mint
        // in `name_map`; the lower pass consults this to resolve
        // which wasmtime discriminant to use per Value::Resource.
        let mut c = BridgeCtx::new(None);
        let mut ctx = HostCallContext::new(&mut c);
        let _ = ctx.new_host_resource("iface", "callback-a", 1).unwrap();
        let _ = ctx.new_host_resource("iface", "callback-b", 2).unwrap();
        let _ = ctx.new_host_resource("iface", "callback-a", 3).unwrap();
        drop(ctx);
        assert_eq!(
            c.name_map,
            vec![
                "callback-a".to_string(),
                "callback-b".to_string(),
                "callback-a".to_string()
            ]
        );
    }

    #[test]
    fn bridge_ctx_carries_consumer_state_when_populated() {
        // Phase 6.2.h.5 — a bridged handler can pull typed state
        // from the ctx. Simulate the resource-aware bridge's per-call
        // wiring: state lives on the caller's stack, ctx borrows it,
        // handler downcasts via HostCallContext::consumer_state.
        struct FakeStoreState {
            counter: u32,
        }
        let mut state = FakeStoreState { counter: 7 };
        let mut c = BridgeCtx::new(Some(&mut state as &mut (dyn std::any::Any + Send)));
        let mut ctx = HostCallContext::new(&mut c);

        let recovered = ctx
            .consumer_state::<FakeStoreState>()
            .expect("consumer_state must be populated + downcast successfully");
        assert_eq!(recovered.counter, 7);
        recovered.counter = 42;

        // Wrong-type downcast returns None (doesn't panic).
        let none = ctx.consumer_state::<u64>();
        assert!(none.is_none(), "wrong-type downcast should be None");

        // Re-borrow to observe the write survived.
        let recovered = ctx.consumer_state::<FakeStoreState>().unwrap();
        assert_eq!(recovered.counter, 42);
    }

    #[test]
    fn bridge_ctx_absent_consumer_state_returns_none() {
        // The default construction (no consumer state) yields None
        // from HostCallContext::consumer_state — bridged handlers can
        // check + fall back / error cleanly.
        let mut c = BridgeCtx::new(None);
        let mut ctx = HostCallContext::new(&mut c);
        assert!(ctx.consumer_state::<u32>().is_none());
    }

    #[test]
    fn bridge_ctx_rejects_cross_bridge_resource() {
        let mut c = BridgeCtx::new(None);
        let mut ctx = HostCallContext::new(&mut c);
        let v = Value::Resource {
            store_id: 0xDEAD_BEEFu64,
            handle_id: 0,
        };
        let e = ctx.resource_rep(&v).expect_err("cross-bridge must error");
        let msg = e.to_string();
        assert!(msg.contains("cross-store"), "err: {msg}");
    }
}
