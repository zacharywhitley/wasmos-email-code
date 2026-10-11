//! [`AdapterRegistry`] — insert-side plus lookup-side surface.
//!
//! The registry stores every known adapter as an [`AdapterEntry`]
//! and indexes them by the *structural key* of the input type so
//! the BFS search (in `search.rs`) can enumerate outgoing edges
//! cheaply.  Semantic-metadata attributes on the input tag are
//! evaluated per-step during search — an adapter whose `from` tag
//! leaves layout unspecified matches any layout, allowing generic
//! `image → tensor` adapters to feed downstream layout-specific
//! consumers.

use crate::cost::AdapterCost;
use crate::search::{search_paths, SearchOptions};
use cognition_pipeline_types::{AdapterLookup, AdapterPath, TypeTag};
use std::collections::HashMap;

/// One adapter in the registry: which component implements it,
/// the tags it bridges, and the cost record §54 optimization uses
/// for ranking.
#[derive(Debug, Clone)]
pub struct AdapterEntry {
    /// The component reference (§8) implementing this adapter
    /// (e.g. `tegmentum:cognition/image-to-tensor`).  Copied
    /// verbatim into any [`AdapterPath`] this entry participates
    /// in.
    pub component: String,
    /// The type this adapter accepts as input.
    pub from: TypeTag,
    /// The type this adapter produces as output.
    pub to: TypeTag,
    /// Cost attributes — advisory to the search (BFS uses hop count
    /// only) and load-bearing for §54 ranking.
    pub cost: AdapterCost,
}

/// The registry proper.  Adapters are stored as owned entries plus
/// a reverse index from input `structural_key` → entry indices, so
/// the search can enumerate outgoing edges without scanning the
/// whole store.
///
/// Not thread-safe for concurrent writes — build once, then share
/// across threads immutably.  A caller mutating the registry from
/// multiple threads is responsible for their own `RwLock`.
#[derive(Debug, Clone, Default)]
pub struct AdapterRegistry {
    entries: Vec<AdapterEntry>,
    by_from_key: HashMap<String, Vec<usize>>,
    default_options: SearchOptions,
}

impl AdapterRegistry {
    /// A fresh, empty registry with default search options
    /// (max_hops=4, max_candidates=8 — matches spec §13's
    /// "bounded" phrasing).
    pub fn new() -> Self {
        Self::default()
    }

    /// Override the search bounds applied when the registry is
    /// consulted via the [`AdapterLookup`] trait.  Direct calls to
    /// [`AdapterRegistry::search`] take their bounds explicitly.
    pub fn with_default_options(mut self, options: SearchOptions) -> Self {
        self.default_options = options;
        self
    }

    /// Add one adapter.  Returns the numeric handle for later
    /// removal or introspection; callers typically discard it.
    pub fn insert(&mut self, entry: AdapterEntry) -> usize {
        let key = entry.from.structural_key();
        let idx = self.entries.len();
        self.entries.push(entry);
        self.by_from_key.entry(key).or_default().push(idx);
        idx
    }

    /// How many adapters live in this registry.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Empty-registry check.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Iterate every entry, in insertion order.
    pub fn entries(&self) -> impl Iterator<Item = &AdapterEntry> {
        self.entries.iter()
    }

    /// Every entry whose `from` shares its structural key with
    /// `tag`.  Used by the search to enumerate outgoing edges.
    pub(crate) fn outgoing(&self, tag: &TypeTag) -> impl Iterator<Item = (usize, &AdapterEntry)> {
        let key = tag.structural_key();
        self.by_from_key
            .get(&key)
            .into_iter()
            .flatten()
            .copied()
            .map(move |i| (i, &self.entries[i]))
    }

    /// Get an entry by its insertion-order index.
    pub fn get(&self, idx: usize) -> Option<&AdapterEntry> {
        self.entries.get(idx)
    }

    /// Search for adapter chains from `from` to `to`, bounded by
    /// `options`.
    ///
    /// The result contains every shortest-hop chain found up to
    /// `options.max_candidates`, in the order the search
    /// discovered them.  Callers rank by cost (§54).
    pub fn search(&self, from: &TypeTag, to: &TypeTag, options: SearchOptions) -> Vec<AdapterPath> {
        search_paths(self, from, to, options)
    }
}

impl AdapterLookup for AdapterRegistry {
    fn paths(&self, from: &TypeTag, to: &TypeTag) -> Vec<AdapterPath> {
        self.search(from, to, self.default_options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> TypeTag {
        TypeTag::new(
            "tegmentum:cognition-vision@1.0.0",
            "types",
            "image",
        )
    }

    fn tensor() -> TypeTag {
        TypeTag::new(
            "tegmentum:cognition-vision@1.0.0",
            "types",
            "tensor",
        )
    }

    #[test]
    fn insert_makes_entry_findable_by_from_key() {
        let mut reg = AdapterRegistry::new();
        reg.insert(AdapterEntry {
            component: "cognition:image-to-tensor".into(),
            from: image(),
            to: tensor(),
            cost: AdapterCost::allocating(0.4),
        });
        assert_eq!(reg.len(), 1);
        let found: Vec<_> = reg.outgoing(&image()).collect();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.component, "cognition:image-to-tensor");
    }

    #[test]
    fn outgoing_returns_empty_when_key_absent() {
        let reg = AdapterRegistry::new();
        assert_eq!(reg.outgoing(&image()).count(), 0);
    }
}
