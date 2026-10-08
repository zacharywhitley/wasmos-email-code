//! Resource semantics.
//!
//! Owns:
//!   - per-instance resource tables (handle → `(rep, owning-instance, num_lends)`)
//!   - `own<T>` / `borrow<T>` distinction and transfer rules
//!   - generational handle safety (16-bit generation + 16-bit slot,
//!     packed into a single 32-bit [`ResourceHandle`])
//!   - destructor dispatch (guest-driven; the host only executes
//!     `call(dtor, [rep])`)
//!   - borrow-scope enforcement (trap if a borrow outlives its owner)
//!
//! Never exposes raw pointers. All handles are opaque
//! [`ResourceHandle`] values.
//!
//! # Milestone 6 scope
//!
//! Foundational path: the table + `new_own` / `drop_own` / `rep` API,
//! generational-safe on stale handles. Enough to pass a single-component
//! resource fixture of the `counter { constructor; increment; value }`
//! shape. `own` transfer between instances, `borrow` lease-tracking with
//! destructor guards, and dtor dispatch grow in later milestones (M7+).
//!
//! # Handle layout
//!
//! [`ResourceHandle`] is a `u32`. The resource table packs a 16-bit
//! generation counter and a 16-bit slot ordinal into that word:
//! `handle = (generation << 16) | slot`. Every allocation cycle of a
//! slot bumps its generation, so a caller holding a stale handle after
//! `drop_own` (or after the slot has been recycled) sees a generation
//! mismatch and fails lookup with [`ResourceError::StaleHandle`].
//!
//! Limits: `65_536` live slots per table, `65_536` recycles per slot.
//! The Canonical ABI spec allows a full 32-bit slot space; we widen this
//! only when a downstream user hits the cap — the split-bits encoding
//! is the simplest carrier that keeps [`ResourceHandle`] a single `u32`
//! and still detects stale accesses.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

pub use wasmcm_canonical::ResourceHandle;
pub use wasmcm_ir::{CoreValType, ResourceId};

/// Number of bits reserved for the generation counter in the packed
/// [`ResourceHandle`] word. Chosen so `slot << 16 | generation` fits
/// naturally in the u32 wire format.
const GEN_BITS: u32 = 16;
const GEN_MASK: u32 = (1 << GEN_BITS) - 1;
const SLOT_MASK: u32 = (1 << GEN_BITS) - 1;

/// Maximum number of live slots in a single [`ResourceTable`].
///
/// Bounded by the 16-bit slot ordinal in the packed handle layout —
/// see the module doc for the split-bits story.
pub const MAX_SLOTS: usize = 1 << GEN_BITS;

/// An identifier for the component instance that owns a resource.
///
/// Keeps the resource table decoupled from `wasmcm_ir::InstanceIdx` so
/// callers can use whatever identity space suits their runtime layer
/// (host instance handle, wasmtime store id, integer ordinal). The
/// runtime pairs each `ResourceTable` with a specific instance owner;
/// this newtype guards against accidental cross-instance aliasing.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct InstanceOwner(pub u32);

impl InstanceOwner {
    /// Construct an `InstanceOwner` from a raw instance ordinal.
    #[must_use]
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    /// The raw ordinal.
    #[must_use]
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

/// A single live slot's payload.
///
/// `rep_value` is the guest's resource representation — for a
/// `(resource (rep i32))` this is a zero-extended `u32` value; for any
/// future `i64` rep it fits verbatim. Kept as a `u64` so the same
/// entry shape carries every core rep the ABI allows.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ResourceEntry {
    /// The guest's canonical rep value.
    pub rep_value: u64,
    /// The instance that owns this handle. Cross-instance drops
    /// surface as [`ResourceError::WrongOwner`].
    pub owning_instance: InstanceOwner,
    /// Number of live borrows leased against this owning handle. An
    /// owning handle with `num_lends > 0` cannot be dropped — the M7
    /// borrow-scope enforcement pass rejects such drops with
    /// [`ResourceError::OutstandingBorrows`].
    pub num_lends: u32,
}

