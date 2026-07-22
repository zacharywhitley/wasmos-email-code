//! Function-import trampoline and `GuestDispatch` companion.
//!
//! # The dispatcher pattern (from ADR-002)
//!
//! Function imports do not carry host-defined bodies. Every import
//! declared via [`wasmcm_host_api::ExternBinding::Func`] names a
//! `callback_id: u64` that the guest itself assigned. When the guest
//! core module invokes such an import, the host adapter is expected to
//! marshal arguments into guest memory using the layout frozen in
//! [`wasmcm_host_api::dispatcher`], then call the guest's registered
//! dispatch export.
//!
//! # What this module does today (M2)
//!
//! - Installs the trampoline: [`crate::WasmtimeCoreEngine::instantiate`]
//!   walks the import list and, for each function binding, creates a
//!   `wasmtime::Func` whose body is [`import_trampoline`]. The closure
//!   captures the binding's `callback_id` and its declared
//!   [`wasmcm_host_api::FuncType`].
//! - Provides a companion API: [`GuestDispatch`] describes which guest
//!   instance / export pair supplies `wasmcm_alloc` / `wasmcm_dispatch`
//!   / `wasmcm_free`. [`crate::WasmtimeCoreEngine::install_guest_dispatch`]
//!   stashes it in the store's data.
//! - **Traps.** With no dispatch registered, the trampoline traps with
//!   [`GUEST_DISPATCH_TRAP_NOT_REGISTERED`]. With a dispatch registered,
//!   it traps with [`GUEST_DISPATCH_TRAP_UNIMPLEMENTED`] — the real
//!   marshalling path lands in Milestone 3 once the guest runtime
//!   exists to consume it. Either way the plumbing (import lookup ->
//!   linker define -> instance call -> trampoline invocation) is
//!   exercised end-to-end.

use wasmcm_host_api::{FuncType, InstanceHandle};
use wasmtime::{Caller, Error as WtError};

/// Trap message emitted when a function import fires but no guest
/// dispatcher has been installed on this engine. Exposed as a `pub`
/// constant so tests can assert on the exact wording.
pub const GUEST_DISPATCH_TRAP_NOT_REGISTERED: &str =
    "wasmcm-adapter-wasmtime-core: guest dispatcher not registered \
     (call WasmtimeCoreEngine::install_guest_dispatch before invoking function imports)";

/// Trap message emitted when a function import fires and a dispatcher
/// IS registered but the marshalling path has not yet landed. Deferred
/// to Milestone 3.
pub const GUEST_DISPATCH_TRAP_UNIMPLEMENTED: &str =
    "wasmcm-adapter-wasmtime-core: guest dispatch marshalling not \
     implemented in M2 (deferred to M3 when the guest CM runtime exists)";

/// Which guest instance + export supply the three dispatcher functions.
///
/// Constructed by the caller (typically the wasmcm-runtime) and handed
/// to [`crate::WasmtimeCoreEngine::install_guest_dispatch`]. Analogous
/// to the WIT `guest-dispatch` resource, but declared here rather than
/// on the [`wasmcm_host_api::HostEngine`] trait because it is
/// adapter-session state, not a per-call operation. See the comment at
/// the bottom of `wasmcm-host-api/src/engine.rs` for the reasoning.
#[derive(Debug, Clone)]
pub struct GuestDispatch {
    /// Instance that exports `wasmcm_alloc` / `wasmcm_dispatch` /
    /// `wasmcm_free`.
    pub instance: InstanceHandle,
    /// Export name of the `wasmcm_dispatch` function on that instance.
    /// (Alloc / free names are fixed by `docs/dispatcher-frame.md`.)
    pub dispatch_export: String,
}

/// Store-side data attached to the wasmtime `Store`. Kept small: the
/// engine's real state (handle tables) lives in the engine's own
/// [`RefCell`], not in the store data, so the trampoline closure only
/// sees what it actually needs.
#[derive(Default)]
pub(crate) struct StoreData {
    /// Currently-installed guest dispatcher, if any.
    pub(crate) dispatch: Option<GuestDispatch>,
}

/// Body of every trampoline created for a function-import binding.
///
/// Signature matches `wasmtime::Func::new`'s dynamic-typed closure:
/// receives the [`Caller`] plus argument and result slices whose length
/// matches the binding's declared type. We take the callback id and
/// declared type by value — the engine held them in the binding and
/// they will not change for the trampoline's lifetime.
pub(crate) fn import_trampoline(
    caller: &mut Caller<'_, StoreData>,
    _callback_id: u64,
    _ty: &FuncType,
    _args: &[wasmtime::Val],
    _results: &mut [wasmtime::Val],
) -> Result<(), WtError> {
    if caller.data().dispatch.is_some() {
        Err(WtError::msg(GUEST_DISPATCH_TRAP_UNIMPLEMENTED))
    } else {
        Err(WtError::msg(GUEST_DISPATCH_TRAP_NOT_REGISTERED))
    }
}
