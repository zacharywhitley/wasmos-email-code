//! Ownership lattice (zero-copy §8).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ownership {
    Unique,
    SharedRead,
    BorrowedRead,
    BorrowedWrite,
    Moved,
    Escaped,
    Unknown,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct OwnershipLattice;

impl OwnershipLattice {
    pub fn join(a: Ownership, b: Ownership) -> Ownership {
        if a == b {
            return a;
        }
        if a == Ownership::Unknown || b == Ownership::Unknown {
            return Ownership::Unknown;
        }
        if a == Ownership::Escaped || b == Ownership::Escaped {
            return Ownership::Escaped;
        }
        Ownership::Unknown
    }
}
