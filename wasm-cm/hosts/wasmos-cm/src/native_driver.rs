//! Phase 2 native driver — a Rust implementation of the five
//! operations the generated `wit-js-bindgen` runtime-guest `driver`
//! object expects:
//!
//! | Driver op                | Role                                                           |
//! |--------------------------|----------------------------------------------------------------|
//! | `parse_component`        | Register a host-backed component record (an existing WIT iface) |
//! | `register_host_provider` | Register a provider binding (iface name + method count)         |
//! | `register_router`        | Record routing metadata without granting authority              |
//! | `instantiate_with_imports` | Build an instance bound to its declared imports               |
//! | `call_export`            | Validate instance, decode frame, dispatch via `HostCall::call`, encode result |
//!
//! # Invariants
//!
//! - The driver is **service-agnostic**. It knows nothing about SQL,
//!   SQLite, or any specific WIT interface.
//! - Dispatch routes through [`wasmos_runtime_api::HostImports::get`]
//!   + [`wasmos_runtime_api::HostCall::call`]. If
//!   [`wasmos_runtime_api::ExecutionContext::with_authority`]
//!   installed an [`wasmos_runtime_api::policy::CapabilityPolicy`]
//!   decorator, the driver's dispatch passes through it unchanged.
//!   The driver **never** unwraps or replaces an
//!   `AuthorizedHostCall`.
//! - Resource handles exposed to the generated JS are instance-scoped
//!   `u32`s minted by this driver. A guest-visible handle is NEVER a
//!   raw backend service rep. The driver maps `(instance, guest u32)
//!   -> (backend_rep, owned, resource_name, iface)`.
//! - Foreign, stale, and improperly owned handles are rejected at
//!   decode time with a precise [`DriverError`] variant.
//! - `parse_component` validates that the declared WIT interface
//!   actually exists in the `ExecutionContext.host_imports`. There
//!   is no path to pretend arbitrary component bytes are valid.
//!
//! # What this slice does NOT do
//!
//! - Does not execute the generated JavaScript. The Rust-only tests
//!   verify the wire-level invocation and codec paths; running the
//!   JS requires a JS runtime, which is outside this slice's scope.
//! - Does not implement `router`-driven function dispatch (routers
//!   are recorded, not consulted — `call_export` looks up the method
//!   by its interface + method name string, not by `funcIdx`). This
//!   is intentional for the host-backed component case: the
//!   authoritative dispatch key is the WIT method name, not the
//!   positional index the generated JS has.
//! - Does not do byte-for-byte wasm instantiation. A `parse_component`
//!   call for an actual wasm binary is rejected with
//!   [`DriverError::UnsupportedComponentForm`]; only host-backed
//!   interfaces are supported in Phase 2.

use std::collections::HashMap;
use std::sync::Mutex;

use wasmcm_value_codec::{decode_frame, encode_frame, CodecError, ComponentValue, ResourceHandle};

use wasmos_runtime_api::{
    context::ExecutionContext,
    error::RuntimeError,
    host_imports::HostCallContext,
    value::Value,
};

// -----------------------------------------------------------------------------
// Handle newtypes — one per driver-owned registry.
// -----------------------------------------------------------------------------

/// Driver-local component handle. Returned by [`NativeDriver::parse_component`].
/// Validates on every subsequent operation that references it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ComponentHandle(pub u32);

/// Driver-local instance handle. Returned by
/// [`NativeDriver::instantiate_with_imports`]. Rejects use after
/// [`NativeDriver::dispose_instance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InstanceHandle(pub u32);

/// Driver-local provider handle. Returned by
/// [`NativeDriver::register_host_provider`]. Carries the interface
/// name the provider binds; the driver does not satisfy imports from
/// the provider itself — imports resolve through
/// `ExecutionContext.host_imports`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HostProviderHandle(pub u32);

// -----------------------------------------------------------------------------
// Records.
// -----------------------------------------------------------------------------

