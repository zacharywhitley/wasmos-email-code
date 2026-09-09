//! Opaque, generation-checked handles for host-side objects.
//!
//! Per ADR-002, no raw pointer crosses the boundary — every reference
//! is a [`Handle`] carrying a 32-bit slot index and a 32-bit
//! generation counter. A stale handle (correct slot, wrong
//! generation) resolves to [`crate::error::Error::InvalidHandle`],
//! not undefined behaviour.
//!
//! The type parameter `K: HandleKind` gives compile-time kind safety:
//! a [`ModuleHandle`] is not assignable to a slot expecting a
//! [`MemoryHandle`], even though they share the same wire encoding.
//!
//! [`HandleTable`] is provided as a ready-made storage backing for
//! adapters that want a generation-checked slab. Adapters are free to
//! ignore it and reimplement the invariants themselves.

use core::hash::{Hash, Hasher};
use core::marker::PhantomData;

use alloc::vec::Vec;

use crate::error::Error;

/// Marker trait implemented by the six kind tags. Callers should not
/// implement it for their own types.
pub trait HandleKind: 'static {
    /// Human-readable name of the resource kind, used in `Debug`.
    const NAME: &'static str;
}

/// Declare an empty enum tag type plus its [`HandleKind`] impl.
macro_rules! define_kinds {
    ($( $(#[$m:meta])* $kind:ident => $name:literal ),* $(,)?) => {
        $(
            $(#[$m])*
            #[derive(Debug)]
            pub enum $kind {}

            impl HandleKind for $kind {
                const NAME: &'static str = $name;
            }
        )*
    };
}

define_kinds! {
    /// Kind tag for compiled modules.
    ModuleKind   => "module",
    /// Kind tag for instantiated modules.
    InstanceKind => "instance",
    /// Kind tag for exported functions.
    FuncKind     => "func",
    /// Kind tag for exported memories.
    MemoryKind   => "memory",
    /// Kind tag for exported tables.
    TableKind    => "table",
    /// Kind tag for exported globals.
    GlobalKind   => "global",
}

/// Kind-parameterised opaque handle.
///
/// Encodes a 32-bit slot index and a 32-bit generation counter. The
/// combined 64-bit value is available via [`Handle::to_raw`] for
/// FFI / wire encoding.
pub struct Handle<K: HandleKind> {
    slot: u32,
    generation: u32,
    _kind: PhantomData<fn() -> K>,
}

impl<K: HandleKind> Handle<K> {
    /// Construct a handle from raw slot and generation numbers.
    ///
    /// Intended for adapters that maintain their own slab; downstream
    /// runtime code should treat handles as opaque and not call this.
    #[must_use]
    pub const fn new(slot: u32, generation: u32) -> Self {
        Self {
            slot,
            generation,
            _kind: PhantomData,
        }
    }

    /// Slot index assigned by the adapter.
    #[must_use]
    pub const fn slot(self) -> u32 {
        self.slot
    }

    /// Generation counter assigned by the adapter at insertion time.
    #[must_use]
    pub const fn generation(self) -> u32 {
        self.generation
    }

    /// Pack the handle into a single `u64`. Layout is
    /// `(generation << 32) | slot`, matching the wire encoding used by
    /// the dispatcher frame for `funcref` and `externref`.
    #[must_use]
    pub const fn to_raw(self) -> u64 {
        ((self.generation as u64) << 32) | (self.slot as u64)
    }

    /// Inverse of [`Handle::to_raw`]. The caller is responsible for
    /// ensuring the raw value was previously produced by an adapter
    /// of the same kind — a wrong-kind unpack will not panic but
    /// will fail generation checks on lookup.
    #[must_use]
    pub const fn from_raw(raw: u64) -> Self {
        #[allow(clippy::cast_possible_truncation)]
        let slot = raw as u32;
        #[allow(clippy::cast_possible_truncation)]
        let generation = (raw >> 32) as u32;
        Self::new(slot, generation)
    }
}

// Manual impls: `#[derive]` would impose a `K: Trait` bound even
// though `PhantomData<fn() -> K>` satisfies every derived trait
// unconditionally. All handle kinds are zero-sized marker enums.

impl<K: HandleKind> Clone for Handle<K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: HandleKind> Copy for Handle<K> {}

impl<K: HandleKind> PartialEq for Handle<K> {
    fn eq(&self, other: &Self) -> bool {
        self.slot == other.slot && self.generation == other.generation
    }
}

impl<K: HandleKind> Eq for Handle<K> {}

impl<K: HandleKind> Hash for Handle<K> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.slot.hash(state);
        self.generation.hash(state);
    }
}

impl<K: HandleKind> core::fmt::Debug for Handle<K> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Handle")
            .field("kind", &K::NAME)
            .field("slot", &self.slot)
            .field("generation", &self.generation)
            .finish()
    }
}

