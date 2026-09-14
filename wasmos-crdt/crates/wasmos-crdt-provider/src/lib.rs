//! Provider trait surface for the `wasmos:crdt@0.1.0` capability.
//!
//! Backend crates (`wasmos-crdt-loro-provider`, `-yrs-`, `-automerge-`,
//! `-crdts-`) implement [`CrdtProvider`] and its container-handle
//! sub-traits. The wasmos `ProviderRegistry` ranks registered
//! providers by the sub-cap coverage declared through
//! [`CrdtProvider::implements`].
//!
//! # Layering
//!
//! * Every provider must implement [`CrdtProvider`] and its returned
//!   [`CrdtDocument`] must cover the [`SubCap::Doc`] surface.
//! * Providers opt into typed sub-interfaces by implementing the
//!   corresponding trait ([`CrdtMap`], [`CrdtArray`], [`CrdtText`],
//!   [`CrdtCounter`], [`CrdtSet`], [`CrdtTree`], [`CrdtMovableList`],
//!   [`CrdtAwareness`]) and returning `Ok(Box<dyn …>)` from the
//!   matching `open_*` method on `CrdtDocument`. The default
//!   `open_*` implementation returns
//!   [`CrdtError::MissingGrant`] so a caller reaching an
//!   unimplemented sub-cap gets the same typed error the resolver
//!   would raise ahead of time.
//! * Extension sub-caps ([`SubCap::Tree`], [`SubCap::MovableList`],
//!   [`SubCap::Awareness`]) follow the same shape; no provider is
//!   required to expose them.
//!
//! # Non-goals
//!
//! This crate defines the Rust-facing trait surface only. WIT
//! resource bindings live in a separate binding-generator crate; the
//! WIT interface is authoritative for the wire shape.

#![forbid(unsafe_code)]

use std::fmt;

use semver::Version;
use wasmos_crdt_types::{ContainerKind, CrdtError, DocConfig, Path, Value};

// --- SubCap ---------------------------------------------------------

/// Every grantable sub-interface of `wasmos:crdt`. Providers publish
/// which subset they cover; the wasmos-graph Phase 6 resolver picks
/// a single provider whose subset covers the manifest closure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubCap {
    /// Baseline document surface. Required.
    Doc,
    Map,
    Array,
    Text,
    Counter,
    Set,
    /// Extension.
    Tree,
    /// Extension.
    MovableList,
    /// Extension.
    Awareness,
    /// Extension. Value-level cross-provider bridge — a one-time
    /// snapshot migration of every named root container from one
    /// document into another. See `wasmos-crdt-interop` for the
    /// trait surface and design §7.1 (interop-ops) for the
    /// deliberate non-goals (no wire-format translation, no causal
    /// history, no per-peer attribution).
    Interop,
}

impl SubCap {
    /// The interface suffix as it appears in the WIT
    /// (`"doc"`, `"map-ops"`, `"array-ops"`, …).
    #[must_use]
    pub fn iface(self) -> &'static str {
        match self {
            Self::Doc => "doc",
            Self::Map => "map-ops",
            Self::Array => "array-ops",
            Self::Text => "text-ops",
            Self::Counter => "counter-ops",
            Self::Set => "set-ops",
            Self::Tree => "tree-ops",
            Self::MovableList => "movable-list-ops",
            Self::Awareness => "awareness-ops",
            Self::Interop => "interop-ops",
        }
    }

    /// Fully-qualified capability name, matching the ADR-0012
    /// grammar (`wasmos:crdt/<iface>@0.1.0`).
    #[must_use]
    pub fn qualified(self) -> String {
        format!("wasmos:crdt/{}@0.1.0", self.iface())
    }

    /// The [`ContainerKind`] this sub-cap operates on, if any.
    /// [`Self::Doc`] and [`Self::Awareness`] are not container-kinded.
    #[must_use]
    pub fn container_kind(self) -> Option<ContainerKind> {
        Some(match self {
            Self::Doc | Self::Awareness | Self::Interop => return None,
            Self::Map => ContainerKind::Map,
            Self::Array => ContainerKind::Array,
            Self::Text => ContainerKind::Text,
            Self::Counter => ContainerKind::Counter,
            Self::Set => ContainerKind::Set,
            Self::Tree => ContainerKind::Tree,
            Self::MovableList => ContainerKind::MovableList,
        })
    }
}