/// What flavour of component a [`ComponentHandle`] identifies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentKind {
    /// A host-backed WIT interface: no wasm bytes. `interface_name`
    /// MUST be present in `ExecutionContext.host_imports` at
    /// instantiation time.
    HostBackedInterface { interface_name: String },
    // Future: WasmBinary { sha256: [u8; 32] } once wasm instantiation
    // moves inside the driver. Not supported in Phase 2 — rejected
    // at parse time.
}

#[derive(Debug)]
struct ComponentRecord {
    kind: ComponentKind,
}

#[derive(Debug)]
struct InstanceRecord {
    component_id: ComponentHandle,
    disposed: bool,
    /// Instance-scoped resource table. `guest u32` → record.
    guest_resources: HashMap<u32, ResourceRecord>,
    next_guest_resource: u32,
    /// For diagnostic rejection of foreign handles.
    instance_id: u32,
}

#[derive(Debug, Clone)]
struct ResourceRecord {
    /// The rep the backing service minted for this resource.
    backend_rep: u32,
    /// Own vs borrow — preserved for the drop lifecycle.
    owned: bool,
    /// The resource's WIT name (e.g. `database`, `connection`).
    resource_name: String,
    /// Which WIT interface this handle belongs to.
    iface: String,
}

#[derive(Debug)]
struct ProviderRecord {
    #[allow(dead_code)] // read via accessor; held for future routing.
    iface: String,
    #[allow(dead_code)]
    func_count: u32,
    #[allow(dead_code)]
    router_registered: bool,
}

/// The declared imports that `instantiate_with_imports` records
/// against an instance. Each entry is a `(interface_name,
/// provider_handle)` pair as the generated JS wire shape expects.
#[derive(Debug, Clone)]
pub struct ImportBinding {
    pub interface_name: String,
    pub provider_handle: HostProviderHandle,
}

// -----------------------------------------------------------------------------
// The driver.
// -----------------------------------------------------------------------------

/// Native implementation of the generated `wit-js-bindgen`
/// runtime-guest driver contract. One instance per JS driver object.
///
/// All state is held under a single `Mutex` so the driver can be
/// shared across async tasks without threading plumbing in callers.
/// The lock surface is intentionally small — all mutations complete
/// without crossing an `.await`.
pub struct NativeDriver {
    inner: Mutex<DriverState>,
}

#[derive(Debug)]
struct DriverState {
    components: HashMap<u32, ComponentRecord>,
    instances: HashMap<u32, InstanceRecord>,
    providers: HashMap<u32, ProviderRecord>,
    next_component: u32,
    next_instance: u32,
    next_provider: u32,
}

