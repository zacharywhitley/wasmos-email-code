//! Dispatcher-callback pool (ADR-013 Blocker 2).
//!
//! ## Problem
//!
//! WAMR's imports model differs fundamentally from wasmtime's.
//! wasmtime's `Instance::new(store, module, imports: &[Extern])` takes
//! imports at instantiate-time. WAMR's
//! `wasm_runtime_register_natives(module_name, native_symbols)`
//! registers host functions **globally on the runtime** by
//! `(module_name, function_name, signature_string, function_ptr)`
//! tuples, then `wasm_runtime_instantiate` links by name against the
//! pre-registered set. There is no deregistration API before WAMR 2.0.
//!
//! ## Design
//!
//! Reserve a pool of [`POOL_SIZE`] unique native symbols at engine
//! init — `wasmcm_dispatcher_0` through `wasmcm_dispatcher_{POOL_SIZE
//! - 1}`. Each symbol is bound to a stable `extern "C"` trampoline
//! that looks up its slot index → callback-id in a
//! [`RwLock`-guarded slot table], then invokes the currently-registered
//! handler on the [`DispatcherRegistry`] with that callback-id.
//!
//! ## Overflow behavior
//!
//! Reserving slot #[`POOL_SIZE`] returns [`ReserveError::PoolExhausted`],
//! surfaced by `Host::instantiate` as `Error::Unsupported` with a
//! diagnostic naming the pool ceiling and pointing here.
//!
//! ## Pool-size choice
//!
//! 256. Empirically the runtime-guest tops out well below 100
//! concurrent bindings across every wac-plug composition we've
//! measured, so 256 gives ≈2.5× headroom without paying the cost of
//! dynamically resizing. See ADR-013 for the reasoning.
//!
//! ## Callback storage
//!
//! Reserving a pool slot is only half the machinery — the other half
//! is remembering *what* to run when a native symbol fires. That is
//! [`CallbackTable`]: a `POOL_SIZE`-sized [`RwLock`]-guarded vector of
//! [`CallbackEntry`] arms, one per pool slot. Wired up by
//! `WamrEngine::create_host_func{,_ext,_async}` — see `src/lib.rs`.

use std::sync::{Arc, Mutex, RwLock};

use wasmcm_host_api::engine::{HostFuncCallback, HostFuncCallbackAsync, HostFuncCallbackExt};
use wasmcm_host_api::{Error, FuncType, HostEngine, Value};

/// Pool ceiling — number of `wasmcm_dispatcher_N` native symbols the
/// crate reserves at engine init.
pub const POOL_SIZE: usize = 256;

/// The currently-registered dispatcher for function-binding imports.
///
/// Same shape as `hosts/rust-cm`'s ambient-dispatcher slot — records
/// the guest instance + export name that speaks dispatcher-frame v1.
#[derive(Clone, Debug)]
pub struct ActiveDispatcher {
    /// `Resource<Instance>::rep()` of the guest instance that owns the
    /// callback table.
    pub instance_rep: u32,
    /// Name of the export on the dispatcher instance that speaks the
    /// dispatcher-frame v1 protocol (usually `wasmcm_dispatch`).
    pub export_name: String,
}

/// Shared handle to the ambient-dispatcher slot. Cheap to clone; the
/// underlying storage is an `Arc<Mutex<Option<ActiveDispatcher>>>`.
pub type DispatcherRegistry = Arc<Mutex<Option<ActiveDispatcher>>>;

/// Construct an empty registry.
#[must_use]
pub fn new_dispatcher_registry() -> DispatcherRegistry {
    Arc::new(Mutex::new(None))
}

/// One slot in the pool: which callback-id this slot's native symbol
/// currently dispatches to, or `None` if free.
#[derive(Clone, Debug)]
struct Slot {
    callback_id: Option<u64>,
}

/// The pool itself — a fixed-size table of internal slots guarded by
/// an `RwLock`. Read-heavy: reads happen on every dispatcher call,
/// writes only at reserve / release time.
pub struct DispatcherPool {
    slots: RwLock<Vec<Slot>>,
}

impl Default for DispatcherPool {
    fn default() -> Self {
        Self::new()
    }
}

impl DispatcherPool {
    /// Build an empty pool with [`POOL_SIZE`] free slots.
    #[must_use]
    pub fn new() -> Self {
        let slots = (0..POOL_SIZE).map(|_| Slot { callback_id: None }).collect();
        Self {
            slots: RwLock::new(slots),
        }
    }

