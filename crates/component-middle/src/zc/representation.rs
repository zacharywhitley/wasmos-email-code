//! Representation descriptors (zero-copy §6).

use component_ir::ComponentId;

use crate::zc::region::RegionId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringEncoding {
    Utf8,
    Utf16,
    Latin1Utf16,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Representation {
    Scalar,
    Canonical {
        memory: ComponentId,
    },
    Native {
        owner: ComponentId,
    },
    HostResource {
        resource_class: String,
    },
    SharedMemory {
        region: RegionId,
    },
    Virtual,
}
