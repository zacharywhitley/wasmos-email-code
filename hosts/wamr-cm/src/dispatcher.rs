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

use std::sync::{Arc, Mutex, RwLock};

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

/// The pool itself — a fixed-size table of [`Slot`]s guarded by an
/// `RwLock`. Read-heavy: reads happen on every dispatcher call, writes
/// only at reserve / release time.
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
        let slots = (0..POOL_SIZE)
            .map(|_| Slot { callback_id: None })
            .collect();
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
        let slot = slots
            .get_mut(index)
            .ok_or(ReserveError::OutOfRange { index, ceiling: POOL_SIZE })?;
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
}