/// Type alias for handles to compiled modules.
pub type ModuleHandle = Handle<ModuleKind>;
/// Type alias for handles to instantiated modules.
pub type InstanceHandle = Handle<InstanceKind>;
/// Type alias for handles to exported functions.
pub type FuncHandle = Handle<FuncKind>;
/// Type alias for handles to exported memories.
pub type MemoryHandle = Handle<MemoryKind>;
/// Type alias for handles to exported tables.
pub type TableHandle = Handle<TableKind>;
/// Type alias for handles to exported globals.
pub type GlobalHandle = Handle<GlobalKind>;

/// Adapter-facing helper: a slab keyed by generation-checked handles.
///
/// The table stores values in reusable slots and bumps a per-slot
/// generation on removal, so a freed handle can never be aliased by a
/// new one at the same slot. Adapters may use this directly, wrap it,
/// or roll their own — the wire format only concerns [`Handle`].
pub struct HandleTable<T, K: HandleKind> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
    _kind: PhantomData<fn() -> K>,
}

struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

impl<T, K: HandleKind> HandleTable<T, K> {
    /// Create an empty table.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            _kind: PhantomData,
        }
    }

    /// Insert `value` and return a fresh handle referring to it.
    ///
    /// # Panics
    ///
    /// Panics if the table would exceed `u32::MAX` slots (~4 billion).
    /// A real adapter has other resource ceilings well below that.
    ///
    /// The returned handle is guaranteed to encode to a non-zero
    /// `u64` via [`Handle::to_raw`] — slot 0 is permanently reserved
    /// so that `Handle::new(0, 0)` never aliases the dispatcher-frame
    /// v1 null sentinel (see `docs/dispatcher-frame.md` §Per-type
    /// layout: "Zero is reserved for null and never assigned").
    pub fn insert(&mut self, value: T) -> Handle<K> {
        // Lazily reserve slot 0 the first time we allocate. Slot 0 is
        // never populated and never appears in `self.free`, so it stays
        // permanently unassignable — any real handle has slot >= 1 and
        // therefore a non-zero raw encoding.
        if self.slots.is_empty() {
            self.slots.push(Slot {
                generation: 0,
                value: None,
            });
        }
        if let Some(slot_idx) = self.free.pop() {
            debug_assert!(slot_idx != 0, "reserved slot 0 must never enter free list");
            let slot = &mut self.slots[usize_of(slot_idx)];
            debug_assert!(slot.value.is_none(), "free slot must be empty");
            slot.value = Some(value);
            Handle::new(slot_idx, slot.generation)
        } else {
            let slot_idx =
                u32::try_from(self.slots.len()).expect("handle table exceeded u32::MAX slots");
            self.slots.push(Slot {
                generation: 0,
                value: Some(value),
            });
            Handle::new(slot_idx, 0)
        }
    }

    /// Look up the value referenced by `handle`.
    ///
    /// Returns [`Error::InvalidHandle`] if the slot is out of range,
    /// currently free, or the handle's generation does not match the
    /// slot's current generation.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidHandle`] on any failed generation check.
    pub fn get(&self, handle: Handle<K>) -> Result<&T, Error> {
        let slot = self
            .slots
            .get(usize_of(handle.slot()))
            .ok_or(Error::InvalidHandle)?;
        if slot.generation != handle.generation() {
            return Err(Error::InvalidHandle);
        }
        slot.value.as_ref().ok_or(Error::InvalidHandle)
    }

    /// Mutable variant of [`HandleTable::get`].
    ///
    /// # Errors
    ///
    /// [`Error::InvalidHandle`] on any failed generation check.
    pub fn get_mut(&mut self, handle: Handle<K>) -> Result<&mut T, Error> {
        let slot = self
            .slots
            .get_mut(usize_of(handle.slot()))
            .ok_or(Error::InvalidHandle)?;
        if slot.generation != handle.generation() {
            return Err(Error::InvalidHandle);
        }
        slot.value.as_mut().ok_or(Error::InvalidHandle)
    }

    /// Remove and return the value referenced by `handle`, bumping
    /// the slot's generation so future uses of `handle` fail.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidHandle`] on any failed generation check.
    pub fn remove(&mut self, handle: Handle<K>) -> Result<T, Error> {
        let slot_idx = handle.slot();
        let slot = self
            .slots
            .get_mut(usize_of(slot_idx))
            .ok_or(Error::InvalidHandle)?;
        if slot.generation != handle.generation() {
            return Err(Error::InvalidHandle);
        }
        let value = slot.value.take().ok_or(Error::InvalidHandle)?;
        slot.generation = slot.generation.wrapping_add(1);
        self.free.push(slot_idx);
        Ok(value)
    }

    /// Number of currently-live entries.
    ///
    /// Accounts for the permanently-reserved slot 0 (see
    /// [`HandleTable::insert`]) so an empty table reports zero.
    #[must_use]
    pub fn len(&self) -> usize {
        if self.slots.is_empty() {
            0
        } else {
            // slots[0] is the reserved sentinel; every other slot is
            // either populated or in `self.free`.
            self.slots.len() - self.free.len() - 1
        }
    }

    /// `true` when the table has no live entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<T, K: HandleKind> Default for HandleTable<T, K> {
    fn default() -> Self {
        Self::new()
    }
}

