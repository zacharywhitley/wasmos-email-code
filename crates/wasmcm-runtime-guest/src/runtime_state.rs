//! Per-guest-instance state kept behind a mutex-free single-threaded
//! `OnceCell`-alike.
//!
//! Only one wasm instance exists per guest; the host owns it. All state
//! is process-scoped from the guest's perspective and never accessed
//! from more than one thread.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::RefCell;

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

/// Handle handed back to the host after `wasmcm_register_host_provider`.
/// Opaque identifier the host later stashes in an
/// `wasmcm_instantiate_with_imports_v2` imports frame to name a
/// caller-supplied source for a component-level import (Wall 1 of the
/// full-sandwich walls). Zero is reserved for "no such provider".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct HostProviderHandle(pub u32);

/// One row of the guest's host-provider table.
///
/// A host provider is a Java- (or Rust-, or JS-) side satisfier for a
/// component-level import. The guest never invokes the provider
/// directly at this milestone; the ABI carrying `HostProviderHandle`
/// only records that the caller *intends* the named interface to be
/// backed by a host callback. Wall 2 will teach `wasmcm-runtime` to
/// route a canon-lower against such an import through
/// [`wasmcm_host_api::HostEngine::call`] with a synthetic
/// [`wasmcm_host_api::FuncHandle`] the host maps back to the provider
/// entry.
#[derive(Debug, Clone)]
pub struct HostProviderEntry {
    /// Wire-level name the caller registered (typically an interface
    /// id like `"wasip2:host/primitives@0.1.0"`). Kept for
    /// diagnostics; the guest matches imports by name at bind time.
    pub name: String,
    /// Number of function slots the provider announced. Consulted by
    /// Wall 2's dispatcher to bounds-check the func-idx it receives on
    /// the callback wire.
    pub num_funcs: u32,
}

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
    /// Instantiated runtime instances, each paired with the parsed
    /// [`Component`] they were produced from so per-instance
    /// introspection exports (see [`crate::exports::wasmcm_instance_introspect`])
    /// can walk the component's WIT surface without a second parse.
    /// Same reserved-slot-0 rule as [`Self::components`].
    pub instances: Vec<Option<(Arc<Component>, RuntimeInstance)>>,
    /// Host-supplied import providers (Wall 1 of the full-sandwich
    /// walls). Slot `0` is the reserved "null provider" sentinel so
    /// [`HostProviderHandle`]s always compare positive on success.
    pub host_providers: Vec<Option<HostProviderEntry>>,
}

impl RuntimeState {
    fn new() -> Self {
        Self {
            runtime: Runtime::new(HostEngineWasm::new()),
            components: alloc::vec![None],
            instances: alloc::vec![None],
            host_providers: alloc::vec![None],
        }
    }

    /// Register a host provider row, returning a fresh handle. The
    /// name is stored verbatim so bind-time lookup can match on
    /// interface id.
    pub fn register_host_provider(&mut self, entry: HostProviderEntry) -> HostProviderHandle {
        let idx = self.host_providers.len();
        self.host_providers.push(Some(entry));
        #[allow(clippy::cast_possible_truncation)]
        HostProviderHandle(idx as u32)
    }

    /// Look up a registered host provider by handle.
    #[must_use]
    pub fn host_provider(&self, h: HostProviderHandle) -> Option<&HostProviderEntry> {
        self.host_providers.get(h.0 as usize).and_then(Option::as_ref)
    }

    /// Register a parsed component, returning a fresh handle.
    pub fn register_component(&mut self, component: Arc<Component>) -> ComponentHandle {
        let idx = self.components.len();
        self.components.push(Some(component));
        #[allow(clippy::cast_possible_truncation)]
        ComponentHandle(idx as u32)
    }

    /// Register an instantiated runtime instance alongside the
    /// [`Component`] it was produced from. Keeping the [`Arc`] here
    /// lets per-instance introspection exports walk the WIT surface
    /// without shelling back through [`Self::components`] on a stale
    /// handle after eviction.
    pub fn register_instance(
        &mut self,
        component: Arc<Component>,
        instance: RuntimeInstance,
    ) -> InstanceHandleGuest {
        let idx = self.instances.len();
        self.instances.push(Some((component, instance)));
        #[allow(clippy::cast_possible_truncation)]
        InstanceHandleGuest(idx as u32)
    }

    /// Look up a registered component by handle.
    pub fn component(&self, h: ComponentHandle) -> Option<&Arc<Component>> {
        self.components.get(h.0 as usize).and_then(Option::as_ref)
    }

    /// Look up the [`Component`] a registered instance was produced
    /// from. Returns `None` for a stale or null handle.
    #[must_use]
    pub fn instance_component(&self, h: InstanceHandleGuest) -> Option<&Arc<Component>> {
        self.instances
            .get(h.0 as usize)
            .and_then(Option::as_ref)
            .map(|(c, _)| c)
    }