impl fmt::Display for SubCap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.iface())
    }
}

// --- Change events --------------------------------------------------

/// A single observable change surfaced through
/// [`CrdtDocument::take_pending_changes`]. Mirrors the WIT
/// `change-event` record.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeEvent {
    pub path: Path,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChangeKind {
    MapSet(String),
    MapDelete(String),
    ArrayInsert(u32),
    ArrayDelete(u32),
    TextSplice {
        at: u32,
        deleted: u32,
        inserted_len: u32,
    },
    CounterDelta(i64),
    SetAdd(String),
    SetDelete(String),
    ContainerCreated(ContainerKind),
    ContainerDestroyed,

    /// A new node was added to the tree at the event's `path`.
    /// `node` is the freshly-minted node id (opaque provider-native
    /// identifier serialised as a string; matches
    /// [`CrdtTree::create_node`]'s return); `parent` is the parent
    /// node id, or `None` when the new node is a root of the tree.
    TreeCreateNode {
        node: String,
        parent: Option<String>,
    },

    /// An existing node was moved to a new parent. `new_parent` is
    /// `None` when the node was moved to the tree root.
    TreeMoveNode {
        node: String,
        new_parent: Option<String>,
    },

    /// A node — and, transitively, its subtree — was deleted from the
    /// tree.
    TreeDeleteNode {
        node: String,
    },
}

// --- Provider -------------------------------------------------------

/// A registered CRDT backend.
///
/// Wire this into the wasmos `ProviderRegistry` via the crate's
/// downstream `-provider` shim (mirrors the shape
/// `wasmos-continuity-provider` uses).
pub trait CrdtProvider: Send + Sync {
    /// Stable id (`"loro"`, `"yrs"`, `"automerge"`, `"crdts"`).
    /// This id is stamped into every framed delta / snapshot the
    /// resulting documents emit; changing it in place across a
    /// release is a wire-breaking change.
    fn id(&self) -> &str;

    /// Provider crate version. Used in audit events and to warn on
    /// state-format skew between the writer and the reader.
    fn version(&self) -> Version;

    /// Sub-caps this provider covers. The set must include
    /// [`SubCap::Doc`].
    fn implements(&self) -> &'static [SubCap];

    /// Open a document under the given configuration. Returns
    /// [`CrdtError::AlreadyOpen`] if a document with the same
    /// `document_id` is already open in this instance
    /// (design §12.5).
    fn open(&self, config: DocConfig) -> Result<Box<dyn CrdtDocument>, CrdtError>;
}

// --- Document -------------------------------------------------------

/// Core document surface. Every provider implements this; the typed
/// container methods default to [`CrdtError::MissingGrant`] so
/// providers opt into typed sub-caps by overriding one method each.
pub trait CrdtDocument: Send {
    // --- Identity ----------------------------------------------------

    fn document_id(&self) -> &str;
    fn provider_id(&self) -> &str;
    fn peer_id(&self) -> &[u8];

    // --- Sync --------------------------------------------------------

    /// Apply a framed delta. Wire framing is enforced by
    /// [`wasmos_crdt_types::FramedDelta`]; providers see the unwrapped
    /// provider-native payload.
    fn apply_delta(&mut self, bytes: &[u8]) -> Result<(), CrdtError>;

    /// Export the full state as a framed snapshot the continuity
    /// substrate can persist.
    fn export_state(&self) -> Vec<u8>;

    /// Framed delta advancing a peer holding `state_vector` to the
    /// current state.
    fn export_delta_since(&self, state_vector: &[u8]) -> Vec<u8>;

    /// This peer's current version vector.
    fn state_vector(&self) -> Vec<u8>;

    // --- Subscription ------------------------------------------------

    /// Drain observed changes since the last call (polling shape per
    /// design §12.1).
    fn take_pending_changes(&mut self) -> Vec<ChangeEvent>;

    // --- Container handles ------------------------------------------
    //
    // Providers implement the typed traits below and override the
    // matching `open_*` to return them. The default implementations
    // report a missing grant so the error path stays uniform between
    // "no such sub-cap on this provider" and "sub-cap denied by the
    // authority".

