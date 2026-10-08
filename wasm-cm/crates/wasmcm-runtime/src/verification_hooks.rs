//! ADR-0037 Phase 2.5 verification-hook surface.
//!
//! Feature-gated so production builds compile this module out
//! entirely. When OFF the `fire` calls at the three phase boundaries
//! inside `instantiate_with_ref_imports` reduce to nothing.
//!
//! When ON, callers (today only
//! `cm_verification::instantiation_observer`) install a global hook
//! before invoking `Runtime::instantiate_with_imports`. The hook
//! receives one call per phase boundary:
//!
//! - [`Phase::ImportsResolved`] — after `validate_ref_imports`
//!   returns Ok. Maps to the TLA+ `ResolveImport` sequence
//!   completing.
//! - [`Phase::InstanceAllocated`] — after `mint_instance_owner` +
//!   `build_resource_id_index` run. Maps to TLA+ `AllocateInstance`.
//! - [`Phase::InstanceInitialized`] — just before returning the
//!   finished `RuntimeInstance`. Maps to TLA+ `InitializeInstance`.
//!
//! `wasmcm-runtime` is `#![no_std]` + `alloc`, so the hook uses
//! `spin::Mutex` (already a dep) rather than `thread_local!`. Tests
//! that install hooks should run sequentially on the same OS thread;
//! parallel installs over the same hook slot would observably race.
//! The CM-verification test suite runs single-threaded by default
//! which is sufficient for the current harness.

#![cfg(feature = "verification-hooks")]

use alloc::boxed::Box;
use spin::Mutex;

/// Observable phase boundary.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Phase {
    /// All declared imports have been matched against the caller's
    /// supplier map.
    ImportsResolved,
    /// Every embedded core module has been compiled via the host
    /// engine. Fires once per outer instantiate after the compile
    /// loop; `count` is the number of core modules compiled in this
    /// pass. Note: nested-component instantiate re-fires per-nested.
    CoreModulesCompiled { count: usize },
    /// Owner minted + resource tables scaffolded.
    InstanceAllocated,
    /// All component-level exports have been bound to their core-
    /// instance / nested-instance / canon-lift sources. Fires once
    /// per outer instantiate just after the export-binding loop.
    /// `count` is the number of bound exports.
    ExportsBound { count: usize },
    /// Instance body initialized; about to return.
    InstanceInitialized,
}

type HookFn = Box<dyn Fn(Phase) + Send + Sync>;

static HOOK: Mutex<Option<HookFn>> = Mutex::new(None);

/// Install a hook. Replaces any previously installed hook; the
/// returned `Option` is the previous installation (restore via
/// [`install_boxed`] in the caller's drop path if needed).
pub fn install<F>(hook: F) -> Option<HookFn>
where
    F: Fn(Phase) + Send + Sync + 'static,
{
    HOOK.lock().replace(Box::new(hook))
}

/// Install a boxed hook (used by [`InstalledHook`]'s drop path to
/// restore a previous installation).
pub fn install_boxed(hook: HookFn) -> Option<HookFn> {
    HOOK.lock().replace(hook)
}

/// Remove the current hook. Returns it so the caller can decide
/// whether to restore an earlier one.
pub fn uninstall() -> Option<HookFn> {
    HOOK.lock().take()
}

/// Fire the current hook at a phase boundary. No-op if none
/// installed. Called from `instantiate_with_ref_imports` under
/// `#[cfg(feature = "verification-hooks")]`.
pub fn fire(phase: Phase) {
    let guard = HOOK.lock();
    if let Some(h) = &*guard {
        h(phase);
    }
}

/// RAII guard that restores the previous hook on drop.
pub struct InstalledHook {
    previous: Option<HookFn>,
}

impl InstalledHook {
    /// Install `hook` and return a guard. On drop, the previous
    /// hook (if any) is restored.
    pub fn new<F>(hook: F) -> Self
    where
        F: Fn(Phase) + Send + Sync + 'static,
    {
        Self {
            previous: install(hook),
        }
    }
}

impl Drop for InstalledHook {
    fn drop(&mut self) {
        let prev = self.previous.take();
        let mut guard = HOOK.lock();
        *guard = prev;
    }
}
