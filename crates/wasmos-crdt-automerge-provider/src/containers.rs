//! Container-trait implementations backed by Automerge's typed
//! objects.
//!
//! Each adapter holds an [`Arc<Mutex<AutoCommit>>`] shared with the
//! parent document — Automerge's read methods on the `Transactable` /
//! `ReadDoc` traits take `&self`, but many surface-level entry points
//! (including `save`, `save_after`, and `get_heads`) take
//! `&mut self` because they close any implicit transaction first.
//! Interior mutability via a mutex keeps the trait `&self` /
//! `&mut self` shape uniform while letting the document itself flush
//! before an export.
//!
//! # Path handling (v0.1)
//!
//! Same v0.1 policy as the Loro and yrs providers: `path.len() == 1`
//! names a top-level slot in the document root (which is itself an
//! Automerge Map). Empty and multi-level paths return
//! [`CrdtError::InvalidPath`]; nested-path support lands in a
//! follow-up shared across all backends.
//!
//! # Counter representation
//!
//! Automerge counters are stored as a distinguished `ScalarValue`
//! (`Counter`) at a property of a parent Map. The v0.1 path shape
//! `["mycounter"]` therefore maps to the property `mycounter` on the
//! root object (`ROOT`), with a `ScalarValue::counter(0)` planted at
//! open time if the slot is empty. That preserves the
//! "root-container-only" mental model callers already have for the
//! other providers even though Automerge doesn't strictly need a
//! nested object to host a counter.
//!
//! # Per-mutation event harvest
//!
//! Every mutation method calls [`crate::events::harvest`] after the
//! doc-side op is applied. This turns `AutoCommit`'s naturally-batched
//! transactions into per-mutation commits so the change-event stream
//! records one patch group per call instead of a coalesced tail — see
//! [`crate::events`] for why coalescing would otherwise drop
//! interleaved insert/delete pairs.

use std::sync::{Arc, Mutex};

use automerge::transaction::Transactable;
use automerge::{AutoCommit, ObjId, ObjType, ReadDoc, ScalarValue, Value as AmValue, ROOT};
use wasmos_crdt_provider::{CrdtArray, CrdtCounter, CrdtMap, CrdtText};
use wasmos_crdt_types::{CrdtError, Path, Value};

use crate::events::{harvest, PendingBuffer};
use crate::value::{from_am_value, scalar_to_value, to_scalar};

/// Extract the single root-level slot name from a `path`, or return
/// `InvalidPath` for the shapes v0.1 does not yet handle.
pub(crate) fn root_slot(path: &Path) -> Result<&str, CrdtError> {
    match path.len() {
        1 => Ok(path[0].as_str()),
        0 => Err(CrdtError::InvalidPath(
            "empty path (automerge provider requires a root-slot name in v0.1)".into(),
        )),
        _ => Err(CrdtError::InvalidPath(
            "nested paths not yet supported by automerge provider (v0.1 root-container access only)"
                .into(),
        )),
    }
}

fn am_io<E: std::fmt::Display>(prefix: &str, e: E) -> CrdtError {
    CrdtError::Io(format!("{prefix}: {e}"))
}