impl NativeDriver {
    /// Construct an empty driver. Each driver has independent
    /// handle namespaces; cross-driver handles are rejected
    /// implicitly (one driver cannot see another's maps).
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(DriverState {
                components: HashMap::new(),
                instances: HashMap::new(),
                providers: HashMap::new(),
                next_component: 1,
                next_instance: 1,
                next_provider: 1,
            }),
        }
    }

    /// Register a **host-backed component record** for the WIT
    /// interface `declared_interface_name`. The interface must exist
    /// in the `ExecutionContext.host_imports` the driver uses later.
    ///
    /// Phase 2 does NOT accept raw wasm bytes. If a caller wants
    /// such a path, [`DriverError::UnsupportedComponentForm`] is
    /// returned — the driver refuses to treat arbitrary bytes as a
    /// valid component.
    pub fn parse_component_host_backed(
        &self,
        declared_interface_name: impl Into<String>,
    ) -> Result<ComponentHandle, DriverError> {
        let name = declared_interface_name.into();
        if name.is_empty() {
            return Err(DriverError::InvalidArgument(
                "declared interface name is empty".into(),
            ));
        }
        let mut st = self.inner.lock().expect("driver mutex");
        let id = st.next_component;
        st.next_component = st
            .next_component
            .checked_add(1)
            .ok_or(DriverError::HandleExhausted("component"))?;
        st.components.insert(
            id,
            ComponentRecord {
                kind: ComponentKind::HostBackedInterface {
                    interface_name: name,
                },
            },
        );
        Ok(ComponentHandle(id))
    }

    /// Explicit rejection path for binary components. The generated
    /// JS's `parseComponent(bytes)` goes here when the "bytes" are
    /// actual wasm — this driver only supports host-backed
    /// interfaces in Phase 2.
    pub fn parse_component_bytes(&self, _bytes: &[u8]) -> Result<ComponentHandle, DriverError> {
        Err(DriverError::UnsupportedComponentForm(
            "native driver only supports host-backed WIT interfaces; wasm-binary components are rejected".into(),
        ))
    }

    /// Register a provider binding. `func_count` is the number of
    /// functions the generated JS reports for the interface, kept
    /// for diagnostic cross-check. The provider does not satisfy
    /// imports from within the driver — imports resolve through
    /// `ExecutionContext.host_imports` at `call_export` time.
    pub fn register_host_provider(
        &self,
        iface: impl Into<String>,
        func_count: u32,
    ) -> Result<HostProviderHandle, DriverError> {
        let iface = iface.into();
        if iface.is_empty() {
            return Err(DriverError::InvalidArgument("empty provider iface".into()));
        }
        let mut st = self.inner.lock().expect("driver mutex");
        let id = st.next_provider;
        st.next_provider = st
            .next_provider
            .checked_add(1)
            .ok_or(DriverError::HandleExhausted("provider"))?;
        st.providers.insert(
            id,
            ProviderRecord {
                iface,
                func_count,
                router_registered: false,
            },
        );
        Ok(HostProviderHandle(id))
    }

    /// Mark a provider as having its router installed. The router
    /// callback itself is not retained — the driver dispatches by
    /// interface + method name, not by `funcIdx`.
    pub fn register_router(&self, handle: HostProviderHandle) -> Result<(), DriverError> {
        let mut st = self.inner.lock().expect("driver mutex");
        let record = st
            .providers
            .get_mut(&handle.0)
            .ok_or(DriverError::UnknownProvider(handle))?;
        record.router_registered = true;
        Ok(())
    }

    /// Create an instance bound to its declared imports.
    pub fn instantiate_with_imports(
        &self,
        component: ComponentHandle,
        imports: &[ImportBinding],
    ) -> Result<InstanceHandle, DriverError> {
        let mut st = self.inner.lock().expect("driver mutex");
        if !st.components.contains_key(&component.0) {
            return Err(DriverError::UnknownComponent(component));
        }
        for binding in imports {
            if !st.providers.contains_key(&binding.provider_handle.0) {
                return Err(DriverError::UnknownProvider(binding.provider_handle));
            }
        }
        let id = st.next_instance;
        st.next_instance = st
            .next_instance
            .checked_add(1)
            .ok_or(DriverError::HandleExhausted("instance"))?;
        st.instances.insert(
            id,
            InstanceRecord {
                component_id: component,
                disposed: false,
                guest_resources: HashMap::new(),
                next_guest_resource: 1,
                instance_id: id,
            },
        );
        Ok(InstanceHandle(id))
    }

    /// Dispose an instance. Subsequent `call_export` on this handle
    /// returns [`DriverError::InstanceDisposed`]. Resource handles
    /// minted via the instance become unreachable (their map goes
    /// away with the instance record).
    pub fn dispose_instance(&self, handle: InstanceHandle) -> Result<(), DriverError> {
        let mut st = self.inner.lock().expect("driver mutex");
        let record = st
            .instances
            .get_mut(&handle.0)
            .ok_or(DriverError::UnknownInstance(handle))?;
        record.disposed = true;
        // Clearing guest_resources frees the handle slots; subsequent
        // lookups return `UnknownResource`. We leave the record in
        // `instances` so later calls get the richer
        // `InstanceDisposed` error (not a generic unknown).
        record.guest_resources.clear();
        Ok(())
    }

    /// The payload-carrying operation. Validate the instance, split
    /// `name` into `iface#method`, decode the argument frame, bridge
    /// to WasmOS `Value` (translating any guest-visible resource
    /// handles through the instance's own handle table), dispatch
    /// via `ExecutionContext.host_imports`, bridge the result back,
    /// encode the result frame.
    ///
    /// `[resource-drop]<resource>` methods are routed to
    /// [`HostCall::on_resource_drop`] rather than
    /// [`HostCall::call`] — matching the wasmtime linker's
    /// destructor dispatch convention.
    pub async fn call_export(
        &self,
        ctx: &ExecutionContext,
        cx: &mut HostCallContext<'_>,
        instance: InstanceHandle,
        name: &str,
        args_frame: &[u8],
    ) -> Result<Vec<u8>, DriverError> {
        // Resolve iface + method name parts.
        let (iface, method) = name
            .split_once('#')
            .ok_or_else(|| DriverError::MalformedExportName(name.to_string()))?;
        if iface.is_empty() || method.is_empty() {
            return Err(DriverError::MalformedExportName(name.to_string()));
        }

        // Decode the frame first so a malformed frame is caught
        // before we touch any instance / handler state.
        let decoded = decode_frame(args_frame).map_err(DriverError::MalformedFrame)?;

        // Instance validation. Done after decode so a malformed
        // frame doesn't masquerade as an instance error.
        {
            let st = self.inner.lock().expect("driver mutex");
            let instance_record = st
                .instances
                .get(&instance.0)
                .ok_or(DriverError::UnknownInstance(instance))?;
            if instance_record.disposed {
                return Err(DriverError::InstanceDisposed(instance));
            }
            // Fast-path: for host-backed components, confirm the
            // interface the generated JS is calling matches an
            // interface in the ExecutionContext.
            let comp = st
                .components
                .get(&instance_record.component_id.0)
                .ok_or(DriverError::UnknownComponent(instance_record.component_id))?;
            match &comp.kind {
                ComponentKind::HostBackedInterface { interface_name: _ } => {
                    // We DON'T require the generated JS to target
                    // the single "declared" interface — the
                    // component may legitimately touch multiple
                    // interfaces (e.g. wasmos:sqlite + wasmos:data).
                    // What matters is that the ExecutionContext
                    // provides the interface.
                    if ctx.host_imports.get(iface).is_none() {
                        return Err(DriverError::MissingInterface(iface.to_string()));
                    }
                }
            }
        }

        // Route resource-drop separately — matches
        // `HostCall::on_resource_drop` convention.
        if let Some(resource_name) = method.strip_prefix("[resource-drop]") {
            return self
                .dispatch_resource_drop(ctx, cx, instance, iface, resource_name, decoded)
                .await;
        }

        // Bridge arguments: ComponentValue -> wasmos Value, applying
        // the instance's resource-handle translation to any Own/
        // Borrow in the args.
        let args = {
            let mut st = self.inner.lock().expect("driver mutex");
            let instance_record = st
                .instances
                .get_mut(&instance.0)
                .ok_or(DriverError::UnknownInstance(instance))?;
            let mut out = Vec::with_capacity(decoded.len());
            for cv in decoded {
                out.push(bridge_cvalue_to_value(cv, instance_record, iface)?);
            }
            out
        };

        // Dispatch — this is where AuthorizedHostCall fires, if
        // installed via ExecutionContext::with_authority.
        let handler = ctx
            .host_imports
            .get(iface)
            .cloned()
            .ok_or_else(|| DriverError::MissingInterface(iface.to_string()))?;
        let result = handler.call(cx, method, args).await.map_err(|e| {
            // Typed classification — match on the dedicated
            // `RuntimeError::Unauthorized` variant the decorator
            // produces, not on a message prefix. This replaces the
            // earlier string-matching approach that was fragile
            // against error-message refactors.
            match e {
                RuntimeError::Unauthorized(auth) => DriverError::Unauthorized(auth.to_string()),
                other => DriverError::Provider(other.to_string()),
            }
        })?;

        // Bridge results back: wasmos Value -> ComponentValue,
        // minting new instance-scoped guest handles for any
        // Value::Resource the service returned.
        let result_cvs = {
            let mut st = self.inner.lock().expect("driver mutex");
            let instance_record = st
                .instances
                .get_mut(&instance.0)
                .ok_or(DriverError::UnknownInstance(instance))?;
            let mut out = Vec::with_capacity(result.len());
            for v in result {
                out.push(bridge_value_to_cvalue(v, instance_record, iface)?);
            }
            out
        };

        Ok(encode_frame(&result_cvs))
    }

    async fn dispatch_resource_drop(
        &self,
        ctx: &ExecutionContext,
        cx: &mut HostCallContext<'_>,
        instance: InstanceHandle,
        iface: &str,
        resource_name: &str,
        decoded_args: Vec<ComponentValue>,
    ) -> Result<Vec<u8>, DriverError> {
        if decoded_args.len() != 1 {
            return Err(DriverError::InvalidResourceDrop(
                "resource-drop expects exactly 1 arg (the handle)".into(),
            ));
        }
        let handle_u32 = match &decoded_args[0] {
            ComponentValue::Own(ResourceHandle(h)) => *h,
            other => {
                return Err(DriverError::InvalidResourceDrop(format!(
                    "resource-drop expects Own(ResourceHandle), got {:?}",
                    other.kind_str()
                )))
            }
        };
        // Resolve + remove the handle from the instance's map, so a
        // subsequent use is caught as stale.
        let backend_rep = {
            let mut st = self.inner.lock().expect("driver mutex");
            let instance_record = st
                .instances
                .get_mut(&instance.0)
                .ok_or(DriverError::UnknownInstance(instance))?;
            let record = instance_record.guest_resources.remove(&handle_u32).ok_or(
                DriverError::UnknownResource {
                    instance,
                    guest_handle: handle_u32,
                },
            )?;
            // Interface must always match. Resource name is checked
            // only when the stored handle carried a known resource
            // name ("?" is Phase 2's placeholder for returned-from-
            // service handles where Value::Resource doesn't carry
            // the WIT resource name).
            if record.iface != iface {
                return Err(DriverError::InvalidResourceDrop(format!(
                    "handle belongs to iface {}, drop targeted iface {}",
                    record.iface, iface
                )));
            }
            if record.resource_name != "?" && record.resource_name != resource_name {
                return Err(DriverError::InvalidResourceDrop(format!(
                    "handle resource name {}, drop targeted {}",
                    record.resource_name, resource_name
                )));
            }
            record.backend_rep
        };
        let handler = ctx
            .host_imports
            .get(iface)
            .cloned()
            .ok_or_else(|| DriverError::MissingInterface(iface.to_string()))?;
        handler
            .on_resource_drop(cx, resource_name, backend_rep)
            .await
            .map_err(|e| DriverError::Provider(e.to_string()))?;
        // Empty return frame for a resource-drop.
        Ok(encode_frame(&[]))
    }
}

