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
use wasmcm_runtime::{HostCallbackMemory, Runtime, RuntimeInstance};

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
    /// Holdout-3.5 memory-mode context, optionally attached via the
    /// WIT `host-provider.attach-memory` method (or the raw-extern
    /// `wasmcm_host_provider_attach_memory` twin). Populated on both
    /// wires means the two `wasmcm_instantiate_with_imports_v2`
    /// callsites can hand the runtime a fully-formed
    /// [`HostCallbackMemory`] on the `ImportedInstance::HostCallback`
    /// variant. Providers that never attach memory leave this `None`;
    /// the runtime falls back to `opts_derived_memory` (the
    /// canon-lower's own `opts.memory` / `opts.realloc`) in that case.
    pub memory: Option<HostCallbackMemory>,
}

/// ADR-0026 (wasmos) §Rollout F.6a — one row of the per-instance
/// grant table populated by
/// [`crate::exports::wasmcm_instantiate_with_grants_v1`].
///
/// Corresponds 1:1 to a `wasmcm_cm_host::TranslatedCap`: `name`
/// is the router-resolved cap-string (ADR-0012 wire form); `body`
/// is the router-emitted opaque payload (host-embedder-defined —
/// the wasmos runtime uses JSON `{cap_string, scope, grant_id,
/// principal}`).
///
/// Wire layout is length-prefixed so a runtime-guest that only
/// cares about names can walk grant rows without a body-side
/// schema. Encoded and stored by the runtime-guest verbatim from
/// the host; F.6b will surface both fields via a guest-facing WIT
/// import so wasm workloads can enumerate their own grants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRecord {
    /// Router-resolved cap-string.
    pub name: alloc::string::String,
    /// Router-emitted opaque body (bytes). May be empty.
    pub body: Vec<u8>,
}