fn am_kind<E: std::fmt::Display>(prefix: &str, e: E) -> CrdtError {
    CrdtError::InvalidPath(format!("{prefix}: {e}"))
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, CrdtError> {
    m.lock()
        .map_err(|e| CrdtError::Io(format!("automerge doc mutex poisoned: {e}")))
}

/// Get or create an object of `expected_type` at (`ROOT`, `slot`).
///
/// Returns the object's `ExId`. If a value already exists at the slot
/// with a different type — including a scalar in place of an object —
/// we surface [`CrdtError::InvalidPath`] rather than silently
/// overwriting.
fn ensure_root_object(
    doc: &mut AutoCommit,
    slot: &str,
    expected_type: ObjType,
) -> Result<ObjId, CrdtError> {
    match doc.get(ROOT, slot).map_err(|e| am_io("get root slot", e))? {
        Some((AmValue::Object(t), id)) if t == expected_type => Ok(id),
        Some((AmValue::Object(t), _)) => Err(am_kind(
            "slot type mismatch",
            format!("root slot {slot:?} holds an object of kind {t:?}, wanted {expected_type:?}"),
        )),
        Some((AmValue::Scalar(_), _)) => Err(am_kind(
            "slot type mismatch",
            format!(
                "root slot {slot:?} holds a scalar, wanted an object of kind {expected_type:?}"
            ),
        )),
        None => doc
            .put_object(ROOT, slot, expected_type)
            .map_err(|e| am_io("put_object root slot", e)),
    }
}

// --- Map ------------------------------------------------------------

pub(crate) struct AutomergeMapAdapter {
    doc: Arc<Mutex<AutoCommit>>,
    obj: ObjId,
    path: Path,
    pending: PendingBuffer,
}

impl AutomergeMapAdapter {
    pub(crate) fn open(
        doc: Arc<Mutex<AutoCommit>>,
        pending: PendingBuffer,
        path: Path,
    ) -> Result<Self, CrdtError> {
        let slot = root_slot(&path)?;
        let obj = {
            let mut g = lock(&doc)?;
            let obj = ensure_root_object(&mut g, slot, ObjType::Map)?;
            harvest(&mut g, &pending);
            obj
        };
        Ok(Self {
            doc,
            obj,
            path,
            pending,
        })
    }
}

impl CrdtMap for AutomergeMapAdapter {
    fn get(&self, key: &str) -> Option<Value> {
        let g = lock(&self.doc).ok()?;
        // ReadDoc::get is `&self` on Automerge; AutoCommit exposes it
        // via its own `Transactable`/`ReadDoc` impl. Passing the
        // guard-derived `&AutoCommit` avoids the &mut path.
        let (v, _id) = (*g).get(&self.obj, key).ok().flatten()?;
        Some(from_am_value(v, &self.path, Some(key)))
    }

    fn set(&mut self, key: &str, value: Value) -> Result<(), CrdtError> {
        let scalar = to_scalar(value)?;
        let mut g = lock(&self.doc)?;
        g.put(&self.obj, key, scalar)
            .map_err(|e| am_io("map.put", e))?;
        harvest(&mut g, &self.pending);
        Ok(())
    }

    fn delete(&mut self, key: &str) -> Result<(), CrdtError> {
        let mut g = lock(&self.doc)?;
        g.delete(&self.obj, key)
            .map_err(|e| am_io("map.delete", e))?;
        harvest(&mut g, &self.pending);
        Ok(())
    }

    fn keys(&self) -> Vec<String> {
        let Ok(g) = lock(&self.doc) else {
            return Vec::new();
        };
        (*g).keys(&self.obj).collect()
    }

    fn len(&self) -> u32 {
        let Ok(g) = lock(&self.doc) else {
            return 0;
        };
        u32::try_from((*g).length(&self.obj)).unwrap_or(u32::MAX)
    }
}

// --- Array ----------------------------------------------------------

pub(crate) struct AutomergeArrayAdapter {
    doc: Arc<Mutex<AutoCommit>>,
    obj: ObjId,
    path: Path,
    pending: PendingBuffer,
}

impl AutomergeArrayAdapter {
    pub(crate) fn open(
        doc: Arc<Mutex<AutoCommit>>,
        pending: PendingBuffer,
        path: Path,
    ) -> Result<Self, CrdtError> {
        let slot = root_slot(&path)?;
        let obj = {
            let mut g = lock(&doc)?;
            let obj = ensure_root_object(&mut g, slot, ObjType::List)?;
            harvest(&mut g, &pending);
            obj
        };
        Ok(Self {
            doc,
            obj,
            path,
            pending,
        })
    }
}

impl CrdtArray for AutomergeArrayAdapter {
    fn get(&self, index: u32) -> Option<Value> {
        let g = lock(&self.doc).ok()?;
        let (v, _id) = (*g).get(&self.obj, index as usize).ok().flatten()?;
        Some(from_am_value(v, &self.path, Some(&index.to_string())))
    }

    fn insert(&mut self, index: u32, value: Value) -> Result<(), CrdtError> {
        let scalar = to_scalar(value)?;
        let mut g = lock(&self.doc)?;
        g.insert(&self.obj, index as usize, scalar)
            .map_err(|e| am_io("list.insert", e))?;
        harvest(&mut g, &self.pending);
        Ok(())
    }

    fn delete(&mut self, index: u32) -> Result<(), CrdtError> {
        let mut g = lock(&self.doc)?;
        g.delete(&self.obj, index as usize)
            .map_err(|e| am_io("list.delete", e))?;
        harvest(&mut g, &self.pending);
        Ok(())
    }

    fn push(&mut self, value: Value) -> Result<(), CrdtError> {
        let scalar = to_scalar(value)?;
        let mut g = lock(&self.doc)?;
        // Automerge has no push helper; insert at the current length.
        let n = (*g).length(&self.obj);
        g.insert(&self.obj, n, scalar)
            .map_err(|e| am_io("list.push", e))?;
        harvest(&mut g, &self.pending);
        Ok(())
    }

    fn len(&self) -> u32 {
        let Ok(g) = lock(&self.doc) else {
            return 0;
        };
        u32::try_from((*g).length(&self.obj)).unwrap_or(u32::MAX)
    }
}

// --- Text -----------------------------------------------------------

pub(crate) struct AutomergeTextAdapter {
    doc: Arc<Mutex<AutoCommit>>,
    obj: ObjId,
    // Stored for parity with the map/array adapters and to give the
    // change-event follow-up a place to record where the text lives.
    _path: Path,
    pending: PendingBuffer,
}

impl AutomergeTextAdapter {
    pub(crate) fn open(
        doc: Arc<Mutex<AutoCommit>>,
        pending: PendingBuffer,
        path: Path,
    ) -> Result<Self, CrdtError> {
        let slot = root_slot(&path)?;
        let obj = {
            let mut g = lock(&doc)?;
            let obj = ensure_root_object(&mut g, slot, ObjType::Text)?;
            harvest(&mut g, &pending);
            obj
        };
        Ok(Self {
            doc,
            obj,
            _path: path,
            pending,
        })
    }
}

impl CrdtText for AutomergeTextAdapter {
    fn insert(&mut self, at: u32, s: &str) -> Result<(), CrdtError> {
        let mut g = lock(&self.doc)?;
        g.splice_text(&self.obj, at as usize, 0, s)
            .map_err(|e| am_io("text.insert", e))?;
        harvest(&mut g, &self.pending);
        Ok(())
    }

    fn delete(&mut self, at: u32, len: u32) -> Result<(), CrdtError> {
        let mut g = lock(&self.doc)?;
        // splice_text takes a signed delete-count (negative wouldn't
        // make sense here); u32 → isize on the platforms wasmos
        // targets (64-bit) is a widening cast, never truncating.
        #[allow(clippy::cast_possible_wrap)]
        let del = len as isize;
        g.splice_text(&self.obj, at as usize, del, "")
            .map_err(|e| am_io("text.delete", e))?;
        harvest(&mut g, &self.pending);
        Ok(())
    }

    fn to_string(&self) -> String {
        let Ok(g) = lock(&self.doc) else {
            return String::new();
        };
        (*g).text(&self.obj).unwrap_or_default()
    }

    fn len(&self) -> u32 {
        let Ok(g) = lock(&self.doc) else {
            return 0;
        };
        // Automerge's `length` on a Text object counts in the
        // document's configured text encoding; the default is
        // `UnicodeCodePoint` (unicode scalar values), matching Loro's
        // `len_unicode` and yrs's `Text::len`.
        u32::try_from((*g).length(&self.obj)).unwrap_or(u32::MAX)
    }
}

// --- Counter --------------------------------------------------------
//
// A counter is a `ScalarValue::Counter` slot on a parent Map. We
// address it at (`ROOT`, path[0]); at open time, if the slot is
// empty we plant a `ScalarValue::counter(0)` there so subsequent
// `increment` calls target a real counter and not an int-typed slot
// (Automerge's `increment` requires the target already be a Counter).
//
// Automerge's counter is integer-native (`i64`) — no `as f64` round-
// trip like the Loro provider. Consumers needing exact large-integer
// counts should prefer this provider over Loro's for that reason.

pub(crate) struct AutomergeCounterAdapter {
    doc: Arc<Mutex<AutoCommit>>,
    slot: String,
    _path: Path,
    pending: PendingBuffer,
}

impl AutomergeCounterAdapter {
    pub(crate) fn open(
        doc: Arc<Mutex<AutoCommit>>,
        pending: PendingBuffer,
        path: Path,
    ) -> Result<Self, CrdtError> {
        let slot = root_slot(&path)?.to_string();
        {
            let mut g = lock(&doc)?;
            // Ensure the slot exists as a Counter. Refuse to smash
            // over an existing non-counter value.
            match (*g)
                .get(ROOT, slot.as_str())
                .map_err(|e| am_io("get root counter slot", e))?
            {
                Some((AmValue::Scalar(cow), _)) => match cow.as_ref() {
                    ScalarValue::Counter(_) => (),
                    other => {
                        return Err(am_kind(
                            "slot type mismatch",
                            format!("root slot {slot:?} holds scalar {other:?}, wanted a counter"),
                        ));
                    }
                },
                Some((AmValue::Object(t), _)) => {
                    return Err(am_kind(
                        "slot type mismatch",
                        format!(
                            "root slot {slot:?} holds an object of kind {t:?}, wanted a counter"
                        ),
                    ));
                }
                None => {
                    g.put(ROOT, slot.as_str(), ScalarValue::counter(0))
                        .map_err(|e| am_io("put counter seed", e))?;
                }
            }
            harvest(&mut g, &pending);
        }
        Ok(Self {
            doc,
            slot,
            _path: path,
            pending,
        })
    }
}

impl CrdtCounter for AutomergeCounterAdapter {
    fn increment(&mut self, by: i64) -> Result<(), CrdtError> {
        let mut g = lock(&self.doc)?;
        g.increment(ROOT, self.slot.as_str(), by)
            .map_err(|e| am_io("counter.increment", e))?;
        harvest(&mut g, &self.pending);
        Ok(())
    }

    fn decrement(&mut self, by: i64) -> Result<(), CrdtError> {
        let mut g = lock(&self.doc)?;
        g.increment(ROOT, self.slot.as_str(), -by)
            .map_err(|e| am_io("counter.decrement", e))?;
        harvest(&mut g, &self.pending);
        Ok(())
    }

    fn value(&self) -> i64 {
        let Ok(g) = lock(&self.doc) else {
            return 0;
        };
        let Ok(Some((v, _id))) = (*g).get(ROOT, self.slot.as_str()) else {
            return 0;
        };
        match v {
            AmValue::Scalar(cow) => match scalar_to_value(cow.as_ref()) {
                Value::S64(i) => i,
                _ => 0,
            },
            AmValue::Object(_) => 0,
        }
    }
}