    /// Reserve a slot for the given callback-id. Returns the slot index
    /// (which corresponds to the native symbol
    /// `wasmcm_dispatcher_{index}`) that WAMR should link the guest
    /// import against.
    ///
    /// # Errors
    ///
    /// - [`ReserveError::PoolExhausted`] — all [`POOL_SIZE`] slots are in
    ///   use. Caller should surface this as `Error::Unsupported` with a
    ///   diagnostic pointing at this module.
    /// - [`ReserveError::Poisoned`] — the inner `RwLock` was poisoned by
    ///   a previous panic. Fatal.
    pub fn reserve(&self, callback_id: u64) -> Result<usize, ReserveError> {
        let mut slots = self.slots.write().map_err(|_| ReserveError::Poisoned)?;
        for (idx, slot) in slots.iter_mut().enumerate() {
            if slot.callback_id.is_none() {
                slot.callback_id = Some(callback_id);
                return Ok(idx);
            }
        }
        Err(ReserveError::PoolExhausted { ceiling: POOL_SIZE })
    }

    /// Release a previously-reserved slot back to the free set. No-op
    /// if the slot is already free.
    ///
    /// # Errors
    ///
    /// - [`ReserveError::Poisoned`] — inner `RwLock` poisoned.
    /// - [`ReserveError::OutOfRange`] — `index` ≥ [`POOL_SIZE`].
    pub fn release(&self, index: usize) -> Result<(), ReserveError> {
        let mut slots = self.slots.write().map_err(|_| ReserveError::Poisoned)?;
        let slot = slots.get_mut(index).ok_or(ReserveError::OutOfRange {
            index,
            ceiling: POOL_SIZE,
        })?;
        slot.callback_id = None;
        Ok(())
    }

    /// Look up the callback-id currently mapped to `index`.
    #[must_use]
    pub fn callback_id_for(&self, index: usize) -> Option<u64> {
        self.slots.read().ok()?.get(index)?.callback_id
    }