    fn open_map(&mut self, _at: Path) -> Result<Box<dyn CrdtMap + '_>, CrdtError> {
        Err(missing_grant(SubCap::Map))
    }

    fn open_array(&mut self, _at: Path) -> Result<Box<dyn CrdtArray + '_>, CrdtError> {
        Err(missing_grant(SubCap::Array))
    }

    fn open_text(&mut self, _at: Path) -> Result<Box<dyn CrdtText + '_>, CrdtError> {
        Err(missing_grant(SubCap::Text))
    }

    fn open_counter(&mut self, _at: Path) -> Result<Box<dyn CrdtCounter + '_>, CrdtError> {
        Err(missing_grant(SubCap::Counter))
    }

    fn open_set(&mut self, _at: Path) -> Result<Box<dyn CrdtSet + '_>, CrdtError> {
        Err(missing_grant(SubCap::Set))
    }

    fn open_tree(&mut self, _at: Path) -> Result<Box<dyn CrdtTree + '_>, CrdtError> {
        Err(missing_grant(SubCap::Tree))
    }

    fn open_movable_list(&mut self, _at: Path) -> Result<Box<dyn CrdtMovableList + '_>, CrdtError> {
        Err(missing_grant(SubCap::MovableList))
    }

    fn open_awareness(&mut self) -> Result<Box<dyn CrdtAwareness + '_>, CrdtError> {
        Err(missing_grant(SubCap::Awareness))
    }
}

fn missing_grant(cap: SubCap) -> CrdtError {
    CrdtError::MissingGrant(cap.qualified())
}

// --- Container traits ----------------------------------------------

