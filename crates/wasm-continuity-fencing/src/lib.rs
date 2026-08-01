//! Source-fencing state machine for the WasmOS continuity substrate.
//!
//! Enforces the §8 invariant "never two simultaneously authoritative
//! instances after migration" by tracking a per-workload fence state
//! (`Active → Quiescing → Fenced`) behind a thread-safe guard the workload
//! consults before every mutation. Independent of transport and driver —
//! those integrate by holding a clone of the same [`FenceGuard`] and
//! driving its transitions around a handoff.
//!
//! The workload holds a clone of the guard and calls
//! [`FenceGuard::verify_active`] before every mutation. The substrate
//! holds another clone and drives:
//!
//! * [`FenceGuard::quiesce`] at the start of freeze,
//! * [`FenceGuard::commit_fence`] on receipt of the destination's
//!   activation ack,
//! * [`FenceGuard::resume`] if a handoff aborts before commit (transport
//!   failure, destination `Rejected`).
//!
//! When [`FenceGuard::commit_fence`] returns `Ok`, the substrate driving
//! this guard is responsible for emitting the
//! [`SourceFenced`](wasm_continuity::ContinuityEvent::SourceFenced) audit
//! event — this crate deliberately does not depend on the driver and does
//! not emit audit traffic itself.

#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use thiserror::Error;
use wasm_continuity::{Generation, WorkloadId};

/// The three states a workload's local authority can be in.
///
/// `Active` is the normal running state. `Quiescing` means the substrate
/// has requested a freeze — no new mutations are allowed, but the freeze
/// itself may still be aborted (transport failure, destination rejection),
/// in which case the guard returns to `Active`. `Fenced` is terminal:
/// the destination has activated, this instance has released authority,
/// and every subsequent mutation-check must fail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FenceState {
    /// Normal running state: mutations are allowed. `generation` is the
    /// current authoritative generation the workload is operating at.
    Active {
        /// Current authoritative generation the workload holds.
        generation: Generation,
    },
    /// The substrate has requested a freeze but the destination has not
    /// yet activated. Mutations are refused; the freeze may still abort
    /// back to [`FenceState::Active`] on transport failure or rejection.
    /// `since_generation` is the generation the guard was `Active` at
    /// when the freeze began.
    Quiescing {
        /// Generation the guard was `Active` at when [`FenceGuard::quiesce`]
        /// fired; used both to return to `Active` on abort and to fence at
        /// on commit.
        since_generation: Generation,
    },
    /// Terminal state: the destination has activated, authority has been
    /// released, and every subsequent `verify_active` check must fail.
    /// `at_generation` is the source-side generation at which authority
    /// was handed off (the destination's own generation is `at + 1`).
    Fenced {
        /// Source-side generation at which authority was released.
        at_generation: Generation,
    },
}

/// Reasons a fence operation refused a caller.
///
/// `PartialEq` is derived so tests and callers can compare specific error
/// variants with `assert_eq!` without pattern-matching every field.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum FenceError {
    /// Returned by [`FenceGuard::verify_active`] when the guard is in the
    /// [`FenceState::Quiescing`] state — the substrate has begun a
    /// freeze and no new mutations may proceed until the freeze either
    /// commits or aborts.
    #[error("workload is quiescing at generation {since_generation}; no mutations permitted")]
    Quiescing {
        /// The generation the workload was `Active` at when the freeze
        /// began; carried straight through from
        /// [`FenceState::Quiescing::since_generation`].
        since_generation: Generation,
    },
    /// Returned by [`FenceGuard::verify_active`] when the guard has
    /// reached the terminal [`FenceState::Fenced`] state — authority has
    /// been handed off and cannot be reclaimed.
    #[error("workload was fenced at generation {at_generation}; authority has been released")]
    Fenced {
        /// Source-side generation at which authority was released;
        /// carried straight through from
        /// [`FenceState::Fenced::at_generation`].
        at_generation: Generation,
    },
    /// Returned by [`FenceGuard::quiesce`], [`FenceGuard::resume`], or
    /// [`FenceGuard::commit_fence`] when the current state does not
    /// permit the requested transition (for example: calling
    /// `commit_fence` from `Active`, or `quiesce` from `Fenced`).
    #[error("invalid transition from {from:?} to {to}")]
    InvalidTransition {
        /// The current state the guard was in when the transition was
        /// attempted.
        from: FenceState,
        /// Human-readable name of the transition the caller attempted.
        to: &'static str,
    },
}

