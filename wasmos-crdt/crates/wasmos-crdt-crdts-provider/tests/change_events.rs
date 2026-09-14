//! Change-event integration tests for the rust-crdt provider.
//!
//! Exercises both branches of the provider's dual-path change-event
//! surface (see `src/events.rs` for the shape):
//!
//! * **Path A** — local mutations pushed directly by the container
//!   adapters (`local_counter_*` / `local_set_*`).
//! * **Path B** — remote `apply_delta` reconstructing events by
//!   diffing pre-merge and post-merge state
//!   (`apply_delta_surfaces_*`).
//!
//! Plus the buffer-drain contract shared with every other provider
//! (`second_drain_returns_empty`).

use wasmos_crdt_crdts_provider::{CrdtsProvider, PROVIDER_ID};
use wasmos_crdt_provider::{ChangeEvent, ChangeKind, CrdtDocument, CrdtProvider};
use wasmos_crdt_types::DocConfig;

fn open(provider: &CrdtsProvider, document_id: &str) -> Box<dyn CrdtDocument> {
    provider
        .open(DocConfig {
            document_id: document_id.into(),
            provider_id: Some(PROVIDER_ID.into()),
            peer_id: None,
            ..Default::default()
        })
        .expect("open fresh document")
}

/// Local `increment(3)` surfaces exactly `CounterDelta(3)` at
/// `[name]`. This is the one-to-one Path A shape.
#[test]
fn local_counter_increment_surfaces_counter_delta() {
    let p = CrdtsProvider::new();
    let mut d = open(&p, "docs/hits");
    {
        let mut c = d.open_counter(vec!["hits".into()]).unwrap();
        c.increment(3).unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(&events, &["hits"], &ChangeKind::CounterDelta(3));
}

/// Local `decrement(4)` surfaces `CounterDelta(-4)` — the sign flip
/// is applied at emission time so the consumer sees a delta whose
/// sign matches the direction of the change.
#[test]
fn local_counter_decrement_surfaces_negative_delta() {
    let p = CrdtsProvider::new();
    let mut d = open(&p, "docs/hits");
    {
        let mut c = d.open_counter(vec!["hits".into()]).unwrap();
        c.decrement(4).unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(&events, &["hits"], &ChangeKind::CounterDelta(-4));
}

/// Local `add("alpha")` surfaces `SetAdd("alpha")`.
#[test]
fn local_set_add_surfaces_set_add() {
    let p = CrdtsProvider::new();
    let mut d = open(&p, "docs/tags");
    {
        let mut s = d.open_set(vec!["tags".into()]).unwrap();
        s.add("alpha").unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(&events, &["tags"], &ChangeKind::SetAdd("alpha".into()));
}

/// Local `remove("alpha")` surfaces `SetDelete("alpha")`. Path A is
/// intent-preserving: the event fires on the caller's request,
/// regardless of whether the underlying OR-set observed any state
/// change (removing an absent element is a CRDT-level no-op).
#[test]
fn local_set_remove_surfaces_set_delete() {
    let p = CrdtsProvider::new();
    let mut d = open(&p, "docs/tags");
    {
        let mut s = d.open_set(vec!["tags".into()]).unwrap();
        s.add("alpha").unwrap();
        s.remove("alpha").unwrap();
    }
    let events = d.take_pending_changes();
    assert_events_contain(&events, &["tags"], &ChangeKind::SetDelete("alpha".into()));
}

/// Applying a remote peer's state carrying an incremented counter
/// surfaces one `CounterDelta` on the receiver, with the delta
/// equal to the total the merge introduced (Path B). This is the
/// coarse-batching shape — even if the remote state carried
/// contributions from several actors, the receiver observes a
/// single scalar `CounterDelta`.
#[test]
fn apply_delta_surfaces_counter_delta_diff() {
    let pa = CrdtsProvider::new();
    let pb = CrdtsProvider::new();

    let mut a = open(&pa, "docs/hits");
    let mut b = open(&pb, "docs/hits");

    {
        let mut ca = a.open_counter(vec!["hits".into()]).unwrap();
        ca.increment(7).unwrap();
    }
    // Discard A's local Path A events; we care about B's Path B
    // events on the apply below.
    let _ = a.take_pending_changes();
    let _ = b.take_pending_changes();

    b.apply_delta(&a.export_state()).unwrap();

    let events = b.take_pending_changes();
    // Exactly one CounterDelta with the full +7 the merge introduced
    // (B started at 0). Path B collapses batched remote contributions
    // into a single scalar event — the coarseness documented in
    // `src/events.rs`.
    assert_events_contain(&events, &["hits"], &ChangeKind::CounterDelta(7));

    let counter_events: Vec<&ChangeEvent> = events
        .iter()
        .filter(|e| matches!(e.kind, ChangeKind::CounterDelta(_)))
        .collect();
    assert_eq!(
        counter_events.len(),
        1,
        "expected exactly one CounterDelta from Path B; got {counter_events:?}"
    );

    // The counter's local read matches the delta.
    let cb = b.open_counter(vec!["hits".into()]).unwrap();
    assert_eq!(cb.value(), 7);
}

/// Applying a remote state that adds a new element and removes a
/// previously-shared one surfaces both `SetAdd` and `SetDelete`
/// through the Path B diff. The observed-remove OR-set semantics
/// mean the remove propagates once merged: B previously observed
/// A's add of `beta`, so B's remove pushes `beta` out on merge into
/// A.
#[test]
fn apply_delta_surfaces_set_add_and_delete_from_diff() {
    let pa = CrdtsProvider::new();
    let pb = CrdtsProvider::new();

    let mut a = open(&pa, "docs/tags");
    let mut b = open(&pb, "docs/tags");

    // A seeds {alpha, beta} and syncs into B so B has observed the
    // adds — a prerequisite for OR-set removal to propagate.
    {
        let mut sa = a.open_set(vec!["tags".into()]).unwrap();
        sa.add("alpha").unwrap();
        sa.add("beta").unwrap();
    }
    b.apply_delta(&a.export_state()).unwrap();
    // Drain both sides' baselines.
    let _ = a.take_pending_changes();
    let _ = b.take_pending_changes();

    // B removes beta (observed remove) and adds gamma.
    {
        let mut sb = b.open_set(vec!["tags".into()]).unwrap();
        sb.remove("beta").unwrap();
        sb.add("gamma").unwrap();
    }
    // Drain B's Path A events too — we want a clean read of what A
    // sees when it applies B's state.
    let _ = b.take_pending_changes();

    // A applies B's state: {alpha, beta} -> {alpha, gamma} (beta
    // observed-removed, gamma added).
    a.apply_delta(&b.export_state()).unwrap();

    let events = a.take_pending_changes();
    assert_events_contain(&events, &["tags"], &ChangeKind::SetAdd("gamma".into()));
    assert_events_contain(&events, &["tags"], &ChangeKind::SetDelete("beta".into()));

    // Alpha survives on both sides and doesn't fire on either edge
    // of the diff — it was present in `pre` and `post`.
    assert!(
        !events.iter().any(|e| matches!(&e.kind,
            ChangeKind::SetAdd(x) | ChangeKind::SetDelete(x) if x == "alpha")),
        "alpha should not fire — it was in both pre and post; got {events:?}"
    );
}

/// Idempotent re-apply is naturally quiet. Merging the same peer
/// state twice fires events on the first apply and produces an
/// empty drain on the second — pre == post for both counter (no
/// event) and set (empty symmetric difference).
#[test]
fn idempotent_apply_delta_stays_quiet_on_second_apply() {
    let pa = CrdtsProvider::new();
    let pb = CrdtsProvider::new();

    let mut a = open(&pa, "docs/idem");
    {
        let mut ca = a.open_counter(vec!["hits".into()]).unwrap();
        ca.increment(2).unwrap();
    }
    {
        let mut sa = a.open_set(vec!["tags".into()]).unwrap();
        sa.add("alpha").unwrap();
    }
    let snapshot = a.export_state();

    let mut b = open(&pb, "docs/idem");
    let _ = b.take_pending_changes();

    b.apply_delta(&snapshot).unwrap();
    let first = b.take_pending_changes();
    assert!(
        !first.is_empty(),
        "first apply should surface events; got empty"
    );

    b.apply_delta(&snapshot).unwrap();
    let second = b.take_pending_changes();
    assert!(
        second.is_empty(),
        "idempotent re-apply must surface no events; got {second:?}"
    );
}

/// Draining twice returns an empty vec the second time — the
/// buffer is actually taken, not cloned. Same contract every other
/// provider ships.
#[test]
fn second_drain_returns_empty() {
    let p = CrdtsProvider::new();
    let mut d = open(&p, "docs/x");
    {
        let mut c = d.open_counter(vec!["hits".into()]).unwrap();
        c.increment(1).unwrap();
    }
    let first = d.take_pending_changes();
    assert!(!first.is_empty(), "first drain should surface events");
    let second = d.take_pending_changes();
    assert!(
        second.is_empty(),
        "second drain must be empty (got {second:?})"
    );
}

/// Helper: assert `events` contains an entry with the given path
/// components and kind, or panic with a readable dump.
#[track_caller]
fn assert_events_contain(events: &[ChangeEvent], path: &[&str], kind: &ChangeKind) {
    let path_v: Vec<String> = path.iter().map(|s| (*s).to_string()).collect();
    let hit = events.iter().any(|e| e.path == path_v && &e.kind == kind);
    assert!(
        hit,
        "expected event {{path: {path:?}, kind: {kind:?}}} but got {events:?}"
    );
}
