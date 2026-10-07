//! Source provenance (design-doc §20).
//!
//! Every semantically significant CSIR entity carries an [`Origin`] so
//! Phase 2+ diagnostics can point back to the original source span or
//! binary range. Phase 1 only ever constructs origins from binary
//! ranges; `span` is reserved for the WIT front-end that lands later.

use std::ops::Range;

use crate::arena::Arena;
use crate::ids::SourceId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub name: String,
    pub byte_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub source: SourceId,
    pub binary_range: Option<Range<u64>>,
    pub span: Option<Span>,
    pub original_name: Option<String>,
}

impl Origin {
    pub fn from_source(source: SourceId, range: Range<u64>) -> Self {
        Self {
            source,
            binary_range: Some(range),
            span: None,
            original_name: None,
        }
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.original_name = Some(name.into());
        self
    }

    /// A placeholder origin for synthetic entities that have no source
    /// anchor yet. Phase 1 avoids these; later synthetic passes may
    /// legitimately need one.
    pub fn synthetic(source: SourceId) -> Self {
        Self {
            source,
            binary_range: None,
            span: None,
            original_name: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct MetadataStore {
    sources: Arena<SourceId, Source>,
}

impl MetadataStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn alloc_source(&mut self, name: String, byte_len: usize) -> SourceId {
        self.sources.alloc(Source { name, byte_len })
    }

    pub fn source(&self, id: SourceId) -> Option<&Source> {
        self.sources.get(id)
    }

    pub fn sources(&self) -> impl Iterator<Item = (SourceId, &Source)> {
        self.sources.iter()
    }

    pub(crate) fn contains_source(&self, id: SourceId) -> bool {
        self.sources.contains(id)
    }
}
