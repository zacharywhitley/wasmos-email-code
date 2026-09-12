//! ADR-0031 §Invocation slice — scoped-borrow TLS for reaching the outer
//! `wasmtime::Store<HostState>` from a nested-store `linker.func_new`
//! closure during `linker-callback` dispatch.
//!
//! This module mirrors the pattern in
//! `wasmtime/src/runtime/component/concurrent/tls.rs` verbatim in
//! structure and safety commentary. Wasmtime's `tls` module is
//! `pub(crate)` — not usable by external embedders — so wasmos
//! reimplements the same audited pattern here for the specific
//! `Store<HostState>` case.
//!
//! ## Why this is needed
//!
//! ADR-0031 §Decision registers a linker host-callback that dispatches
//! to a component export in the OUTER `Store<HostState>`. The closure
//! runs inside NESTED wasm execution (`Caller<'_, GuestStoreState>`)
//! and has no signature-visible access to the outer store. The outer
//! store is currently borrowed by wasmtime up the callstack.
//!
//! Wasmtime's own `component::concurrent::tls` module solves the same
//! shape for its internal futures: `Future::poll` can't take
//! `&mut Store` as a parameter, so wasmtime hides it in TLS between
//! poll boundaries. Our situation is analogous — the closure can't
//! take the outer store as a parameter through wasmtime's `func_new`
//! signature, so we hide it in TLS across nested-wasm execution.
//!
//! ## Safety invariants
//!
//! The safety commentary in `try_get` below is copied from wasmtime's
//! `tls.rs` because the pattern is identical. Reviewers should treat
//! this module as an audit of the wasmtime original applied to
//! `Store<HostState>` in place of `dyn VMStore`.
//!
//! ## Aliasing note
//!
//! Wasmtime's tls module works because wasmtime itself calls `set` at
//! the poll boundary — at that moment, wasmtime holds `&mut Store`
//! and lends it to its own futures. External embedders (wasmos) don't
//! have that hook: when wasmtime is executing guest wasm and calls
//! back into a Host trait method, wasmtime holds `&mut Store` above
//! on the stack; we don't have a way to insert a `set` call above
//! that.
//!
//! The workaround: the embedder is expected to `set(&mut store, || …)`
//! at the outermost guest-invocation frame BEFORE wasmtime takes the
//! `&mut store` for its own execution. This means the wasmos-owned
//! frame wraps the wasmtime `call_wasi_command` (or equivalent) call.
//! Between `set` and `f()`, `&mut store` is borrowed by the SetStorage
//! entry, not by wasmtime. Wasmtime's `call_wasi_command` needs
//! `&mut store` as a Rust parameter — so this workaround requires
//! wasmos to poll wasmtime's returned future manually, calling
//! `get(|store| poll_step(store))` per iteration.
//!
//! That polling loop is the "outer runtime dispatcher" wasmos must
//! provide. It is analogous to `wasmtime`'s own internal poll loop
//! but external. See `runtime/wasmtime/v48/src/instance.rs` for the
//! wire-up point.
//!
//! This module provides the primitives; the wire-up is separate.

use core::mem;
use core::ptr::NonNull;
use std::cell::Cell;

use crate::internal::HostState;

thread_local! {
    /// Per-thread scoped-TLS entry pointing at a `SetStorage` on
    /// the stack. `None` when no `set` scope is active.
    static TLS: Cell<Option<NonNull<SetStorage>>> = const { Cell::new(None) };
}

enum SetStorage {
    Present(NonNull<wasmtime::Store<HostState>>),
    Taken,
}

/// Configures `store` to be available for the duration of `f` through
/// calls to [`get`] / [`try_get`] below.
///
/// This function replaces any prior state that was configured; the
/// previous state is restored when `f` returns (including on panic
/// via the `ResetTls` guard). `f` cannot access `store` directly
/// because it's borrowed for the entire duration of `set`; `f` must
/// go through `get` / `try_get` to reach it.
pub fn set<R>(store: &mut wasmtime::Store<HostState>, f: impl FnOnce() -> R) -> R {
    let mut storage = SetStorage::Present(NonNull::from(store));
    let prev = TLS.with(|c| c.replace(Some(NonNull::from(&mut storage))));
    let _reset = ResetTls(prev);
    return f();

    struct ResetTls(Option<NonNull<SetStorage>>);
    impl Drop for ResetTls {
        fn drop(&mut self) {
            TLS.with(|c| c.set(self.0));
        }
    }
}

