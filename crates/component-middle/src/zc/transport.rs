//! Transport descriptors (zero-copy §7).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Direct,
    CanonicalAbi,
    Borrow,
    Move,
    HostHandle,
    SharedRegion,
    Materialize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessMode {
    Read,
    Write,
    ReadWrite,
    Consume,
    Retain,
    Unknown,
}