    /// Look up a registered runtime instance by handle.
    pub fn instance_mut(&mut self, h: InstanceHandleGuest) -> Option<&mut RuntimeInstance> {
        self.instances
            .get_mut(h.0 as usize)
            .and_then(Option::as_mut)
            .map(|(_, inst)| inst)
    }
}

/// One-shot lazy container for the singleton [`RuntimeState`].
///
/// ADR-015 INV-5 (Gap D): the interior swaps from `UnsafeCell` to
/// [`RefCell`] so re-entrant calls into [`with_state`] no longer alias
/// silently — the second `borrow_mut` traps instead. The safety
/// invariant is now a runtime-checked one rather than a doc-comment
/// convention; see the fn-level docs on [`with_state`] for what the
/// trap looks like.
struct GlobalState {
    inner: RefCell<Option<RuntimeState>>,
}

// SAFETY: wasm32-unknown-unknown is single-threaded. RefCell itself is
// !Sync, but the singleton lives in a static so the compiler wants a
// Sync bound; the manual impl asserts the target's single-thread
// property. (The Gap-D fix moved the aliasing check from an
// UnsafeCell-shaped doc-comment convention to RefCell's runtime borrow
// tracking — the Sync claim is unchanged, only the aliasing check is
// enforced.)
unsafe impl Sync for GlobalState {}

static GLOBAL: GlobalState = GlobalState {
    inner: RefCell::new(None),
};

/// Borrow the singleton [`RuntimeState`], initialising it on first use.
///
/// # Panics / traps
///
/// ADR-015 INV-5: if a call to [`with_state`] is already live and a
/// second [`with_state`] call reaches this function (a re-entrant
/// entry from a host-driven dispatch back into a guest export while
/// the outer borrow is still on the stack), [`RefCell::try_borrow_mut`]
/// fails and the fn traps via `panic!` — which the wasm32 codegen
/// lowers to `unreachable`.
///
/// Previously (`UnsafeCell` shape) the same sequence would silently
/// alias the mutable reference, producing undefined behaviour that
/// the runtime-guest's leaf-call convention held together by
/// convention only. See [`docs/reentrancy-audit.md`](../../../docs/reentrancy-audit.md)
/// §6 Gap D and
/// [`docs/decisions/ADR-015-reentrancy-invariants.md`](../../../docs/decisions/ADR-015-reentrancy-invariants.md)
/// §D-1 INV-5 for the rule cited.
pub fn with_state<R>(f: impl FnOnce(&mut RuntimeState) -> R) -> R {
    let mut slot = GLOBAL.inner.try_borrow_mut().expect(
        "wasmcm-runtime-guest: re-entrant call into with_state detected \
         (ADR-015 INV-5 / audit Gap D). A host-driven callback re-entered a \
         guest export while an outer with_state borrow was still on the \
         stack — this would previously have aliased the UnsafeCell interior. \
         Route the callback through the leaf host_func_registry singleton \
         rather than the higher-level exports that reach with_state.",
    );
    if slot.is_none() {
        *slot = Some(RuntimeState::new());
    }
    f(slot.as_mut().expect("just initialised"))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    /// Slot 0 is the reserved null sentinel; the first registered
    /// provider must land at slot 1 so downstream `HostProviderHandle`
    /// values are always positive.
    #[test]
    fn host_provider_registration_reserves_slot_zero() {
        let mut state = RuntimeState::new();
        assert_eq!(state.host_providers.len(), 1, "sentinel slot present");
        assert!(state.host_providers[0].is_none(), "slot 0 is null sentinel");
        let handle = state.register_host_provider(HostProviderEntry {
            name: alloc::string::String::from("wasip2:host/primitives@0.1.0"),
            num_funcs: 4,
        });
        assert_eq!(handle.0, 1, "first real slot is 1");
        let looked_up = state.host_provider(handle).expect("registered");
        assert_eq!(looked_up.name, "wasip2:host/primitives@0.1.0");
        assert_eq!(looked_up.num_funcs, 4);
        // Null handle returns None.
        assert!(state.host_provider(HostProviderHandle(0)).is_none());
    }

    /// Two registrations produce distinct handles and both stay
    /// resolvable.
    #[test]
    fn host_provider_registrations_distinct() {
        let mut state = RuntimeState::new();
        let a = state.register_host_provider(HostProviderEntry {
            name: alloc::string::String::from("iface:a"),
            num_funcs: 1,
        });
        let b = state.register_host_provider(HostProviderEntry {
            name: alloc::string::String::from("iface:b"),
            num_funcs: 2,
        });
        assert_ne!(a.0, b.0, "distinct handles");
        assert_eq!(state.host_provider(a).unwrap().name, "iface:a");
        assert_eq!(state.host_provider(b).unwrap().name, "iface:b");
    }
}
