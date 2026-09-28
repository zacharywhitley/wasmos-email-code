//! Unit tests for the observer trait + `AtomicStatsObserver` counters.
//!
//! These test the counter arithmetic and per-window peak semantics without
//! spinning up wasmtime -- the observer is a pure `Send + Sync` type.

use super::stats::{AtomicStatsObserver, NoopObserver, ObjectStoreObserver, OpKind};

#[test]
fn noop_observer_compiles_and_absorbs_all_hooks() {
    let n = NoopObserver;
    n.enter(OpKind::Get);
    n.leave(OpKind::Get, 100, 42, 0);
    n.batch_call(OpKind::Head, 8);
    // No panic, no state to assert -- the point is just that the trait
    // is satisfied and every hook has an inlinable no-op body.
}

#[test]
fn atomic_stats_counts_each_op_kind_independently() {
    let s = AtomicStatsObserver::new();
    for kind in [
        OpKind::Get,
        OpKind::GetRange,
        OpKind::Head,
        OpKind::Put,
        OpKind::Delete,
        OpKind::List,
        OpKind::Copy,
    ] {
        s.enter(kind);
        s.leave(kind, 0, 0, 0);
    }
    let snap = s.snapshot();
    assert_eq!(snap.gets, 1);
    assert_eq!(snap.get_ranges, 1);
    assert_eq!(snap.heads, 1);
    assert_eq!(snap.puts, 1);
    assert_eq!(snap.deletes, 1);
    assert_eq!(snap.lists, 1);
    assert_eq!(snap.copies, 1);
    assert_eq!(snap.calls(), 7);
}

#[test]
fn atomic_stats_accumulates_bytes_and_busy_time() {
    let s = AtomicStatsObserver::new();
    s.enter(OpKind::Get);
    s.leave(OpKind::Get, 1_000_000, 500, 0);
    s.enter(OpKind::Get);
    s.leave(OpKind::Get, 2_000_000, 700, 0);
    s.enter(OpKind::Put);
    s.leave(OpKind::Put, 500_000, 0, 1_024);
    let snap = s.snapshot();
    assert_eq!(snap.busy_ns, 3_500_000);
    assert_eq!(snap.bytes_get, 1_200);
    assert_eq!(snap.bytes_put, 1_024);
}

#[test]
fn batch_call_records_wit_hop_count_and_sub_total() {
    let s = AtomicStatsObserver::new();
    s.batch_call(OpKind::GetRange, 8);
    s.batch_call(OpKind::Head, 16);
    let snap = s.snapshot();
    assert_eq!(snap.batch_calls, 2);
    assert_eq!(snap.batch_sub_total, 24);
}

#[test]
fn max_in_flight_high_water_across_serial_ops_is_one() {
    let s = AtomicStatsObserver::new();
    for _ in 0..10 {
        s.enter(OpKind::Get);
        s.leave(OpKind::Get, 0, 0, 0);
    }
    // Every enter/leave pair happens serially -- in-flight never exceeds 1.
    assert_eq!(s.snapshot().max_in_flight, 1);
}

#[test]
fn max_in_flight_high_water_records_concurrent_peak() {
    // Simulate 5 concurrent ops: 5 enters without any leaves.
    let s = AtomicStatsObserver::new();
    for _ in 0..5 {
        s.enter(OpKind::GetRange);
    }
    assert_eq!(s.snapshot().max_in_flight, 5);
    // Draining leaves doesn't lower the high-water mark.
    for _ in 0..5 {
        s.leave(OpKind::GetRange, 0, 0, 0);
    }
    assert_eq!(s.snapshot().max_in_flight, 5);
}

#[test]
fn reset_peak_gives_a_per_window_peak() {
    let s = AtomicStatsObserver::new();
    // Phase 1: peak of 3.
    s.enter(OpKind::Get);
    s.enter(OpKind::Get);
    s.enter(OpKind::Get);
    s.leave(OpKind::Get, 0, 0, 0);
    s.leave(OpKind::Get, 0, 0, 0);
    s.leave(OpKind::Get, 0, 0, 0);
    assert_eq!(s.snapshot().max_in_flight, 3);

    // Reset. Phase 2: peak of 2. Without reset_peak this would still read
    // 3 (running high-water); with it, we get the honest per-window peak.
    s.reset_peak();
    s.enter(OpKind::Get);
    s.enter(OpKind::Get);
    s.leave(OpKind::Get, 0, 0, 0);
    s.leave(OpKind::Get, 0, 0, 0);
    assert_eq!(s.snapshot().max_in_flight, 2);
}

#[test]
fn snapshot_subtraction_gives_deltas_for_counters_and_current_peak() {
    let s = AtomicStatsObserver::new();
    s.enter(OpKind::Get);
    s.leave(OpKind::Get, 100, 10, 0);
    let before = s.snapshot();

    s.enter(OpKind::Get);
    s.leave(OpKind::Get, 200, 20, 0);
    s.enter(OpKind::Put);
    s.leave(OpKind::Put, 50, 0, 512);

    let delta = s.snapshot() - before;
    assert_eq!(delta.gets, 1);
    assert_eq!(delta.puts, 1);
    assert_eq!(delta.busy_ns, 250);
    assert_eq!(delta.bytes_get, 20);
    assert_eq!(delta.bytes_put, 512);
    // max_in_flight in the delta is the CURRENT peak reading (not a
    // per-window peak) unless reset_peak was called at the window start.
    // Callers who want per-window use reset_peak; here we simply check
    // that the value comes from the `self` snapshot, not a max() of both.
    assert_eq!(delta.max_in_flight, s.snapshot().max_in_flight);
}

#[test]
fn snapshot_add_sums_counters() {
    let s1 = AtomicStatsObserver::new();
    s1.enter(OpKind::Get);
    s1.leave(OpKind::Get, 100, 10, 0);
    let snap1 = s1.snapshot();

    let s2 = AtomicStatsObserver::new();
    s2.enter(OpKind::Put);
    s2.leave(OpKind::Put, 200, 0, 20);
    let snap2 = s2.snapshot();

    let total = snap1.add(snap2);
    assert_eq!(total.gets, 1);
    assert_eq!(total.puts, 1);
    assert_eq!(total.calls(), 2);
    assert_eq!(total.busy_ns, 300);
    assert_eq!(total.bytes_get, 10);
    assert_eq!(total.bytes_put, 20);
}