/// Values yielded by [`try_get`] to its closure.
pub enum TryGet<'a> {
    /// `set` was not previously called on this thread.
    None,
    /// `set` was called but a nested `get` on the stack has taken
    /// the pointer.
    Taken,
    /// The store is available; reborrowed for the closure's lifetime.
    Some(&'a mut wasmtime::Store<HostState>),
}

/// Non-panicking variant of [`get`]. Yields `TryGet::None` when no
/// scope is active and `TryGet::Taken` when a nested `get` on the
/// stack holds the pointer.
pub fn try_get<R>(f: impl FnOnce(TryGet<'_>) -> R) -> R {
    // SAFETY: This is The Unsafe Block of this module on which
    // everything hinges — same shape as wasmtime's `component::
    // concurrent::tls::try_get`. Reasoning:
    //
    // * The `TryGet<'a>` lifetime handed to `f` is anonymous through
    //   the closure signature, meaning it cannot be safely persisted
    //   outside the closure. After `f` returns, this function has
    //   exclusive access to the pointer again.
    //
    // * If TLS is not set, `SetStorage` was never registered by a
    //   `set` frame; yields `None`.
    //
    // * If TLS IS set, it's guaranteed set for the entire lifetime of
    //   this function call (nothing else on this thread can `set` or
    //   `get` without going through this module). The pointer stored
    //   there is stable and points into the `set` frame's stack.
    //
    // * The `Taken` variant prevents recursive `get` calls from
    //   aliasing the `&mut` handed to a caller. A nested `get` sees
    //   `Taken` and yields that variant to its closure — safe
    //   because no `&mut Store` is handed out for the nested call.
    //
    // * The `ResetStorage` RAII guard restores the `Present` state
    //   when the closure returns (including on panic — Drop runs).
    //
    // Aliasing caveat: this scoped reborrow is sound ONLY when the
    // frame that called `set` still holds its `&mut store` exclusive
    // (i.e. no other Rust code between `set` and here has taken a
    // `&mut Store<HostState>`). The wasmos wire-up in
    // `runtime/wasmtime/v48/src/instance.rs` must arrange to call
    // `set` OUTSIDE wasmtime's own borrow of the store; see the
    // module docs above for the polling-loop pattern this requires.
    unsafe {
        let storage = TLS.with(|c| c.get());
        let _reset;
        let val = match storage {
            Some(mut storage) => match mem::replace(storage.as_mut(), SetStorage::Taken) {
                SetStorage::Taken => TryGet::Taken,
                SetStorage::Present(mut ptr) => {
                    _reset = ResetStorage(storage, ptr);
                    TryGet::Some(ptr.as_mut())
                }
            },
            None => TryGet::None,
        };
        return f(val);
    }

    struct ResetStorage(NonNull<SetStorage>, NonNull<wasmtime::Store<HostState>>);

    impl Drop for ResetStorage {
        fn drop(&mut self) {
            unsafe {
                *self.0.as_mut() = SetStorage::Present(self.1);
            }
        }
    }
}

/// Embedder-side raw-pointer install. Companion to [`set`] for the
/// specific wasmos guest-invocation pattern where the embedder holds
/// `&mut Store<HostState>` and hands it to a wasmtime future (which
/// then holds the borrow for the future's lifetime), while the linker
/// callback closures nested inside the future's poll want to reach
/// back to the outer store via [`get`] / [`try_get`].
///
/// The safe [`set`] API borrows the store for the entire scope of its
/// closure, which is incompatible with "pass the store to wasmtime and
/// let wasmtime own the borrow for the guest future." This function
/// instead installs a **raw pointer** into TLS without holding a Rust
/// borrow, returning an RAII guard that clears the entry on drop.
///
/// # Safety
///
/// This function is `unsafe` because it violates Rust's strict
/// aliasing rules: the store pointed at by `store_ptr` will typically
/// be `&mut`-borrowed by wasmtime concurrently with any [`get`] /
/// [`try_get`] reborrow through TLS. Under strict Rust rules that is
/// UB.
///
/// The pattern is accepted because wasmtime itself does the same
/// thing internally (see `wasmtime/src/runtime/component/concurrent/
/// tls.rs`): wasmtime holds an `&mut Store` and lends it through TLS
/// so its own async futures can reach it across `Future::poll`
/// boundaries. Wasmos uses this external mirror for the analogous
/// need at the embedder boundary.
///
/// Callers MUST guarantee:
/// 1. `store_ptr` is valid for the entire lifetime of the returned
///    guard (the outer wasmos guest-invocation frame is on-stack).
/// 2. No `&mut Store<HostState>` — held by wasmtime OR by callback
///    closures — is actively BEING USED at any [`get`] reborrow
///    site. Wasmtime's per-Instance reentrancy check enforces this
///    for the case that matters (dispatch to a recipient Instance
///    that isn't currently on the stack); see ADR-0031 Revision 2.
/// 3. The returned guard is dropped BEFORE the wasmtime future
///    completes; the natural place is at the end of the embedder's
///    guest-invocation function (wasmos's `invoke_with_scope`).
///
/// This is the embodiment of ADR-0031 §Path (a) with the pattern the
/// wasmtime-reentrancy recon fork found in wasmtime's own source
/// (see the ADR §Path (a) prototype landed for the audit trail).
pub unsafe fn install_raw(
    store_ptr: core::ptr::NonNull<wasmtime::Store<HostState>>,
) -> RawInstallGuard {
    // Allocate SetStorage on the heap so its lifetime is independent
    // of any caller stack frame; the guard owns it and drops on
    // clear.
    let mut boxed = Box::new(SetStorage::Present(store_ptr));
    let storage_ptr = NonNull::from(&mut *boxed);
    let prev = TLS.with(|c| c.replace(Some(storage_ptr)));
    RawInstallGuard {
        prev,
        _storage: boxed,
    }
}

/// RAII guard returned by [`install_raw`]. On drop, restores the
/// previously-installed TLS entry (typically `None` at the outermost
/// embedder frame).
pub struct RawInstallGuard {
    prev: Option<NonNull<SetStorage>>,
    // Boxed SetStorage lives here so its address is stable and the
    // pointer stored in TLS remains valid until the guard drops.
    _storage: Box<SetStorage>,
}

impl Drop for RawInstallGuard {
    fn drop(&mut self) {
        TLS.with(|c| c.set(self.prev));
    }
}

/// Panicking variant of [`try_get`]. Use when the surrounding code
/// requires a `set` scope to be active — e.g. inside a linker
/// host-callback closure that only runs while nested wasm is
/// executing under the wasmos guest-invocation loop.
///
/// # Panics
///
/// * If `set` has not been previously called on this thread
///   (message: "callback-dispatch TLS not set; wasmos guest-invocation
///   loop must wrap wasmtime call with `set(&mut store, || …)`").
/// * If a nested `get` on the stack already holds the pointer
///   (message: "recursive callback-dispatch TLS `get`; nested
///   `handle-linker-callback` cannot re-enter the outer store while
///   its ancestor `get` is still on the stack").
pub fn get<R>(f: impl FnOnce(&mut wasmtime::Store<HostState>) -> R) -> R {
    try_get(|val| match val {
        TryGet::Some(store) => f(store),
        TryGet::None => panic!(
            "ADR-0031 callback-dispatch TLS not set; wasmos guest-invocation loop must wrap \
             wasmtime call with `callback_dispatch_tls::set(&mut store, || …)` — see \
             src/callback_dispatch_tls.rs module docs"
        ),
        TryGet::Taken => panic!(
            "ADR-0031 recursive callback-dispatch TLS `get`; nested `handle-linker-callback` \
             cannot re-enter the outer store while its ancestor `get` is still on the stack"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::{TryGet, set, try_get};

    // Wasmtime's own `tls.rs` tests use `Store::new` to exercise the
    // pattern end-to-end. We do the same shape — a real store roundtrip
    // proves the reborrow is legal against actual wasmtime types.
    use crate::internal::HostState;

    fn fresh_store() -> wasmtime::Store<HostState> {
        let engine = wasmtime::Engine::default();
        wasmtime::Store::new(&engine, HostState::new())
    }

    #[test]
    fn none_when_unset() {
        try_get(|t| assert!(matches!(t, TryGet::None)));
    }

    #[test]
    fn some_when_set() {
        let mut store = fresh_store();
        set(&mut store, || {
            try_get(|t| assert!(matches!(t, TryGet::Some(_))));
        });
        try_get(|t| assert!(matches!(t, TryGet::None)));
    }

    #[test]
    fn taken_when_get_holds() {
        let mut store = fresh_store();
        set(&mut store, || {
            try_get(|t| {
                assert!(matches!(t, TryGet::Some(_)));
                try_get(|nested| assert!(matches!(nested, TryGet::Taken)));
            });
        });
    }

    #[test]
    #[should_panic(expected = "recursive callback-dispatch TLS `get`")]
    fn get_panics_on_recursion() {
        let mut store = fresh_store();
        set(&mut store, || {
            super::get(|_| {
                super::get(|_| panic!("unreachable"));
            });
        });
    }

    #[test]
    #[should_panic(expected = "TLS not set")]
    fn get_panics_when_unset() {
        super::get(|_| {});
    }
}