    /// Iterate the reserved slots as `(index, callback_id)` pairs.
    /// Intended for the WAMR-native-registration setup — the pool is
    /// materialized into `NativeSymbol`s once per engine init.
    #[must_use]
    pub fn active_slots(&self) -> Vec<(usize, u64)> {
        self.slots
            .read()
            .map(|s| {
                s.iter()
                    .enumerate()
                    .filter_map(|(i, s)| s.callback_id.map(|id| (i, id)))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Errors returned by pool reservation / release.
#[derive(Debug, thiserror::Error)]
pub enum ReserveError {
    /// All [`POOL_SIZE`] dispatcher-callback slots are in use. Grow the
    /// pool at compile time (bump [`POOL_SIZE`]) or refactor the caller
    /// to reuse bindings across instantiations.
    #[error("dispatcher pool exhausted (ceiling: {ceiling}) — increase POOL_SIZE in hosts/wamr-cm/src/dispatcher.rs or reduce concurrent function-bindings")]
    PoolExhausted {
        /// The current [`POOL_SIZE`] ceiling.
        ceiling: usize,
    },
    /// Slot index outside the pool.
    #[error("slot index {index} out of range (ceiling: {ceiling})")]
    OutOfRange {
        /// The offending index.
        index: usize,
        /// The current [`POOL_SIZE`] ceiling.
        ceiling: usize,
    },
    /// The inner `RwLock` was poisoned by a panic on another thread.
    #[error("dispatcher pool lock poisoned")]
    Poisoned,
}

// ---------------------------------------------------------------------------
// CallbackEntry / CallbackTable — the "what runs" half of the pool.
//
// The `DispatcherPool` above tracks slot ownership; `CallbackTable`
// stores the actual `Arc<dyn Fn ...>` handler for each reserved slot.
// Both are per-`WamrEngine` today — a future landing that promotes the
// pool to the process scope (matching WAMR's global-native model) will
// move both here in lockstep.
// ---------------------------------------------------------------------------

/// One entry in the per-slot callback table. Three arms mirror the
/// three [`wasmcm_host_api::HostEngine`] callback traits:
///
/// - [`CallbackEntry::Narrow`] — [`HostFuncCallback`]. No engine borrow.
/// - [`CallbackEntry::Ext`] — [`HostFuncCallbackExt`]. Widened surface
///   (receives `&dyn HostEngine`) for memory-mode aggregate lifts /
///   `cabi_realloc` callouts.
/// - [`CallbackEntry::Async`] — [`HostFuncCallbackAsync`]. The
///   async-callback variant carries the exact same per-call surface as
///   [`CallbackEntry::Ext`]; the discriminator only matters at
///   registration time so the runtime can distinguish the two intents.
#[derive(Clone)]
pub enum CallbackEntry {
    /// Narrow-surface callback — no engine borrow.
    Narrow {
        /// Declared core-Wasm type of the synthesized func.
        ty: FuncType,
        /// The closure to invoke.
        cb: HostFuncCallback,
    },
    /// Widened-surface (`ext`) callback — receives `&dyn HostEngine`.
    Ext {
        /// Declared core-Wasm type of the synthesized func.
        ty: FuncType,
        /// The closure to invoke.
        cb: HostFuncCallbackExt,
    },
    /// Async-callback surface — signature identical to
    /// [`CallbackEntry::Ext`]; the distinction is which side of the
    /// runtime bridge stores it.
    Async {
        /// Declared core-Wasm type of the synthesized func.
        ty: FuncType,
        /// The closure to invoke.
        cb: HostFuncCallbackAsync,
    },
    /// Dispatcher-indirected callback (`ExternBinding::Func` path) —
    /// stores only the guest-declared type + the `callback_id` the
    /// guest handed the host at instantiate.  Actual dispatch looks
    /// up the callback body via
    /// [`crate::WamrEngine::dispatcher_callback`] at trampoline time.
    /// The indirection lets `HostEngine::instantiate` accept the
    /// dispatcher-callback pattern without forcing consumers to
    /// package their closures into a shared table ahead of instantiate.
    ///
    /// [`CallbackTable::dispatch`] refuses this variant with a clear
    /// diagnostic — the trampoline body detects it BEFORE dispatch
    /// and routes through the engine's dispatcher registry instead.
    DispatcherId {
        /// Declared core-Wasm type of the synthesized func.
        ty: FuncType,
        /// Guest-assigned callback id — the key into
        /// [`crate::WamrEngine::dispatcher_callback`].
        callback_id: u64,
    },
    /// Cross-module trampoline (2026-09-26 — resolves the roadmap
    /// `wamr-cm-host doesn't wire cross-module CoreFunc imports`
    /// friction-ledger entry). The classical component-model
    /// composition case: one core module's export is another core
    /// module's import — surfaced by wasmcm-runtime as
    /// [`wasmcm_host_api::ExternBinding::CoreFunc(fh)`] where `fh`
    /// resolves to a
    /// [`crate::WamrFunctionRef::Sdk`] row in the engine's funcs
    /// table.
    ///
    /// The trampoline body invokes
    /// [`wasmcm_host_api::HostEngine::call`] on the source
    /// [`wasmcm_host_api::FuncHandle`], forwarding args and the
    /// return value across the two WAMR module boundaries. Unlike
    /// [`Self::Narrow`] / [`Self::Ext`] / [`Self::Async`], the body
    /// is NOT a user-supplied closure — it's a pre-baked wamr-cm-
    /// host bridge whose only variable is the source func handle.
    ///
    /// [`CallbackTable::dispatch`] refuses this variant with a clear
    /// diagnostic; the trampoline body detects it BEFORE dispatch
    /// and routes through the wamr-cm-host cross-module bridge.
    CrossModuleTrampoline {
        /// The source func's declared core-Wasm type. Cached at
        /// [`crate::WamrEngine::instantiate`] time by reading
        /// `wamr_sys::wasm_func_get_{param,result}_types` on the
        /// source `wasm_function_inst_t`.
        ty: FuncType,
        /// The source func's handle — resolves to a
        /// [`crate::WamrFunctionRef::Sdk`] row in the engine's funcs
        /// table. Looked up at trampoline-dispatch time to fetch the
        /// raw `wasm_function_inst_t` + parent instance for
        /// `wasm_runtime_call_wasm`.
        source_handle: wasmcm_host_api::FuncHandle,
    },
}

impl CallbackEntry {
    /// The declared core-Wasm signature of the synthesized func.
    #[must_use]
    pub fn func_type(&self) -> &FuncType {
        match self {
            Self::Narrow { ty, .. }
            | Self::Ext { ty, .. }
            | Self::Async { ty, .. }
            | Self::DispatcherId { ty, .. }
            | Self::CrossModuleTrampoline { ty, .. } => ty,
        }
    }

    /// If this is a `DispatcherId` variant, return the guest-assigned
    /// `callback_id`.  The trampoline uses this to detect + route the
    /// dispatcher-indirected path before falling through to
    /// [`CallbackTable::dispatch`].
    #[must_use]
    pub fn dispatcher_id(&self) -> Option<u64> {
        match self {
            Self::DispatcherId { callback_id, .. } => Some(*callback_id),
            _ => None,
        }
    }

    /// If this is a `CrossModuleTrampoline` variant, return the source
    /// func handle. The trampoline uses this to detect + route the
    /// cross-module-import path before falling through to
    /// [`CallbackTable::dispatch`]. Symmetric with
    /// [`Self::dispatcher_id`].
    #[must_use]
    pub fn cross_module_source(&self) -> Option<wasmcm_host_api::FuncHandle> {
        match self {
            Self::CrossModuleTrampoline { source_handle, .. } => Some(*source_handle),
            _ => None,
        }
    }
}

impl core::fmt::Debug for CallbackEntry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Narrow { ty, .. } => f
                .debug_struct("CallbackEntry::Narrow")
                .field("ty", ty)
                .finish(),
            Self::Ext { ty, .. } => f
                .debug_struct("CallbackEntry::Ext")
                .field("ty", ty)
                .finish(),
            Self::Async { ty, .. } => f
                .debug_struct("CallbackEntry::Async")
                .field("ty", ty)
                .finish(),
            Self::DispatcherId { ty, callback_id } => f
                .debug_struct("CallbackEntry::DispatcherId")
                .field("ty", ty)
                .field("callback_id", callback_id)
                .finish(),
            Self::CrossModuleTrampoline { ty, source_handle } => f
                .debug_struct("CallbackEntry::CrossModuleTrampoline")
                .field("ty", ty)
                .field("source_handle", source_handle)
                .finish(),
        }
    }
}

/// Per-engine callback table paired with the pool.
///
/// Indexed by slot in `[0, POOL_SIZE)`. A `None` slot means "reserved
/// but not yet populated" (transient) or "free" (steady state). The
/// slot count is fixed at construction — matches the pool's fixed
/// [`POOL_SIZE`] ceiling.
pub struct CallbackTable {
    slots: RwLock<Vec<Option<CallbackEntry>>>,
}

impl Default for CallbackTable {
    fn default() -> Self {
        Self::new()
    }
}

impl CallbackTable {
    /// Build an empty table sized to [`POOL_SIZE`].
    #[must_use]
    pub fn new() -> Self {
        let slots = (0..POOL_SIZE).map(|_| None).collect();
        Self {
            slots: RwLock::new(slots),
        }
    }

