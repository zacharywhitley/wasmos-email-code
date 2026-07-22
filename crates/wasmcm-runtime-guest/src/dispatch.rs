//! Callback dispatch table.
//!
//! Kept behind a `no_std`-friendly slot vector. `wasmcm_dispatch`
//! looks up the callback by numeric id and invokes it. Callbacks are
//! registered from the guest side via
//! [`register_callback`] — the host does not participate in
//! registration; it only calls `wasmcm_dispatch(id, arg_ptr)` when
//! the core module invokes a function import.
//!
//! At M11 the runtime does not yet register any callbacks itself
//! (the M4-scope entry points do not exercise func imports through
//! the dispatcher). The table is present so a future milestone can
//! wire dispatcher callbacks with no ABI churn.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

/// A guest-side callback body. Takes the dispatch-frame arg pointer
/// and returns the dispatch-frame result pointer per
/// `docs/dispatcher-frame.md`.
pub type CallbackBody = Box<dyn FnMut(u32) -> u32 + 'static>;

struct DispatchTable {
    slots: Vec<Option<CallbackBody>>,
}

impl DispatchTable {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
        }
    }
}

struct GlobalTable {
    inner: UnsafeCell<DispatchTable>,
}

// SAFETY: single-threaded wasm32 target.
unsafe impl Sync for GlobalTable {}

static TABLE: GlobalTable = GlobalTable {
    inner: UnsafeCell::new(DispatchTable::new()),
};

/// Register `body` as the callback identified by `callback_id`.
///
/// Slot growth is on-demand. `callback_id == 0` is reserved for
/// "unused"; the host uses id 0 to signal "no callback bound" and a
/// real registration must claim a positive id.
///
/// # Panics
///
/// Panics if `callback_id == 0` (reserved sentinel) or if the id
/// exceeds `usize::MAX` on the target (32-bit wasm caps at 4 GiB
/// slots — practically unreachable).
///
/// # Safety
///
/// Callers must not re-enter the dispatch table (register while a
/// dispatch is in flight for the same id).
pub unsafe fn register_callback(callback_id: u64, body: CallbackBody) {
    assert!(callback_id != 0, "callback id 0 is reserved");
    let table = &mut *TABLE.inner.get();
    let idx = usize::try_from(callback_id).expect("callback id fits in usize");
    if table.slots.len() <= idx {
        table.slots.resize_with(idx + 1, || None);
    }
    table.slots[idx] = Some(body);
}

/// Invoke the registered callback for `callback_id`, forwarding
/// `arg_ptr`.
///
/// Returns `0` (null result pointer) if no callback is registered —
/// this matches the dispatcher-frame v1 rule for a signature with an
/// empty result frame.
///
/// # Safety
///
/// The caller (`wasmcm_dispatch`) is a leaf C ABI export. Re-entry via
/// a callback body that itself invokes another export goes through
/// the singleton state and is handled by that state's own re-entry
/// discipline.
pub unsafe fn dispatch(callback_id: u64, arg_ptr: u32) -> u32 {
    let table = &mut *TABLE.inner.get();
    let Ok(idx) = usize::try_from(callback_id) else {
        return 0;
    };
    match table.slots.get_mut(idx).and_then(|s| s.as_mut()) {
        Some(cb) => cb(arg_ptr),
        None => 0,
    }
}
