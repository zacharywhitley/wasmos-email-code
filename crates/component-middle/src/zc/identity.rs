//! `ValueIdentity` — the equivalence class a value belongs to across
//! ABI representation changes.

use component_ir::arena::ArenaId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ValueIdentityId(u32);

impl ValueIdentityId {
    pub fn as_u32(self) -> u32 {
        self.0
    }
}

impl ArenaId for ValueIdentityId {
    fn from_index(index: u32) -> Self {
        Self(index)
    }
    fn index(self) -> u32 {
        self.0
    }
    fn kind() -> &'static str {
        "value-identity"
    }
}

/// Opaque identity marker — two values with the same `ValueIdentity`
/// are observations of the same semantic object through potentially
/// different representations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueIdentity {
    pub id: ValueIdentityId,
    pub source: Option<component_ir::ComponentId>,
    pub original_name: Option<String>,
}
