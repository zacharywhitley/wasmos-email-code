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
//! `path: list<string>` walks from the document root through nested
//! `MapRef` intermediates to a terminal container of the requested
//! kind. Semantics are **implicit create-or-open** (design §12.2):
//! missing intermediates and the terminal are created as the
//! requested kind; an existing container whose kind differs at any
//! hop returns [`CrdtError::InvalidPath`] with a message naming the
//! observed vs. requested kinds. Intermediates on the walk are always
//! [`ContainerKind::Map`] because the path is `list<string>` (only
//! maps have string-keyed children).
//!
//! Empty paths remain rejected — yrs's model has no unnamed root
//! container to hand out.

use wasmos_crdt_provider::{CrdtArray, CrdtCounter, CrdtMap, CrdtSet, CrdtText};
use wasmos_crdt_types::{ContainerKind, CrdtError, Path, Value};
use yrs::{
    Any, Array, ArrayPrelim, ArrayRef, Doc, GetString, Map, MapPrelim, MapRef, Out, Text,
    TextPrelim, TextRef, Transact, TransactionMut,
};

use crate::events::{
    ensure_array_observer, ensure_map_observer, ensure_text_observer, ObservedAs, Observers,
};
use crate::value::{from_yrs_value, to_any};

fn invalid_empty_path() -> CrdtError {
    CrdtError::InvalidPath(
        "empty path (yrs provider requires a root-container id; the document root itself is not \
         a container in yrs's model)"
            .into(),
    )
}

fn kind_mismatch(path: &[String], observed: &Out, expected: ContainerKind) -> CrdtError {
    CrdtError::InvalidPath(format!(
        "path {path:?} already holds a {} where a {expected:?} was requested",
        describe_out(observed)
    ))
}

// The wildcard arm below is deliberate: yrs may add `Out` variants
// (e.g. `YWeakLink` behind the `weak` feature) in a minor release.
// A wildcard here labels them generically instead of forcing this
// crate to bump on every yrs enum extension.
#[allow(clippy::match_wildcard_for_single_variants)]
fn describe_out(out: &Out) -> &'static str {
    match out {
        Out::Any(_) => "scalar value",
        Out::YText(_) => "Text container",
        Out::YArray(_) => "Array container",
        Out::YMap(_) => "Map container",
        Out::YXmlElement(_) | Out::YXmlFragment(_) | Out::YXmlText(_) => "Xml container",
        Out::YDoc(_) => "subdocument",
        _ => "container",
    }
}

/// Walk `path[..path.len()-1]` from the root Map named `path[0]`,
/// returning the terminal parent Map. Intermediates must be — or
/// auto-create as — `MapRef` (the path is `list<string>`).
///
/// Caller ensures `path.len() >= 2`.
fn walk_to_parent_map(doc: &Doc, path: &[String]) -> Result<MapRef, CrdtError> {
    debug_assert!(path.len() >= 2, "walk_to_parent_map: expected len >= 2");
    let mut current = doc.get_or_insert_map(path[0].as_str());
    // Everything between path[0] and path[len-1] must be a Map.
    // We open the mutable transaction lazily — the walker may or may
    // not need to create intermediates, but taking a mut txn up front
    // keeps the walk atomic (nobody else can slice through it).
    if path.len() == 2 {
        return Ok(current);
    }
    let mut txn = doc.transact_mut();
    for (i, key) in path[1..path.len() - 1].iter().enumerate() {
        current = ensure_child_map(&current, &mut txn, key, &path[..=i + 1])?;
    }
    Ok(current)
}

/// Get-or-create a Map child at `key`. If the slot already holds a
/// container of a different kind, or a scalar value, return
/// [`CrdtError::InvalidPath`] naming what was observed.
///
/// `so_far` is the path prefix ending at `key` — used only for the
/// error message so the caller can see which hop failed.
fn ensure_child_map(
    parent: &MapRef,
    txn: &mut TransactionMut<'_>,
    key: &str,
    so_far: &[String],
) -> Result<MapRef, CrdtError> {
    if let Some(existing) = parent.get(txn, key) {
        return match existing {
            Out::YMap(m) => Ok(m),
            other => Err(kind_mismatch(so_far, &other, ContainerKind::Map)),
        };
    }
    Ok(parent.insert(txn, key.to_string(), MapPrelim::default()))
}

