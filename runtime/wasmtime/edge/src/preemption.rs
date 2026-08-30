//! Cooperative-preemption wiring for the wasmtime v48 adapter
//! (ADR-0029 Phase 6.10 D1 / Session 2).
//!
//! Implements the primitive designed in
//! `wasmos_runtime_api::preemption` on top of wasmtime's
//! component linker + typed-trap catching.
//!
//! ## Architecture
//!
//! * At instantiate time, if `context.preemption_slot` is
//!   `Some`, the adapter:
//!     - Initialises [`AdapterHostState::preemption_slot`] with
//!       a fresh empty `Mutex<None>` — no handler installed yet.
//!     - Binds the caller-declared `(module, name)` pair on the
//!       component linker via [`wire_preemption_import`]. The
//!       bound closure reads `caller.data().preemption_slot`,
//!       locks it, calls `on_yield()` on the currently-installed
//!       handler (if any), and returns `Ok(())` on
//!       `YieldDecision::Continue` or an
//!       `anyhow::Error::new(PreemptionRequestedTrap)` on
//!       `YieldDecision::RequestFreeze`.
//!
//! * Post-instantiate, [`crate::instance::WasmtimeInstance::install_preemption_handler`]
//!   swaps a caller-supplied handler into the store's mutex.
//!
//! * At call time, [`crate::instance::WasmtimeInstance::call_export_preemptible`]
//!   invokes the export normally + inspects any returned
//!   `wasmtime::Error` via `.downcast_ref::<PreemptionRequestedTrap>()`.
//!   A downcast hit yields `PreemptionOutcome::Preempted`;
//!   anything else yields `Trapped(err)`; success yields
//!   `Completed(vec)`.
//!
//! ## Nullary signature — Session 2 scope
//!
//! Session 2 supports only the wasm-continuity-shaped yield
//! import: a nullary function returning nothing
//! (`func () -> ()`). Consumers with richer yield signatures
//! (per-yield context, per-yield decision result) surface a
//! Session-3 API extension when they materialise.

use std::sync::Mutex;

use wasmos_runtime_api::preemption::{
    BoxedPreemptionHandler, PreemptionHandler, YieldDecision,
};
use wasmos_runtime_api::RuntimeResult;
use wasmtime::component::Linker;

use crate::error::instantiation;
use crate::host_state::AdapterHostState;

/// Per-instance handler cell — populated by
/// [`crate::instance::WasmtimeInstance::install_preemption_handler`].
///
/// `Mutex` (not `RwLock`) because `on_yield` needs `&mut self`
/// on the handler — the exclusive lock also serialises re-entrant
/// yield calls (a handler that itself invokes back into the
/// guest via a host callback would deadlock rather than corrupt
/// state — a defensible failure mode).
pub(crate) type PreemptionCell = Mutex<Option<BoxedPreemptionHandler>>;

/// Marker error type: adapter-owned typed trap surfaced when a
/// handler returns [`YieldDecision::RequestFreeze`].
/// [`crate::instance::WasmtimeInstance::call_export_preemptible`]
/// catches it via `err.downcast_ref::<PreemptionRequestedTrap>()`
/// to distinguish preemption from a real guest trap.
///
/// Non-`pub` because it's an adapter-internal marker — the
/// portable API surfaces via
/// [`wasmos_runtime_api::PreemptionOutcome::Preempted`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct PreemptionRequestedTrap;

impl std::fmt::Display for PreemptionRequestedTrap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("preemption requested by installed PreemptionHandler")
    }
}

impl std::error::Error for PreemptionRequestedTrap {}

/// Wire the caller-declared yield-import on the component linker
/// so the guest's `import ("<module>") ("<name>": func() -> ())`
/// invokes the trampoline.
///
/// The closure captures nothing at wire time; it reads the
/// current handler out of the store's [`PreemptionCell`] on each
/// call.
///
/// Called from `runtime.rs::instantiate` when
/// `context.preemption_slot` is `Some`.
pub(crate) fn wire_preemption_import(
    linker: &mut Linker<AdapterHostState>,
    yield_module: &str,
    yield_name: &str,
) -> RuntimeResult<()> {
    let mut iface = linker.instance(yield_module).map_err(instantiation)?;
    iface
        .func_wrap(yield_name, |mut caller, (): ()| -> wasmtime::Result<()> {
            let state = caller.data_mut();
            let Some(cell) = state.preemption_slot.as_ref() else {
                // Slot was declared at instantiate time (else we
                // wouldn't be here) but the field is None. This
                // is a bug in the adapter's slot initialisation
                // — surface it so the caller sees it via
                // `Trapped`.
                return Err(wasmtime::Error::msg(
                    "wasmtime v48 preemption trampoline: AdapterHostState.preemption_slot is None \
                     but yield-import was bound — adapter bug",
                ));
            };
            // Lock the mutex. Poisoning would come from a prior
            // panic inside `on_yield` — treat as a hard error.
            let mut guard = cell.lock().map_err(|_| {
                wasmtime::Error::msg(
                    "wasmtime v48 preemption trampoline: PreemptionCell poisoned — a previous \
                     PreemptionHandler::on_yield panicked",
                )
            })?;
            let decision = match guard.as_mut() {
                Some(handler) => handler.on_yield(),
                None => {
                    // No handler installed. Silently treat as
                    // Continue — the guest may execute yield-
                    // instrumented code before the caller has a
                    // chance to install a handler (e.g. wasip2
                    // Command's `_start` may fire yields during
                    // its own setup). Consumers who want strict
                    // "no yield until handler installed" install
                    // a `PreemptionHandler` first via
                    // `install_preemption_handler` before any
                    // `call_export_preemptible`.
                    YieldDecision::Continue
                }
            };
            match decision {
                YieldDecision::Continue => Ok(()),
                YieldDecision::RequestFreeze => Err(wasmtime::Error::new(PreemptionRequestedTrap)),
            }
        })
        .map_err(instantiation)?;
    Ok(())
}

/// Adapter-facing helper — install a handler into the store's
/// preemption cell. Returns the previously-installed handler if
/// any, or `None` on first install. Wraps the lock-and-swap
/// idiom the [`crate::instance::WasmtimeInstance::install_preemption_handler`]
/// impl uses.
pub(crate) fn swap_handler(
    cell: &PreemptionCell,
    handler: Box<dyn PreemptionHandler>,
) -> Option<BoxedPreemptionHandler> {
    match cell.lock() {
        Ok(mut guard) => guard.replace(handler),
        // Poisoned cell — replace anyway. Any prior panic that
        // poisoned the mutex is water under the bridge; the new
        // handler starts fresh.
        Err(poison) => poison.into_inner().replace(handler),
    }
}
