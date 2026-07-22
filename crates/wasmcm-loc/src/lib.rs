//! Shared span / location / source-reference types.
//!
//! One vocabulary for the parser, the validator, and any future DWARF /
//! source-map layers. See
//! `docs/milestones/m1-artifacts/design-error-model.md` for the design
//! that motivated this crate's existence.

#![no_std]
extern crate alloc;

use alloc::vec::Vec;

/// Absolute byte offset into the *root* component's binary.
pub type ByteOffset = u32;

/// Half-open byte range `[start, end)` into the root component binary.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Span {
    /// Inclusive start byte offset.
    pub start: ByteOffset,
    /// Exclusive end byte offset.
    pub end: ByteOffset,
}

impl Span {
    /// Construct a new span.
    #[must_use]
    pub fn new(start: ByteOffset, end: ByteOffset) -> Self {
        Self { start, end }
    }

    /// Length of the span in bytes.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// Whether the span covers zero bytes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.end == self.start
    }
}

/// Path through nested components. Root is empty; each hop is the
/// component-index inside its parent's component index space.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct ComponentPath(pub Vec<u32>);

impl ComponentPath {
    /// Number of nesting levels.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.0.len()
    }
}

/// Which top-level section (and, for section-7 / 8 entries, which index
/// in it) the error sits inside. `None` = preamble or between sections.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SectionCtx {
    /// Section id (0..=12).
    pub id: u8,
    /// Zero-based entry index inside the section, if known.
    pub entry_index: Option<u32>,
}

/// A parse-time or validate-time location. Carries enough to render a
/// CLI diagnostic pointing at the source byte range.
#[derive(Clone, Debug, Default)]
pub struct Location {
    /// Byte span within the root component binary.
    pub span: Span,
    /// Enclosing section, if any.
    pub section: Option<SectionCtx>,
    /// Path through enclosing nested components.
    pub component_path: ComponentPath,
    /// Handle a future SourceMap resolver can look up. Never populated
    /// by the parser; enriched post-hoc by an optional debug-info layer.
    pub source_ref: Option<SourceRef>,
}

/// Opaque handle for a future DWARF / `name` / custom debug-section
/// resolver.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct SourceRef(pub u64);