pub trait CrdtMap: Send {
    fn get(&self, key: &str) -> Option<Value>;
    fn set(&mut self, key: &str, value: Value) -> Result<(), CrdtError>;
    fn delete(&mut self, key: &str) -> Result<(), CrdtError>;
    fn keys(&self) -> Vec<String>;
    fn len(&self) -> u32;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub trait CrdtArray: Send {
    fn get(&self, index: u32) -> Option<Value>;
    fn insert(&mut self, index: u32, value: Value) -> Result<(), CrdtError>;
    fn delete(&mut self, index: u32) -> Result<(), CrdtError>;
    fn push(&mut self, value: Value) -> Result<(), CrdtError>;
    fn len(&self) -> u32;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub trait CrdtText: Send {
    fn insert(&mut self, at: u32, s: &str) -> Result<(), CrdtError>;
    fn delete(&mut self, at: u32, len: u32) -> Result<(), CrdtError>;
    fn to_string(&self) -> String;
    fn len(&self) -> u32;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub trait CrdtCounter: Send {
    fn increment(&mut self, by: i64) -> Result<(), CrdtError>;
    fn decrement(&mut self, by: i64) -> Result<(), CrdtError>;
    fn value(&self) -> i64;
}

pub trait CrdtSet: Send {
    fn add(&mut self, element: &str) -> Result<(), CrdtError>;
    fn remove(&mut self, element: &str) -> Result<(), CrdtError>;
    fn contains(&self, element: &str) -> bool;
    fn len(&self) -> u32;
    fn elements(&self) -> Vec<String>;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub trait CrdtTree: Send {
    fn create_node(&mut self, parent: Option<&str>) -> Result<String, CrdtError>;
    fn move_node(&mut self, node: &str, new_parent: Option<&str>) -> Result<(), CrdtError>;
    fn delete_node(&mut self, node: &str) -> Result<(), CrdtError>;
    fn parent(&self, node: &str) -> Option<String>;
    fn children(&self, node: &str) -> Vec<String>;
    fn roots(&self) -> Vec<String>;
}

pub trait CrdtMovableList: Send {
    fn get(&self, index: u32) -> Option<Value>;
    fn insert(&mut self, index: u32, value: Value) -> Result<String, CrdtError>;
    fn delete(&mut self, item_id: &str) -> Result<(), CrdtError>;
    fn move_item(&mut self, item_id: &str, to: u32) -> Result<(), CrdtError>;
    fn len(&self) -> u32;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub trait CrdtAwareness: Send {
    fn set_local(&mut self, key: &str, value: &[u8]) -> Result<(), CrdtError>;
    fn get(&self, peer_id: &[u8], key: &str) -> Option<Vec<u8>>;
    fn peers(&self) -> Vec<Vec<u8>>;
    fn keys(&self, peer_id: &[u8]) -> Vec<String>;
}

// --- Registry helpers ----------------------------------------------

/// Look up the sub-cap corresponding to a container kind. Symmetric
/// to [`SubCap::container_kind`].
#[must_use]
pub fn sub_cap_for(kind: ContainerKind) -> SubCap {
    match kind {
        ContainerKind::Map => SubCap::Map,
        ContainerKind::Array => SubCap::Array,
        ContainerKind::Text => SubCap::Text,
        ContainerKind::Counter => SubCap::Counter,
        ContainerKind::Set => SubCap::Set,
        ContainerKind::Tree => SubCap::Tree,
        ContainerKind::MovableList => SubCap::MovableList,
    }
}

/// Check that a provider covers every sub-cap in a requested closure.
/// Returns the first uncovered sub-cap so the resolver can produce a
/// specific "provider X does not implement Y" explanation
/// (`wasmos-graph` Phase 6 pick-explanation surface).
pub fn missing_sub_cap<'a>(
    provider: &dyn CrdtProvider,
    requested: impl IntoIterator<Item = &'a SubCap>,
) -> Option<SubCap> {
    let covered = provider.implements();
    requested
        .into_iter()
        .find(|c| !covered.contains(c))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_cap_qualified_names_are_stable() {
        assert_eq!(SubCap::Doc.qualified(), "wasmos:crdt/doc@0.1.0");
        assert_eq!(SubCap::Map.qualified(), "wasmos:crdt/map-ops@0.1.0");
        assert_eq!(
            SubCap::MovableList.qualified(),
            "wasmos:crdt/movable-list-ops@0.1.0"
        );
    }

    #[test]
    fn container_kind_roundtrips_through_sub_cap() {
        for k in [
            ContainerKind::Map,
            ContainerKind::Array,
            ContainerKind::Text,
            ContainerKind::Counter,
            ContainerKind::Set,
            ContainerKind::Tree,
            ContainerKind::MovableList,
        ] {
            let cap = sub_cap_for(k);
            assert_eq!(cap.container_kind(), Some(k));
        }
    }

    #[test]
    fn non_container_sub_caps_return_none() {
        assert_eq!(SubCap::Doc.container_kind(), None);
        assert_eq!(SubCap::Awareness.container_kind(), None);
        assert_eq!(SubCap::Interop.container_kind(), None);
    }

    #[test]
    fn interop_qualified_name_is_stable() {
        assert_eq!(SubCap::Interop.qualified(), "wasmos:crdt/interop-ops@0.1.0");
    }

    struct DocOnly;
    impl CrdtProvider for DocOnly {
        fn id(&self) -> &'static str {
            "doc-only-test"
        }
        fn version(&self) -> Version {
            Version::new(0, 1, 0)
        }
        fn implements(&self) -> &'static [SubCap] {
            &[SubCap::Doc]
        }
        fn open(&self, _config: DocConfig) -> Result<Box<dyn CrdtDocument>, CrdtError> {
            Err(CrdtError::Io("test stub".into()))
        }
    }

    #[test]
    fn missing_sub_cap_finds_first_uncovered() {
        let provider = DocOnly;
        let requested = [SubCap::Doc, SubCap::Map, SubCap::Text];
        let missing = missing_sub_cap(&provider, requested.iter());
        assert_eq!(missing, Some(SubCap::Map));
    }

    #[test]
    fn missing_sub_cap_returns_none_when_covered() {
        struct FullDoc;
        impl CrdtProvider for FullDoc {
            fn id(&self) -> &'static str {
                "full-doc-test"
            }
            fn version(&self) -> Version {
                Version::new(0, 1, 0)
            }
            fn implements(&self) -> &'static [SubCap] {
                &[SubCap::Doc, SubCap::Map, SubCap::Text]
            }
            fn open(&self, _config: DocConfig) -> Result<Box<dyn CrdtDocument>, CrdtError> {
                Err(CrdtError::Io("test stub".into()))
            }
        }
        let provider = FullDoc;
        let requested = [SubCap::Doc, SubCap::Map, SubCap::Text];
        assert!(missing_sub_cap(&provider, requested.iter()).is_none());
    }
}