/// Return type of a workload method wrapped by
/// `#[continuity_mutation]`.
///
/// A mutation refuses to run when its workload has been fenced (the
/// authority has been handed to a destination) — every generated
/// wrapper surfaces that as a [`MutationError::Fence`]. Kept as its own
/// error type (rather than reusing [`FenceError`]) so future macro
/// versions can add non-fence reasons — a stale precondition, a
/// resource-profile refusal — without breaking the workload's public
/// signature.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum MutationError {
    /// The fence guarding this workload refused the mutation. Every
    /// `#[continuity_mutation]`-wrapped method surfaces this before
    /// touching workload state.
    #[error("fence rejected mutation: {0}")]
    Fence(#[from] FenceError),
}

#[derive(Debug)]
struct Inner {
    workload_id: WorkloadId,
    state: Mutex<FenceState>,
}

/// Shared, thread-safe fence guard.
///
/// `FenceGuard` is `Clone`; cloning increments an internal `Arc` so
/// multiple holders share the same state. The workload holds one clone
/// and calls [`verify_active`](Self::verify_active) before every mutation;
/// the substrate holds another and drives [`quiesce`](Self::quiesce),
/// [`commit_fence`](Self::commit_fence), and [`resume`](Self::resume)
/// around a handoff.
#[derive(Clone, Debug)]
pub struct FenceGuard {
    inner: Arc<Inner>,
}

impl FenceGuard {
    /// Construct a fresh guard in the [`FenceState::Active`] state at the
    /// given generation.
    ///
    /// # Example
    ///
    /// ```
    /// use wasm_continuity::{Generation, WorkloadId};
    /// use wasm_continuity_fencing::{FenceGuard, FenceState};
    ///
    /// let fence = FenceGuard::new(WorkloadId::new(), Generation::zero());
    /// // Fresh guards are Active — mutations are allowed until the
    /// // substrate begins a freeze.
    /// assert!(matches!(fence.state(), FenceState::Active { .. }));
    /// assert!(fence.verify_active().is_ok());
    /// ```
    #[must_use]
    pub fn new(workload_id: WorkloadId, generation: Generation) -> Self {
        Self {
            inner: Arc::new(Inner {
                workload_id,
                state: Mutex::new(FenceState::Active { generation }),
            }),
        }
    }

    /// The [`WorkloadId`] this guard belongs to. Stable across every
    /// state transition — the guard is bound to a single workload for
    /// its entire lifetime.
    #[must_use]
    pub fn workload_id(&self) -> WorkloadId {
        self.inner.workload_id
    }

    /// Snapshot of the current [`FenceState`]. Cheap (a mutex lock plus
    /// a `Copy` read) and safe to call from any thread, but note the
    /// state may already have changed by the time the caller inspects
    /// it — use [`verify_active`](Self::verify_active) when the check
    /// must be atomic with a following mutation.
    #[must_use]
    pub fn state(&self) -> FenceState {
        *self.lock()
    }

    /// `Active → Quiescing`. Called by the substrate at the start of
    /// freeze. Any other starting state is a
    /// [`FenceError::InvalidTransition`].
    pub fn quiesce(&self) -> Result<(), FenceError> {
        let mut guard = self.lock();
        match *guard {
            FenceState::Active { generation } => {
                *guard = FenceState::Quiescing {
                    since_generation: generation,
                };
                Ok(())
            }
            other => Err(FenceError::InvalidTransition {
                from: other,
                to: "quiesce",
            }),
        }
    }

    /// `Quiescing → Active`. Called by the substrate when a handoff
    /// aborts before commit (transport failure, destination `Rejected`).
    /// Any other starting state is a [`FenceError::InvalidTransition`].
    pub fn resume(&self) -> Result<(), FenceError> {
        let mut guard = self.lock();
        match *guard {
            FenceState::Quiescing { since_generation } => {
                *guard = FenceState::Active {
                    generation: since_generation,
                };
                Ok(())
            }
            other => Err(FenceError::InvalidTransition {
                from: other,
                to: "resume",
            }),
        }
    }

    /// `Quiescing → Fenced`. Called by the substrate on receipt of the
    /// destination's activation ack. The generation carried in
    /// [`FenceState::Fenced`] is the CURRENT generation (the one the
    /// source held) — the destination's activated generation is
    /// source + 1, but that lives on the destination's own guard, not
    /// this one. Any other starting state is a
    /// [`FenceError::InvalidTransition`].
    pub fn commit_fence(&self) -> Result<(), FenceError> {
        let mut guard = self.lock();
        match *guard {
            FenceState::Quiescing { since_generation } => {
                *guard = FenceState::Fenced {
                    at_generation: since_generation,
                };
                Ok(())
            }
            other => Err(FenceError::InvalidTransition {
                from: other,
                to: "commit_fence",
            }),
        }
    }