/// Error returned by resource-table operations.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum ResourceError {
    /// The handle refers to a slot that has already been dropped or
    /// never allocated. Distinguished from
    /// [`Self::SlotOutOfBounds`] so callers can tell "you released
    /// this" from "you forged this".
    #[error("stale resource handle: slot={slot} expected_gen={expected} found_gen={found}")]
    StaleHandle {
        /// Slot index the caller referenced.
        slot: u32,
        /// The generation the caller's handle encoded.
        expected: u32,
        /// The generation the table currently holds for that slot.
        found: u32,
    },

    /// The handle names a slot outside the currently-provisioned range.
    #[error("resource slot {slot} out of bounds (allocated: {allocated})")]
    SlotOutOfBounds {
        /// Slot index the caller referenced.
        slot: u32,
        /// Number of slots the table has ever provisioned.
        allocated: u32,
    },

    /// The table is at [`MAX_SLOTS`] live entries and cannot mint a
    /// fresh handle. In practice this cap is generous; hitting it
    /// signals a resource leak in the guest.
    #[error("resource table exhausted ({0} slots in use)")]
    TableFull(usize),

    /// A drop targeted an owning handle that still has live borrows.
    /// Reserved for the M7 borrow-tracking pass — surfaced today for
    /// callers wanting to run the check eagerly.
    #[error("cannot drop resource {slot}: {lends} outstanding borrow(s)")]
    OutstandingBorrows {
        /// Slot index of the owning handle.
        slot: u32,
        /// Number of live borrows.
        lends: u32,
    },

    /// A drop targeted an owning handle from a different instance
    /// than the one that minted it. Surfaced by the ownership-checked
    /// entry points ([`ResourceTable::drop_own_by`],
    /// [`ResourceTable::begin_lend`]) that the M6 cross-component
    /// transfer / borrow-scope enforcement layer plugs on top of the
    /// raw table API.
    #[error(
        "wrong-owner access on slot {slot}: minted by instance {minter}, accessed by {caller}"
    )]
    WrongOwner {
        /// Slot index of the owning handle.
        slot: u32,
        /// Instance that minted the handle.
        minter: u32,
        /// Instance that attempted the access.
        caller: u32,
    },

    /// [`ResourceTable::end_lend`] was called on a handle whose
    /// `num_lends` counter is already zero — a scope-tracking
    /// bookkeeping bug (more `end_lend`s than `begin_lend`s). Kept
    /// distinct from [`Self::StaleHandle`] so callers can tell a
    /// caller-side accounting bug apart from a stale handle.
    #[error("borrow underflow on slot {slot}: end_lend called with num_lends already 0")]
    BorrowUnderflow {
        /// Slot index of the underflowed handle.
        slot: u32,
    },
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum SlotState {
    Free,
    Live(ResourceEntry),
}

/// A per-instance resource table.
///
/// Holds every live handle a single component instance has for one
/// resource type. Callers keep one [`ResourceTable`] per
/// `(instance, resource_type)` pair. `rep` records the resource type's
/// declared core-Wasm representation (typically `CoreValType::I32`) so
/// downstream lift/lower and dtor dispatch can validate call
/// signatures against it.
#[derive(Debug)]
pub struct ResourceTable {
    rep: CoreValType,
    owner: InstanceOwner,
    slots: Vec<SlotState>,
    /// One generation counter per slot. Bumped on every drop so
    /// subsequent lookups with a stale handle fail the generation
    /// check. `u16` in intent (matches [`GEN_BITS`]); stored as `u32`
    /// for cheap arithmetic.
    generations: Vec<u32>,
    /// Free-list of slot indices ready for reuse. LIFO — freshly
    /// dropped slots are re-issued first so the generation counter
    /// bumps concentrate on hot slots, catching stale handles sooner
    /// in the common "double-drop" bug pattern.
    free: Vec<u32>,
    live_count: usize,
    #[cfg(feature = "verification-mutants")]
    mutation: MutationMode,
}