    /// Install `entry` at `slot`. Returns [`Error::UnsupportedFeature`]
    /// on lock poisoning or out-of-range slot; both are effectively
    /// unreachable in normal operation.
    ///
    /// # Errors
    ///
    /// - [`Error::UnsupportedFeature`] on lock poisoning or slot out of
    ///   range (both are process-fatal in practice).
    pub fn install(&self, slot: usize, entry: CallbackEntry) -> Result<(), Error> {
        let mut slots = self
            .slots
            .write()
            .map_err(|_| Error::UnsupportedFeature("callback table lock poisoned".into()))?;
        let dest = slots.get_mut(slot).ok_or_else(|| {
            Error::UnsupportedFeature(format!(
                "callback table slot {slot} out of range (ceiling {POOL_SIZE})",
            ))
        })?;
        *dest = Some(entry);
        Ok(())
    }

    /// Remove and return the entry at `slot`, if any.
    ///
    /// # Errors
    ///
    /// - [`Error::UnsupportedFeature`] on lock poisoning or slot out of
    ///   range.
    pub fn take(&self, slot: usize) -> Result<Option<CallbackEntry>, Error> {
        let mut slots = self
            .slots
            .write()
            .map_err(|_| Error::UnsupportedFeature("callback table lock poisoned".into()))?;
        let dest = slots.get_mut(slot).ok_or_else(|| {
            Error::UnsupportedFeature(format!(
                "callback table slot {slot} out of range (ceiling {POOL_SIZE})",
            ))
        })?;
        Ok(dest.take())
    }

    /// Snapshot the entry at `slot` into a cloned [`CallbackEntry`].
    /// The clone bumps `Arc` refcounts on the stored closure — cheap
    /// on the hot path.
    ///
    /// # Errors
    ///
    /// - [`Error::UnsupportedFeature`] on lock poisoning.
    /// - [`Error::InvalidHandle`] if the slot is empty or out of range.
    pub fn get(&self, slot: usize) -> Result<CallbackEntry, Error> {
        let slots = self
            .slots
            .read()
            .map_err(|_| Error::UnsupportedFeature("callback table lock poisoned".into()))?;
        let entry = slots
            .get(slot)
            .and_then(|s| s.as_ref())
            .ok_or(Error::InvalidHandle)?;
        Ok(entry.clone())
    }

