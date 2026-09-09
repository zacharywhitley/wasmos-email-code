//! Freelist-backed handle tables. Match the JS shim's semantics:
//! slot 0 is reserved as the null handle, allocation is monotonic and
//! reuses freelist slots when available. Thread-safe via `Arc<Mutex<_>>`
//! since Rust hosts can be multi-threaded (unlike the single-threaded JS
//! shim).

use std::sync::{Arc, Mutex};

/// Handle value passed across the guest boundary. `0` means null.
pub type Handle = u64;

/// Sentinel for the null handle.
pub const NULL_HANDLE: Handle = 0;

/// Thread-safe freelist-backed table storing `T` by opaque handle.
#[derive(Debug)]
pub struct HandleTable<T> {
    inner: Arc<Mutex<Inner<T>>>,
}

impl<T> Clone for HandleTable<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

#[derive(Debug)]
struct Inner<T> {
    slots: Vec<Option<T>>,
    free: Vec<usize>,
}

impl<T> Default for HandleTable<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> HandleTable<T> {
    /// Fresh table with slot 0 reserved for the null handle.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                slots: vec![None],
                free: Vec::new(),
            })),
        }
    }

    /// Insert a value; returns the handle (>= 1).
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned by a prior panic.
    pub fn insert(&self, value: T) -> Handle {
        let mut inner = self.inner.lock().expect("handle table mutex poisoned");
        if let Some(slot) = inner.free.pop() {
            inner.slots[slot] = Some(value);
            slot as Handle
        } else {
            let slot = inner.slots.len();
            inner.slots.push(Some(value));
            slot as Handle
        }
    }
}

impl<T: Clone> HandleTable<T> {
    /// Look up by handle. Returns `None` for null / removed / out-of-range.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned by a prior panic.
    #[must_use]
    pub fn get(&self, handle: Handle) -> Option<T> {
        if handle == NULL_HANDLE {
            return None;
        }
        let inner = self.inner.lock().expect("handle table mutex poisoned");
        let slot = handle as usize;
        if slot >= inner.slots.len() {
            return None;
        }
        inner.slots[slot].clone()
    }
}

impl<T> HandleTable<T> {
    /// Remove and return the value, freeing the slot for reuse. Returns
    /// `None` if the handle wasn't live.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned by a prior panic.
    pub fn remove(&self, handle: Handle) -> Option<T> {
        if handle == NULL_HANDLE {
            return None;
        }
        let mut inner = self.inner.lock().expect("handle table mutex poisoned");
        let slot = handle as usize;
        if slot < 1 || slot >= inner.slots.len() {
            return None;
        }
        let value = inner.slots[slot].take()?;
        inner.free.push(slot);
        Some(value)
    }

    /// Number of live entries. Useful for tests and diagnostics.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned by a prior panic.
    #[must_use]
    pub fn live_count(&self) -> usize {
        let inner = self.inner.lock().expect("handle table mutex poisoned");
        inner.slots.iter().skip(1).filter(|s| s.is_some()).count()
    }

    /// Replace the value at `handle` in-place. Returns `false` when the
    /// handle is null, freed, or out of range — the previous value is
    /// left untouched in that case. On success the prior value is
    /// dropped and the new one takes its slot without rotating the
    /// handle. Analogous to a `slice[i] = new_value` on a live slot.
    ///
    /// Used by [`crate::primitives::HostState::attach_provider_memory`]
    /// to update a `ProviderEntry`'s memory slot without minting a
    /// fresh handle (Holdout-3.5).
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned by a prior panic.
    pub fn replace(&self, handle: Handle, value: T) -> bool {
        if handle == NULL_HANDLE {
            return false;
        }
        let mut inner = self.inner.lock().expect("handle table mutex poisoned");
        let slot = handle as usize;
        if slot >= inner.slots.len() || inner.slots[slot].is_none() {
            return false;
        }
        inner.slots[slot] = Some(value);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_ids_start_at_one() {
        let t: HandleTable<u32> = HandleTable::new();
        assert_eq!(t.insert(10), 1);
        assert_eq!(t.insert(20), 2);
        assert_eq!(t.insert(30), 3);
    }

    #[test]
    fn freelist_reuses_slots() {
        let t: HandleTable<u32> = HandleTable::new();
        let a = t.insert(1);
        let b = t.insert(2);
        let c = t.insert(3);
        assert_eq!((a, b, c), (1, 2, 3));
        t.remove(b);
        assert_eq!(t.insert(20), 2);
    }

    #[test]
    fn null_and_missing_return_none() {
        let t: HandleTable<u32> = HandleTable::new();
        let h = t.insert(42);
        assert_eq!(t.get(h), Some(42));
        t.remove(h);
        assert_eq!(t.get(h), None);
        assert_eq!(t.get(999), None);
        assert_eq!(t.get(NULL_HANDLE), None);
    }

    #[test]
    fn replace_updates_live_slot_in_place() {
        let t: HandleTable<u32> = HandleTable::new();
        let h = t.insert(10);
        assert!(t.replace(h, 99));
        assert_eq!(t.get(h), Some(99));
    }

    #[test]
    fn replace_returns_false_on_null_freed_or_out_of_range() {
        let t: HandleTable<u32> = HandleTable::new();
        let h = t.insert(1);
        t.remove(h);
        assert!(!t.replace(h, 2));
        assert!(!t.replace(NULL_HANDLE, 3));
        assert!(!t.replace(9_999, 4));
    }
}