/// Deliberate defect modes for the verification-mutant harness.
///
/// Each variant flips one correctness check. ADR-0037 FV-1 Phase
/// 1b.4 wires these behind the `verification-mutants` feature so no
/// production path can select a buggy mode by accident.
#[cfg(feature = "verification-mutants")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MutationMode {
    /// No mutation; identical to the production path.
    None,
    /// `drop_own` does not bump the slot generation. Stale handles
    /// then successfully resolve on subsequent `rep` / `drop_own`
    /// calls that should have returned `StaleHandle`.
    SkipGenerationBump,
    /// `drop_own_by` + `begin_lend` skip the `caller == owner` check.
    /// Wrong-instance drops and lends go through silently.
    SkipOwnerCheck,
    /// `drop_own` ignores `num_lends > 0`. An owning handle with
    /// outstanding borrows can be dropped, orphaning the borrows.
    AllowDropWithBorrows,
}

#[cfg(feature = "verification-mutants")]
impl Default for MutationMode {
    fn default() -> Self {
        Self::None
    }
}

impl ResourceTable {
    /// Construct an empty resource table for a resource type whose
    /// canonical rep is `rep`, owned by `owner`.
    #[must_use]
    pub fn new(rep: CoreValType, owner: InstanceOwner) -> Self {
        Self {
            rep,
            owner,
            slots: Vec::new(),
            generations: Vec::new(),
            free: Vec::new(),
            live_count: 0,
            #[cfg(feature = "verification-mutants")]
            mutation: MutationMode::None,
        }
    }

    /// Construct a resource table with a specific [`MutationMode`]
    /// enabled. Dev-time only — gated behind the `verification-mutants`
    /// feature. Production code always uses [`Self::new`].
    #[cfg(feature = "verification-mutants")]
    #[must_use]
    pub fn new_with_mutation(
        rep: CoreValType,
        owner: InstanceOwner,
        mutation: MutationMode,
    ) -> Self {
        Self {
            rep,
            owner,
            slots: Vec::new(),
            generations: Vec::new(),
            free: Vec::new(),
            live_count: 0,
            mutation,
        }
    }

    /// Number of currently-live handles in this table.
    #[must_use]
    pub const fn live_count(&self) -> usize {
        self.live_count
    }

    /// The rep type this table was declared with.
    #[must_use]
    pub const fn rep_ty(&self) -> CoreValType {
        self.rep
    }

    /// The owning instance this table was declared for.
    #[must_use]
    pub const fn owner(&self) -> InstanceOwner {
        self.owner
    }

    /// Allocate a fresh owning handle carrying `rep_value`.
    ///
    /// SPEC NOTE: §Handle Tables — `canon resource.new` mints a new
    /// entry. This is the underlying allocator; the canon opcode's
    /// name is `new_own` here because it explicitly minted an
    /// *owning* handle (the table only carries owning handles at
    /// rest; borrows are transient references derived from an owner
    /// and tracked via `num_lends`).
    ///
    /// # Errors
    ///
    /// [`ResourceError::TableFull`] if the table is at [`MAX_SLOTS`].
    pub fn new_own(&mut self, rep_value: u64) -> Result<ResourceHandle, ResourceError> {
        let entry = ResourceEntry {
            rep_value,
            owning_instance: self.owner,
            num_lends: 0,
        };
        let (slot, generation) = if let Some(slot) = self.free.pop() {
            // Recycled slot: install the entry, keep the generation
            // that `drop_own` bumped to. Any old handle referencing
            // this slot now fails the generation check.
            let idx = slot as usize;
            self.slots[idx] = SlotState::Live(entry);
            (slot, self.generations[idx])
        } else {
            if self.slots.len() >= MAX_SLOTS {
                return Err(ResourceError::TableFull(self.slots.len()));
            }
            #[allow(clippy::cast_possible_truncation)]
            let slot = self.slots.len() as u32;
            self.slots.push(SlotState::Live(entry));
            // Fresh slots start at generation 0.
            self.generations.push(0);
            (slot, 0)
        };
        self.live_count = self.live_count.saturating_add(1);
        Ok(pack_handle(slot, generation))
    }

