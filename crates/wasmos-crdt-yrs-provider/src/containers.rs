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

use wasmos_crdt_provider::{CrdtArray, CrdtCounter, CrdtMap, CrdtSet, CrdtText};
use wasmos_crdt_types::{CrdtError, Path, Value};
use yrs::{Any, Array, ArrayRef, Doc, GetString, Map, MapRef, Out, Text, TextRef, Transact};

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
    pub(crate) fn open(doc: Doc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_or_insert_map(id);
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
    pub(crate) fn open(doc: Doc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_or_insert_array(id);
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
    pub(crate) fn open(doc: Doc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_or_insert_text(id);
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
    pub(crate) fn open(doc: Doc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_or_insert_map(id);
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

// --- Counter (PN-counter on a single YMap) --------------------------
//
// yrs has no native counter CRDT. We model a positive-negative
// counter (PN-counter, Shapiro et al. 2011) on a single [`YMap`] at
// the caller's `path[0]`:
//
// ```text
//   "pos:<client_id>" -> Any::BigInt(i64)   (positive contributions)
//   "neg:<client_id>" -> Any::BigInt(i64)   (negative contributions)
// ```
//
// The flat "pos:"/"neg:" key scheme is chosen over the nested
// `YMap { pos: YMap<...>, neg: YMap<...> }` alternative because it
// needs no nested-container plumbing (0.1 provider path handling is
// root-container-only) and the read cost — one map walk per
// `value()` call — is negligible for the peer count a typical
// counter accumulates.
//
// # CRDT correctness
//
// Each peer only ever writes its own two keys. yrs's map is LWW
// per key, but because there is exactly one writer per
// `pos:<self>` / `neg:<self>` pair the "conflict" degenerates:
// the strictly-monotonic-per-peer accumulator is the only value
// LWW ever sees. `sum(pos.values()) - sum(neg.values())` is then
// the standard PN-counter formula, which is a proper CvRDT
// (commutative, associative, idempotent under merge). Concurrent
// increments on any subset of peers converge to the same total
// regardless of merge order.
//
// # Overflow
//
// Accumulators saturate at `i64::MAX` / `i64::MIN` (via
// `checked_add`) rather than panicking on adversarial input. The
// final `value()` also sums with `saturating_add` / `saturating_sub`
// so a cluster-wide overflow produces a clamped extreme rather
// than a wraparound. Consumers who need unbounded counts should
// pick a provider whose counter is native (e.g. Automerge).
//
// # Non-negative delta contract
//
// The trait says `increment(by: i64)` / `decrement(by: i64)` with
// `by >= 0` on both sides. A caller that passes a negative delta
// is silently normalised: `increment(-n)` folds into
// `decrement(n)` and vice versa. `i64::MIN` is clamped to
// `i64::MAX` via `saturating_neg`.
//
// # Shape collision
//
// The outer container is a YMap: any *other* consumer opening the
// same `path` as a plain map will see the raw `pos:*` / `neg:*`
// keys. This is the same inherent risk the Loro set-on-YMap and
// yrs set-on-YMap shapes carry — callers must not point two
// different sub-caps at the same root-container id in one
// document.

pub(crate) struct YrsCounterAdapter {
    doc: Doc,
    inner: MapRef,
    pos_key: String,
    neg_key: String,
    _path: Path,
}

impl YrsCounterAdapter {
    pub(crate) fn open(doc: Doc, path: Path) -> Result<Self, CrdtError> {
        let id = root_container_id(&path)?;
        let inner = doc.get_or_insert_map(id);
        let client_id = doc.client_id().get();
        Ok(Self {
            doc,
            inner,
            pos_key: format!("pos:{client_id}"),
            neg_key: format!("neg:{client_id}"),
            _path: path,
        })
    }
}

/// Coerce an `Out` back to `i64`. Matches the [`value::any_to_value`]
/// integer round-trip policy — `Any::BigInt` is the canonical shape,
/// but a whole-valued `Any::Number` inside the exact-representable
/// f64 range is also honoured for interop with peers that stored the
/// contribution as a JSON number. Anything else contributes 0.
fn out_as_i64(out: &Out) -> Option<i64> {
    match out {
        Out::Any(Any::BigInt(i)) => Some(*i),
        Out::Any(Any::Number(f)) => {
            const MAX_EXACT: f64 = 9_007_199_254_740_992.0; // 2^53
            if f.is_finite() && f.fract() == 0.0 && f.abs() <= MAX_EXACT {
                #[allow(clippy::cast_possible_truncation)]
                Some(*f as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

impl CrdtCounter for YrsCounterAdapter {
    fn increment(&mut self, by: i64) -> Result<(), CrdtError> {
        // Non-negative contract: fold a negative delta into
        // decrement so callers can't accidentally corrupt the pos
        // accumulator. i64::MIN saturates on negation.
        if by < 0 {
            return self.decrement(by.saturating_neg());
        }
        let key = self.pos_key.clone();
        add_to_key(&self.doc, &self.inner, &key, by);
        Ok(())
    }

    fn decrement(&mut self, by: i64) -> Result<(), CrdtError> {
        if by < 0 {
            return self.increment(by.saturating_neg());
        }
        let key = self.neg_key.clone();
        add_to_key(&self.doc, &self.inner, &key, by);
        Ok(())
    }

    fn value(&self) -> i64 {
        let txn = self.doc.transact();
        let mut pos_sum: i64 = 0;
        let mut neg_sum: i64 = 0;
        for (key, val) in self.inner.iter(&txn) {
            let Some(delta) = out_as_i64(&val) else {
                continue;
            };
            if let Some(rest) = key.strip_prefix("pos:") {
                if !rest.is_empty() {
                    pos_sum = pos_sum.saturating_add(delta);
                }
            } else if let Some(rest) = key.strip_prefix("neg:") {
                if !rest.is_empty() {
                    neg_sum = neg_sum.saturating_add(delta);
                }
            }
        }
        pos_sum.saturating_sub(neg_sum)
    }
}

fn add_to_key(doc: &Doc, map: &MapRef, key: &str, by: i64) {
    debug_assert!(by >= 0, "add_to_key expects a non-negative delta");
    let mut txn = doc.transact_mut();
    let current = map.get(&txn, key).and_then(|v| out_as_i64(&v)).unwrap_or(0);
    let updated = current.checked_add(by).unwrap_or(i64::MAX);
    map.insert(&mut txn, key.to_string(), Any::BigInt(updated));
}