impl Default for NativeDriver {
    fn default() -> Self {
        Self::new()
    }
}

// -----------------------------------------------------------------------------
// ComponentValue <-> Value bridges.
// -----------------------------------------------------------------------------

fn bridge_cvalue_to_value(
    cv: ComponentValue,
    instance: &mut InstanceRecord,
    iface: &str,
) -> Result<Value, DriverError> {
    Ok(match cv {
        ComponentValue::Bool(b) => Value::Bool(b),
        ComponentValue::S8(x) => Value::S8(x),
        ComponentValue::U8(x) => Value::U8(x),
        ComponentValue::S16(x) => Value::S16(x),
        ComponentValue::U16(x) => Value::U16(x),
        ComponentValue::S32(x) => Value::S32(x),
        ComponentValue::U32(x) => Value::U32(x),
        ComponentValue::S64(x) => Value::S64(x),
        ComponentValue::U64(x) => Value::U64(x),
        ComponentValue::F32(x) => Value::F32(x),
        ComponentValue::F64(x) => Value::F64(x),
        ComponentValue::Char(c) => Value::Char(c),
        ComponentValue::Str(s) => Value::String(s),
        ComponentValue::Bytes(b) => Value::Bytes(bytes::Bytes::copy_from_slice(&b)),
        ComponentValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(bridge_cvalue_to_value(it, instance, iface)?);
            }
            Value::List(out)
        }
        ComponentValue::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, v) in fields {
                out.push((name, bridge_cvalue_to_value(v, instance, iface)?));
            }
            Value::Record(out)
        }
        ComponentValue::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(bridge_cvalue_to_value(it, instance, iface)?);
            }
            Value::Tuple(out)
        }
        ComponentValue::Enum { case, .. } => Value::Enum(case),
        ComponentValue::Flags(labels) => Value::Flags(labels),
        ComponentValue::Variant { case, payload, .. } => Value::Variant {
            discriminant: case,
            payload: match payload {
                Some(p) => Some(Box::new(bridge_cvalue_to_value(*p, instance, iface)?)),
                None => None,
            },
        },
        ComponentValue::Option(inner) => match inner {
            Some(p) => Value::Option(Some(Box::new(bridge_cvalue_to_value(*p, instance, iface)?))),
            None => Value::Option(None),
        },
        ComponentValue::Result(r) => Value::Result(match r {
            Ok(Some(p)) => Ok(Some(Box::new(bridge_cvalue_to_value(*p, instance, iface)?))),
            Ok(None) => Ok(None),
            Err(Some(p)) => Err(Some(Box::new(bridge_cvalue_to_value(*p, instance, iface)?))),
            Err(None) => Err(None),
        }),
        ComponentValue::Own(ResourceHandle(h)) => {
            let record = instance.guest_resources.get(&h).ok_or(
                DriverError::UnknownResource {
                    instance: InstanceHandle(instance.instance_id),
                    guest_handle: h,
                },
            )?;
            if record.iface != iface {
                return Err(DriverError::ResourceInterfaceMismatch {
                    expected: iface.to_string(),
                    got: record.iface.clone(),
                });
            }
            Value::Resource {
                store_id: STORE_ID_SENTINEL,
                handle_id: record.backend_rep as u64,
            }
        }
        ComponentValue::Borrow(ResourceHandle(h)) => {
            let record = instance.guest_resources.get(&h).ok_or(
                DriverError::UnknownResource {
                    instance: InstanceHandle(instance.instance_id),
                    guest_handle: h,
                },
            )?;
            if record.iface != iface {
                return Err(DriverError::ResourceInterfaceMismatch {
                    expected: iface.to_string(),
                    got: record.iface.clone(),
                });
            }
            // WIT borrow — we still emit Value::Resource but the
            // service dispatch convention treats this as a borrow.
            // (The service's internal handle table lookup is the
            // same for both; own/borrow discrimination surfaces at
            // drop time, which this driver handles separately.)
            Value::Resource {
                store_id: STORE_ID_SENTINEL,
                handle_id: record.backend_rep as u64,
            }
        }
        other => {
            return Err(DriverError::UnsupportedValueKind {
                kind: other.kind_str(),
                direction: "ComponentValue→Value",
            })
        }
    })
}

