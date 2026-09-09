//! M12e-alpha — `canon waitable-set.*` and `canon waitable.join`
//! trampolines. Five arms: set.new, join, set.poll, set.wait,
//! set.drop.
//!
//! Extracted from `trampolines/mod.rs` as part of the sibling-split
//! reorganisation.

use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_host_api::{engine::HostFuncCallback, FuncHandle, HostEngine, Value};

use crate::{
    read_waitable_join_args, read_waitable_set_handle_arg, read_waitable_set_mem_args,
    trace_record, waitable_event, InstanceResources, Runtime, RuntimeError, WaitableSetError,
};

impl<E: HostEngine> Runtime<E> {
    // ---------------------------------------------------------------
    // M12e-alpha — Waitable-set trampolines.
    //
    // Five canon arms, each backed by an `Arc<spin::Mutex<
    // CanonResourceRegistry>>` clone captured by the closure. Same
    // lock discipline as the M12b future trampolines: acquire, touch
    // the table, release — never re-enter `engine.call`.
    //
    // Signatures (per `CanonicalABI.md` §Waitables and wasmparser
    // 0.254 opcode payloads):
    //
    // | Op                    | Params                    | Result |
    // |-----------------------|---------------------------|--------|
    // | waitable-set.new      | []                        | [i32]  |
    // | waitable.join         | [waitable:i32, set:i32]   | []     |
    // | waitable-set.poll     | [set:i32, mem_addr:i32]   | [i32]  |
    // | waitable-set.wait     | [set:i32, mem_addr:i32]   | [i32]  |
    // | waitable-set.drop     | [set:i32]                 | []     |
    //
    // The `mem_addr` param on poll/wait is where the beta scheduler
    // will write the 8-byte event payload (ordinal + value) — alpha
    // ignores it because `poll` never reports a Ready event and
    // `wait` traps before writing.
    // ---------------------------------------------------------------

    /// `canon waitable-set.new` — `[] -> [i32]`. Allocate a fresh
    /// waitable set; return its handle.
    pub(crate) fn synthesize_waitable_set_new_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                // Diagnostic entry — op=10 (waitable-set.new).
                trace_record(10, 0, 0, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let handle = reg.waitable_sets.allocate();
                // Post-alloc: value_lo carries the returned handle.
                trace_record(11, 0, 0, u64::from(handle));
                #[allow(clippy::cast_possible_wrap)]
                Ok(alloc::vec![Value::I32(handle as i32)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable.join` — `[waitable:i32, set:i32] -> []`.
    /// State-only push in alpha. Beta will grow this to also plumb
    /// the wake-side subscription so a Ready event on the waitable
    /// wakes the set.
    pub(crate) fn synthesize_waitable_join_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (waitable, set) =
                    read_waitable_join_args(args).map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=12 (waitable.join).
                // task_id=set, slot=waitable so we can inspect both args.
                trace_record(12, set, waitable, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.waitable_sets.join(set, waitable).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(alloc::format!(
                        "canon waitable.join trampoline: {e}"
                    )))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable-set.poll $mem` — `[set:i32, addr:i32] -> [i32]`.
    ///
    /// M12e-beta.1: if the current thread is inside a fiber managed by
    /// the [`crate::scheduler::AsyncScheduler`], drain the scheduler's
    /// per-set event queue instead of the alpha-shape unconditional
    /// NONE. That drains events enqueued by
    /// [`crate::AsyncScheduler::signal_set_ready`] (used by host code
    /// to model a future / stream / subtask completion). Outside a
    /// fiber the trampoline keeps the alpha behaviour: the set's own
    /// [`WaitableSetTable::poll`] returns None because no wake-side
    /// is wired into the table itself.
    pub(crate) fn synthesize_waitable_set_poll_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (set, _addr) =
                    read_waitable_set_mem_args(args).map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=13 (waitable-set.poll).
                trace_record(13, set, 0, 0);
                // Validate the set handle first via the state table.
                {
                    // Wall 27: try_lock — see canon-lower memfree trampoline for
                    // the shared-registry re-entry story.
                    let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                    reg.waitable_sets.poll(set).map_err(|e| {
                        wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                            alloc::format!("canon waitable-set.poll trampoline: {e}"),
                        ))
                    })?;
                }
                // Scheduler-aware drain when inside a fiber.
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    match crate::scheduler::sched::poll_set(set) {
                        Ok(Some((ordinal, _payload))) => {
                            #[allow(clippy::cast_possible_wrap)]
                            return Ok(alloc::vec![Value::I32(ordinal as i32)]);
                        }
                        Ok(None) => return Ok(alloc::vec![Value::I32(waitable_event::NONE)]),
                        Err(e) => {
                            return Err(wasmcm_host_api::Error::Trap(
                                wasmcm_host_api::TrapCode::Other(alloc::format!(
                                    "canon waitable-set.poll trampoline (scheduler): {e}"
                                )),
                            ))
                        }
                    }
                }
                Ok(alloc::vec![Value::I32(waitable_event::NONE)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable-set.wait $mem` — `[set:i32, addr:i32] -> [i32]`.
    ///
    /// M12e-beta.1: when the trampoline runs inside a
    /// [`crate::scheduler::AsyncScheduler`]-managed fiber, the wait
    /// suspends the fiber into the scheduler's park queue for `set`
    /// and resumes with the ordinal of the event that fired. Outside
    /// a fiber the trampoline keeps the M12e-alpha trap with the
    /// scheduler-pointer diagnostic — the alpha refuse-to-degrade
    /// contract still holds for guests that reach `wait` without a
    /// scheduler on the stack.
    pub(crate) fn synthesize_waitable_set_wait_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32, wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let (set, _addr) =
                    read_waitable_set_mem_args(args).map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=14 (waitable-set.wait).
                trace_record(14, set, 0, 0);
                // Validate the set handle exists before consulting
                // the scheduler — a stale-handle wait surfaces the
                // same crisp diagnostic as it did in alpha.
                {
                    // Wall 27: try_lock — see canon-lower memfree trampoline for
                    // the shared-registry re-entry story.
                    let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                    if !reg.waitable_sets.is_live(set) {
                        return Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon waitable-set.wait trampoline: \
                                 waitable-set handle 0x{set:x} refers to a released slot"
                            )),
                        ));
                    }
                }
                // Beta.1: scheduler-aware suspend when inside a fiber.
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    return match crate::scheduler::sched::wait_on_set(set) {
                        Ok((ordinal, _payload)) =>
                        {
                            #[allow(clippy::cast_possible_wrap)]
                            Ok(alloc::vec![Value::I32(ordinal as i32)])
                        }
                        Err(e) => Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon waitable-set.wait trampoline (scheduler): {e}"
                            )),
                        )),
                    };
                }
                // No scheduler on the stack — trap with the alpha
                // diagnostic that points at the beta feature flag.
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(alloc::format!(
                        "canon waitable-set.wait trampoline: {}",
                        WaitableSetError::WaitRequiresScheduler,
                    )),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon waitable-set.drop` — `[i32] -> []`. Release the set;
    /// alpha refuses non-empty sets.
    pub(crate) fn synthesize_waitable_set_drop_trampoline(
        &mut self,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let handle =
                    read_waitable_set_handle_arg(args).map_err(wasmcm_host_api::Error::Invalid)?;
                // Diagnostic entry — op=15 (waitable-set.drop).
                trace_record(15, handle, 0, 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                reg.waitable_sets.drop_set(handle).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(alloc::format!(
                        "canon waitable-set.drop trampoline: {e}"
                    )))
                })?;
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }
}
