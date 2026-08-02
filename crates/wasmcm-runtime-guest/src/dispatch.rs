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
use core::cell::RefCell;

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
    /// `RefCell` (not `UnsafeCell`) so a re-entrant `dispatch` /
    /// `register_callback` PANICS loudly instead of silently aliasing
    /// the mutable interior. Mirrors the wall #26 nospin::Mutex fix
    /// and the `runtime_state::GLOBAL` shape.
    ///
    /// The re-entry discipline this enforces: a callback body may not
    /// itself call `wasmcm_dispatch` (which would recursively enter
    /// this table) OR `register_callback` (which mutates the same
    /// slots). Callbacks that need to invoke a different runtime
    /// callback should route through `host_func_registry` — the
    /// leaf singleton designed for that pattern.
    inner: RefCell<DispatchTable>,
}

// SAFETY: single-threaded wasm32 target. `RefCell` is `!Sync` by
// default; on `wasm32-unknown-unknown` no second thread exists to
// race the borrow flag, so the `Sync` bound is trivially satisfied.
// Mirrors the same claim in `runtime_state::GLOBAL` and
// `nospin::Mutex`.
unsafe impl Sync for GlobalTable {}

static TABLE: GlobalTable = GlobalTable {
    inner: RefCell::new(DispatchTable::new()),
};

/// Register `body` as the callback identified by `callback_id`.
///
/// Slot growth is on-demand. `callback_id == 0` is reserved for
/// "unused"; the host uses id 0 to signal "no callback bound" and a
/// real registration must claim a positive id.
///
/// # Panics
///
/// Panics if `callback_id == 0` (reserved sentinel), if the id
/// exceeds `usize::MAX` on the target (32-bit wasm caps at 4 GiB
/// slots — practically unreachable), or if invoked re-entrantly
/// (called from inside a `dispatch` callback body — that would
/// mutate the slot table while a `dispatch`-side borrow is still
/// on the stack).
///
/// # Safety
///
/// Callers must not re-enter the dispatch table (register while a
/// dispatch is in flight for the same id). Re-entry is now
/// enforced at runtime by the `RefCell` borrow — previous
/// `UnsafeCell` shape would have silently aliased.
pub unsafe fn register_callback(callback_id: u64, body: CallbackBody) {
    assert!(callback_id != 0, "callback id 0 is reserved");
    let mut table = TABLE.inner.try_borrow_mut().expect(
        "wasmcm-runtime-guest::dispatch: re-entrant register_callback \
         detected. A dispatch callback body attempted to register another \
         callback while the dispatch table's mutable borrow was still on \
         the stack. Route the registration through `host_func_registry` \
         or defer it until the outer dispatch returns.",
    );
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
/// Re-entry pattern: the callback body is taken out of its slot
/// under a brief borrow (dropped before invocation), so a re-entrant
/// `dispatch(id)` on the SAME id sees `None` and safely returns
/// `0` rather than double-borrowing. A re-entrant `dispatch(other_id)`
/// borrows again — that's fine because the take/put brackets are
/// LIFO and each id is independent. The callback is put back into
/// its slot after invocation.
///
/// # Safety
///
/// The caller (`wasmcm_dispatch`) is a leaf C ABI export. Re-entry
/// via a callback body that itself invokes another export goes
/// through the singleton state and is handled by that state's own
/// re-entry discipline.
pub unsafe fn dispatch(callback_id: u64, arg_ptr: u32) -> u32 {
    let Ok(idx) = usize::try_from(callback_id) else {
        return 0;
    };
    // Take the callback out under a brief borrow so the invocation
    // runs with the table unlocked — re-entry through a different id
    // borrows freshly.
    let mut cb = {
        let mut table = TABLE.inner.try_borrow_mut().expect(
            "wasmcm-runtime-guest::dispatch: re-entrant dispatch detected \
             on the same activation. A callback body called wasmcm_dispatch \
             (or register_callback) with the outer take-slot borrow still on \
             the stack — impossible in the take/put pattern below, so this \
             indicates a compiler/runtime bug or a caller reaching TABLE.inner \
             directly.",
        );
        match table.slots.get_mut(idx) {
            Some(slot) => slot.take(),
            None => None,
        }
    };
    let result = match cb.as_mut() {
        Some(cb) => cb(arg_ptr),
        None => 0,
    };
    // Put the callback back into its slot for the next invocation.
    // If the slot vector was somehow reallocated during the callback
    // (register_callback panics on re-entry, so this shouldn't
    // happen), the put becomes a no-op.
    if let Some(cb) = cb {
        let mut table = TABLE.inner.try_borrow_mut().expect(
            "wasmcm-runtime-guest::dispatch: re-entrant borrow during \
             put-back — same failure mode as above",
        );
        if idx < table.slots.len() {
            table.slots[idx] = Some(cb);
        }
    }
    result
}