/// The whole guest's runtime state.
///
/// A single instance lives in a `static`, mutated through interior
/// mutability. Not `Sync` — the wasm32-unknown-unknown target is
/// single-threaded so no synchronisation is needed. Enforced with an
/// [`core::cell::UnsafeCell`] wrapper (the module-private `GLOBAL`
/// singleton, reached through [`with_state`]).
pub struct RuntimeState {
    /// The [`Runtime`] wrapping a [`HostEngineWasm`] whose method
    /// bodies dispatch to the host imports.
    pub runtime: Runtime<HostEngineWasm>,
    /// Parsed components. Slot `0` is reserved sentinel — real
    /// [`ComponentHandle`]s always point at slot >= 1.
    pub components: Vec<Option<Arc<Component>>>,
    /// ADR-0026 (wasmos) §Rollout F.6a — per-instance grant tables.
    /// Slot `i` mirrors `instances[i]`: `Some(vec)` if the instance
    /// was created via [`crate::exports::wasmcm_instantiate_with_grants_v1`]
    /// (possibly empty vec if the grants frame carried zero rows);
    /// `None` for instances created via the pre-F.6a paths. Slot
    /// 0 is the reserved sentinel matching [`Self::instances`].
    ///
    /// Kept as a parallel vec (rather than folded into the
    /// [`Self::instances`] tuple) so pre-F.6a `register_instance`
    /// call sites don't have to synthesize an empty grants entry
    /// on every call.
    pub instance_grants: Vec<Option<Vec<GrantRecord>>>,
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
        // Wall 28d — pre-reserve capacity on the mutation-sensitive
        // Vecs. Every guest export whose Wall-27 raw-pointer-into-Vec
        // pattern captures `&mut state.instances[i]` or
        // `&mut state.host_providers[i]` (see `wit_bindings.rs:494`
        // and `exports.rs:1169`) documents an "as long as the Vec
        // does not reallocate" invariant. That invariant is
        // vulnerable to the exact pattern girder's loop-actor
        // scenario exercises: an already-parked JSPI fiber whose
        // captured pointer is now in a freed Vec buffer, because a
        // second spawn pushed and grew the Vec while the first fiber
        // was suspended. The captured pointer dangles; the resumed
        // fiber's next dereference traps `memory access out of
        // bounds` deep inside the runtime-guest interpreter.
        //
        // A future fix wraps the payload in Box for stable inner
        // addresses regardless of outer growth; this pre-reservation
        // is the minimal-diff mitigation that unblocks realistic
        // workloads without changing types. 128 slots exceeds any
        // real-world concurrent-instance count I've observed —
        // girder's loop_recv_reply peaks at 2, adopt-mode's compose
        // fixture at ~10. Bump if you hit it in practice.
        const PREALLOC: usize = 128;
        let mut components = alloc::vec::Vec::with_capacity(PREALLOC);
        components.push(None);
        let mut instances = alloc::vec::Vec::with_capacity(PREALLOC);
        instances.push(None);
        let mut instance_grants = alloc::vec::Vec::with_capacity(PREALLOC);
        instance_grants.push(None);
        let mut host_providers = alloc::vec::Vec::with_capacity(PREALLOC);
        host_providers.push(None);
        Self {
            runtime: Runtime::new(HostEngineWasm::new()),
            components,
            instances,
            instance_grants,
            host_providers,
        }
    }

    /// Register a host provider row, returning a fresh handle. The
    /// name is stored verbatim so bind-time lookup can match on
    /// interface id.
    pub fn register_host_provider(&mut self, entry: HostProviderEntry) -> HostProviderHandle {
        let idx = self.host_providers.len();
        // SAFETY: single-threaded wasm; leaf diag record.
        unsafe {
            crate::diag::record(
                crate::diag::op::HOST_PROVIDERS_PUSH,
                idx as u64,
                self.host_providers.capacity() as u64,
            );
        }
        self.host_providers.push(Some(entry));
        unsafe {
            crate::diag::record(
                crate::diag::op::HOST_PROVIDERS_PUSHED,
                self.host_providers.len() as u64,
                self.host_providers.capacity() as u64,
            );
        }
        #[allow(clippy::cast_possible_truncation)]
        HostProviderHandle(idx as u32)
    }

    /// Look up a registered host provider by handle.
    #[must_use]
    pub fn host_provider(&self, h: HostProviderHandle) -> Option<&HostProviderEntry> {
        self.host_providers
            .get(h.0 as usize)
            .and_then(Option::as_ref)
    }

    /// Attach a memory-mode context to a previously registered
    /// provider. Backs `host-provider.attach-memory` (WIT) and
    /// `wasmcm_host_provider_attach_memory` (raw-extern). Returns
    /// `false` if the handle is stale / unknown; overwriting an
    /// existing context returns `true` (documented on the WIT surface
    /// as replace-semantics).
    pub fn attach_host_provider_memory(
        &mut self,
        h: HostProviderHandle,
        mem: HostCallbackMemory,
    ) -> bool {
        let Some(slot) = self
            .host_providers
            .get_mut(h.0 as usize)
            .and_then(Option::as_mut)
        else {
            return false;
        };
        slot.memory = Some(mem);
        true
    }

    /// Register a parsed component, returning a fresh handle.
    pub fn register_component(&mut self, component: Arc<Component>) -> ComponentHandle {
        let idx = self.components.len();
        unsafe {
            crate::diag::record(
                crate::diag::op::COMPONENTS_PUSH,
                idx as u64,
                self.components.capacity() as u64,
            );
        }
        self.components.push(Some(component));
        unsafe {
            crate::diag::record(
                crate::diag::op::COMPONENTS_PUSHED,
                self.components.len() as u64,
                self.components.capacity() as u64,
            );
        }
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
        unsafe {
            crate::diag::record(
                crate::diag::op::INSTANCES_PUSH,
                idx as u64,
                self.instances.capacity() as u64,
            );
        }
        self.instances.push(Some((component, instance)));
        unsafe {
            crate::diag::record(
                crate::diag::op::INSTANCES_PUSHED,
                self.instances.len() as u64,
                self.instances.capacity() as u64,
            );
        }
        // Mirror-slot on the parallel grants vec — None because
        // this path is the pre-F.6a "no grants attached" variant.
        self.instance_grants.push(None);
        #[allow(clippy::cast_possible_truncation)]
        InstanceHandleGuest(idx as u32)
    }

    /// ADR-0026 (wasmos) §Rollout F.6a — register an instance
    /// alongside a per-instance grant table populated from the
    /// host-supplied grants frame. `grants` may be empty: that
    /// distinguishes "instantiated via the F.6a path with zero
    /// caps granted" from "instantiated via a pre-F.6a path
    /// (grants slot is `None`)".
    pub fn register_instance_with_grants(
        &mut self,
        component: Arc<Component>,
        instance: RuntimeInstance,
        grants: Vec<GrantRecord>,
    ) -> InstanceHandleGuest {
        let idx = self.instances.len();
        self.instances.push(Some((component, instance)));
        self.instance_grants.push(Some(grants));
        #[allow(clippy::cast_possible_truncation)]
        InstanceHandleGuest(idx as u32)
    }

    /// Look up the per-instance grant table by handle. Returns
    /// `None` for stale/null handles OR for instances registered
    /// via the pre-F.6a [`Self::register_instance`] path;
    /// `Some(&[])` for instances registered via
    /// [`Self::register_instance_with_grants`] with an empty
    /// grants frame.
    #[must_use]
    pub fn grants_for(&self, h: InstanceHandleGuest) -> Option<&[GrantRecord]> {
        self.instance_grants
            .get(h.0 as usize)
            .and_then(Option::as_ref)
            .map(Vec::as_slice)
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

/// Drop the singleton [`RuntimeState`], dropping every registered
/// component / instance / host-provider entry alongside the
/// [`Runtime`] + [`HostEngineWasm`] that owned them. Idempotent — a
/// second call on an already-cleared slot is a no-op.
///
/// Used by [`crate::exports::wasmcm_shutdown`] for a graceful
/// teardown pass. Subsequent calls to [`with_state`] will lazily
/// re-initialise a fresh [`RuntimeState`], though callers driving
/// through the JS loader are expected to have poisoned their handle
/// and never look at the guest again after shutdown.
///
/// # Reentrancy
///
/// If a call to [`with_state`] is already live when this fn is
/// invoked (i.e. shutdown is somehow being called from inside a
/// dispatch that itself entered `with_state`), the RefCell borrow
/// fails and this fn returns `false` without touching state. That
/// preserves ADR-015 INV-5 — a re-entrant shutdown is a no-op
/// rather than a trap so a browser-tab-close best-effort pass
/// cannot brick a suspended JSPI stack.
///
/// Returns `true` when state was dropped (or was already empty),
/// `false` when the borrow could not be acquired.
pub fn try_shutdown_state() -> bool {
    let Ok(mut slot) = GLOBAL.inner.try_borrow_mut() else {
        return false;
    };
    // `take()` drops the RuntimeState (and every Arc<Component>,
    // RuntimeInstance, HostProviderEntry, and Runtime<HostEngineWasm>
    // it owned) at the end of this scope. Leaving the RefCell as
    // `None` means the next `with_state` lazy-initialises fresh.
    let _dropped = slot.take();
    true
}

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

    use wasmcm_canonical::StringEncoding;
    use wasmcm_runtime::HostCallbackMemory;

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
            memory: None,
        });
        assert_eq!(handle.0, 1, "first real slot is 1");
        let looked_up = state.host_provider(handle).expect("registered");
        assert_eq!(looked_up.name, "wasip2:host/primitives@0.1.0");
        assert_eq!(looked_up.num_funcs, 4);
        assert!(
            looked_up.memory.is_none(),
            "Holdout-3.5 backwards-compat: a freshly registered provider carries no memory context"
        );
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
            memory: None,
        });
        let b = state.register_host_provider(HostProviderEntry {
            name: alloc::string::String::from("iface:b"),
            num_funcs: 2,
            memory: None,
        });
        assert_ne!(a.0, b.0, "distinct handles");
        assert_eq!(state.host_provider(a).unwrap().name, "iface:a");
        assert_eq!(state.host_provider(b).unwrap().name, "iface:b");
    }

    /// Holdout-3.5 backwards-compat: a provider registered without
    /// ever calling `attach-memory` must expose `memory: None` — the
    /// two `wasmcm_instantiate_with_imports_v2` callsites read this
    /// field into `ImportedInstance::HostCallback.memory` and the
    /// pre-memory-mode behaviour is precisely `None` at that field.
    #[test]
    fn provider_without_attach_memory_falls_back_to_none() {
        let mut state = RuntimeState::new();
        let h = state.register_host_provider(HostProviderEntry {
            name: alloc::string::String::from("iface:scalar-only"),
            num_funcs: 1,
            memory: None,
        });
        let entry = state.host_provider(h).expect("registered");
        assert!(entry.memory.is_none());
    }

    /// Holdout-3.5 forward-compat: after `attach_host_provider_memory`
    /// the `HostProviderEntry.memory` field flows the supplied
    /// `HostCallbackMemory` back through unchanged. Both
    /// `wasmcm_instantiate_with_imports_v2` sites read this field
    /// (WIT-native `wit_bindings.rs`, raw-extern `exports.rs`).
    #[test]
    fn provider_with_attach_memory_populates_host_callback_memory() {
        let mut state = RuntimeState::new();
        let h = state.register_host_provider(HostProviderEntry {
            name: alloc::string::String::from("iface:memory-mode"),
            num_funcs: 2,
            memory: None,
        });
        // Handles come from the *host* side — the guest never
        // interprets them, only stores + hands them back. Use the
        // documented `Handle::from_raw` inverse so we produce values
        // shaped exactly the way the WIT wire delivers them
        // (opaque `u64`).
        let expected_memory = wasmcm_host_api::MemoryHandle::from_raw(0x0000_0007_0000_0042);
        let expected_realloc = wasmcm_host_api::FuncHandle::from_raw(0x0000_0003_0000_0011);
        let mem = HostCallbackMemory {
            memory: expected_memory,
            realloc: expected_realloc,
            string_encoding: StringEncoding::Utf8,
        };
        assert!(state.attach_host_provider_memory(h, mem));
        let entry = state.host_provider(h).expect("still registered");
        let attached = entry.memory.expect("memory context attached");
        assert_eq!(attached.memory.to_raw(), expected_memory.to_raw());
        assert_eq!(attached.realloc.to_raw(), expected_realloc.to_raw());
        assert_eq!(attached.string_encoding, StringEncoding::Utf8);
    }

    /// `attach_host_provider_memory` on a null / stale handle returns
    /// `false` and does not populate any table slot. Mirrors the
    /// bounds-check the raw-extern surface performs before dispatching
    /// into `RuntimeState`.
    #[test]
    fn attach_memory_on_unknown_handle_returns_false() {
        let mut state = RuntimeState::new();
        let mem = HostCallbackMemory {
            memory: wasmcm_host_api::MemoryHandle::from_raw(1),
            realloc: wasmcm_host_api::FuncHandle::from_raw(2),
            string_encoding: StringEncoding::Utf8,
        };
        assert!(
            !state.attach_host_provider_memory(HostProviderHandle(0), mem),
            "null handle rejected"
        );
        assert!(
            !state.attach_host_provider_memory(HostProviderHandle(99), mem),
            "out-of-range handle rejected"
        );
    }

    /// `attach-memory` may be called more than once — the WIT surface
    /// documents replace-semantics. Verify the second call overwrites
    /// the first.
    #[test]
    fn attach_memory_replaces_prior_context() {
        let mut state = RuntimeState::new();
        let h = state.register_host_provider(HostProviderEntry {
            name: alloc::string::String::from("iface:re-attach"),
            num_funcs: 1,
            memory: None,
        });
        let first = HostCallbackMemory {
            memory: wasmcm_host_api::MemoryHandle::from_raw(0xAA),
            realloc: wasmcm_host_api::FuncHandle::from_raw(0xBB),
            string_encoding: StringEncoding::Utf8,
        };
        let second = HostCallbackMemory {
            memory: wasmcm_host_api::MemoryHandle::from_raw(0xCC),
            realloc: wasmcm_host_api::FuncHandle::from_raw(0xDD),
            string_encoding: StringEncoding::Utf16,
        };
        assert!(state.attach_host_provider_memory(h, first));
        assert!(state.attach_host_provider_memory(h, second));
        let attached = state.host_provider(h).unwrap().memory.unwrap();
        assert_eq!(attached.memory.to_raw(), 0xCC);
        assert_eq!(attached.realloc.to_raw(), 0xDD);
        assert_eq!(attached.string_encoding, StringEncoding::Utf16);
    }

    /// `try_shutdown_state` clears the singleton, and re-entering
    /// `with_state` after a shutdown lazily materialises a fresh one
    /// — so `wasmcm_shutdown` is idempotent (safe to call twice) and
    /// leaves the guest in a state consistent with a boot that never
    /// ran an export.
    #[test]
    fn shutdown_clears_singleton_and_is_idempotent() {
        // First `with_state` initialises. Register a provider so the
        // state carries something we can observe getting cleared.
        with_state(|state| {
            state.register_host_provider(HostProviderEntry {
                name: alloc::string::String::from("iface:will-be-cleared"),
                num_funcs: 1,
                memory: None,
            });
            assert!(state.host_providers.len() > 1);
        });
        assert!(try_shutdown_state(), "shutdown when idle should succeed");
        // Second call is a no-op — the slot is already None. Still
        // returns true (the borrow succeeded; there was just nothing
        // to drop).
        assert!(try_shutdown_state(), "second shutdown is a no-op success");
        // A follow-up with_state re-lazy-initialises to a clean state.
        with_state(|state| {
            assert_eq!(
                state.host_providers.len(),
                1,
                "post-shutdown state is a fresh RuntimeState — only the null sentinel is present"
            );
            assert_eq!(state.components.len(), 1);
            assert_eq!(state.instances.len(), 1);
        });
        // Clean up so a follow-up test sees the same fresh-init shape.
        assert!(try_shutdown_state());
    }
}
