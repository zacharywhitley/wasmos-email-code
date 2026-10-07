//! Regions (zero-copy §10).

use component_ir::arena::ArenaId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RegionId(u32);

impl RegionId {
    pub fn as_u32(self) -> u32 {
        self.0
    }
}

impl ArenaId for RegionId {
    fn from_index(i: u32) -> Self {
        Self(i)
    }
    fn index(self) -> u32 {
        self.0
    }
    fn kind() -> &'static str {
        "region"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub id: RegionId,
    pub kind: RegionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionKind {
    GuestMemory(component_ir::ComponentId),
    HostHeap,
    SharedRegion,
    ImmutableImage,
    ResourceStorage,
}
