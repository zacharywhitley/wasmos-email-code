//! Resource wrapper structs held in the caller's `ResourceTable`.
//!
//! Shared-Store model: all `CoreInstance`s that need to import from
//! each other must live in the same `wasmtime::Store<()>`. Because
//! wasmtime `Instance`/`Func`/`Memory`/`Table`/`Global` handles are
//! Store-bound and panic across stores, we hold the Store behind an
//! `Arc<Mutex<>>` that instances clone from each other at
//! instantiate-time. Fresh instances (no imports) get a fresh Store;
//! instances with imports inherit the Store from their imports' owner.
//!
//! Instance-bound ref types (FunctionRef, MemoryRef, TableRef,
//! GlobalRef) also carry their Store clone directly — cheaper than a
//! two-step lookup through their parent CoreInstance, and safe
//! because they're logically owned by that instance's Store.

use std::sync::{Arc, Mutex};
use wasmtime::component::Resource;

pub use crate::guest_dispatch::GuestDispatch;

/// A shared `Store<()>` — instances that need to interoperate hold
/// the same Arc.
pub type SharedStore = Arc<Mutex<wasmtime::Store<()>>>;

/// Allocate a fresh, empty [`SharedStore`] bound to `engine`.
///
/// Used when instantiating a module that has no imports (nothing to
/// inherit a Store from).
pub fn new_shared_store(engine: &wasmtime::Engine) -> SharedStore {
    Arc::new(Mutex::new(wasmtime::Store::new(engine, ())))
}

/// Resource wrapper around a compiled `wasmtime::Module` held in the
/// caller's `ResourceTable`.
pub struct Module {
    /// The compiled wasmtime module.
    pub inner: wasmtime::Module,
}

/// Resource wrapper around a live `wasmtime::Instance` plus the
/// `SharedStore` it lives in.
pub struct CoreInstance {
    /// Store that owns this instance's handles; shared with every
    /// instance that imports from it.
    pub store: SharedStore,
    /// The live wasmtime instance handle.
    pub inner: wasmtime::Instance,
}

/// Resource wrapper for a `wasmtime::Func` export, carrying the parent
/// instance identity plus a clone of that instance's Store.
pub struct FunctionRef {
    /// Handle to the [`CoreInstance`] this function was exported from.
    pub instance_id: Resource<CoreInstance>,
    /// Clone of the parent instance's Store — cached here to skip the
    /// two-step lookup through `instance_id`.
    pub store: SharedStore,
    /// The exported wasmtime function.
    pub func: wasmtime::Func,
}

/// Resource wrapper for a `wasmtime::Memory` export, carrying the
/// parent instance identity plus a clone of that instance's Store.
pub struct MemoryRef {
    /// Handle to the [`CoreInstance`] this memory was exported from.
    pub instance_id: Resource<CoreInstance>,
    /// Clone of the parent instance's Store — cached here to skip the
    /// two-step lookup through `instance_id`.
    pub store: SharedStore,
    /// The exported wasmtime memory.
    pub memory: wasmtime::Memory,
}

/// Resource wrapper for a `wasmtime::Table` export, carrying the
/// parent instance identity plus a clone of that instance's Store.
pub struct TableRef {
    /// Handle to the [`CoreInstance`] this table was exported from.
    pub instance_id: Resource<CoreInstance>,
    /// Clone of the parent instance's Store — cached here to skip the
    /// two-step lookup through `instance_id`.
    pub store: SharedStore,
    /// The exported wasmtime table.
    pub table: wasmtime::Table,
}

/// Resource wrapper for a `wasmtime::Global` export, carrying the
/// parent instance identity plus a clone of that instance's Store.
pub struct GlobalRef {
    /// Handle to the [`CoreInstance`] this global was exported from.
    pub instance_id: Resource<CoreInstance>,
    /// Clone of the parent instance's Store — cached here to skip the
    /// two-step lookup through `instance_id`.
    pub store: SharedStore,
    /// The exported wasmtime global.
    pub global: wasmtime::Global,
}

/// The currently-registered dispatcher for function-binding imports.
///
/// The WIT resource `guest-dispatch` records the (instance, export-name)
/// pair a guest wants the host to route callback invocations through.
/// Because the `func-binding` record has only `%type + callback-id`
/// — no reference to which dispatcher owns the callback — the host
/// needs an ambient "the current dispatcher" hook. That's this type.
///
/// A [`DispatcherRegistry`] is a shared handle to this slot; the
/// caller exposes one on their store state via
/// [`crate::CoreEngineView::dispatcher_registry`], and [`crate::add_to_linker`]
/// feeds it into every projected [`crate::CoreEngineHostView`].
/// `HostGuestDispatch::new` writes into the slot; `Host::instantiate`
/// reads from it when a function-binding import is encountered.
#[derive(Clone, Debug)]
pub struct ActiveDispatcher {
    /// Raw rep of the `Resource<CoreInstance>` that hosts the
    /// dispatch export.
    pub instance_rep: u32,
    /// Name of the dispatch export on that instance — typically
    /// `"wasmcm_dispatch"`.
    pub export_name: String,
}

/// Shared handle to the ambient-dispatcher slot. Cheap to clone; the
/// underlying storage is an `Arc<Mutex<Option<ActiveDispatcher>>>`.
pub type DispatcherRegistry = Arc<Mutex<Option<ActiveDispatcher>>>;

/// Allocate a fresh, empty [`DispatcherRegistry`] with no active
/// dispatcher installed.
pub fn new_dispatcher_registry() -> DispatcherRegistry {
    Arc::new(Mutex::new(None))
}
