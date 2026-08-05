//! Container-trait implementations backed by yrs typed containers.
//!
//! Each adapter holds a cheap clone of the underlying yrs `Doc`
//! (yrs's `Doc` is `#[repr(transparent)]` over an internally-shared
//! `DocStore`, so `.clone()` shares the same document state).
//! Transactions open per call — no long-held txns, matching the
//! WIT interface's per-method shape.
//!
//! # Path handling
//!
//! Same v0.1 policy as the Loro provider: `path.len() == 1` is a
//! root-container id; other lengths return [`CrdtError::InvalidPath`].

use wasmos_crdt_provider::{CrdtArray, CrdtMap, CrdtSet, CrdtText};
use wasmos_crdt_types::{CrdtError, Path, Value};
use yrs::{Array, ArrayRef, Doc, GetString, Map, MapRef, Text, TextRef, Transact};

use crate::events::{
    ensure_array_observer, ensure_map_observer, ensure_text_observer, ObservedAs, Observers,
};
use crate::value::{from_yrs_value, to_any};

pub(crate) fn root_container_id(path: &Path) -> Result<&str, CrdtError> {
    match path.len() {
        1 => Ok(path[0].as_str()),
        0 => Err(CrdtError::InvalidPath(
            "empty path (yrs provider requires a root-container id in v0.1)".into(),
        )),
        _ => Err(CrdtError::InvalidPath(
            "nested paths not yet supported by yrs provider (v0.1 root-container access only)"
                .into(),
        )),
    }
}

// --- Map ------------------------------------------------------------

pub(crate) struct YrsMapAdapter {
    doc: Doc,
    inner: MapRef,
    path: Path,
}

impl YrsMapAdapter {
    pub(crate) fn open(doc: Doc, path: Path, observers: &Observers) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_or_insert_map(id);
        ensure_map_observer(observers, id, &inner, ObservedAs::Map);
        Ok(Self { doc, inner, path })
    }
}

impl CrdtMap for YrsMapAdapter {
    fn get(&self, key: &str) -> Option<Value> {
        let txn = self.doc.transact();
        self.inner
            .get(&txn, key)
            .map(|v| from_yrs_value(v, &txn, &self.path, Some(key)))
    }

    fn set(&mut self, key: &str, value: Value) -> Result<(), CrdtError> {
        let any = to_any(value)?;
        let mut txn = self.doc.transact_mut();
        self.inner.insert(&mut txn, key.to_string(), any);
        Ok(())
    }

    fn delete(&mut self, key: &str) -> Result<(), CrdtError> {
        let mut txn = self.doc.transact_mut();
        self.inner.remove(&mut txn, key);
        Ok(())
    }

    fn keys(&self) -> Vec<String> {
        let txn = self.doc.transact();
        self.inner.keys(&txn).map(str::to_string).collect()
    }

    fn len(&self) -> u32 {
        let txn = self.doc.transact();
        self.inner.len(&txn)
    }
}

// --- Array ----------------------------------------------------------

pub(crate) struct YrsArrayAdapter {
    doc: Doc,
    inner: ArrayRef,
    path: Path,
}

impl YrsArrayAdapter {
    pub(crate) fn open(doc: Doc, path: Path, observers: &Observers) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_or_insert_array(id);
        ensure_array_observer(observers, id, &inner);
        Ok(Self { doc, inner, path })
    }
}

impl CrdtArray for YrsArrayAdapter {
    fn get(&self, index: u32) -> Option<Value> {
        let txn = self.doc.transact();
        self.inner
            .get(&txn, index)
            .map(|v| from_yrs_value(v, &txn, &self.path, Some(&index.to_string())))
    }

    fn insert(&mut self, index: u32, value: Value) -> Result<(), CrdtError> {
        let any = to_any(value)?;
        let mut txn = self.doc.transact_mut();
        self.inner.insert(&mut txn, index, any);
        Ok(())
    }

    fn delete(&mut self, index: u32) -> Result<(), CrdtError> {
        let mut txn = self.doc.transact_mut();
        self.inner.remove_range(&mut txn, index, 1);
        Ok(())
    }

    fn push(&mut self, value: Value) -> Result<(), CrdtError> {
        let any = to_any(value)?;
        let mut txn = self.doc.transact_mut();
        self.inner.push_back(&mut txn, any);
        Ok(())
    }

    fn len(&self) -> u32 {
        let txn = self.doc.transact();
        self.inner.len(&txn)
    }
}

// --- Text -----------------------------------------------------------

pub(crate) struct YrsTextAdapter {
    doc: Doc,
    inner: TextRef,
    _path: Path,
}

impl YrsTextAdapter {
    pub(crate) fn open(doc: Doc, path: Path, observers: &Observers) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_or_insert_text(id);
        ensure_text_observer(observers, id, &inner);
        Ok(Self {
            doc,
            inner,
            _path: path,
        })
    }
}

impl CrdtText for YrsTextAdapter {
    fn insert(&mut self, at: u32, s: &str) -> Result<(), CrdtError> {
        let mut txn = self.doc.transact_mut();
        self.inner.insert(&mut txn, at, s);
        Ok(())
    }

    fn delete(&mut self, at: u32, len: u32) -> Result<(), CrdtError> {
        let mut txn = self.doc.transact_mut();
        self.inner.remove_range(&mut txn, at, len);
        Ok(())
    }

    fn to_string(&self) -> String {
        let txn = self.doc.transact();
        self.inner.get_string(&txn)
    }

    fn len(&self) -> u32 {
        let txn = self.doc.transact();
        self.inner.len(&txn)
    }
}

// --- Set (via YMap<String, Null>) ----------------------------------

pub(crate) struct YrsSetAdapter {
    doc: Doc,
    inner: MapRef,
    _path: Path,
}

impl YrsSetAdapter {
    pub(crate) fn open(doc: Doc, path: Path, observers: &Observers) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_or_insert_map(id);
        ensure_map_observer(observers, id, &inner, ObservedAs::Set);
        Ok(Self {
            doc,
            inner,
            _path: path,
        })
    }
}

impl CrdtSet for YrsSetAdapter {
    fn add(&mut self, element: &str) -> Result<(), CrdtError> {
        let mut txn = self.doc.transact_mut();
        self.inner
            .insert(&mut txn, element.to_string(), yrs::Any::Null);
        Ok(())
    }

    fn remove(&mut self, element: &str) -> Result<(), CrdtError> {
        let mut txn = self.doc.transact_mut();
        self.inner.remove(&mut txn, element);
        Ok(())
    }

    fn contains(&self, element: &str) -> bool {
        let txn = self.doc.transact();
        self.inner.get(&txn, element).is_some()
    }

    fn len(&self) -> u32 {
        let txn = self.doc.transact();
        self.inner.len(&txn)
    }

    fn elements(&self) -> Vec<String> {
        let txn = self.doc.transact();
        self.inner.keys(&txn).map(str::to_string).collect()
    }
}