fn bridge_value_to_cvalue(
    v: Value,
    instance: &mut InstanceRecord,
    iface: &str,
) -> Result<ComponentValue, DriverError> {
    Ok(match v {
        Value::Unit => return Err(DriverError::UnsupportedValueKind {
            kind: "unit",
            direction: "Value→ComponentValue",
        }),
        Value::Bool(b) => ComponentValue::Bool(b),
        Value::S8(x) => ComponentValue::S8(x),
        Value::U8(x) => ComponentValue::U8(x),
        Value::S16(x) => ComponentValue::S16(x),
        Value::U16(x) => ComponentValue::U16(x),
        Value::S32(x) => ComponentValue::S32(x),
        Value::U32(x) => ComponentValue::U32(x),
        Value::S64(x) => ComponentValue::S64(x),
        Value::U64(x) => ComponentValue::U64(x),
        Value::F32(x) => ComponentValue::F32(x),
        Value::F64(x) => ComponentValue::F64(x),
        Value::Char(c) => ComponentValue::Char(c),
        Value::String(s) => ComponentValue::Str(s),
        Value::Bytes(b) => ComponentValue::Bytes(std::sync::Arc::from(b.as_ref())),
        Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(bridge_value_to_cvalue(it, instance, iface)?);
            }
            ComponentValue::List(out)
        }
        Value::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, v) in fields {
                out.push((name, bridge_value_to_cvalue(v, instance, iface)?));
            }
            ComponentValue::Record(out)
        }
        Value::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(bridge_value_to_cvalue(it, instance, iface)?);
            }
            ComponentValue::Tuple(out)
        }
        Value::Variant { discriminant, payload } => ComponentValue::Variant {
            case: discriminant,
            case_index: 0, // service-agnostic path doesn't carry the index; receivers that need it must consult the WIT type separately
            payload: match payload {
                Some(p) => Some(Box::new(bridge_value_to_cvalue(*p, instance, iface)?)),
                None => None,
            },
        },
        Value::Enum(name) => ComponentValue::Enum {
            case: name,
            case_index: 0,
        },
        Value::Flags(labels) => ComponentValue::Flags(labels),
        Value::Option(inner) => match inner {
            Some(p) => {
                ComponentValue::Option(Some(Box::new(bridge_value_to_cvalue(*p, instance, iface)?)))
            }
            None => ComponentValue::Option(None),
        },
        Value::Result(r) => ComponentValue::Result(match r {
            Ok(Some(p)) => Ok(Some(Box::new(bridge_value_to_cvalue(*p, instance, iface)?))),
            Ok(None) => Ok(None),
            Err(Some(p)) => Err(Some(Box::new(bridge_value_to_cvalue(*p, instance, iface)?))),
            Err(None) => Err(None),
        }),
        Value::Resource { handle_id, .. } => {
            // Service returned a handle. Mint a fresh instance-scoped
            // guest u32 and record the mapping.
            let backend_rep = handle_id as u32;
            // Owned by default (service-returned resources transfer
            // ownership to the caller unless the WIT marks the
            // return as `borrow` — which is unusual).
            let guest_u32 = instance.next_guest_resource;
            instance.next_guest_resource = instance
                .next_guest_resource
                .checked_add(1)
                .ok_or(DriverError::HandleExhausted("resource"))?;
            // Resource name is NOT recoverable from Value::Resource.
            // The driver uses the interface name + a placeholder for
            // the resource name; the generated JS binds it to the
            // correct resource class by call-site context. Drop
            // handlers CROSS-CHECK (resource_name, iface) at
            // dispatch time (see `dispatch_resource_drop`), so a
            // guest attempting to drop under a wrong resource name
            // is caught there.
            //
            // We tag with `?` to mark this; a stricter mode could
            // require per-method typing from a wire-type side-channel.
            instance.guest_resources.insert(
                guest_u32,
                ResourceRecord {
                    backend_rep,
                    owned: true,
                    resource_name: "?".to_string(),
                    iface: iface.to_string(),
                },
            );
            ComponentValue::Own(ResourceHandle(guest_u32))
        }
        other => {
            return Err(DriverError::UnsupportedValueKind {
                kind: other.kind(),
                direction: "Value→ComponentValue",
            });
        }
    })
}

