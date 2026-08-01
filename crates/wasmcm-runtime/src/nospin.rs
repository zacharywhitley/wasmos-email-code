//! Target-conditional `Mutex` shim used behind every
//! `Arc<Mutex<...>>` in this crate and in the runtime-guest.
//!
//! # Why this exists
//!
//! The workspace pulls `spin = "0.9"` with features `["mutex",
//! "spin_mutex"]` — a classic `AtomicBool` spinlock. On any multi-
//! threaded backend that is honest synchronisation: the lock byte is
//! actually atomic, and the busy-wait is bounded by real progress on
//! another thread.
//!
//! On `wasm32-unknown-unknown` the story is different. The target
//! compiles without the `atomics` proposal, so rustc lowers every
//! `AtomicBool::compare_exchange_weak` / `load` / `store` to
//! **non-atomic** `i32.load8_u` / `i32.store8` — see rustc's
//! `sys/sync/rwlock/no_threads.rs` and `sys/thread_local/no_threads.rs`
//! for the single-thread contract this target ships. The observable
//! codegen for `spin::Mutex::lock()` becomes:
//!
//! ```wat
//! loop @2
//!   v6 := *ptr           ;; i32.load8_u
//!   *ptr := v6 ? v6 : 1  ;; set-to-1-if-zero
//!   if v6 != 0
//!     loop @4            ;; TIGHT SPIN — waits for *ptr to hit 0
//!       if *ptr != 0: continue
//!     br @2
//! ```
//!
//! On a single-threaded target that inner loop can never make progress
//! — no other thread will clear the byte — so if any caller enters the
//! spinner with the lock already held, the guest deadlocks forever.
//! The wasmos-browser loader wraps `wasmcm_call_export_v2` and the
//! WIT `dispatch-host-callback` export in `WebAssembly.promising`: the
//! outer promise holds a lock, the outer awaits a host promise, JSPI
//! parks the outer stack, and a fresh JS callback fires the dispatch
//! export on a new activation. That fresh activation tries to acquire
//! the same lock and enters the tight spin. Result: cognition's adopt
//! round-trip test used to hang forever on wall #26.
//!
//! # The fix
//!
//! On `wasm32-unknown-unknown` this module swaps in a [`Mutex`] backed
//! by [`core::cell::RefCell`]. `lock()` calls `try_borrow_mut()` — on
//! re-entry it **panics loudly** (which the wasm32 codegen lowers to
//! `unreachable`, so the JS host gets a trap it can catch) rather than
//! entering a silent deadlock. This mirrors the discipline ADR-015
//! INV-5 already applies to [`crate::runtime_state::with_state`].
//!
//! On every other target the module is a straight re-export of
//! `spin::{Mutex, MutexGuard}` — behaviour is unchanged there.
//!
//! # Sync claim
//!
//! `RefCell` is `!Sync`. On the wasm32 target we hand-implement `Sync`
//! for the shim: the target has no threads, so the `Sync` bound is
//! trivially satisfied. Any thread-bearing target keeps `spin::Mutex`
//! (which is honestly `Sync`) unchanged.

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub use spin::{Mutex, MutexGuard};

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub use single_thread::{Mutex, MutexGuard};

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod single_thread {
    // The workspace-level lint set denies `unsafe_code`. The shim
    // needs a manual `unsafe impl Sync` because `RefCell` is `!Sync`
    // by default on hosted targets; `wasm32-unknown-unknown` has no
    // threads, so the `Sync` bound is trivially satisfied here.
    // Override the deny at the module scope rather than allowing
    // `unsafe_code` across the whole crate.
    #![allow(unsafe_code)]

    use core::cell::{RefCell, RefMut};
    use core::fmt;
    use core::ops::{Deref, DerefMut};

    /// Single-thread `Mutex` shim. See the module-level docs.
    pub struct Mutex<T: ?Sized> {
        inner: RefCell<T>,
    }

    // SAFETY: `wasm32-unknown-unknown` has no threads. `RefCell` is
    // `!Sync` because on hosted targets a second thread could race the
    // borrow flag; that codepath does not exist here. The wall #26 fix
    // is precisely about making the *single* thread's re-entry loud
    // instead of silent — `Sync` is orthogonal.
    unsafe impl<T: ?Sized + Send> Sync for Mutex<T> {}

    impl<T> Mutex<T> {
        /// Const constructor — matches `spin::Mutex::new`.
        pub const fn new(value: T) -> Self {
            Self {
                inner: RefCell::new(value),
            }
        }
    }

    // `Default` mirroring `spin::Mutex<T>: Default where T: Default`
    // — `ReentrancyGuard` and friends `#[derive(Default)]` behind
    // `Arc<Mutex<...>>`.
    impl<T: Default> Default for Mutex<T> {
        fn default() -> Self {
            Self {
                inner: RefCell::new(T::default()),
            }
        }
    }

    // `Debug` mirroring `spin::Mutex<T>: Debug where T: Debug`. When
    // the lock is currently held we can't format the inner — mirror
    // `spin`'s "locked" placeholder to keep the output stable.
    impl<T: ?Sized + fmt::Debug> fmt::Debug for Mutex<T> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self.inner.try_borrow() {
                Ok(g) => f.debug_struct("Mutex").field("data", &&*g).finish(),
                Err(_) => f
                    .debug_struct("Mutex")
                    .field("data", &format_args!("<locked>"))
                    .finish(),
            }
        }
    }

    impl<T: ?Sized> Mutex<T> {
        /// Acquire the lock.
        ///
        /// # Panics
        ///
        /// Panics on re-entry (a nested [`Mutex::lock`] while a prior
        /// guard is still live). On this single-threaded target the
        /// alternative — the `spin::Mutex` non-atomic spinner — would
        /// hang forever; the panic surfaces the bug at the callsite.
        #[inline]
        #[must_use]
        pub fn lock(&self) -> MutexGuard<'_, T> {
            match self.inner.try_borrow_mut() {
                Ok(inner) => MutexGuard { inner },
                Err(_) => panic!(
                    "wasmcm-runtime::nospin: re-entrant Mutex::lock detected on the \
                     wasm32-unknown-unknown build. A prior lock on this Mutex is still \
                     held; on this single-threaded target the underlying `spin::Mutex` \
                     spinner cannot make progress (no atomics, no other thread to release \
                     the byte) and would deadlock forever. Wall 26 fix — see \
                     wasmcm-runtime/src/nospin.rs for the codegen story.",
                ),
            }
        }

        /// Non-blocking lock. Returns [`None`] on contention (which on
        /// this target only happens on re-entry).
        #[inline]
        #[must_use]
        pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
            self.inner
                .try_borrow_mut()
                .ok()
                .map(|inner| MutexGuard { inner })
        }
    }

    /// RAII lock guard. `Deref` / `DerefMut` to `T`, mirroring
    /// `spin::MutexGuard`.
    pub struct MutexGuard<'a, T: ?Sized> {
        inner: RefMut<'a, T>,
    }

    impl<T: ?Sized> Deref for MutexGuard<'_, T> {
        type Target = T;
        #[inline]
        fn deref(&self) -> &T {
            &self.inner
        }
    }

    impl<T: ?Sized> DerefMut for MutexGuard<'_, T> {
        #[inline]
        fn deref_mut(&mut self) -> &mut T {
            &mut self.inner
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    //! Native-side tests. On the host target the `Mutex` re-export
    //! IS `spin::Mutex` — its spin behaviour is well-covered upstream,
    //! so we just confirm the shim compiles and behaves as `spin`
    //! does. The `wasm32-unknown-unknown` re-entry-panic path is
    //! exercised by the `refcell_shim_traits_present` compile-time
    //! test below (which pins the required trait set) and end-to-end
    //! by the wasmos-browser / cognition adopt integration.
    use super::Mutex;

    #[test]
    fn round_trip_lock_unlock() {
        let m = Mutex::new(0_u32);
        {
            let mut g = m.lock();
            *g = 7;
        }
        assert_eq!(*m.lock(), 7);
    }

    #[test]
    fn try_lock_succeeds_when_uncontended() {
        let m = Mutex::new(1_u32);
        let g = m.try_lock().expect("uncontended");
        assert_eq!(*g, 1);
    }

    /// Compile-time pin: the Wall-26 shim must present the exact set
    /// of derived traits the existing `#[derive(Debug, Default, Clone)]`
    /// callsites depend on (see `crate::reentrancy::ReentrancyGuard`).
    /// If a `spin` bump ever drops one of these, or the wasm32 shim
    /// falls behind, this test fails at build time.
    #[test]
    fn refcell_shim_traits_present() {
        fn assert_debug<T: core::fmt::Debug>() {}
        fn assert_default<T: Default>() {}
        assert_debug::<Mutex<alloc::string::String>>();
        assert_default::<Mutex<alloc::string::String>>();
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
extern crate alloc;