    /// Called by the workload before every mutation. Returns the current
    /// active generation on success, or a [`FenceError`] describing why
    /// the mutation must not proceed.
    pub fn verify_active(&self) -> Result<Generation, FenceError> {
        match *self.lock() {
            FenceState::Active { generation } => Ok(generation),
            FenceState::Quiescing { since_generation } => {
                Err(FenceError::Quiescing { since_generation })
            }
            FenceState::Fenced { at_generation } => Err(FenceError::Fenced { at_generation }),
        }
    }

    // Poison recovery: a panic while holding the state lock leaves the
    // FenceState in whatever value it had before the panic (no partial
    // write is possible — every mutation is a single `*guard = _`
    // assignment of a `Copy` value). Recovering keeps the guard usable
    // instead of poisoning every subsequent verify_active.
    fn lock(&self) -> MutexGuard<'_, FenceState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;

    fn guard_at(g: u64) -> FenceGuard {
        FenceGuard::new(WorkloadId::new(), Generation::new(g))
    }

    // --- Truth table: Ok cells ---

    #[test]
    fn active_quiesce_moves_to_quiescing_at_same_generation() {
        let guard = guard_at(3);
        guard.quiesce().unwrap();
        assert_eq!(
            guard.state(),
            FenceState::Quiescing {
                since_generation: Generation::new(3),
            }
        );
    }

    #[test]
    fn quiescing_resume_returns_to_active_at_same_generation() {
        let guard = guard_at(3);
        guard.quiesce().unwrap();
        guard.resume().unwrap();
        assert_eq!(
            guard.state(),
            FenceState::Active {
                generation: Generation::new(3),
            }
        );
    }

    #[test]
    fn quiescing_commit_fences_at_same_generation() {
        let guard = guard_at(7);
        guard.quiesce().unwrap();
        guard.commit_fence().unwrap();
        assert_eq!(
            guard.state(),
            FenceState::Fenced {
                at_generation: Generation::new(7),
            }
        );
    }

    #[test]
    fn active_verify_returns_current_generation() {
        let guard = guard_at(11);
        assert_eq!(guard.verify_active(), Ok(Generation::new(11)));
    }

    #[test]
    fn quiescing_verify_returns_quiescing_error() {
        let guard = guard_at(4);
        guard.quiesce().unwrap();
        assert_eq!(
            guard.verify_active(),
            Err(FenceError::Quiescing {
                since_generation: Generation::new(4),
            })
        );
    }

    #[test]
    fn fenced_verify_returns_fenced_error() {
        let guard = guard_at(2);
        guard.quiesce().unwrap();
        guard.commit_fence().unwrap();
        assert_eq!(
            guard.verify_active(),
            Err(FenceError::Fenced {
                at_generation: Generation::new(2),
            })
        );
    }

    // --- Truth table: InvalidTransition cells ---

    #[test]
    fn active_resume_is_invalid_transition() {
        let guard = guard_at(1);
        assert_eq!(
            guard.resume(),
            Err(FenceError::InvalidTransition {
                from: FenceState::Active {
                    generation: Generation::new(1),
                },
                to: "resume",
            })
        );
    }

    #[test]
    fn active_commit_fence_is_invalid_transition() {
        let guard = guard_at(1);
        assert_eq!(
            guard.commit_fence(),
            Err(FenceError::InvalidTransition {
                from: FenceState::Active {
                    generation: Generation::new(1),
                },
                to: "commit_fence",
            })
        );
    }

    #[test]
    fn quiescing_quiesce_is_invalid_transition() {
        let guard = guard_at(1);
        guard.quiesce().unwrap();
        assert_eq!(
            guard.quiesce(),
            Err(FenceError::InvalidTransition {
                from: FenceState::Quiescing {
                    since_generation: Generation::new(1),
                },
                to: "quiesce",
            })
        );
    }

    #[test]
    fn fenced_quiesce_is_invalid_transition() {
        let guard = guard_at(9);
        guard.quiesce().unwrap();
        guard.commit_fence().unwrap();
        assert_eq!(
            guard.quiesce(),
            Err(FenceError::InvalidTransition {
                from: FenceState::Fenced {
                    at_generation: Generation::new(9),
                },
                to: "quiesce",
            })
        );
    }

    #[test]
    fn fenced_resume_is_invalid_transition() {
        let guard = guard_at(9);
        guard.quiesce().unwrap();
        guard.commit_fence().unwrap();
        assert_eq!(
            guard.resume(),
            Err(FenceError::InvalidTransition {
                from: FenceState::Fenced {
                    at_generation: Generation::new(9),
                },
                to: "resume",
            })
        );
    }

