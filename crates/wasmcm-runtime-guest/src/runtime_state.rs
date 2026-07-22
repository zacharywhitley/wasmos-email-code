//! Per-guest-instance state kept behind a mutex-free single-threaded
//! `OnceCell`-alike.
//!
//! Only one wasm instance exists per guest; the host owns it. All state
//! is process-scoped from the guest's perspective and never accessed
//! from more than one thread.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

use wasmcm_ir::Component;
use wasmcm_runtime::{Runtime, RuntimeInstance};

use crate::host_engine::HostEngineWasm;

/// ABI version this guest speaks. Bumped whenever the host / guest
/// wire encoding of a primitive changes. Read via the
/// `wasmcm_abi_version` export.
pub const ABI_VERSION: u32 = 1;

/// Handle handed back to the host after `wasmcm_parse`. Points into
/// [`RuntimeState::components`]; zero is reserved for "no such
/// component".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct ComponentHandle(pub u32);

/// Handle handed back to the host after `wasmcm_instantiate`. Points
/// into [`RuntimeState::instances`]; zero is reserved for "no such
/// instance".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct InstanceHandleGuest(pub u32);

/// The whole guest's runtime state.
///
/// A single instance lives in a `static`, mutated through interior
/// mutability. Not `Sync` — the wasm32-unknown-unknown target is
/// single-threaded so no synchronisation is needed. Enforced with an
/// [`UnsafeCell`] wrapper (see [`GLOBAL`]).
pub struct RuntimeState {
    /// The [`Runtime`] wrapping a [`HostEngineWasm`] whose method
    /// bodies dispatch to the host imports.
    pub runtime: Runtime<HostEngineWasm>,
    /// Parsed components. Slot `0` is reserved sentinel — real
    /// [`ComponentHandle`]s always point at slot >= 1.
    pub components: Vec<Option<Arc<Component>>>,
    /// Instantiated runtime instances. Same reserved-slot-0 rule as
    /// [`Self::components`].
    pub instances: Vec<Option<RuntimeInstance>>,
}

impl RuntimeState {
    fn new() -> Self {
        Self {
            runtime: Runtime::new(HostEngineWasm::new()),
            components: alloc::vec![None],
            instances: alloc::vec![None],
        }
    }

    /// Register a parsed component, returning a fresh handle.
    pub fn register_component(&mut self, component: Arc<Component>) -> ComponentHandle {
        let idx = self.components.len();
        self.components.push(Some(component));
        #[allow(clippy::cast_possible_truncation)]
        ComponentHandle(idx as u32)
    }

    /// Register an instantiated runtime instance.
    pub fn register_instance(&mut self, instance: RuntimeInstance) -> InstanceHandleGuest {
        let idx = self.instances.len();
        self.instances.push(Some(instance));
        #[allow(clippy::cast_possible_truncation)]
        InstanceHandleGuest(idx as u32)
    }

    /// Look up a registered component by handle.
    pub fn component(&self, h: ComponentHandle) -> Option<&Arc<Component>> {
        self.components.get(h.0 as usize).and_then(Option::as_ref)
    }

    /// Look up a registered runtime instance by handle.
    pub fn instance_mut(&mut self, h: InstanceHandleGuest) -> Option<&mut RuntimeInstance> {
        self.instances.get_mut(h.0 as usize).and_then(Option::as_mut)
    }
}

/// One-shot lazy container for the singleton [`RuntimeState`].
struct GlobalState {
    inner: UnsafeCell<Option<RuntimeState>>,
}

// SAFETY: wasm32-unknown-unknown is single-threaded. The exports
// hand out `&mut RuntimeState` in FIFO order and never re-enter.
unsafe impl Sync for GlobalState {}

static GLOBAL: GlobalState = GlobalState {
    inner: UnsafeCell::new(None),
};

/// Borrow the singleton [`RuntimeState`], initialising it on first use.
///
/// # Safety
///
/// Callers MUST NOT hold the returned reference across a re-entrant
/// call back into the guest (e.g. a `wasmcm_dispatch` triggered from
/// inside another export). The wasm32 target is single-threaded, so
/// no thread races exist, but re-entrancy would alias the mutable
/// reference. In practice every export is a leaf call from the host,
/// so this constraint is trivially satisfied.
///
/// # Panics
///
/// Never in practice: the `.expect()` inside guards against an
/// impossible race where the singleton is un-initialised after this
/// function set it. Single-threaded wasm32 rules that out — the
/// expectation exists only to satisfy the compiler's flow analysis.
pub unsafe fn with_state<R>(f: impl FnOnce(&mut RuntimeState) -> R) -> R {
    let slot = &mut *GLOBAL.inner.get();
    if slot.is_none() {
        *slot = Some(RuntimeState::new());
    }
    f(slot.as_mut().expect("just initialised"))
}