    /// Drop an owning handle, returning its `rep_value`.
    ///
    /// SPEC NOTE: §Handle Tables — `canon resource.drop`. The generation
    /// counter is bumped so any subsequent lookup with the same handle
    /// fails with [`ResourceError::StaleHandle`]. The rep is returned
    /// so callers can feed it into a guest-declared destructor via the
    /// resource type's `dtor` index — the dtor dispatch itself lives
    /// one layer up, in the runtime crate, and lands in M7.
    ///
    /// # Errors
    ///
    /// - [`ResourceError::SlotOutOfBounds`] if the handle's slot index
    ///   exceeds the number of provisioned slots (forged handle).
    /// - [`ResourceError::StaleHandle`] if the generation doesn't
    ///   match the slot's current generation (stale handle).
    /// - [`ResourceError::OutstandingBorrows`] if the entry still has
    ///   live borrows.
    pub fn drop_own(&mut self, handle: ResourceHandle) -> Result<u64, ResourceError> {
        let (slot, gen_) = unpack_handle(handle);
        self.check_slot(slot, gen_)?;
        let idx = slot as usize;
        let entry = match self.slots[idx] {
            SlotState::Live(e) => e,
            SlotState::Free => {
                // The generation check above already caught the
                // typical stale case; if we still hit `Free` here it
                // means the caller forged a handle whose generation
                // *coincidentally* matches the current slot's (only
                // possible if the caller preserved the exact
                // just-bumped generation across a drop — i.e. a
                // double-drop of the same handle). Report as stale.
                return Err(ResourceError::StaleHandle {
                    slot,
                    expected: gen_,
                    found: self.generations[idx],
                });
            }
        };
        #[cfg(feature = "verification-mutants")]
        let skip_borrow_check = matches!(self.mutation, MutationMode::AllowDropWithBorrows);
        #[cfg(not(feature = "verification-mutants"))]
        let skip_borrow_check = false;
        if entry.num_lends > 0 && !skip_borrow_check {
            return Err(ResourceError::OutstandingBorrows {
                slot,
                lends: entry.num_lends,
            });
        }
        // Bump the generation *before* freeing the slot so the recycle
        // path sees the incremented value and any surviving old handle
        // fails the check. Wrap-around at u16 is fine — collisions
        // require exactly `MAX_SLOTS + 1` recycles of the same slot
        // holding a stale handle, which is out of scope for foundational
        // safety.
        #[cfg(feature = "verification-mutants")]
        let bump_generation = !matches!(self.mutation, MutationMode::SkipGenerationBump);
        #[cfg(not(feature = "verification-mutants"))]
        let bump_generation = true;
        if bump_generation {
            self.generations[idx] = self.generations[idx].wrapping_add(1) & GEN_MASK;
        }
        self.slots[idx] = SlotState::Free;
        self.free.push(slot);
        self.live_count = self.live_count.saturating_sub(1);
        Ok(entry.rep_value)
    }

    /// Look up the `rep_value` for a handle without consuming it.
    ///
    /// SPEC NOTE: §Handle Tables — `canon resource.rep`. The generation
    /// check is identical to [`Self::drop_own`]'s; a stale handle is
    /// rejected with [`ResourceError::StaleHandle`].
    ///
    /// # Errors
    ///
    /// - [`ResourceError::SlotOutOfBounds`] on a forged slot index.
    /// - [`ResourceError::StaleHandle`] on a stale generation.
    pub fn rep(&self, handle: ResourceHandle) -> Result<u64, ResourceError> {
        let (slot, gen_) = unpack_handle(handle);
        self.check_slot(slot, gen_)?;
        let idx = slot as usize;
        match self.slots[idx] {
            SlotState::Live(e) => Ok(e.rep_value),
            SlotState::Free => Err(ResourceError::StaleHandle {
                slot,
                expected: gen_,
                found: self.generations[idx],
            }),
        }
    }