/// Walker parameterised by the terminal container's Prelim + Ref
/// types and the [`Out`] variant that unwraps to a matching handle.
/// Length-0 paths are rejected; length-1 paths dispatch to the
/// root-container factory; longer paths walk through intermediate
/// maps.
macro_rules! walker {
    (
        $name:ident,
        $handle:ty,
        $prelim:ty,
        $kind:expr,
        $out_variant:ident,
        $root_fn:ident $(,)?
    ) => {
        fn $name(doc: &Doc, path: &[String]) -> Result<$handle, CrdtError> {
            if path.is_empty() {
                return Err(invalid_empty_path());
            }
            if path.len() == 1 {
                return Ok(doc.$root_fn(path[0].as_str()));
            }
            let parent = walk_to_parent_map(doc, path)?;
            let key = path
                .last()
                .expect("path.len() >= 2 established above")
                .as_str();
            let mut txn = doc.transact_mut();
            match parent.get(&txn, key) {
                Some(Out::$out_variant(x)) => Ok(x),
                Some(other) => Err(kind_mismatch(path, &other, $kind)),
                None => Ok(parent.insert(&mut txn, key.to_string(), <$prelim>::default())),
            }
        }
    };
}

walker!(
    walk_to_map,
    MapRef,
    MapPrelim,
    ContainerKind::Map,
    YMap,
    get_or_insert_map,
);
walker!(
    walk_to_array,
    ArrayRef,
    ArrayPrelim,
    ContainerKind::Array,
    YArray,
    get_or_insert_array,
);

// Text needs a distinct walker because `TextPrelim::default()`
// materialises an empty text, and its `default()` impl exists — but
// the yrs `insert` for `TextPrelim` requires the seed be passed via
// an `In::Text(_)` boxed shape indirectly. Explicit walker keeps the
// call site clear.
fn walk_to_text(doc: &Doc, path: &[String]) -> Result<TextRef, CrdtError> {
    if path.is_empty() {
        return Err(invalid_empty_path());
    }
    if path.len() == 1 {
        return Ok(doc.get_or_insert_text(path[0].as_str()));
    }
    let parent = walk_to_parent_map(doc, path)?;
    let key = path
        .last()
        .expect("path.len() >= 2 established above")
        .as_str();
    let mut txn = doc.transact_mut();
    match parent.get(&txn, key) {
        Some(Out::YText(t)) => Ok(t),
        Some(other) => Err(kind_mismatch(path, &other, ContainerKind::Text)),
        None => Ok(parent.insert(&mut txn, key.to_string(), TextPrelim::new(""))),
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
        let inner = walk_to_map(&doc, &path)?;
        // Path-based observer keying (2026-08-05): the observer is
        // installed at the adapter's full path so nested containers
        // — e.g. a Map at `["outer", "inner"]` — get their own
        // observer distinct from any parent's. Every emitted
        // `ChangeEvent.path` carries the full path.
        ensure_map_observer(observers, &path, &inner, ObservedAs::Map);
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
        let inner = walk_to_array(&doc, &path)?;
        // Path-based observer keying (2026-08-05); see YrsMapAdapter.
        ensure_array_observer(observers, &path, &inner);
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
        let inner = walk_to_text(&doc, &path)?;
        // Path-based observer keying (2026-08-05); see YrsMapAdapter.
        ensure_text_observer(observers, &path, &inner);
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
        // Set is modelled on `MapRef` (see design §11 P2 note); the
        // walker is `walk_to_map`. A caller opening a set at a path
        // that already holds a real Map is legally reusing the same
        // storage slot. The observer flavour is `ObservedAs::Set` so
        // set add/remove surface as `SetAdd` / `SetDelete` change
        // events even though the underlying storage is a Map.
        //
        // Path-based observer keying (2026-08-05); see YrsMapAdapter.
        let inner = walk_to_map(&doc, &path)?;
        ensure_map_observer(observers, &path, &inner, ObservedAs::Set);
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
    pub(crate) fn open(doc: Doc, path: Path, observers: &Observers) -> Result<Self, CrdtError> {
        // Route through the walker so nested paths work — the
        // counter's YMap can sit inside a deeper container just like
        // any other typed handle. `walk_to_map` accepts both the
        // len == 1 (root-container) and len >= 2 (nested) shapes.
        let inner = walk_to_map(&doc, &path)?;
        // Observer flavour is `ObservedAs::Counter`: the callback
        // sums every `pos:*` (positive) and `neg:*` (negative)
        // contribution touched in one observer fire and emits a
        // single `ChangeKind::CounterDelta` with the net i64 delta.
        // Consumers see one scalar counter event per commit rather
        // than the raw `MapSet(pos:<client>)` / `MapSet(neg:
        // <client>)` events the earlier `ObservedAs::Map` wiring
        // leaked. Per-callback (not per-key) batching: `increment(3)`
        // and `increment(5)` in separate transactions surface as two
        // events `CounterDelta(3)` + `CounterDelta(5)`; multiple
        // pos/neg keys touched by a single `apply_delta` sum to one
        // event. See `events::push_counter_event` for the full
        // shape.
        //
        // Path-based observer keying (2026-08-05); see YrsMapAdapter.
        ensure_map_observer(observers, &path, &inner, ObservedAs::Counter);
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
