//! M12e-alpha adjacent async-task diagnostic-only trampolines —
//! `canon task.cancel`, `canon subtask.cancel`, `canon subtask.drop`.
//!
//! Extracted from `trampolines/mod.rs` as part of the sibling-split
//! reorganisation.

use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_host_api::{engine::HostFuncCallback, FuncHandle, HostEngine, Value};

use crate::{Runtime, RuntimeError};

impl<E: HostEngine> Runtime<E> {
    // ---------------------------------------------------------------
    // M12e-alpha — adjacent async-task diagnostic-only trampolines.
    //
    // `task.cancel`, `subtask.cancel`, `subtask.drop` are meaningless
    // without a scheduler; alpha promotes them out of `Canon::Deferred`
    // so the trampoline layer can surface a specific "you reached the
    // M12e async family; beta is not landed" diagnostic that names the
    // exact op, rather than the generic "deferred canon" message from
    // `synthesize_canon_lower_func`'s Deferred arm.
    // ---------------------------------------------------------------

    /// `canon task.cancel` — `[] -> []`.
    ///
    /// **M12e-beta.2:** in-fiber → mark the calling fiber cancelled
    /// via [`crate::scheduler::sched::cancel_current`]; the fiber's
    /// next suspend point returns [`crate::SchedulerError::Cancelled`],
    /// which the fiber body propagates by returning. Out-of-fiber
    /// keeps the alpha trap (task.cancel outside a scheduler is
    /// meaningless — there is no task to cancel).
    pub(crate) fn synthesize_task_cancel_trampoline(&mut self) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: Vec::new(),
            results: Vec::new(),
        };
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    return match crate::scheduler::sched::cancel_current() {
                        Ok(()) => Ok(Vec::new()),
                        Err(e) => Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon task.cancel trampoline (scheduler): {e}"
                            )),
                        )),
                    };
                }
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(
                        "canon task.cancel trampoline: task cancellation requires \
                         a cooperative scheduler; the calling code is not running \
                         inside an `AsyncScheduler`-managed fiber. Spawn the guest \
                         call via `AsyncScheduler::spawn` for cancellation to be \
                         meaningful."
                            .into(),
                    ),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon subtask.cancel` — `[i32] -> [i32]`.
    ///
    /// **M12e-beta.2:** in-fiber → interpret the u32 arg as a
    /// [`crate::TaskId`] and mark that subtask cancelled via
    /// [`crate::scheduler::sched::cancel_task`]; returns 0 (DONE)
    /// on success. Beta.2 does not maintain a separate subtask
    /// handle table — every u32 the guest sees corresponds 1:1 to a
    /// scheduler [`crate::TaskId`] the host spawned via
    /// [`crate::AsyncScheduler::spawn`]. That's tighter than the CM
    /// spec's abstract subtask-handle namespace but sufficient for
    /// beta.2's "make the trampoline executable" scope; a full
    /// subtask handle table lands in a beta.3 (or absorbs into
    /// wasip3 work). Out-of-fiber keeps the trap.
    pub(crate) fn synthesize_subtask_cancel_trampoline(
        &mut self,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let raw = match args.first() {
                    #[allow(clippy::cast_sign_loss)]
                    Some(Value::I32(v)) => *v as u32,
                    _ => {
                        return Err(wasmcm_host_api::Error::Invalid(
                            "canon subtask.cancel trampoline: expected [i32] arg".into(),
                        ));
                    }
                };
                #[cfg(feature = "scheduler-fiber")]
                if crate::scheduler::sched::in_fiber() {
                    return match crate::scheduler::sched::cancel_task(crate::scheduler::TaskId(raw))
                    {
                        Ok(()) => Ok(alloc::vec![Value::I32(0)]),
                        Err(e) => Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon subtask.cancel trampoline (scheduler): {e}"
                            )),
                        )),
                    };
                }
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(
                        "canon subtask.cancel trampoline: subtask cancellation \
                         requires a cooperative scheduler; the calling code is not \
                         running inside an `AsyncScheduler`-managed fiber."
                            .into(),
                    ),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// `canon subtask.drop` — `[i32] -> []`. Alpha: trap.
    pub(crate) fn synthesize_subtask_drop_trampoline(
        &mut self,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        let callback: HostFuncCallback = Arc::new(
            move |_args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                Err(wasmcm_host_api::Error::Trap(
                    wasmcm_host_api::TrapCode::Other(
                        "canon subtask.drop trampoline (M12e-alpha): subtask handles \
                         are minted by the scheduler M12e-beta lands. Alpha refuses \
                         (no subtask table exists to look up the handle against)."
                            .into(),
                    ),
                ))
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }
}
