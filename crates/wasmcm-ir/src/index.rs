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