    /// Look up an owning entry mutably — used by future borrow-lease
    /// machinery to bump `num_lends`. Returned in M6 so tests can
    /// exercise the borrow-counter without waiting for the canon
    /// opcode plumbing.
    ///
    /// # Errors
    ///
    /// Same as [`Self::rep`].
    pub fn entry_mut(
        &mut self,
        handle: ResourceHandle,
    ) -> Result<&mut ResourceEntry, ResourceError> {
        let (slot, gen_) = unpack_handle(handle);
        self.check_slot(slot, gen_)?;
        let idx = slot as usize;
        match &mut self.slots[idx] {
            SlotState::Live(e) => Ok(e),
            SlotState::Free => Err(ResourceError::StaleHandle {
                slot,
                expected: gen_,
                found: self.generations[idx],
            }),
        }
    }

    /// Look up the [`InstanceOwner`] recorded on an entry without
    /// consuming it. Used by the runtime's cross-component transfer
    /// path to route the `WrongOwner` diagnostic before the actual
    /// drop / borrow-lease call.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::rep`].
    pub fn owning_instance_of(
        &self,
        handle: ResourceHandle,
    ) -> Result<InstanceOwner, ResourceError> {
        let (slot, gen_) = unpack_handle(handle);
        self.check_slot(slot, gen_)?;
        let idx = slot as usize;
        match self.slots[idx] {
            SlotState::Live(e) => Ok(e.owning_instance),
            SlotState::Free => Err(ResourceError::StaleHandle {
                slot,
                expected: gen_,
                found: self.generations[idx],
            }),
        }
    }

    /// Drop an owning handle, but first refuse if `caller` is not the
    /// instance that minted it.
    ///
    /// SPEC NOTE: `CanonicalABI.md` §canon `resource.drop` requires
    /// the dropping context to be the same component instance that
    /// owns the handle. The wire's canon-lower entry validates that
    /// invariant; this method surfaces the same rule at the
    /// resource-table layer so the runtime can enforce it uniformly
    /// whether the drop is host-driven or guest-driven.
    ///
    /// The `caller` check runs BEFORE the borrow-count check so a
    /// wrong-owner drop of a handle that also has live borrows
    /// surfaces the ownership violation (the more diagnostic-useful
    /// arm) rather than the borrow arm.
    ///
    /// # Errors
    ///
    /// - [`ResourceError::SlotOutOfBounds`] on a forged slot.
    /// - [`ResourceError::StaleHandle`] on a stale generation.
    /// - [`ResourceError::WrongOwner`] if `caller != owning_instance`.
    /// - [`ResourceError::OutstandingBorrows`] if the entry still has
    ///   live borrows.
    pub fn drop_own_by(
        &mut self,
        handle: ResourceHandle,
        caller: InstanceOwner,
    ) -> Result<u64, ResourceError> {
        let owner = self.owning_instance_of(handle)?;
        #[cfg(feature = "verification-mutants")]
        let skip_owner_check = matches!(self.mutation, MutationMode::SkipOwnerCheck);
        #[cfg(not(feature = "verification-mutants"))]
        let skip_owner_check = false;
        if owner != caller && !skip_owner_check {
            let (slot, _) = unpack_handle(handle);
            return Err(ResourceError::WrongOwner {
                slot,
                minter: owner.as_u32(),
                caller: caller.as_u32(),
            });
        }
        self.drop_own(handle)
    }

