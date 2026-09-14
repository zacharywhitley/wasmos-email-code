//! Guest-side registry for `HostEngineWasm::create_host_func`
//! closures.
//!
//! Wall 8 of the full-sandwich walls: when the runtime asks the guest
//! engine to synthesise a core-engine func handle backed by a Rust
//! closure (via [`wasmcm_host_api::HostEngine::create_host_func`]),
//! the guest needs somewhere to stash the closure until the host
//! invokes it later through the `wasmcm_dispatch_host_func` export.
//! This module is that stash.
//!
//! # Why a separate singleton
//!
//! [`crate::runtime_state::with_state`] already owns a mutable borrow
//! of the [`crate::runtime_state::RuntimeState`] for the duration of
//! every high-level guest export. `create_host_func` is called from
//! *inside* that borrow (through `Runtime::mint_host_callback_handle`
//! → `HostEngine::create_host_func`). Re-entering `with_state` from
//! the engine would alias the already-active `&mut RuntimeState`, so
//! this registry lives on its own [`UnsafeCell`]-guarded singleton
//! with an independent borrow scope.
//!
//! # Callback id discipline
//!
//! Id 0 is reserved as the "no such callback" sentinel — every real
//! registration returns a positive id. Ids are dense and only ever
//! grow: `HostEngineWasm::create_host_func` does not offer a "release
//! this synthesized func" operation at this milestone (the runtime
//! creates each synthesised func once per binding, and the guest
//! instance's lifetime bounds the registry's peak occupancy).

use alloc::vec::Vec;
use core::cell::UnsafeCell;

use wasmcm_host_api::engine::HostFuncCallback;

/// The registry itself.
struct HostFuncTable {
    slots: Vec<Option<HostFuncCallback>>,
}

impl HostFuncTable {
    const fn new() -> Self {
        Self { slots: Vec::new() }
    }

    fn insert(&mut self, cb: HostFuncCallback) -> u64 {
        if self.slots.is_empty() {
            // Reserve slot 0 as the null sentinel.
            self.slots.push(None);
        }
        let id = self.slots.len();
        self.slots.push(Some(cb));
        #[allow(clippy::cast_possible_truncation)]
        {
            id as u64
        }
    }

    fn get(&self, id: u64) -> Option<&HostFuncCallback> {
        let idx = usize::try_from(id).ok()?;
        self.slots.get(idx).and_then(Option::as_ref)
    }
}

struct GlobalTable {
    inner: UnsafeCell<HostFuncTable>,
}

// SAFETY: wasm32-unknown-unknown is single-threaded.
unsafe impl Sync for GlobalTable {}

static TABLE: GlobalTable = GlobalTable {
    inner: UnsafeCell::new(HostFuncTable::new()),
};

/// Register `callback` and return the freshly-assigned callback id.
///
/// The returned id is guaranteed non-zero.
///
/// # Safety
///
/// Single-threaded target — the caller must not re-enter this module
/// while holding a `&mut` borrow of the underlying table. In practice
/// this is trivially satisfied: `HostEngineWasm::create_host_func`
/// calls in, obtains an id, and releases before the extern
/// `host_create_host_func` is invoked.
pub unsafe fn register(callback: HostFuncCallback) -> u64 {
    let table = &mut *TABLE.inner.get();
    table.insert(callback)
}

/// Drop every registered callback and reset the table to its empty
/// state (no slots, no reserved sentinel — the next
/// [`register`] re-inserts the sentinel).
///
/// Used by [`crate::exports::wasmcm_shutdown`] so a graceful-teardown
/// pass releases the `Arc`-owned closures the runtime accumulated
/// through `HostEngineWasm::create_host_func`. Idempotent: calling
/// twice in a row leaves the table empty the second time as well.
///
/// # Safety
///
/// Same discipline as [`register`]: single-threaded, no re-entry
/// while an outer borrow into this module is live. In practice the
/// only callers are [`register`] / [`get`] / this function, so this
/// is trivially satisfied by not calling `clear` from inside a
/// callback the table just dispatched.
pub unsafe fn clear() {
    let table = &mut *TABLE.inner.get();
    table.slots.clear();
}

/// Fetch (a clone of) the callback stored under `callback_id`.
///
/// Returns [`None`] if the id is zero, out of range, or names a slot
/// whose entry was never populated.
///
/// The `Arc` is cloned so the caller can invoke the closure without
/// keeping the registry borrow alive — invocation typically re-enters
/// the runtime and would otherwise alias the outer borrow.
///
/// # Safety
///
/// Same discipline as [`register`]: single-threaded, no re-entry
/// while an outer borrow is live. Since we clone-and-drop the borrow
/// before returning, an outer caller that invokes the returned
/// closure never observes the inner borrow.
#[must_use]
pub unsafe fn get(callback_id: u64) -> Option<HostFuncCallback> {
    let table = &*TABLE.inner.get();
    table.get(callback_id).cloned()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use alloc::sync::Arc;
    use alloc::vec;
    use wasmcm_host_api::{Error, Value};

    // Both tests here share the process-wide TABLE singleton — the
    // `clear` test drops entries a parallel `register` test would
    // have set up. Serialise via a test-only mutex (spin, because
    // this crate is #![no_std]).
    static TEST_LOCK: spin::Mutex<()> = spin::Mutex::new(());

    /// `clear` empties the table so subsequent `get` calls on the
    /// pre-clear ids miss. Companion to `wasmcm_shutdown`'s
    /// idempotency guarantee: two clears in a row leave the table
    /// empty the second time too, and never trap.
    #[test]
    fn clear_empties_the_table_and_is_idempotent() {
        let _g = TEST_LOCK.lock();
        // SAFETY: TEST_LOCK serialises the two tests in this module.
        let cb: HostFuncCallback = Arc::new(|_| Ok(vec![]));
        let id = unsafe { register(cb) };
        assert!(unsafe { get(id) }.is_some());
        unsafe { clear() };
        assert!(
            unsafe { get(id) }.is_none(),
            "cleared entries no longer visible"
        );
        // Second clear is a no-op.
        unsafe { clear() };
        assert!(unsafe { get(id) }.is_none());
        // Post-clear registration re-inserts the sentinel and hands
        // out a fresh non-zero id.
        let id2 = unsafe { register(Arc::new(|_| Ok(vec![]))) };
        assert_ne!(id2, 0);
    }

    #[test]
    fn register_returns_positive_id_and_get_round_trips() {
        let _g = TEST_LOCK.lock();
        // SAFETY: single-threaded test, no re-entry.
        let cb: HostFuncCallback = Arc::new(|args: &[Value]| -> Result<_, Error> {
            Ok(vec![args.first().copied().unwrap_or(Value::I32(0))])
        });
        let id = unsafe { register(cb) };
        assert_ne!(id, 0, "sentinel id must not be handed out");
        let looked = unsafe { get(id) }.expect("registered");
        let out = (looked)(&[Value::I32(7)]).expect("invoke");
        assert_eq!(out, vec![Value::I32(7)]);
        // Second registration returns a distinct id.
        let cb2: HostFuncCallback = Arc::new(|_| Ok(vec![]));
        let id2 = unsafe { register(cb2) };
        assert_ne!(id, id2);
        // Zero always misses.
        assert!(unsafe { get(0) }.is_none());
    }
}
