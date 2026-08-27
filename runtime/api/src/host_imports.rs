//! Host-interface registration surface (ADR-0029 §9).
//!
//! > Instead of exposing a linker: `runtime.linker().define(...)`,
//! > WasmOS should potentially expose an import registration
//! > mechanism: `runtime.register_host_interface(...)`.
//!
//! This is that surface. Instead of the caller reaching into a
//! wasmtime `Linker`, the caller registers one [`HostCall`]
//! implementation per WIT interface; the adapter iterates the guest
//! component's imports on that interface and dispatches every method
//! through the single trait method — all at instantiate time, not
//! runtime-mutation.
//!
//! ## Per-instance, not per-runtime
//!
//! Host imports live on [`crate::ExecutionContext`], not on
//! [`crate::Runtime`], because different guests need different
//! host-interface implementations (a test instance gets a fake HTTP
//! client; a production instance gets the real one). Runtime stays
//! immutable-ish — `&self` on trait methods — and the shared linker
//! problem is deferred to Phase 3+ if we ever discover a workload
//! that benefits.
//!
//! ## Async by default
//!
//! [`HostCall::call`] is async. Sync host imports wrap in an `async
//! move` block — trivial in Rust. Async imports are load-bearing
//! (Phase 0 inventory: wasmos-runtime wires `add_to_linker_async`
//! in 11 sites; girder wires 4 async worlds). Making the API sync
//! and having consumers reach for `block_on` in async host contexts
//! deadlocks; we forbid that shape at the type level.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;

use crate::error::RuntimeResult;
use crate::value::Value;

/// A callback that implements one WIT interface's methods.
///
/// Registered against a WIT interface name (e.g. `"wasmos:host/websocket"`),
/// the callback fires when the guest component calls any method on
/// that interface. `method` is the WIT method name (e.g. `"open"`,
/// `"send"`, `"close"`); `args` are the guest's arguments already
/// marshalled through the [`Value`] abstraction; the returned
/// `Vec<Value>` becomes the guest-visible return.
///
/// ## Errors
///
/// Return an `Err(RuntimeError)` to signal a host-side failure.
/// Adapters translate to whatever their runtime uses for host-call
/// errors — for wasmtime, this becomes a guest-visible trap.
///
/// ## Threading
///
/// `Send + Sync + 'static` is required because the callback is
/// stored inside a `Store<AdapterHostState>` (which itself is `Send`
/// under the async-configured wasmtime).
#[async_trait]
pub trait HostCall: Send + Sync + 'static {
    /// Handle one guest-to-host call on the registered interface.
    ///
    /// `method` is the WIT method name; `args` are the guest's
    /// arguments already lifted to [`Value`]; return value gets
    /// lowered back to the guest.
    async fn call(&self, method: &str, args: Vec<Value>) -> RuntimeResult<Vec<Value>>;
}

/// The set of host interfaces a caller is registering for a specific
/// instantiation. Attached to [`crate::ExecutionContext`] via
/// [`crate::ExecutionContext::with_host_imports`].
///
/// ## Interface naming
///
/// Interface names follow WIT's `namespace:pkg/iface[@version]`
/// grammar. The adapter matches against the component's declared
/// imports — if the guest imports `wasmos:host/websocket@0.1.0`
/// and the caller registers `"wasmos:host/websocket@0.1.0"`, every
/// method the guest calls on that interface routes to the callback.
///
/// **Interface names must match the component's import verbatim**,
/// including the version tag when present. A `@0.1.0` registration
/// does NOT match a `@0.2.0` import — this deliberately prevents
/// silent version drift.
#[derive(Clone, Default)]
pub struct HostImports {
    /// Interface name → callback. `BTreeMap` for deterministic
    /// iteration order (cache-key + telemetry stability).
    pub(crate) interfaces: BTreeMap<String, Arc<dyn HostCall>>,
}

impl HostImports {
    /// Construct an empty set.
    pub fn new() -> Self {
        Self { interfaces: BTreeMap::new() }
    }

    /// Register a callback for a WIT interface. Every method the
    /// guest calls on `iface` routes to `handler.call(method, args)`.
    ///
    /// The same interface registered twice with different handlers
    /// keeps the LAST registration — no error, deliberate silent
    /// override so a caller can build up an environment with a
    /// generic default handler and override specific interfaces.
    pub fn register(mut self, iface: impl Into<String>, handler: Arc<dyn HostCall>) -> Self {
        self.interfaces.insert(iface.into(), handler);
        self
    }

    /// Iterate the registered `(iface, handler)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Arc<dyn HostCall>)> {
        self.interfaces.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Look up a handler by interface name. Returns `None` when
    /// nothing is registered for that interface.
    ///
    /// Adapter-facing: the wasmtime LTS adapter calls this while
    /// walking a component's imports to decide whether a given
    /// interface should be wired.
    pub fn get(&self, iface: &str) -> Option<&Arc<dyn HostCall>> {
        self.interfaces.get(iface)
    }

    /// True when no interfaces are registered.
    pub fn is_empty(&self) -> bool {
        self.interfaces.is_empty()
    }

    /// Number of registered interfaces.
    pub fn len(&self) -> usize {
        self.interfaces.len()
    }
}

impl std::fmt::Debug for HostImports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostImports")
            .field("interfaces", &self.interfaces.keys().collect::<Vec<_>>())
            .finish()
    }
}
