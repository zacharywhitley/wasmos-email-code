//! Container-trait implementations backed by Loro's typed containers.
//!
//! Each impl is a thin adapter: convert path → root-container id,
//! translate `Value` ↔ `LoroValue`, and forward the call. Commits
//! happen implicitly through Loro's transaction machinery — the
//! provider commits after each mutating call so the change is
//! reflected in subsequent `state-vector` / `export-*` outputs.
//!
//! # Path handling (v0.1)
//!
//! For 0.1 the WIT `path: list<string>` is only accepted when its
//! length is exactly 1 (root-container access). Empty and multi-level
//! paths return [`CrdtError::InvalidPath`] with an explanation.
//! Nested containers land in a follow-up together with clear
//! create-or-open semantics.

use loro::{
    LoroCounter, LoroDoc, LoroList, LoroMap, LoroMovableList, LoroText, LoroTree, TreeID,
    TreeParentId,
};
use wasmos_crdt_provider::{
    CrdtArray, CrdtCounter, CrdtMap, CrdtMovableList, CrdtSet, CrdtText, CrdtTree,
};
use wasmos_crdt_types::{CrdtError, Path, Value};

use crate::value::{from_loro, to_loro};

/// Extract the single root-container id from a `path`, or return
/// `InvalidPath` for the shapes v0.1 does not yet handle.
fn root_container_id(path: &Path) -> Result<&str, CrdtError> {
    match path.len() {
        1 => Ok(path[0].as_str()),
        0 => Err(CrdtError::InvalidPath(
            "empty path (loro provider requires a root-container id in v0.1)".into(),
        )),
        _ => Err(CrdtError::InvalidPath(
            "nested paths not yet supported by loro provider (v0.1 root-container access only)"
                .into(),
        )),
    }
}

fn loro_io<E: std::fmt::Display>(prefix: &str, e: E) -> CrdtError {
    CrdtError::Io(format!("{prefix}: {e}"))
}

// --- Map ------------------------------------------------------------

pub(crate) struct LoroMapAdapter {
    inner: LoroMap,
    doc: LoroDoc,
    path: Path,
}

impl LoroMapAdapter {
    pub(crate) fn open(doc: &LoroDoc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_map(id);
        Ok(Self {
            inner,
            doc: doc.clone(),
            path,
        })
    }
}

impl CrdtMap for LoroMapAdapter {
    fn get(&self, key: &str) -> Option<Value> {
        self.inner
            .get(key)
            .map(|voc| from_loro(voc, &self.path, Some(key)))
    }

    fn set(&mut self, key: &str, value: Value) -> Result<(), CrdtError> {
        let lv = to_loro(value)?;
        self.inner
            .insert(key, lv)
            .map_err(|e| loro_io("map.insert", e))?;
        self.doc.commit();
        Ok(())
    }

    fn delete(&mut self, key: &str) -> Result<(), CrdtError> {
        self.inner
            .delete(key)
            .map_err(|e| loro_io("map.delete", e))?;
        self.doc.commit();
        Ok(())
    }

    fn keys(&self) -> Vec<String> {
        self.inner.keys().map(|k| k.to_string()).collect()
    }

    fn len(&self) -> u32 {
        u32::try_from(self.inner.len()).unwrap_or(u32::MAX)
    }
}

// --- Array ----------------------------------------------------------

pub(crate) struct LoroArrayAdapter {
    inner: LoroList,
    doc: LoroDoc,
    path: Path,
}

impl LoroArrayAdapter {
    pub(crate) fn open(doc: &LoroDoc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        Ok(Self {
            inner: doc.get_list(id),
            doc: doc.clone(),
            path,
        })
    }
}

impl CrdtArray for LoroArrayAdapter {
    fn get(&self, index: u32) -> Option<Value> {
        self.inner
            .get(index as usize)
            .map(|voc| from_loro(voc, &self.path, Some(&index.to_string())))
    }

    fn insert(&mut self, index: u32, value: Value) -> Result<(), CrdtError> {
        let lv = to_loro(value)?;
        self.inner
            .insert(index as usize, lv)
            .map_err(|e| loro_io("list.insert", e))?;
        self.doc.commit();
        Ok(())
    }

    fn delete(&mut self, index: u32) -> Result<(), CrdtError> {
        self.inner
            .delete(index as usize, 1)
            .map_err(|e| loro_io("list.delete", e))?;
        self.doc.commit();
        Ok(())
    }

    fn push(&mut self, value: Value) -> Result<(), CrdtError> {
        let lv = to_loro(value)?;
        self.inner.push(lv).map_err(|e| loro_io("list.push", e))?;
        self.doc.commit();
        Ok(())
    }

    fn len(&self) -> u32 {
        u32::try_from(self.inner.len()).unwrap_or(u32::MAX)
    }
}

// --- Text -----------------------------------------------------------