    #[test]
    fn fenced_commit_fence_is_invalid_transition() {
        let guard = guard_at(9);
        guard.quiesce().unwrap();
        guard.commit_fence().unwrap();
        assert_eq!(
            guard.commit_fence(),
            Err(FenceError::InvalidTransition {
                from: FenceState::Fenced {
                    at_generation: Generation::new(9),
                },
                to: "commit_fence",
            })
        );
    }

    // --- Terminality / type-shape ---

    #[test]
    fn fenced_is_terminal_no_operation_leaves_it() {
        let guard = guard_at(5);
        guard.quiesce().unwrap();
        guard.commit_fence().unwrap();
        let expected = FenceState::Fenced {
            at_generation: Generation::new(5),
        };
        assert_eq!(guard.state(), expected);
        assert!(guard.quiesce().is_err());
        assert_eq!(guard.state(), expected);
        assert!(guard.resume().is_err());
        assert_eq!(guard.state(), expected);
        assert!(guard.commit_fence().is_err());
        assert_eq!(guard.state(), expected);
    }

    #[test]
    fn workload_id_is_stable_across_transitions() {
        let id = WorkloadId::new();
        let guard = FenceGuard::new(id, Generation::new(1));
        assert_eq!(guard.workload_id(), id);
        guard.quiesce().unwrap();
        assert_eq!(guard.workload_id(), id);
        guard.commit_fence().unwrap();
        assert_eq!(guard.workload_id(), id);
    }

    #[test]
    fn fence_error_is_partial_eq() {
        let a = FenceError::Fenced {
            at_generation: Generation::new(1),
        };
        let b = FenceError::Fenced {
            at_generation: Generation::new(1),
        };
        let c = FenceError::Fenced {
            at_generation: Generation::new(2),
        };
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn fence_guard_is_send_sync_and_clone() {
        fn assert_send_sync<T: Send + Sync>() {}
        fn assert_clone<T: Clone>() {}
        assert_send_sync::<FenceGuard>();
        assert_clone::<FenceGuard>();
    }

    // --- Cross-thread ---

    #[test]
    fn cross_thread_verify_active_is_monotonic_after_fence() {
        const THREADS: usize = 4;
        let guard = guard_at(42);
        let stop = Arc::new(AtomicBool::new(false));

        let mut handles = Vec::with_capacity(THREADS);
        for _ in 0..THREADS {
            let g = guard.clone();
            let s = Arc::clone(&stop);
            handles.push(thread::spawn(move || {
                let mut ok_count: u64 = 0;
                let mut fenced_count: u64 = 0;
                let mut saw_fenced = false;
                let mut monotonic_violation = false;
                while !s.load(Ordering::Relaxed) {
                    match g.verify_active() {
                        Ok(gen) => {
                            assert_eq!(gen, Generation::new(42));
                            if saw_fenced {
                                monotonic_violation = true;
                            }
                            ok_count += 1;
                        }
                        Err(FenceError::Quiescing { since_generation }) => {
                            assert_eq!(since_generation, Generation::new(42));
                            if saw_fenced {
                                monotonic_violation = true;
                            }
                        }
                        Err(FenceError::Fenced { at_generation }) => {
                            assert_eq!(at_generation, Generation::new(42));
                            saw_fenced = true;
                            fenced_count += 1;
                        }
                        Err(FenceError::InvalidTransition { .. }) => {
                            panic!("verify_active must never return InvalidTransition");
                        }
                    }
                    thread::yield_now();
                }
                (ok_count, fenced_count, monotonic_violation)
            }));
        }

        // Let worker threads accumulate Ok observations while Active.
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(20) {
            thread::yield_now();
        }
        guard.quiesce().unwrap();
        guard.commit_fence().unwrap();
        // Let worker threads observe the Fenced state.
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(20) {
            thread::yield_now();
        }
        stop.store(true, Ordering::Relaxed);

        let mut total_ok: u64 = 0;
        let mut total_fenced: u64 = 0;
        for h in handles {
            let (ok, fenced, violation) = h.join().unwrap();
            assert!(
                !violation,
                "a worker observed a non-Fenced state after Fenced"
            );
            total_ok += ok;
            total_fenced += fenced;
        }
        assert!(total_ok > 0, "workers must have observed Ok while Active");
        assert!(
            total_fenced > 0,
            "workers must have observed Fenced after commit"
        );
        assert!(matches!(
            guard.verify_active(),
            Err(FenceError::Fenced { at_generation }) if at_generation == Generation::new(42)
        ));
    }
}