/// Widen a `u32` slot index to `usize` without triggering the
/// pedantic cast lints. `usize` is at least 32 bits on every target
/// this crate cares about; the `try_into` fallback keeps the code
/// honest on 16-bit exotica.
#[inline]
fn usize_of(x: u32) -> usize {
    usize::try_from(x).expect("usize must be at least 32 bits wide")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After a value is removed and a new one inserted at the same
    /// slot, the old handle must fail generation-check but the fresh
    /// handle must resolve correctly.
    #[test]
    fn stale_handle_rejected_after_reinsert() {
        let mut table: HandleTable<&'static str, ModuleKind> = HandleTable::new();
        let h1 = table.insert("first");
        assert_eq!(*table.get(h1).unwrap(), "first");

        let removed = table.remove(h1).unwrap();
        assert_eq!(removed, "first");
        assert!(matches!(table.get(h1), Err(Error::InvalidHandle)));

        // The next insert should reuse the same slot but with a fresh
        // generation. The old handle stays invalid; the new one works.
        let h2 = table.insert("second");
        assert_eq!(h1.slot(), h2.slot(), "slot should be reused");
        assert_ne!(
            h1.generation(),
            h2.generation(),
            "generation must be bumped"
        );
        assert!(matches!(table.get(h1), Err(Error::InvalidHandle)));
        assert_eq!(*table.get(h2).unwrap(), "second");
    }

    /// Regression for the null-collision bug flagged by the M2
    /// mock-adapter review (docs/milestones/m2-artifacts/mock-review.md
    /// finding #1): the very first `insert` must not return a handle
    /// whose raw `u64` encoding is `0` — that value is the
    /// dispatcher-frame v1 null sentinel and would make
    /// `Some(first_handle)` indistinguishable from `None` on a
    /// funcref / externref round-trip.
    #[test]
    fn first_handle_never_encodes_to_null_sentinel() {
        let mut table: HandleTable<u32, FuncKind> = HandleTable::new();
        let h1 = table.insert(42);
        assert_ne!(h1.slot(), 0, "slot 0 must stay reserved");
        assert_ne!(h1.to_raw(), 0, "raw must never equal the null sentinel");
        // Round-trip through raw preserves the non-zero property.
        let round_tripped = Handle::<FuncKind>::from_raw(h1.to_raw());
        assert_ne!(round_tripped.to_raw(), 0);
        // len() accounts for the sentinel — a table with one live entry
        // reports 1, not 2.
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn out_of_range_slot_rejected() {
        let table: HandleTable<u32, MemoryKind> = HandleTable::new();
        let bogus = Handle::<MemoryKind>::new(42, 0);
        assert!(matches!(table.get(bogus), Err(Error::InvalidHandle)));
    }

    #[test]
    fn raw_encoding_round_trip() {
        let h = Handle::<FuncKind>::new(0x1234_5678, 0x9abc_def0);
        let raw = h.to_raw();
        assert_eq!(raw, 0x9abc_def0_1234_5678);
        let back = Handle::<FuncKind>::from_raw(raw);
        assert_eq!(back, h);
    }
}