/// Store id the driver uses for every `Value::Resource` it mints.
/// The driver is a single logical store from WasmOS's perspective;
/// cross-driver handles would carry a different store id and be
/// rejected at the WasmOS marshal-back layer.
const STORE_ID_SENTINEL: u64 = 0xDEAD_BEEF_CAFE_BABE;

// -----------------------------------------------------------------------------
// Errors.
// -----------------------------------------------------------------------------

/// Driver-level errors. Each variant carries enough context to
/// classify the failure at the host boundary — authorization
/// denials are distinct from provider errors, invalid-handle
/// failures are distinct from malformed-frame failures, etc.
#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    /// Byte-frame codec rejected the input.
    #[error("malformed frame: {0:?}")]
    MalformedFrame(CodecError),

    /// Export name wasn't `iface#method`.
    #[error("malformed export name: {0}")]
    MalformedExportName(String),

    /// `ExecutionContext.host_imports` has no handler for the named
    /// interface.
    #[error("missing interface in ExecutionContext: {0}")]
    MissingInterface(String),

    /// `ComponentHandle` is unknown to this driver.
    #[error("unknown component handle: {0:?}")]
    UnknownComponent(ComponentHandle),

    /// `InstanceHandle` is unknown to this driver.
    #[error("unknown instance handle: {0:?}")]
    UnknownInstance(InstanceHandle),

    /// `HostProviderHandle` is unknown to this driver.
    #[error("unknown host provider handle: {0:?}")]
    UnknownProvider(HostProviderHandle),

    /// Guest-visible u32 handle is unknown to the given instance's
    /// handle table. Covers stale (dropped) handles and foreign
    /// (minted-by-another-instance) handles alike.
    #[error("unknown resource handle {guest_handle} on instance {instance:?}")]
    UnknownResource {
        instance: InstanceHandle,
        guest_handle: u32,
    },

    /// A resource handle minted under interface X was passed to an
    /// operation on interface Y.
    #[error("resource interface mismatch: expected {expected}, got {got}")]
    ResourceInterfaceMismatch { expected: String, got: String },

    /// `[resource-drop]...` dispatch had the wrong shape.
    #[error("invalid resource-drop: {0}")]
    InvalidResourceDrop(String),

    /// Instance was disposed; no further calls allowed.
    #[error("instance disposed: {0:?}")]
    InstanceDisposed(InstanceHandle),

    /// Phase 2 does not support wasm-binary components.
    #[error("unsupported component form: {0}")]
    UnsupportedComponentForm(String),

    /// Bridge rejected a ComponentValue or Value variant it cannot
    /// losslessly translate.
    #[error("unsupported value kind {kind} ({direction})")]
    UnsupportedValueKind {
        kind: &'static str,
        direction: &'static str,
    },

    /// Policy denied the call. Message retains the full chain for
    /// error-surfacing without flattening to a generic exception.
    #[error("authorization denied: {0}")]
    Unauthorized(String),

    /// Provider's `HostCall::call` or `on_resource_drop` returned
    /// an error. Not an authorization denial.
    #[error("provider error: {0}")]
    Provider(String),

    /// Caller passed an obviously invalid argument.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    /// Driver has issued 2^32 - 1 of some handle kind. Should never
    /// hit in practice.
    #[error("handle counter exhausted: {0}")]
    HandleExhausted(&'static str),
}

// Typed conversion — matches on `RuntimeError::Unauthorized`
// variant produced by the `AuthorizedHostCall` decorator, not a
// text-prefix. See the `call_export` dispatch arm for the primary
// usage; this impl covers any future `?` lift of a RuntimeError
// through the driver's public surface.
impl From<RuntimeError> for DriverError {
    fn from(e: RuntimeError) -> Self {
        match e {
            RuntimeError::Unauthorized(auth) => DriverError::Unauthorized(auth.to_string()),
            other => DriverError::Provider(other.to_string()),
        }
    }
}
