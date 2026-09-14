//! Typed per-sort index newtypes.
//!
//! No bare `u32` is exposed on the IR surface — every cross-reference is
//! wrapped in one of the newtypes here, so mixing a `FuncIdx` with a
//! `CoreFuncIdx` is a type error rather than a debug-print surprise.
//!
//! There is one newtype per index space maintained by the Component
//! Model decoder (see `docs/phase-0/01-operation-inventory.md` §A.1 and
//! `docs/milestones/m1-artifacts/research-cm-binary.md` for the list of
//! spaces the wire format demands).

/// Component-level index into `Component::types`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct TypeIdx(pub u32);

/// The high bit of a [`TypeIdx`] flags a **synthetic** entry produced
/// at projection time by the marshal-side inliner, per the wasmos
/// ADR-0026 §Rollout F.6-adjacent marshal-fix arc (2026-08-10).
///
/// # Why a marker bit
///
/// The projection walker in `wasmcm-runtime::inline_source_local_ref_in_val`
/// occasionally needs to lift a source-local aggregate `TypeDef` (a
/// `Record` / `Variant` / `Enum` / `Flags` / `Tuple<Prim...>` etc.)
/// into the outer scope's TypeIdx space so `ValType::Ref(...)` can
/// name it. The wire-parsed [`crate::Component::types`] and
/// [`crate::Component::types_by_idx`] vectors are immutable during
/// projection (they're `&Component`-visible), so appending a
/// freshly-minted entry there would require breaking the shared
/// borrow. Instead, the runtime attaches an
/// [`crate::SyntheticTypeStore`] to the Component; entries pushed
/// there receive a TypeIdx with this marker bit set, and every
/// resolver checks the bit + dispatches to the store when set.
///
/// The marker is the top bit (bit 31 — `0x8000_0000`). Real
/// wire-parsed TypeIdx values fit within 31 bits — the CM wire
/// format's leb128-encoded `typeidx` never exceeds the outer
/// component's declared type-space size, and no realistic component
/// approaches 2^31 declared types. The bit is available.
pub const SYNTHETIC_TYPE_IDX_MARKER: u32 = 0x8000_0000;

impl TypeIdx {
    /// Mint a synthetic TypeIdx — sets the high marker bit so
    /// resolvers dispatch to the [`crate::SyntheticTypeStore`].
    /// `slot` is the index into the store's own vec (unmarked).
    #[must_use]
    pub const fn synthetic(slot: u32) -> Self {
        Self(slot | SYNTHETIC_TYPE_IDX_MARKER)
    }

    /// True iff this TypeIdx names a synthetic entry (high bit
    /// set). Resolvers dispatch to the
    /// [`crate::SyntheticTypeStore`] on true; look up
    /// [`crate::Component::types_by_idx`] on false.
    #[must_use]
    pub const fn is_synthetic(&self) -> bool {
        self.0 & SYNTHETIC_TYPE_IDX_MARKER != 0
    }

    /// Extract the unmarked slot index from a synthetic TypeIdx.
    /// Returns `None` on a non-synthetic idx (call [`Self::is_synthetic`]
    /// first, or trust the marker semantics and use raw `.0` for
    /// wire-parsed entries).
    #[must_use]
    pub const fn synthetic_slot(&self) -> Option<u32> {
        if self.is_synthetic() {
            Some(self.0 & !SYNTHETIC_TYPE_IDX_MARKER)
        } else {
            None
        }
    }
}

/// Component-level func index. May resolve to an import, an alias, or
/// a `canon lift` result — see `Component::funcs`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct FuncIdx(pub u32);

/// Component-level value index (🪙 — deferred v0.1).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ValueIdx(pub u32);

/// Component-level component index — refers to a nested `Component`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ComponentIdx(pub u32);

/// Component-level component-instance index.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct InstanceIdx(pub u32);

/// Core-level module index — refers to an embedded core module.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct CoreModuleIdx(pub u32);

/// Core-level instance index (the result of instantiating a core module,
/// or an inline bag-of-exports).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct CoreInstanceIdx(pub u32);

/// Core-level type index (functypes / moduletypes / rectypes).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct CoreTypeIdx(pub u32);

/// Core-level func index — an entry of a core instance's func space.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct CoreFuncIdx(pub u32);

/// Core-level memory index.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct CoreMemIdx(pub u32);

/// Core-level table index.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct CoreTableIdx(pub u32);

/// Core-level global index.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct CoreGlobalIdx(pub u32);

/// Core-level tag index.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct CoreTagIdx(pub u32);