pub(crate) struct LoroTextAdapter {
    inner: LoroText,
    doc: LoroDoc,
    // Stored even though 0.1 does not surface it — keeps signatures
    // uniform with map/array/tree adapters and gives change-event
    // translation a place to record where the text lives.
    _path: Path,
}

impl LoroTextAdapter {
    pub(crate) fn open(doc: &LoroDoc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_text(id);
        Ok(Self {
            inner,
            doc: doc.clone(),
            _path: path,
        })
    }
}

impl CrdtText for LoroTextAdapter {
    fn insert(&mut self, at: u32, s: &str) -> Result<(), CrdtError> {
        self.inner
            .insert(at as usize, s)
            .map_err(|e| loro_io("text.insert", e))?;
        self.doc.commit();
        Ok(())
    }

    fn delete(&mut self, at: u32, len: u32) -> Result<(), CrdtError> {
        self.inner
            .delete(at as usize, len as usize)
            .map_err(|e| loro_io("text.delete", e))?;
        self.doc.commit();
        Ok(())
    }

    fn to_string(&self) -> String {
        self.inner.to_string()
    }

    fn len(&self) -> u32 {
        // Loro text len is in unicode-scalar-value units; matches
        // WIT `string` semantics.
        u32::try_from(self.inner.len_unicode()).unwrap_or(u32::MAX)
    }
}

// --- Counter --------------------------------------------------------
//
// Loro's counter is `f64`-valued; the WIT interface is `s64`. Values
// through this adapter are converted with `i64 as f64` (exact for
// magnitudes ≤ 2^53). Consumers needing exact large-integer counts
// should either pick a provider whose counter is integer-native
// (Automerge) or model the count on top of a map.

pub(crate) struct LoroCounterAdapter {
    inner: LoroCounter,
    doc: LoroDoc,
    _path: Path,
}

impl LoroCounterAdapter {
    pub(crate) fn open(doc: &LoroDoc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_counter(id);
        Ok(Self {
            inner,
            doc: doc.clone(),
            _path: path,
        })
    }
}

#[allow(clippy::cast_precision_loss)]
impl CrdtCounter for LoroCounterAdapter {
    fn increment(&mut self, by: i64) -> Result<(), CrdtError> {
        self.inner
            .increment(by as f64)
            .map_err(|e| loro_io("counter.increment", e))?;
        self.doc.commit();
        Ok(())
    }

    fn decrement(&mut self, by: i64) -> Result<(), CrdtError> {
        self.inner
            .decrement(by as f64)
            .map_err(|e| loro_io("counter.decrement", e))?;
        self.doc.commit();
        Ok(())
    }

    #[allow(clippy::cast_possible_truncation)]
    fn value(&self) -> i64 {
        // f64 → i64: values outside [i64::MIN, i64::MAX] saturate at
        // the boundary; NaN maps to 0 per `as`-cast semantics on
        // this target.
        self.inner.get_value() as i64
    }
}

// --- Set (via Map<String, Null>) -----------------------------------
//
// Loro has no dedicated set CRDT; we model set membership as a map
// keyed by element with a Null value. Add is `map.insert(k, Null)`,
// remove is `map.delete(k)`, contains is `map.get(k).is_some()`.
// Semantically an OR-set: concurrent add + remove — add wins on
// Loro's map semantics, matching the design.

pub(crate) struct LoroSetAdapter {
    inner: LoroMap,
    doc: LoroDoc,
    _path: Path,
}

impl LoroSetAdapter {
    pub(crate) fn open(doc: &LoroDoc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_map(id);
        Ok(Self {
            inner,
            doc: doc.clone(),
            _path: path,
        })
    }
}

impl CrdtSet for LoroSetAdapter {
    fn add(&mut self, element: &str) -> Result<(), CrdtError> {
        self.inner
            .insert(element, loro::LoroValue::Null)
            .map_err(|e| loro_io("set.add", e))?;
        self.doc.commit();
        Ok(())
    }

    fn remove(&mut self, element: &str) -> Result<(), CrdtError> {
        self.inner
            .delete(element)
            .map_err(|e| loro_io("set.remove", e))?;
        self.doc.commit();
        Ok(())
    }

    fn contains(&self, element: &str) -> bool {
        self.inner.get(element).is_some()
    }

    fn len(&self) -> u32 {
        u32::try_from(self.inner.len()).unwrap_or(u32::MAX)
    }

    fn elements(&self) -> Vec<String> {
        self.inner.keys().map(|k| k.to_string()).collect()
    }
}

// --- Tree -----------------------------------------------------------

pub(crate) struct LoroTreeAdapter {
    inner: LoroTree,
    doc: LoroDoc,
    _path: Path,
}

impl LoroTreeAdapter {
    pub(crate) fn open(doc: &LoroDoc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_tree(id);
        Ok(Self {
            inner,
            doc: doc.clone(),
            _path: path,
        })
    }
}

fn parse_tree_id(s: &str) -> Result<TreeID, CrdtError> {
    TreeID::try_from(s).map_err(|e| CrdtError::InvalidPath(format!("bad tree-id {s:?}: {e}")))
}

