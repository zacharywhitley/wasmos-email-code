//! Value-level bridge for the `wasmos:crdt/interop-ops@0.1.0` sub-cap.
//!
//! Design §7 reserved this slot for a wire-format translator that no
//! backend can supply — Loro bytes still don't decode into a yrs
//! document, the framing mismatch is still the honest error, and
//! that ceiling is not moved by this crate. What we *can* deliver
//! today is the shape a large fraction of "I want to migrate off X
//! onto Y" workloads actually need: read the whole document from a
//! source provider via the [`CrdtDocument`] trait surface, and
//! reconstruct an equivalent document on the target provider using
//! the same trait surface. Container-level state, not causal
//! history.
//!
//! # Scope
//!
//! **In scope for 0.1**:
//!
//! * Map (keys + values), Array (elements), Text (whole string),
//!   Counter (net signed total), Set (elements).
//! * Any source-provider / target-provider pair, including
//!   same-provider round-trips.
//! * Caller-supplied [`BridgeRoot`] list (no listing API on the
//!   provider trait yet — that would be an invasive addition).
//! * Skip-and-continue error handling: a per-root failure surfaces
//!   as a [`BridgeSkip`] in the returned report; only systemic
//!   errors bubble as [`CrdtError`].
//!
//! **Not in scope for 0.1**:
//!
//! * No wire-format translation. See design §7.
//! * No causal history — the target document starts fresh.
//! * No per-peer counter attribution. A source `PNCounter<u64>` with
//!   contributions from N peers arrives at the target as a single
//!   `increment(total)` from the target's local peer.
//! * No live bidirectional sync. This is a one-time migration.
//! * No tree / movable-list bridging. Both container kinds are
//!   Loro-only source *and* target today, so a cross-backend
//!   translation has nothing to compare against; a tree / movable-
//!   list root in the caller's [`BridgeRoot`] list surfaces as a
//!   [`BridgeSkip`] with a legible reason.
//!
//! # Roots list
//!
//! Because the [`CrdtDocument`] trait has no `list_roots` method
//! (0.1 provider surface is caller-driven), the bridge accepts an
//! explicit `roots: &[BridgeRoot]` argument naming every root the
//! caller wants copied. This is the honest 0.1 shape — a future
//! revision might grow a trait-side listing API and drop the
//! explicit list, but that would require every backend to expose an
//! iteration primitive it doesn't have today (Loro's arena walker,
//! yrs's `Doc::root_refs`, Automerge's `Automerge::keys` on ROOT,
//! rust-crdt's separate `DocState.counters` / `.sets` maps — four
//! distinct shapes).
//!
//! # Same-provider bridges
//!
//! A bridge where `source.provider_id() == target.provider_id()` is
//! valid but redundant — the [`CrdtDocument::state_vector`] /
//! [`CrdtDocument::export_state`] / [`CrdtDocument::apply_delta`]
//! path is strictly more efficient for same-provider transfer (and
//! preserves history, which this bridge does not). The bridge does
//! not reject it because the sub-cap surface is symmetric in the
//! source/target pair; it just prints slower.

#![forbid(unsafe_code)]

use thiserror::Error;

use wasmos_crdt_provider::CrdtDocument;
use wasmos_crdt_types::{ContainerKind, CrdtError, Path, Value};

// --- Types ----------------------------------------------------------

/// A single root container to bridge, named at the source side. The
/// same path is used to open the corresponding container on the
/// target — the value-level bridge does not rename or reshape paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeRoot {
    pub path: Path,
    pub kind: ContainerKind,
}

impl BridgeRoot {
    #[must_use]
    pub fn new(path: Path, kind: ContainerKind) -> Self {
        Self { path, kind }
    }
}

/// Per-container-kind copy tallies + a per-root skip list.
///
/// A "success" is a root whose container was opened on both sides
/// and copied end-to-end; a skip is anything that fell out along the
/// way. The counters increment before any per-element failure, so a
/// map that copied 3 of 5 keys still counts as one successful map
/// but leaves a skip entry naming which keys were rejected.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BridgeReport {
    pub maps: u32,
    pub arrays: u32,
    pub texts: u32,
    pub counters: u32,
    pub sets: u32,
    pub errors: Vec<BridgeSkip>,
}