    /// Take out a borrow lease against an owning handle.
    ///
    /// Bumps the entry's `num_lends` counter by one and returns the
    /// underlying `rep_value` so the borrow's receiving side can
    /// operate on the resource without cloning the handle. Callers
    /// MUST balance every `begin_lend` with an [`Self::end_lend`]
    /// call once the lease's scope closes; the [`Self::drop_own`] /
    /// [`Self::drop_own_by`] paths refuse to reclaim a slot whose
    /// `num_lends` is still positive, which is how the borrow-scope
    /// enforcement rule surfaces to callers.
    ///
    /// If `caller` disagrees with the entry's `owning_instance`, the
    /// call is rejected with [`ResourceError::WrongOwner`] — an
    /// instance cannot lease out a resource it does not own.
    ///
    /// # Errors
    ///
    /// - [`ResourceError::SlotOutOfBounds`] on a forged slot.
    /// - [`ResourceError::StaleHandle`] on a stale generation.
    /// - [`ResourceError::WrongOwner`] if `caller != owning_instance`.
    pub fn begin_lend(
        &mut self,
        handle: ResourceHandle,
        caller: InstanceOwner,
    ) -> Result<u64, ResourceError> {
        let owner = self.owning_instance_of(handle)?;
        #[cfg(feature = "verification-mutants")]
        let skip_owner_check = matches!(self.mutation, MutationMode::SkipOwnerCheck);
        #[cfg(not(feature = "verification-mutants"))]
        let skip_owner_check = false;
        if owner != caller && !skip_owner_check {
            let (slot, _) = unpack_handle(handle);
            return Err(ResourceError::WrongOwner {
                slot,
                minter: owner.as_u32(),
                caller: caller.as_u32(),
            });
        }
        let entry = self.entry_mut(handle)?;
        entry.num_lends = entry.num_lends.saturating_add(1);
        Ok(entry.rep_value)
    }

    /// Release a borrow lease taken out via [`Self::begin_lend`].
    ///
    /// Decrements `num_lends`. If `num_lends` is already zero the
    /// call is rejected with [`ResourceError::BorrowUnderflow`] —
    /// there is no lease to release. Distinguished from
    /// [`ResourceError::StaleHandle`] so a caller-side accounting
    /// bug (more releases than takes) doesn't get misdiagnosed as
    /// a stale-handle bug.
    ///
    /// # Errors
    ///
    /// - [`ResourceError::SlotOutOfBounds`] on a forged slot.
    /// - [`ResourceError::StaleHandle`] on a stale generation.
    /// - [`ResourceError::BorrowUnderflow`] if `num_lends` is already 0.
    pub fn end_lend(&mut self, handle: ResourceHandle) -> Result<(), ResourceError> {
        let entry = self.entry_mut(handle)?;
        if entry.num_lends == 0 {
            let (slot, _) = unpack_handle(handle);
            return Err(ResourceError::BorrowUnderflow { slot });
        }
        entry.num_lends -= 1;
        Ok(())
    }

    fn check_slot(&self, slot: u32, expected_gen: u32) -> Result<(), ResourceError> {
        let idx = slot as usize;
        if idx >= self.slots.len() {
            #[allow(clippy::cast_possible_truncation)]
            let allocated = self.slots.len() as u32;
            return Err(ResourceError::SlotOutOfBounds { slot, allocated });
        }
        if self.generations[idx] != expected_gen {
            return Err(ResourceError::StaleHandle {
                slot,
                expected: expected_gen,
                found: self.generations[idx],
            });
        }
        Ok(())
    }
}

/// Pack a `(slot, generation)` pair into a [`ResourceHandle`].
///
/// Layout: `high 16 bits = generation, low 16 bits = slot`.
#[must_use]
pub const fn pack_handle(slot: u32, generation: u32) -> ResourceHandle {
    let raw = ((generation & GEN_MASK) << GEN_BITS) | (slot & SLOT_MASK);
    ResourceHandle::new(raw)
}

/// Split a [`ResourceHandle`] into its `(slot, generation)` pair.
#[must_use]
pub const fn unpack_handle(handle: ResourceHandle) -> (u32, u32) {
    let raw = handle.as_u32();
    let slot = raw & SLOT_MASK;
    let generation = (raw >> GEN_BITS) & GEN_MASK;
    (slot, generation)
}