impl CrdtTree for LoroTreeAdapter {
    fn create_node(&mut self, parent: Option<&str>) -> Result<String, CrdtError> {
        let parent_id = parent.map(parse_tree_id).transpose()?;
        let id = self
            .inner
            .create(parent_id)
            .map_err(|e| loro_io("tree.create", e))?;
        self.doc.commit();
        Ok(id.to_string())
    }

    fn move_node(&mut self, node: &str, new_parent: Option<&str>) -> Result<(), CrdtError> {
        let node_id = parse_tree_id(node)?;
        match new_parent {
            Some(p) => {
                let pid = parse_tree_id(p)?;
                self.inner
                    .mov(node_id, pid)
                    .map_err(|e| loro_io("tree.mov", e))?;
            }
            None => {
                // Move to root — Loro's `mov` accepts anything
                // convertible to a `TreeParentId`, and `Root` is a
                // valid variant.
                self.inner
                    .mov(node_id, TreeParentId::Root)
                    .map_err(|e| loro_io("tree.mov (to root)", e))?;
            }
        }
        self.doc.commit();
        Ok(())
    }

    fn delete_node(&mut self, node: &str) -> Result<(), CrdtError> {
        let node_id = parse_tree_id(node)?;
        self.inner
            .delete(node_id)
            .map_err(|e| loro_io("tree.delete", e))?;
        self.doc.commit();
        Ok(())
    }

    fn parent(&self, node: &str) -> Option<String> {
        let node_id = parse_tree_id(node).ok()?;
        match self.inner.parent(node_id)? {
            TreeParentId::Node(n) => Some(n.to_string()),
            TreeParentId::Root | TreeParentId::Deleted | TreeParentId::Unexist => None,
        }
    }

    fn children(&self, node: &str) -> Vec<String> {
        let Ok(node_id) = parse_tree_id(node) else {
            return Vec::new();
        };
        self.inner
            .children(node_id)
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.to_string())
            .collect()
    }

    fn roots(&self) -> Vec<String> {
        self.inner
            .roots()
            .into_iter()
            .map(|r| r.to_string())
            .collect()
    }
}

// --- Movable list ---------------------------------------------------
//
// Each element gets a synthetic string id derived from its position at
// insert time; move/delete use the id which is looked up back to the
// current index. This is the interim shape — Loro's native movable
// list actually preserves per-item identity through moves; a follow-up
// can expose that identity directly instead of position-derived ids.

pub(crate) struct LoroMovableListAdapter {
    inner: LoroMovableList,
    doc: LoroDoc,
    path: Path,
    // item-id → last-known-index map. Rebuilt lazily on each mutation.
    // For v0.1 we accept the naive strategy; a real implementation
    // will use Loro's cursor / item-id API instead.
    id_index: std::collections::HashMap<String, u32>,
    next_id: u64,
}

impl LoroMovableListAdapter {
    pub(crate) fn open(doc: &LoroDoc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_movable_list(id);
        Ok(Self {
            inner,
            doc: doc.clone(),
            path,
            id_index: std::collections::HashMap::new(),
            next_id: 0,
        })
    }

    fn mint_id(&mut self) -> String {
        let id = format!("i{}", self.next_id);
        self.next_id += 1;
        id
    }
}

impl CrdtMovableList for LoroMovableListAdapter {
    fn get(&self, index: u32) -> Option<Value> {
        self.inner
            .get(index as usize)
            .map(|voc| from_loro(voc, &self.path, Some(&index.to_string())))
    }

    fn insert(&mut self, index: u32, value: Value) -> Result<String, CrdtError> {
        let lv = to_loro(value)?;
        self.inner
            .insert(index as usize, lv)
            .map_err(|e| loro_io("movable_list.insert", e))?;
        self.doc.commit();
        let id = self.mint_id();
        self.id_index.insert(id.clone(), index);
        Ok(id)
    }

    fn delete(&mut self, item_id: &str) -> Result<(), CrdtError> {
        let Some(idx) = self.id_index.remove(item_id) else {
            return Err(CrdtError::InvalidPath(format!(
                "unknown movable-list item id {item_id:?}"
            )));
        };
        self.inner
            .delete(idx as usize, 1)
            .map_err(|e| loro_io("movable_list.delete", e))?;
        self.doc.commit();
        Ok(())
    }

    fn move_item(&mut self, item_id: &str, to: u32) -> Result<(), CrdtError> {
        let Some(&from) = self.id_index.get(item_id) else {
            return Err(CrdtError::InvalidPath(format!(
                "unknown movable-list item id {item_id:?}"
            )));
        };
        self.inner
            .mov(from as usize, to as usize)
            .map_err(|e| loro_io("movable_list.mov", e))?;
        self.id_index.insert(item_id.to_string(), to);
        self.doc.commit();
        Ok(())
    }

    fn len(&self) -> u32 {
        u32::try_from(self.inner.len()).unwrap_or(u32::MAX)
    }
}
