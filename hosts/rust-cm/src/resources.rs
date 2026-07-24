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

pub fn new_shared_store(engine: &wasmtime::Engine) -> SharedStore {
    Arc::new(Mutex::new(wasmtime::Store::new(engine, ())))
}

pub struct Module {
    pub inner: wasmtime::Module,
}

pub struct CoreInstance {
    pub store: SharedStore,
    pub inner: wasmtime::Instance,
}

pub struct FunctionRef {
    pub instance_id: Resource<CoreInstance>,
    pub store: SharedStore,
    pub func: wasmtime::Func,
}

pub struct MemoryRef {
    pub instance_id: Resource<CoreInstance>,
    pub store: SharedStore,
    pub memory: wasmtime::Memory,
}

pub struct TableRef {
    pub instance_id: Resource<CoreInstance>,
    pub store: SharedStore,
    pub table: wasmtime::Table,
}

pub struct GlobalRef {
    pub instance_id: Resource<CoreInstance>,
    pub store: SharedStore,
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
/// caller passes one to [`crate::add_to_linker_with_dispatch`], which
/// then feeds it into every projected [`crate::CoreEngineHostView`].
/// `HostGuestDispatch::new` writes into the slot; `Host::instantiate`
/// reads from it when a function-binding import is encountered.
#[derive(Clone, Debug)]
pub struct ActiveDispatcher {
    pub instance_rep: u32,
    pub export_name: String,
}

/// Shared handle to the ambient-dispatcher slot. Cheap to clone; the
/// underlying storage is an `Arc<Mutex<Option<ActiveDispatcher>>>`.
pub type DispatcherRegistry = Arc<Mutex<Option<ActiveDispatcher>>>;

pub fn new_dispatcher_registry() -> DispatcherRegistry {
    Arc::new(Mutex::new(None))
}