impl BridgeReport {
    /// True if no root was skipped.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.errors.is_empty()
    }

    /// Total number of roots successfully bridged (sum of the
    /// per-kind tallies).
    #[must_use]
    pub fn total_bridged(&self) -> u32 {
        self.maps
            .saturating_add(self.arrays)
            .saturating_add(self.texts)
            .saturating_add(self.counters)
            .saturating_add(self.sets)
    }
}

/// A single per-root skip. `path` is the source-side path joined
/// with `"/"` (the WIT interop-ops `bridge-skip.path` shape); the
/// original [`Path`] components are already opaque strings so the
/// join is unambiguous only when no component contains a `/`.
/// Consumers who need the structured path should attach it out of
/// band; this crate mirrors the WIT shape for message parity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeSkip {
    pub path: String,
    pub reason: String,
}

/// Systemic errors returned from [`CrdtInterop::bridge`]. Per-root
/// failures do not surface here — they land in
/// [`BridgeReport::errors`] and the bridge continues.
///
/// [`BridgeError`] wraps a [`CrdtError`] so callers who already
/// handle the underlying `CrdtError` variant can `?` through this
/// crate without a fresh match arm.
#[derive(Debug, Clone, Error, PartialEq)]
pub enum BridgeError {
    /// The underlying `CrdtError` a per-container `open_*` returned
    /// on the source — but only when it prevented the *bridge* from
    /// running, not one per-root failure. In practice this is only
    /// the [`CrdtError::PathOutOfScope`] / [`CrdtError::MissingGrant`]
    /// path, and even then per-root: nothing here today, kept as an
    /// escape hatch.
    #[error(transparent)]
    Crdt(#[from] CrdtError),
}

// --- Trait ----------------------------------------------------------

/// The value-level bridge entry point.
///
/// A single [`ValueBridge`] handles every (source-provider, target-
/// provider) pair — the bridge only touches the [`CrdtDocument`]
/// trait surface, so no per-provider specialisation is needed or
/// meaningful.
pub trait CrdtInterop {
    /// Bridge every root in `roots` from `source` into `target`.
    /// Per-root failures land in [`BridgeReport::errors`] and the
    /// bridge continues; only systemic failures return `Err`.
    fn bridge(
        &self,
        source: &mut dyn CrdtDocument,
        target: &mut dyn CrdtDocument,
        roots: &[BridgeRoot],
    ) -> Result<BridgeReport, BridgeError>;
}

// --- Implementation -------------------------------------------------

/// The stock bridge. Reads via the source's trait methods, writes via
/// the target's trait methods. No provider-native fast path; that
/// would violate the "provider-agnostic bridge over the trait
/// surface" invariant that lets this crate handle every (source,
/// target) pair uniformly.
#[derive(Debug, Default, Clone, Copy)]
pub struct ValueBridge;

impl ValueBridge {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl CrdtInterop for ValueBridge {
    fn bridge(
        &self,
        source: &mut dyn CrdtDocument,
        target: &mut dyn CrdtDocument,
        roots: &[BridgeRoot],
    ) -> Result<BridgeReport, BridgeError> {
        let mut report = BridgeReport::default();

        for root in roots {
            match root.kind {
                ContainerKind::Map => bridge_map(source, target, &root.path, &mut report),
                ContainerKind::Array => bridge_array(source, target, &root.path, &mut report),
                ContainerKind::Text => bridge_text(source, target, &root.path, &mut report),
                ContainerKind::Counter => bridge_counter(source, target, &root.path, &mut report),
                ContainerKind::Set => bridge_set(source, target, &root.path, &mut report),
                ContainerKind::Tree | ContainerKind::MovableList => {
                    report.errors.push(BridgeSkip {
                        path: render_path(&root.path),
                        reason: format!(
                            "{:?} bridging is out of scope for wasmos:crdt/interop-ops@0.1.0 \
                             (see design §7.1 — only container kinds with more than one \
                             implementing backend are eligible for value-level translation)",
                            root.kind
                        ),
                    });
                }
            }
        }

        Ok(report)
    }
}

// --- Per-kind bridges ----------------------------------------------

fn bridge_map(
    source: &mut dyn CrdtDocument,
    target: &mut dyn CrdtDocument,
    path: &Path,
    report: &mut BridgeReport,
) {
    // Read side: open + snapshot the source's key/value pairs so we
    // don't hold the source borrow across the target's open_map
    // (both traits mint `Box<dyn ... + '_>` borrowing the doc).
    let entries: Vec<(String, Value)> = match source.open_map(path.clone()) {
        Ok(src) => {
            let keys = src.keys();
            keys.into_iter()
                .filter_map(|k| src.get(&k).map(|v| (k, v)))
                .collect()
        }
        Err(e) => {
            report.errors.push(BridgeSkip {
                path: render_path(path),
                reason: format!("source open_map failed: {e}"),
            });
            return;
        }
    };

    let mut tgt = match target.open_map(path.clone()) {
        Ok(t) => t,
        Err(e) => {
            report.errors.push(BridgeSkip {
                path: render_path(path),
                reason: format!("target open_map failed: {e}"),
            });
            return;
        }
    };

    report.maps = report.maps.saturating_add(1);
    for (key, value) in entries {
        if let Err(e) = tgt.set(&key, value) {
            report.errors.push(BridgeSkip {
                path: render_path_with_key(path, &key),
                reason: format!("target map.set failed: {e}"),
            });
        }
    }
}

fn bridge_array(
    source: &mut dyn CrdtDocument,
    target: &mut dyn CrdtDocument,
    path: &Path,
    report: &mut BridgeReport,
) {
    let elements: Vec<Value> = match source.open_array(path.clone()) {
        Ok(src) => {
            let len = src.len();
            (0..len).filter_map(|i| src.get(i)).collect()
        }
        Err(e) => {
            report.errors.push(BridgeSkip {
                path: render_path(path),
                reason: format!("source open_array failed: {e}"),
            });
            return;
        }
    };

    let mut tgt = match target.open_array(path.clone()) {
        Ok(t) => t,
        Err(e) => {
            report.errors.push(BridgeSkip {
                path: render_path(path),
                reason: format!("target open_array failed: {e}"),
            });
            return;
        }
    };

    report.arrays = report.arrays.saturating_add(1);
    for (i, v) in elements.into_iter().enumerate() {
        if let Err(e) = tgt.push(v) {
            report.errors.push(BridgeSkip {
                path: render_path_with_key(path, &i.to_string()),
                reason: format!("target array.push failed: {e}"),
            });
        }
    }
}

fn bridge_text(
    source: &mut dyn CrdtDocument,
    target: &mut dyn CrdtDocument,
    path: &Path,
    report: &mut BridgeReport,
) {
    let content: String = match source.open_text(path.clone()) {
        Ok(src) => src.to_string(),
        Err(e) => {
            report.errors.push(BridgeSkip {
                path: render_path(path),
                reason: format!("source open_text failed: {e}"),
            });
            return;
        }
    };

    let mut tgt = match target.open_text(path.clone()) {
        Ok(t) => t,
        Err(e) => {
            report.errors.push(BridgeSkip {
                path: render_path(path),
                reason: format!("target open_text failed: {e}"),
            });
            return;
        }
    };

    report.texts = report.texts.saturating_add(1);
    if !content.is_empty() {
        if let Err(e) = tgt.insert(0, &content) {
            report.errors.push(BridgeSkip {
                path: render_path(path),
                reason: format!("target text.insert failed: {e}"),
            });
        }
    }
}

fn bridge_counter(
    source: &mut dyn CrdtDocument,
    target: &mut dyn CrdtDocument,
    path: &Path,
    report: &mut BridgeReport,
) {
    let net: i64 = match source.open_counter(path.clone()) {
        Ok(src) => src.value(),
        Err(e) => {
            report.errors.push(BridgeSkip {
                path: render_path(path),
                reason: format!("source open_counter failed: {e}"),
            });
            return;
        }
    };

    let mut tgt = match target.open_counter(path.clone()) {
        Ok(t) => t,
        Err(e) => {
            report.errors.push(BridgeSkip {
                path: render_path(path),
                reason: format!("target open_counter failed: {e}"),
            });
            return;
        }
    };

    report.counters = report.counters.saturating_add(1);
    // A source with a net-zero total surfaces as no-op on the
    // target — matches the design's "net signed total, single
    // increment from the target's local peer" contract.
    // `i64::MIN.saturating_neg() == i64::MAX`, matching the yrs
    // counter's own overflow discipline (see YrsCounterAdapter in
    // wasmos-crdt-yrs-provider).
    let result = match net.cmp(&0) {
        std::cmp::Ordering::Greater => tgt.increment(net),
        std::cmp::Ordering::Less => tgt.decrement(net.saturating_neg()),
        std::cmp::Ordering::Equal => Ok(()),
    };
    if let Err(e) = result {
        report.errors.push(BridgeSkip {
            path: render_path(path),
            reason: format!("target counter mutation failed: {e}"),
        });
    }
}

fn bridge_set(
    source: &mut dyn CrdtDocument,
    target: &mut dyn CrdtDocument,
    path: &Path,
    report: &mut BridgeReport,
) {
    let elements: Vec<String> = match source.open_set(path.clone()) {
        Ok(src) => src.elements(),
        Err(e) => {
            report.errors.push(BridgeSkip {
                path: render_path(path),
                reason: format!("source open_set failed: {e}"),
            });
            return;
        }
    };

    let mut tgt = match target.open_set(path.clone()) {
        Ok(t) => t,
        Err(e) => {
            report.errors.push(BridgeSkip {
                path: render_path(path),
                reason: format!("target open_set failed: {e}"),
            });
            return;
        }
    };

    report.sets = report.sets.saturating_add(1);
    for element in elements {
        if let Err(e) = tgt.add(&element) {
            report.errors.push(BridgeSkip {
                path: render_path_with_key(path, &element),
                reason: format!("target set.add failed: {e}"),
            });
        }
    }
}

// --- Path rendering -------------------------------------------------

fn render_path(path: &Path) -> String {
    if path.is_empty() {
        "<root>".to_string()
    } else {
        path.join("/")
    }
}

fn render_path_with_key(path: &Path, key: &str) -> String {
    let base = render_path(path);
    format!("{base}[{key}]")
}

// --- Unit tests -----------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_report_is_default_clean() {
        let r = BridgeReport::default();
        assert!(r.is_clean());
        assert_eq!(r.total_bridged(), 0);
    }

    #[test]
    fn total_bridged_sums_every_kind() {
        let r = BridgeReport {
            maps: 1,
            arrays: 2,
            texts: 3,
            counters: 4,
            sets: 5,
            errors: Vec::new(),
        };
        assert_eq!(r.total_bridged(), 15);
    }

    #[test]
    fn render_path_joins_components() {
        assert_eq!(render_path(&Vec::<String>::new()), "<root>");
        assert_eq!(render_path(&vec!["a".to_string()]), "a");
        assert_eq!(render_path(&vec!["a".to_string(), "b".to_string()]), "a/b");
    }

    #[test]
    fn render_path_with_key_brackets_key() {
        assert_eq!(
            render_path_with_key(&vec!["users".to_string()], "alice"),
            "users[alice]"
        );
    }

    #[test]
    fn bridge_root_new_stores_fields() {
        let root = BridgeRoot::new(vec!["x".to_string()], ContainerKind::Map);
        assert_eq!(root.path, vec!["x".to_string()]);
        assert_eq!(root.kind, ContainerKind::Map);
    }
}