    /// Dispatch the callback stored at `slot`. Narrow callbacks receive
    /// only args; Ext / Async callbacks additionally receive the
    /// supplied `engine` borrow.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidHandle`] if the slot is empty.
    /// - Whatever error arm the callback itself returns.
    pub fn dispatch(
        &self,
        slot: usize,
        engine: &dyn HostEngine,
        args: &[Value],
    ) -> Result<Vec<Value>, Error> {
        let entry = self.get(slot)?;
        match entry {
            CallbackEntry::Narrow { cb, .. } => cb(args),
            CallbackEntry::Ext { cb, .. } | CallbackEntry::Async { cb, .. } => cb(engine, args),
            CallbackEntry::DispatcherId { callback_id, .. } => {
                // Trampoline body detects this variant before calling
                // `dispatch` and routes through
                // `WamrEngine::dispatcher_callback` directly (which
                // holds the closure keyed by callback_id).  Reaching
                // this arm means a non-trampoline caller (e.g. a
                // direct `HostEngine::call` on the FuncHandle) is
                // trying to invoke it — that's unsupported because
                // dispatch here has no access to the outer engine's
                // dispatcher_registry.
                Err(wasmcm_host_api::Error::UnsupportedFeature(format!(
                    "CallbackTable::dispatch cannot invoke DispatcherId(callback_id = {callback_id}) \
                     directly — the WAMR trampoline routes it through \
                     WamrEngine::dispatcher_callback before calling dispatch.  \
                     Direct `HostEngine::call` on a dispatcher-bound FuncHandle is not wired."
                )))
            }
            CallbackEntry::CrossModuleTrampoline { source_handle, .. } => {
                // Symmetric with DispatcherId: the WAMR trampoline
                // body detects this variant before calling `dispatch`
                // and routes through
                // `WamrEngine::call_cross_module_source` (which
                // invokes `wasm_runtime_call_wasm` on the source
                // instance directly). Reaching this arm here means a
                // non-trampoline caller tried to `HostEngine::call`
                // the bridge FuncHandle itself — which would be
                // ill-defined because the bridge only has meaning
                // when driven by the guest-side callee's import.
                Err(wasmcm_host_api::Error::UnsupportedFeature(format!(
                    "CallbackTable::dispatch cannot invoke CrossModuleTrampoline(source_handle = \
                     {source_handle:?}) directly — the WAMR trampoline routes it through \
                     WamrEngine::call_cross_module_source before calling dispatch. If you want \
                     to invoke the source func directly, call `HostEngine::call(source_handle, ...)`."
                )))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_release_roundtrip() {
        let pool = DispatcherPool::new();
        let a = pool.reserve(42).unwrap();
        let b = pool.reserve(43).unwrap();
        assert_ne!(a, b);
        assert_eq!(pool.callback_id_for(a), Some(42));
        assert_eq!(pool.callback_id_for(b), Some(43));
        pool.release(a).unwrap();
        assert_eq!(pool.callback_id_for(a), None);
        let c = pool.reserve(44).unwrap();
        // Freed slot reused first.
        assert_eq!(c, a);
    }

    #[test]
    fn pool_exhaustion_reports_ceiling() {
        let pool = DispatcherPool::new();
        for i in 0..POOL_SIZE as u64 {
            pool.reserve(i).unwrap();
        }
        let err = pool.reserve(9999).unwrap_err();
        match err {
            ReserveError::PoolExhausted { ceiling } => assert_eq!(ceiling, POOL_SIZE),
            other => panic!("unexpected err: {other:?}"),
        }
    }

    #[test]
    fn callback_table_install_get_take_roundtrip() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        let table = CallbackTable::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = calls.clone();
        let entry = CallbackEntry::Narrow {
            ty: FuncType {
                params: Vec::new(),
                results: Vec::new(),
            },
            cb: Arc::new(move |_args| {
                calls_cb.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            }),
        };
        table.install(5, entry).unwrap();
        // Snapshotting bumps refcount but leaves the slot filled.
        let snap = table.get(5).unwrap();
        assert!(matches!(snap, CallbackEntry::Narrow { .. }));
        // Take reclaims the entry.
        let taken = table.take(5).unwrap();
        assert!(taken.is_some());
        // Slot is now empty; subsequent get fails.
        assert!(matches!(table.get(5), Err(Error::InvalidHandle)));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn callback_table_out_of_range_slot_errors() {
        let table = CallbackTable::new();
        let entry = CallbackEntry::Narrow {
            ty: FuncType {
                params: Vec::new(),
                results: Vec::new(),
            },
            cb: Arc::new(|_| Ok(Vec::new())),
        };
        assert!(matches!(
            table.install(POOL_SIZE, entry),
            Err(Error::UnsupportedFeature(_))
        ));
        assert!(matches!(
            table.take(POOL_SIZE + 100),
            Err(Error::UnsupportedFeature(_))
        ));
    }
}
