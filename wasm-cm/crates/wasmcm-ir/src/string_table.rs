//! String interning for label vocabulary.
//!
//! Record field names, variant case names, flags labels, and enum
//! labels are compared repeatedly during type equality (structural eq,
//! subtype checks, canonical-ABI lift/lower). Storing them as
//! `Box<str>` at every use site turns those into byte-wise `memcmp`
//! chains over duplicated allocations. Interning collapses that to a
//! `u32` compare.
//!
//! Externally-facing names (import / export `ExternName`) intentionally
//! stay as owned `Box<str>` — semver + attribute structure matters
//! more there than dedup, and the surface area is small.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// An opaque handle into a [`StringTable`].
///
/// Only comparable within the table that minted it. Two `StringId`s
/// from different [`StringTable`]s must be resolved to `&str` before
/// comparison — see [`crate::eq::EqUniverse`] for the paired-universe
/// case.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct StringId(pub u32);

/// A simple append-only string table.
///
/// Uses linear scan for interning — fine for the label vocabulary sizes
/// a real component carries (a few hundred distinct strings at most).
/// A hash-table variant can be layered on top in a `no_std` friendly
/// way later if profiling justifies it.
#[derive(Debug, Default)]
pub struct StringTable {
    entries: Vec<Box<str>>,
}

impl StringTable {
    /// Create an empty table.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Intern `s`, returning its `StringId`. Duplicates return the
    /// existing id rather than allocating a second copy.
    ///
    /// # Panics
    /// If more than [`u32::MAX`] distinct labels are interned. The
    /// wire format bounds a single component to a u32-addressable
    /// payload, so any legal input keeps us well under that limit;
    /// this panic is a load-bearing invariant check, not an expected
    /// error path.
    pub fn intern(&mut self, s: &str) -> StringId {
        if let Some(i) = self.entries.iter().position(|e| e.as_ref() == s) {
            return StringId(u32::try_from(i).expect("StringTable exceeded u32::MAX entries"));
        }
        let id = StringId(
            u32::try_from(self.entries.len()).expect("StringTable exceeded u32::MAX entries"),
        );
        self.entries.push(String::from(s).into_boxed_str());
        id
    }

    /// Resolve an id back to its string, or `None` if the id came from
    /// a different table.
    #[must_use]
    pub fn get(&self, id: StringId) -> Option<&str> {
        self.entries.get(id.0 as usize).map(AsRef::as_ref)
    }

    /// Number of interned strings.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the table is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
