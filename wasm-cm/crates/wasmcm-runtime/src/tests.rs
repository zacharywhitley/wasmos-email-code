//! wasmcm-runtime unit tests. Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no test changes.
//!
//! Uses `use super::*;` to reach crate items — matches the pre-split
//! shape. Every item lib.rs previously exposed via the test module's
//! `super::*` (helpers, table types, canon-lower cluster, resource-
//! slot resolvers, etc.) has been `pub use`d from lib.rs during the
//! preceding 13-module extraction arc, so no additional re-exports
//! are needed.

use super::*;

#[test]
fn m12d_pack_stream_result_layout_low4_status_high28_count() {
    // Status in low 4 bits — COMPLETED (0), CLOSED (1), BLOCKED
    // (2), CANCELLED (3).  Zero-count clean.
    assert_eq!(pack_stream_result(0, stream_status::COMPLETED), 0);
    assert_eq!(pack_stream_result(0, stream_status::CLOSED), 1);
    assert_eq!(pack_stream_result(0, stream_status::BLOCKED), 2);
    assert_eq!(pack_stream_result(0, stream_status::CANCELLED), 3);
    // Count is bit-shifted 4 up.  count=1 lands at bit 4.
    assert_eq!(pack_stream_result(1, stream_status::COMPLETED), 1 << 4);
    // {count=42, status=CLOSED} → (42<<4) | 1.
    #[allow(clippy::cast_possible_wrap)]
    let expected = ((42u32 << 4) | 1) as i32;
    assert_eq!(pack_stream_result(42, stream_status::CLOSED), expected);
    // Status field masks to 4 bits so a caller passing 0xFF only
    // sets the low nibble.
    assert_eq!(pack_stream_result(0, 0xFF), 0x0F);
}

#[test]
fn m12d_pack_stream_result_clamps_count_at_28_bits() {
    // 28-bit ceiling: values above 2^28-1 saturate rather than
    // wrap into the status nibble.  Guards the invariant that a
    // count-shift never corrupts the status word.
    let max_count = (1u32 << 28) - 1;
    let w = pack_stream_result(max_count, stream_status::COMPLETED);
    #[allow(clippy::cast_possible_wrap)]
    let expected_max = (max_count << 4) as i32;
    assert_eq!(w, expected_max);
    // Above ceiling — same output, does not spill into status.
    let over = pack_stream_result(u32::MAX, stream_status::COMPLETED);
    assert_eq!(over, w);
    // Status stays clean even at max count.
    let w = pack_stream_result(max_count, stream_status::CLOSED);
    assert_eq!(w & 0x0F, 1);
    #[allow(clippy::cast_sign_loss)]
    let count_out = (w as u32) >> 4;
    assert_eq!(count_out, max_count);
}

#[test]
fn m12d_stream_table_pack_unpack_round_trip() {
    for slot in [0usize, 1, 42, 1_000_000] {
        for is_writer in [false, true] {
            let raw = StreamTable::pack(slot, is_writer);
            let (s2, w2) = StreamTable::unpack(raw);
            assert_eq!(s2, slot);
            assert_eq!(w2, is_writer);
        }
    }
}

#[test]
fn m12d_stream_table_observe_read_emptyclosed_after_writer_drop() {
    let mut t = StreamTable::default();
    let (r, w) = t.allocate(TypeIdx(0));
    // Empty + writer alive → EmptyOpen.
    assert_eq!(t.observe_read(r).unwrap(), StreamReadObs::EmptyOpen);
    t.drop_end(w, false).unwrap();
    // Empty + writer dropped → EmptyClosed.
    assert_eq!(t.observe_read(r).unwrap(), StreamReadObs::EmptyClosed);
}

#[test]
fn m12d_stream_table_observe_write_bufferfull_at_capacity() {
    let mut t = StreamTable::default();
    let (_r, w) = t.allocate_with_capacity(TypeIdx(0), 2);
    // Free = 2.
    assert_eq!(t.observe_write(w).unwrap(), StreamWriteObs::Capacity(2));
    t.push(w, [ComponentValue::U8(1), ComponentValue::U8(2)])
        .unwrap();
    // Full.
    assert_eq!(t.observe_write(w).unwrap(), StreamWriteObs::BufferFull);
}

#[test]
fn feature_label_covers_every_deferred_arm() {
    let all = [
        wasmcm_ir::Feature::Async,
        wasmcm_ir::Feature::Stream,
        wasmcm_ir::Feature::Future,
        wasmcm_ir::Feature::ErrorContext,
        wasmcm_ir::Feature::Threads,
        wasmcm_ir::Feature::SharedThreads,
        wasmcm_ir::Feature::Values,
        wasmcm_ir::Feature::MapType,
        wasmcm_ir::Feature::FixedLengthList,
    ];
    for f in all {
        let s = feature_label(f);
        assert!(!s.is_empty());
        assert!(s.contains("M4"), "diagnostic {s:?} must anchor on M4");
    }
}

#[test]
fn is_scalar_prim_admits_the_twelve_scalar_arms() {
    for p in [
        PrimValType::Bool,
        PrimValType::S8,
        PrimValType::U8,
        PrimValType::S16,
        PrimValType::U16,
        PrimValType::S32,
        PrimValType::U32,
        PrimValType::S64,
        PrimValType::U64,
        PrimValType::F32,
        PrimValType::F64,
        PrimValType::Char,
    ] {
        assert!(is_scalar_prim(p), "{p:?} is a scalar");
    }
    for p in [PrimValType::String, PrimValType::ErrorContext] {
        assert!(!is_scalar_prim(p), "{p:?} is NOT a scalar");
    }
}

#[test]
fn signature_cache_extracts_scalar_shape() {
    use alloc::boxed::Box;
    let mut strings = wasmcm_ir::StringTable::new();
    let a = strings.intern("a");
    let b = strings.intern("b");
    let ty = wasmcm_ir::FuncType {
        params: Box::from([
            (a, ValType::Prim(PrimValType::U32)),
            (b, ValType::Prim(PrimValType::F64)),
        ]),
        result: Some(ValType::Prim(PrimValType::Bool)),
        is_async: false,
    };
    let sig = SignatureCache::from_func_type(&ty);
    assert_eq!(sig.params.len(), 2);
    assert!(matches!(sig.params[0], ParamSlot::Scalar(PrimValType::U32)));
    assert!(matches!(sig.params[1], ParamSlot::Scalar(PrimValType::F64)));
    assert!(matches!(sig.result, ResultSlot::Scalar(PrimValType::Bool)));
}

#[test]
fn signature_cache_records_non_scalar_reason() {
    use alloc::boxed::Box;
    let mut strings = wasmcm_ir::StringTable::new();
    let a = strings.intern("s");
    let ty = wasmcm_ir::FuncType {
        params: Box::from([(a, ValType::Prim(PrimValType::String))]),
        result: None,
        is_async: false,
    };
    let sig = SignatureCache::from_func_type(&ty);
    assert!(matches!(
        sig.params[0],
        ParamSlot::NonScalar { kind: "string" }
    ));
    assert!(matches!(sig.result, ResultSlot::None));
}

/// M3 review P0 #6 regression: for a scalar-only signature, the
/// flat-param count is exactly the number of params (each u32
/// flattens to one i32 slot) so 17 u32 params yield 17 flat slots —
/// one above `MAX_FLAT_PARAMS`. The bind-time check inside
/// `resolve_canon_opts` refuses when this threshold is exceeded
/// without a `(memory)/(realloc)` canon opt. This unit test pins
/// the flat-count math the check consumes; the end-to-end bind
/// path is not exercised here because it would require a full
/// synthetic component (17 params + canon lift + core func alias +
/// core instance), which is out of scope for a P0 fix regression
/// test.
#[test]
fn scalar_seventeen_params_exceed_max_flat_params_cap() {
    use alloc::boxed::Box;
    let mut strings = wasmcm_ir::StringTable::new();
    let mut names = Vec::new();
    for i in 0..17 {
        names.push((
            strings.intern(&alloc::format!("p{i}")),
            ValType::Prim(PrimValType::U32),
        ));
    }
    let ty = wasmcm_ir::FuncType {
        params: Box::from(names.as_slice()),
        result: None,
        is_async: false,
    };
    // `SignatureCache` says the whole signature is scalar-only.
    let sig = SignatureCache::from_func_type(&ty);
    assert_eq!(sig.params.len(), 17);
    assert!(sig
        .params
        .iter()
        .all(|s| matches!(s, ParamSlot::Scalar(PrimValType::U32))));

    // The flat-slot count that `resolve_canon_opts` computes is
    // exactly `params.len()` for a scalar-only u32 signature (each
    // u32 flattens to one i32 slot); confirm it crosses the cap.
    let flat_count = sig.params.len();
    assert!(
        flat_count > wasmcm_canonical::MAX_FLAT_PARAMS,
        "17 flat slots must exceed MAX_FLAT_PARAMS ({})",
        wasmcm_canonical::MAX_FLAT_PARAMS,
    );
    // Also confirm 16 params sits at the boundary and does NOT
    // trip the check.
    assert_eq!(
        sig.params.len() - 1,
        wasmcm_canonical::MAX_FLAT_PARAMS,
        "sanity: 16 flat slots equals the cap"
    );
}

// -----------------------------------------------------------------
// M12b — Futures tier A internal state-machine tests
//
// These tests exercise [`FutureTable`] directly so the tier-A
// invariants (resolve-then-read, single-shot write, both-ends-
// dropped-releases-slot, cancel-is-a-no-op) can be pinned without
// scaffolding a full `RuntimeInstance` (which requires a synthetic
// component + engine and dominates the test cost). The public
// `RuntimeInstance::future_*` API is a lock+delegate wrapper; the
// state machine below IS the behaviour it exposes.
// -----------------------------------------------------------------

#[test]
fn m12b_pack_unpack_round_trips_across_the_slot_range() {
    for slot in [0usize, 1, 2, 42, 0x7FFF_FFFE] {
        for is_writer in [false, true] {
            let raw = FutureTable::pack(slot, is_writer);
            let (s, w) = FutureTable::unpack(raw);
            assert_eq!(s, slot);
            assert_eq!(w, is_writer);
        }
    }
}

#[test]
fn m12b_allocate_returns_distinct_reader_and_writer_handles() {
    let mut t = FutureTable::default();
    let (r, w) = t.allocate(TypeIdx(7));
    // Reader has low bit clear; writer has low bit set. Slot
    // index is the same for both.
    assert_eq!(r & 1, 0);
    assert_eq!(w & 1, 1);
    assert_eq!(r >> 1, w >> 1);
    assert_eq!(t.live_count(), 1);
}

#[test]
fn m12b_resolve_then_read_round_trip_returns_the_value() {
    let mut t = FutureTable::default();
    let (r, w) = t.allocate(TypeIdx(0));
    t.write(w, ComponentValue::U32(42))
        .expect("first write is single-shot ok");
    let out = t.read(r).expect("resolved slot reads clean");
    assert!(matches!(out, ComponentValue::U32(42)));
}

#[test]
fn m12b_read_on_pending_traps_with_read_pending_and_leaves_slot_intact() {
    let mut t = FutureTable::default();
    let (r, w) = t.allocate(TypeIdx(0));
    let err = t.read(r).expect_err("pending read must fail");
    assert!(matches!(err, FutureError::ReadPending));
    // The failed read must not have consumed the slot — a
    // subsequent write + read still succeeds.
    t.write(w, ComponentValue::S64(-1))
        .expect("post-failed-read write ok");
    let out = t.read(r).expect("post-resolve read ok");
    assert!(matches!(out, ComponentValue::S64(-1)));
}

#[test]
fn m12b_double_write_traps_with_already_resolved() {
    let mut t = FutureTable::default();
    let (_r, w) = t.allocate(TypeIdx(0));
    t.write(w, ComponentValue::Bool(true))
        .expect("first write ok");
    let err = t
        .write(w, ComponentValue::Bool(false))
        .expect_err("second write must fail");
    assert!(matches!(err, FutureError::AlreadyResolved));
}

#[test]
fn m12b_double_read_after_consume_traps_with_already_consumed() {
    let mut t = FutureTable::default();
    let (r, w) = t.allocate(TypeIdx(0));
    t.write(w, ComponentValue::U8(9)).unwrap();
    let _ = t.read(r).unwrap();
    let err = t.read(r).expect_err("second read must fail");
    assert!(matches!(err, FutureError::AlreadyConsumed));
}

#[test]
fn m12b_drop_both_ends_retires_slot_and_stale_handle_fires_on_reuse() {
    let mut t = FutureTable::default();
    let (r, w) = t.allocate(TypeIdx(3));
    assert_eq!(t.live_count(), 1);
    t.drop_end(r, true).expect("drop reader ok");
    // Slot still live — writable end has not dropped.
    assert_eq!(t.live_count(), 1);
    t.drop_end(w, false).expect("drop writer ok");
    // Both ends gone — slot retired.
    assert_eq!(t.live_count(), 0);
    // The ordinal is grow-only; the read raw still names the
    // now-`None` slot, which trips `StaleHandle`.
    let err = t.read(r).expect_err("post-retire read must fail");
    assert!(matches!(err, FutureError::StaleHandle { .. }));
}

#[test]
fn m12b_double_drop_of_the_same_end_traps_end_already_dropped() {
    let mut t = FutureTable::default();
    let (r, _w) = t.allocate(TypeIdx(0));
    t.drop_end(r, true).expect("first drop ok");
    let err = t.drop_end(r, true).expect_err("second drop must fail");
    assert!(matches!(
        err,
        FutureError::EndAlreadyDropped { readable: true } | FutureError::StaleHandle { .. }
    ));
}

#[test]
fn m12b_wrong_end_used_for_write_fails() {
    let mut t = FutureTable::default();
    let (r, _w) = t.allocate(TypeIdx(0));
    // Writing on the *reader* handle must fail — the low bit is
    // clear so the table refuses.
    let err = t
        .write(r, ComponentValue::U32(1))
        .expect_err("reader-side write must fail");
    assert!(matches!(
        err,
        FutureError::EndAlreadyDropped { readable: false }
    ));
}

#[test]
fn m12b_wrong_end_used_for_read_fails() {
    let mut t = FutureTable::default();
    let (_r, w) = t.allocate(TypeIdx(0));
    // Reading on the *writer* handle must fail.
    let err = t.read(w).expect_err("writer-side read must fail");
    assert!(matches!(
        err,
        FutureError::EndAlreadyDropped { readable: true }
    ));
}

#[test]
fn m12b_cancel_is_a_no_op_on_any_live_slot() {
    let mut t = FutureTable::default();
    let (r, w) = t.allocate(TypeIdx(0));
    // Pending: cancel succeeds without changing state.
    t.cancel(r).expect("cancel on pending reader ok");
    t.cancel(w).expect("cancel on pending writer ok");
    // Resolved: cancel still succeeds.
    t.write(w, ComponentValue::F32(1.5)).unwrap();
    t.cancel(r).expect("cancel on resolved reader ok");
    // Consumed: cancel still succeeds.
    let _ = t.read(r).unwrap();
    t.cancel(r).expect("cancel on consumed reader ok");
}

#[test]
fn m12b_cancel_on_stale_slot_traps_stale_handle() {
    let mut t = FutureTable::default();
    let (r, w) = t.allocate(TypeIdx(0));
    t.drop_end(r, true).unwrap();
    t.drop_end(w, false).unwrap();
    let err = t.cancel(r).expect_err("cancel on retired slot must fail");
    assert!(matches!(err, FutureError::StaleHandle { .. }));
}

#[test]
fn m12b_stale_handle_before_any_allocation_trips_stale_handle() {
    let mut t = FutureTable::default();
    // Reader handle for a slot that was never allocated.
    let raw = FutureTable::pack(99, false);
    assert!(matches!(t.read(raw), Err(FutureError::StaleHandle { .. })));
    assert!(matches!(
        t.write(FutureTable::pack(99, true), ComponentValue::U32(0)),
        Err(FutureError::StaleHandle { .. }),
    ));
}

// -----------------------------------------------------------------
// M12e-alpha — WaitableSetTable state-machine unit tests.
//
// These pin the invariants the trampolines rely on. Integration
// through the public `RuntimeInstance` API lives in
// `tests/m12e_waitables_alpha.rs`.
// -----------------------------------------------------------------

#[test]
fn m12e_alpha_allocate_returns_distinct_handles_starting_from_zero() {
    let mut t = WaitableSetTable::default();
    let h0 = t.allocate();
    let h1 = t.allocate();
    let h2 = t.allocate();
    assert_eq!(h0, 0);
    assert_eq!(h1, 1);
    assert_eq!(h2, 2);
    assert_eq!(t.live_count(), 3);
}

#[test]
fn m12e_alpha_join_and_joined_count_track_insertion_order() {
    let mut t = WaitableSetTable::default();
    let s = t.allocate();
    t.join(s, 0xDEAD_BEEF).unwrap();
    t.join(s, 0xCAFE_F00D).unwrap();
    t.join(s, 0x1234_5678).unwrap();
    assert_eq!(t.joined_count(s).unwrap(), 3);
    // Insertion order preserved.
    assert_eq!(
        t.slots[s as usize].as_ref().unwrap().waitables,
        alloc::vec![0xDEAD_BEEF, 0xCAFE_F00D, 0x1234_5678],
    );
}

#[test]
fn m12e_alpha_join_on_stale_set_trips_join_on_stale_set() {
    let mut t = WaitableSetTable::default();
    // No allocation — handle 0 is stale.
    let err = t.join(0, 42).expect_err("join on stale set must fail");
    assert!(matches!(err, WaitableSetError::JoinOnStaleSet { raw: 0 }));
}

#[test]
fn m12e_alpha_poll_returns_none_unconditionally_for_live_set() {
    let mut t = WaitableSetTable::default();
    let s = t.allocate();
    // Empty set: NONE.
    assert!(matches!(t.poll(s), Ok(None)));
    // Non-empty set: still NONE (no wake-side wired in alpha).
    t.join(s, 0xDEAD_BEEF).unwrap();
    t.join(s, 0xCAFE_F00D).unwrap();
    assert!(matches!(t.poll(s), Ok(None)));
}

#[test]
fn m12e_alpha_poll_on_stale_set_trips_stale_handle() {
    let t = WaitableSetTable::default();
    let err = t.poll(0).expect_err("poll on stale set must fail");
    assert!(matches!(err, WaitableSetError::StaleHandle { raw: 0 }));
}

#[test]
fn m12e_alpha_wait_always_traps_with_wait_requires_scheduler_on_live_set() {
    let mut t = WaitableSetTable::default();
    let s = t.allocate();
    let err = t.wait(s).expect_err("alpha wait must trap");
    match err {
        WaitableSetError::WaitRequiresScheduler => {}
        other => panic!("expected WaitRequiresScheduler, got {other:?}"),
    }
    // Non-empty set: same trap.
    t.join(s, 0xDEAD_BEEF).unwrap();
    assert!(matches!(
        t.wait(s),
        Err(WaitableSetError::WaitRequiresScheduler)
    ));
}

#[test]
fn m12e_alpha_wait_on_stale_set_trips_stale_handle_before_scheduler_trap() {
    let t = WaitableSetTable::default();
    let err = t.wait(0).expect_err("wait on stale set must fail");
    assert!(matches!(err, WaitableSetError::StaleHandle { raw: 0 }));
}

#[test]
fn m12e_alpha_drop_empty_set_retires_slot_and_stale_handle_fires_on_reuse() {
    let mut t = WaitableSetTable::default();
    let s = t.allocate();
    assert_eq!(t.live_count(), 1);
    t.drop_set(s).expect("drop empty ok");
    assert_eq!(t.live_count(), 0);
    // Second drop trips StaleHandle (grow-only — no ordinal reuse).
    assert!(matches!(
        t.drop_set(s),
        Err(WaitableSetError::StaleHandle { .. }),
    ));
}

#[test]
fn m12e_alpha_drop_non_empty_set_refuses_and_leaves_slot_intact() {
    let mut t = WaitableSetTable::default();
    let s = t.allocate();
    t.join(s, 0xDEAD_BEEF).unwrap();
    t.join(s, 0xCAFE_F00D).unwrap();
    let err = t.drop_set(s).expect_err("alpha refuses non-empty drop");
    match err {
        WaitableSetError::DropNonEmpty { raw, len } => {
            assert_eq!(raw, s);
            assert_eq!(len, 2);
        }
        other => panic!("expected DropNonEmpty, got {other:?}"),
    }
    // Slot still live.
    assert_eq!(t.live_count(), 1);
    assert_eq!(t.joined_count(s).unwrap(), 2);
}

#[test]
fn m12e_alpha_multiple_sets_track_independent_state() {
    let mut t = WaitableSetTable::default();
    let a = t.allocate();
    let b = t.allocate();
    let c = t.allocate();
    t.join(a, 100).unwrap();
    t.join(a, 101).unwrap();
    t.join(b, 200).unwrap();
    // c: empty.
    assert_eq!(t.joined_count(a).unwrap(), 2);
    assert_eq!(t.joined_count(b).unwrap(), 1);
    assert_eq!(t.joined_count(c).unwrap(), 0);
    // Drop c: retires; a + b still live.
    t.drop_set(c).unwrap();
    assert_eq!(t.live_count(), 2);
    // Drop the joined ones now (after clearing): the alpha refuses
    // non-empty drop, so simulating the "guest detached first"
    // shape requires draining.  We test the refusal path only.
    assert!(matches!(
        t.drop_set(a),
        Err(WaitableSetError::DropNonEmpty { .. }),
    ));
}

// -----------------------------------------------------------------
// M12e-alpha — event-code constant sanity. Pinned so a scheduler
// beta cannot silently renumber them.
// -----------------------------------------------------------------
#[test]
fn m12e_alpha_event_codes_match_cm_canonical_abi() {
    assert_eq!(waitable_event::NONE, 0);
    assert_eq!(waitable_event::SUBTASK_RETURNED, 1);
    assert_eq!(waitable_event::STREAM_READ, 2);
    assert_eq!(waitable_event::FUTURE_READ, 3);
}

// -----------------------------------------------------------------
// M12c — Async-task minimal internal state-machine tests
//
// Same rationale as the M12b block above: exercise
// [`AsyncTaskTable`] directly so the single-task invariants
// (task.return single-capture, context zero-init, backpressure
// saturating arithmetic) pin without scaffolding a full
// `RuntimeInstance`.  The public `RuntimeInstance::*` methods are
// lock+delegate wrappers over the state machine below.
// -----------------------------------------------------------------

#[test]
fn m12c_context_slot_unset_reads_back_zero() {
    let t = AsyncTaskTable::default();
    assert_eq!(t.get_context(0), 0);
    assert_eq!(t.get_context(42), 0);
    assert_eq!(t.get_context(u32::MAX), 0);
}

#[test]
fn m12c_context_slot_set_then_get_round_trips_for_both_widths() {
    let mut t = AsyncTaskTable::default();
    // i32-shaped: high bits zero.
    t.set_context(0, u64::from(0xDEAD_BEEFu32));
    assert_eq!(t.get_context(0), u64::from(0xDEAD_BEEFu32));
    // i64-shaped: full width.
    t.set_context(1, 0x0123_4567_89AB_CDEFu64);
    assert_eq!(t.get_context(1), 0x0123_4567_89AB_CDEFu64);
    // A gap in slot ordinals reads back zero.
    assert_eq!(t.get_context(2), 0);
}

#[test]
fn m12c_context_slot_overwrite_replaces_the_prior_value() {
    let mut t = AsyncTaskTable::default();
    t.set_context(3, 100);
    t.set_context(3, 200);
    assert_eq!(t.get_context(3), 200);
}

#[test]
fn m12c_backpressure_inc_dec_saturate_at_the_bounds() {
    let mut t = AsyncTaskTable::default();
    assert_eq!(t.backpressure_count(), 0);
    // Decrement at zero is a benign no-op — CM counter is
    // unsigned; over-decrement in single-task mode is a race.
    t.backpressure_dec();
    assert_eq!(t.backpressure_count(), 0);
    t.backpressure_inc();
    t.backpressure_inc();
    t.backpressure_inc();
    assert_eq!(t.backpressure_count(), 3);
    t.backpressure_dec();
    assert_eq!(t.backpressure_count(), 2);
}

#[test]
fn m12c_task_return_captures_and_take_clears() {
    let mut t = AsyncTaskTable::default();
    assert!(!t.task_return_completed());
    assert!(t.take_return_value().is_none());
    t.set_return_value(ComponentValue::U32(0x1234))
        .expect("first capture ok");
    assert!(t.task_return_completed());
    let out = t.take_return_value().expect("take after capture ok");
    assert!(matches!(out, ComponentValue::U32(0x1234)));
    assert!(
        !t.task_return_completed(),
        "take must clear the completed flag"
    );
    assert!(t.take_return_value().is_none(), "second take yields None");
}

#[test]
fn m12c_double_task_return_traps_before_take() {
    let mut t = AsyncTaskTable::default();
    t.set_return_value(ComponentValue::Bool(true)).unwrap();
    let err = t
        .set_return_value(ComponentValue::Bool(false))
        .expect_err("second capture before take must fail");
    assert!(matches!(err, AsyncTaskError::TaskReturnAlreadySet));
    // The captured value survives the failed second capture.
    let out = t.take_return_value().unwrap();
    assert!(matches!(out, ComponentValue::Bool(true)));
}

#[test]
fn m12c_take_then_capture_succeeds_for_next_task() {
    let mut t = AsyncTaskTable::default();
    t.set_return_value(ComponentValue::S64(-1)).unwrap();
    assert!(matches!(
        t.take_return_value().unwrap(),
        ComponentValue::S64(-1)
    ));
    t.set_return_value(ComponentValue::S64(-2))
        .expect("post-take capture ok");
    assert!(matches!(
        t.take_return_value().unwrap(),
        ComponentValue::S64(-2)
    ));
}

// -----------------------------------------------------------------
// Tier-B — task-id-keyed context store.
//
// These pin the behaviour the counter's mount body needs under JSPI:
// context slots survive the whole task lifecycle, and are isolated
// between successive tasks. wit-bindgen-rt 0.44's async_support
// pattern is `context.set(0, FutureState*)` in the lift body, then
// `context.get(0)` in a callback iteration; between those two
// operations the browser JS host may unwind the wasm-cm dispatch
// stack (JSPI-suspend) and later re-enter for the callback tick.
// As long as `begin_task`/`end_task` bracket the whole cycle, the
// pointer round-trips through the same task entry.
// -----------------------------------------------------------------

#[test]
fn tier_b_begin_task_allocates_monotonic_ids_starting_at_one() {
    let mut t = AsyncTaskTable::default();
    assert!(t.current_task().is_none(), "no task at rest");
    let id1 = t.begin_task();
    assert_eq!(id1, 1, "id 0 is reserved for the implicit fallback");
    assert_eq!(t.current_task(), Some(1));
    t.end_task();
    assert!(t.current_task().is_none());
    let id2 = t.begin_task();
    assert_eq!(id2, 2, "next task id is monotonic across end_task");
    t.end_task();
}

#[test]
fn tier_b_context_slots_are_isolated_across_task_lifecycles() {
    let mut t = AsyncTaskTable::default();
    // Task 1 writes slot 0.
    let id1 = t.begin_task();
    assert_eq!(id1, 1);
    t.set_context(0, 0xDEAD_BEEF_u64);
    assert_eq!(t.get_context(0), 0xDEAD_BEEF_u64);
    t.end_task();
    // Task 2 reads slot 0 back as zero — the pointer stashed
    // during task 1 must NOT leak into task 2, otherwise
    // wit-bindgen-rt's `assert!(context_get().is_null())` on the
    // setup path (async_support.rs:372) trips.
    let id2 = t.begin_task();
    assert_eq!(id2, 2);
    assert_eq!(
        t.get_context(0),
        0,
        "task 2's slot 0 must not observe task 1's pointer"
    );
    t.end_task();
}

#[test]
fn tier_b_context_survives_within_a_single_task_lifetime() {
    // The load-bearing invariant for wit-bindgen-rt's async_support:
    // the pointer written by the lift body must round-trip to the
    // callback iteration under the same task. Simulates the setup
    // -> yield -> callback shape without spinning up a real
    // wasmtime instance.
    let mut t = AsyncTaskTable::default();
    t.begin_task();
    t.set_context(0, 0xC0FFEE_u64); // lift body stashes FutureState*
                                    // ...between here and the callback read, the JS host may
                                    // unwind the wasm-cm dispatch stack under JSPI; the guard
                                    // is that we don't touch context on this table until the
                                    // callback fires.
    assert_eq!(
        t.get_context(0),
        0xC0FFEE_u64,
        "callback iteration must read back the pointer the lift set"
    );
    t.end_task();
}

#[test]
fn tier_b_implicit_fallback_survives_when_no_begin_task_active() {
    // Backwards compat: direct-host tests that touched context
    // without a task lifecycle land on the implicit task-0 entry
    // and round-trip identically.
    let mut t = AsyncTaskTable::default();
    assert!(t.current_task().is_none());
    t.set_context(5, 0x1234);
    assert_eq!(t.get_context(5), 0x1234);
}

#[test]
fn tier_b_nested_begin_task_returns_existing_id_and_preserves_context() {
    // §15.9 regression: JSPI suspend/resume can nest a fresh
    // call_export_async_core entry inside a suspended callback
    // frame. Before the depth counter, that nested begin_task
    // allocated a new id and stranded the outer's context.set
    // pointer on the prior task — which manifested as
    // wit-bindgen's `assert!(!state.is_null())` firing on the
    // very next context.get.
    let mut t = AsyncTaskTable::default();
    let outer = t.begin_task();
    assert_eq!(outer, 1, "outer gets a fresh id");
    // Outer stashes a context pointer.
    t.set_context(0, 0xC0FFEE_u64);
    // Nested begin_task must return the SAME id and NOT allocate
    // fresh (otherwise current_task flips to a new id with empty
    // context and the outer's pointer is stranded).
    let nested = t.begin_task();
    assert_eq!(nested, outer, "nested begin_task returns existing id");
    // Context is still visible from the nested scope.
    assert_eq!(
        t.get_context(0),
        0xC0FFEE_u64,
        "context survives the nested scope"
    );
    // Nested end_task decrements depth but doesn't retire.
    t.end_task();
    assert_eq!(
        t.current_task(),
        Some(outer),
        "current_task still set after inner end_task"
    );
    assert_eq!(
        t.get_context(0),
        0xC0FFEE_u64,
        "outer context survives inner end_task"
    );
    // Outer end_task actually retires.
    t.end_task();
    assert!(t.current_task().is_none(), "outer end_task clears");
    assert_eq!(t.get_context(0), 0, "context drops after outer retirement");
}

#[test]
fn tier_b_multiple_nested_scopes_track_depth_correctly() {
    // Three levels of nesting cycle 0 → 1 → 2 → 3 → 2 → 1 → 0.
    let mut t = AsyncTaskTable::default();
    let id1 = t.begin_task();
    let id2 = t.begin_task();
    let id3 = t.begin_task();
    assert_eq!(id1, id2);
    assert_eq!(id2, id3, "all three see the same task id");
    t.set_context(5, 0xABCD);
    // Unwind two levels — task still live.
    t.end_task();
    t.end_task();
    assert_eq!(t.current_task(), Some(id1));
    assert_eq!(t.get_context(5), 0xABCD);
    // Final end retires.
    t.end_task();
    assert!(t.current_task().is_none());
}

#[test]
fn tier_b_over_end_task_is_a_safe_noop() {
    // Calling end_task without a matching begin_task must not
    // panic or corrupt state — the AsyncTaskGuard's Drop fires
    // once per guard, but a mis-scoped guard could otherwise
    // wrap-around depth into a huge count.
    let mut t = AsyncTaskTable::default();
    t.end_task();
    t.end_task();
    assert!(t.current_task().is_none());
    // Fresh begin/end still works after the over-ends.
    let id = t.begin_task();
    assert_eq!(id, 1);
    t.end_task();
    assert!(t.current_task().is_none());
}

#[test]
fn tier_b_end_task_frees_the_entry_so_tasks_does_not_leak() {
    // Cycle many begin/end pairs; `tasks` should stay bounded
    // (implicit-0 + at most one in-flight).
    let mut t = AsyncTaskTable::default();
    for _ in 0..64 {
        t.begin_task();
        t.set_context(0, 42);
        t.end_task();
    }
    assert_eq!(
        t.tasks.len(),
        1,
        "only the implicit-task entry should remain after cycling"
    );
}

// -----------------------------------------------------------------
// M12e-alpha — wake queue on RuntimeInstance.
//
// These pin the drain/enqueue contract call_export_async_core's
// WAIT/POLL branch depends on: fire_wake_on_sets → wake_queue,
// drain_wake_for_set → pop-front, isolation between distinct set
// handles, empty-set cleanup so the map doesn't grow without
// bound. The full loop-integration test lives at the async-lift
// fixture level (crates/m12c-async-lift-fixture/) rather than
// here — this block only verifies the storage.
// -----------------------------------------------------------------

fn make_wake_queue() -> Arc<nospin::Mutex<BTreeMap<u32, VecDeque<(u32, u32, u32)>>>> {
    Arc::new(nospin::Mutex::new(BTreeMap::new()))
}

fn enqueue(
    q: &Arc<nospin::Mutex<BTreeMap<u32, VecDeque<(u32, u32, u32)>>>>,
    set: u32,
    entry: (u32, u32, u32),
) {
    q.lock().entry(set).or_default().push_back(entry);
}

fn drain(
    q: &Arc<nospin::Mutex<BTreeMap<u32, VecDeque<(u32, u32, u32)>>>>,
    set: u32,
) -> Option<(u32, u32, u32)> {
    let mut g = q.lock();
    let entry = g.get_mut(&set)?;
    let out = entry.pop_front();
    if entry.is_empty() {
        g.remove(&set);
    }
    out
}

#[test]
fn m12e_alpha_wake_queue_drain_returns_none_for_stale_set() {
    let q = make_wake_queue();
    assert!(drain(&q, 0).is_none());
    assert!(drain(&q, u32::MAX).is_none());
}

#[test]
fn m12e_alpha_wake_queue_enqueue_then_drain_round_trips() {
    let q = make_wake_queue();
    enqueue(&q, 7, (waitable_event::STREAM_READ as u32, 0xDEAD, 0));
    let out = drain(&q, 7).expect("first drain returns the entry");
    assert_eq!(out, (waitable_event::STREAM_READ as u32, 0xDEAD, 0));
    assert!(drain(&q, 7).is_none(), "queue empties after one drain");
}

#[test]
fn m12e_alpha_wake_queue_preserves_fifo_within_a_set() {
    let q = make_wake_queue();
    enqueue(&q, 1, (10, 100, 0));
    enqueue(&q, 1, (11, 101, 0));
    enqueue(&q, 1, (12, 102, 0));
    assert_eq!(drain(&q, 1), Some((10, 100, 0)));
    assert_eq!(drain(&q, 1), Some((11, 101, 0)));
    assert_eq!(drain(&q, 1), Some((12, 102, 0)));
    assert!(drain(&q, 1).is_none());
}

#[test]
fn m12e_alpha_wake_queue_isolates_distinct_set_handles() {
    let q = make_wake_queue();
    enqueue(&q, 1, (waitable_event::STREAM_READ as u32, 1000, 0));
    enqueue(&q, 2, (waitable_event::FUTURE_READ as u32, 2000, 0));
    // Draining set 1 must not consume set 2's entry.
    assert_eq!(
        drain(&q, 1),
        Some((waitable_event::STREAM_READ as u32, 1000, 0))
    );
    assert_eq!(
        drain(&q, 2),
        Some((waitable_event::FUTURE_READ as u32, 2000, 0))
    );
}

#[test]
fn m12e_alpha_wake_queue_drops_set_key_when_last_entry_removed() {
    // Prevents the map from growing without bound if a session
    // fires many wakes for many distinct sets over its lifetime.
    let q = make_wake_queue();
    for set in 0..64_u32 {
        enqueue(&q, set, (0, set, 0));
    }
    assert_eq!(q.lock().len(), 64);
    for set in 0..64_u32 {
        let _ = drain(&q, set);
    }
    assert!(q.lock().is_empty(), "all set keys freed after drain");
}

#[test]
fn tier_b_reset_for_new_task_ends_in_flight_and_clears_implicit() {
    // Legacy tier-A entrypoint must still work — tier-A callers
    // used it to guarantee an empty slot before a fresh lift.
    let mut t = AsyncTaskTable::default();
    // Touch implicit slots.
    t.set_context(0, 111);
    // Also start (and forget to end) an explicit task.
    t.begin_task();
    t.set_context(0, 222);
    // Reset should end the in-flight task AND clear implicit.
    t.reset_for_new_task();
    assert!(t.current_task().is_none());
    assert_eq!(t.get_context(0), 0);
    assert!(!t.task_return_completed());
    assert!(t.take_return_value().is_none());
}

// -----------------------------------------------------------------
// Wall 11 (provider-side ordering translation) — see
// [`extract_iface_func_names`] and the canon-lower Instance-typed
// arm in [`Runtime::synthesize_canon_lower_func`].
//
// A wac composition satisfies a nested-component's subset-typed
// import from the outer component's FULL-typed HostCallback
// provider. The nested's canon-lower on any subset export must
// dispatch through the FULL provider's function-name ordering (the
// JS-side host-provider registered against the FULL interface) —
// not the subset's local Func-export index. These tests pin the
// helper that extracts the FULL ordering.
// -----------------------------------------------------------------

#[test]
fn wall11_extract_iface_func_names_orders_by_wire_export_order() {
    // Build a component with a single instance-typed import whose
    // body declares three funcs in wire order:
    //   a-func, b-func, c-func
    // extract_iface_func_names must return them in that exact
    // order — that is the ordering the FULL provider (JS host)
    // registered against, so a subset's projected_name lookup
    // must find them by index.
    use alloc::sync::Arc;
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    use wasmcm_ir::{ComponentTypeExtern, Import, InstanceTypeBody, InstanceTypeDecl};
    let mut c = Component::empty(0);
    // Placeholder func type (params/result irrelevant here).
    let func_ty = FuncType {
        params: alloc::boxed::Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: false,
    };
    c.types.push(TypeDef::Func(func_ty.clone()));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    let a_name = c.strings.intern("a-func");
    let b_name = c.strings.intern("b-func");
    let c_name = c.strings.intern("c-func");
    let iface_body = InstanceTypeBody {
        decls: alloc::boxed::Box::from([
            InstanceTypeDecl::Export {
                name: a_name,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
            InstanceTypeDecl::Export {
                name: b_name,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
            InstanceTypeDecl::Export {
                name: c_name,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
        ]),
    };
    c.types.push(TypeDef::Instance(iface_body));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));
    // Register the import so component.imports is populated —
    // extract_iface_func_names only reads the type body, not
    // component.imports directly, but the outer instantiate path
    // walks imports to find the ty ordinal, so we mirror the wire.
    c.imports.push(Import {
        name: wasmcm_ir::ExternName {
            name: "iface:test/multi@0.1.0".into(),
            attrs: alloc::boxed::Box::from([] as [wasmcm_ir::ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(1)),
    });
    // Also register instance-space so the wire is internally
    // consistent (this happens naturally in production but we
    // reproduce it here so future test-side invariants stay stable).
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));
    // Silence Arc unused warning — extract_iface_func_names takes
    // a &Component reference; the Arc wrap mirrors production.
    let _ = Arc::new(&c);
    let names = extract_iface_func_names(&c, TypeIdx(1));
    assert_eq!(
        names,
        alloc::vec![
            "a-func".to_string(),
            "b-func".to_string(),
            "c-func".to_string()
        ],
        "Wall 11: extract_iface_func_names must return func-export names in wire order"
    );
}

#[test]
fn wall11_extract_iface_func_names_skips_non_func_exports_and_types() {
    // Type/alias decls and non-func exports (resources, types)
    // must not contribute to the returned ordering — the JS
    // provider only registers func slots, so only func-typed
    // exports count.
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    use wasmcm_ir::{ComponentTypeExtern, InstanceTypeBody, InstanceTypeDecl, TypeBound};
    let mut c = Component::empty(0);
    let func_ty = FuncType {
        params: alloc::boxed::Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: false,
    };
    c.types.push(TypeDef::Func(func_ty));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    let variant_body = TypeDef::Defined(wasmcm_ir::DefValType::Variant(alloc::boxed::Box::from([
        wasmcm_ir::VariantCase {
            name: c.strings.intern("only-case"),
            ty: None,
            refines: None,
        },
    ])));
    c.types.push(variant_body.clone());
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));
    let err_name = c.strings.intern("some-error");
    let f_name = c.strings.intern("only-func");
    let iface_body = InstanceTypeBody {
        decls: alloc::boxed::Box::from([
            // Type decl — grows local type space, does NOT count
            // as a provider slot.
            InstanceTypeDecl::Type(alloc::boxed::Box::new(variant_body)),
            // Type-typed export — does NOT count as a provider
            // slot (this is `some-error = variant {…}` shape).
            InstanceTypeDecl::Export {
                name: err_name,
                ty: ComponentTypeExtern::Type(TypeBound::Eq(TypeIdx(0))),
            },
            // Func-typed export — the ONE provider slot.
            InstanceTypeDecl::Export {
                name: f_name,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
        ]),
    };
    c.types.push(TypeDef::Instance(iface_body));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));
    let names = extract_iface_func_names(&c, TypeIdx(2));
    assert_eq!(
        names,
        alloc::vec!["only-func".to_string()],
        "Wall 11: type decls and non-func exports must not contribute to the \
         provider's func-slot ordering — only Export{{ty: Func(_)}} entries count"
    );
}

// -----------------------------------------------------------------
// Wall 20 (own<T> lower through the HostCallback trampoline)
// -----------------------------------------------------------------
//
// Wall 20 surfaces at the wac-composed adopt-mode pipeline when the
// ORT provider (satisfied via `ImportedInstance::HostCallback`)
// returns an `own<session>` handle for
// `host:onnx-runtime/runtime.session.load`. The result-side
// `store_value_at_dyn` walker reaches `DefValType::Own(TypeIdx(0))`
// in the interface's LOCAL type space (the interface declares an
// abstract `type (sub resource) session` at local slot 0) and asks
// `resolve_resource_id_local` for the outer `ResourceId`. Wall 20's
// failure shape was that the trampoline's `ResourceCtx.local_to_outer_res`
// was hardwired to `None`, so the wall-12 outer-preimage fallback
// never fired and the walker fell through to `resources.resource_id(
// TypeIdx(0))` against the OUTER type space — where TypeIdx(0) is
// not a resource, surfacing as `UnknownResourceType { type_idx:
// TypeIdx(0) }`.
//
// The fix threads `local_to_outer` from
// [`resolve_interface_func_slot`] through
// [`Runtime::mint_host_callback_handle_with_local`] →
// [`Runtime::mint_host_callback_handle_memfull`] (and its async
// sibling) into the trampoline's ResourceCtx capture. This test
// pins the upstream half of the plumbing: given a wall-20-shaped
// interface (abstract sub-resource + func returning `own<T>` for it)
// and a matching outer `Alias::InstanceExport { sort: Type, name:
// "session" }` slot at outer TypeIdx `k`, `resolve_interface_func_slot`
// returns a `local_to_outer` vec whose slot for the func's ref
// TypeIdx carries `Some(TypeIdx(k))` — exactly the preimage the
// trampoline's `resolve_resource_id_local` needs to succeed. The
// downstream half (that `resolve_resource_id_local` consumes the
// preimage to reach the outer `ResourceId`) is pinned by
// [`marshal::wall_12_layout_tests::wall_12_resolve_resource_id_local_uses_outer_preimage_for_abstract_slot`].
#[test]
fn wall_20_resolve_interface_func_slot_lifts_alias_instanceexport_onto_abstract_resource() {
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    use wasmcm_ir::{
        Alias, ComponentTypeExtern, DefValType, Import, InstanceTypeBody, InstanceTypeDecl,
        TypeBound, TypeDef,
    };
    // Layout mirrors the wire wit-bindgen emits for wac-composed
    // host-side resource-returning imports (e.g.
    // host:onnx-runtime/runtime.session.load):
    //
    //   Interface body (Instance type):
    //     local 0: (export "session" (type (sub resource)))
    //       -> local_types[0] = None (abstract)
    //     local 1: type load-ty = func(x: u32) -> own<local[0]>
    //       -> TypeDef::Func(...)
    //     Export "load" (func local[1])
    //
    //   Outer types_by_idx:
    //     [0] Origin::Definition — the Instance body
    //     [1] Origin::Alias(k) — Alias::InstanceExport
    //           { sort: Type, instance: 0, name: "session" }
    //       -> this is the OUTER preimage of the interface's
    //          abstract sub-resource export.
    let mut c = Component::empty(0);
    let session_name = c.strings.intern("session");
    let load_name = c.strings.intern("load");
    let x_name = c.strings.intern("x");
    // Slot 0 of the outer's `types` (and types_by_idx) — the
    // interface body. Refs inside its InstanceTypeBody live in
    // the interface's LOCAL space, not the outer's.
    let load_func_ty = FuncType {
        params: alloc::boxed::Box::from([(x_name, ValType::Prim(PrimValType::U32))]),
        // `own<local[0]>` — local slot 0 (the abstract sub-resource
        // export). The `Ref(TypeIdx(0))` here is INSIDE the
        // Own body, which itself is a Defined type living at
        // local slot 1.
        result: Some(ValType::Ref(TypeIdx(1))),
        is_async: false,
    };
    let iface_body = InstanceTypeBody {
        decls: alloc::boxed::Box::from([
            InstanceTypeDecl::Export {
                name: session_name,
                ty: ComponentTypeExtern::Type(TypeBound::SubResource),
            },
            InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Defined(DefValType::Own(
                TypeIdx(0),
            )))),
            InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Func(load_func_ty))),
            InstanceTypeDecl::Export {
                name: load_name,
                ty: ComponentTypeExtern::Func(TypeIdx(2)),
            },
        ]),
    };
    c.types.push(TypeDef::Instance(iface_body));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    c.imports.push(Import {
        name: wasmcm_ir::ExternName {
            name: "host:onnx-runtime/runtime".into(),
            attrs: alloc::boxed::Box::from([] as [wasmcm_ir::ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(0)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));
    // Outer type-idx 1 — Alias::InstanceExport projecting the
    // interface's abstract `session` type export. This is the
    // outer preimage `build_resource_id_index` would key under
    // a synthetic `ResourceId` at type_idx_to_id[1]. The wall-20
    // fix threads this back to the trampoline so a returned
    // handle's on-wire lowering resolves cleanly rather than
    // falling through to the outer's TypeIdx(0) (which points at
    // the Instance body — NOT a resource — surfacing wall 20).
    c.aliases.push(Alias::InstanceExport {
        sort: wasmcm_ir::SortTag::Type,
        instance: 0,
        name: session_name,
    });
    c.types_by_idx.push(ResolvedRef::new(Origin::Alias(0)));
    let (func_slot, _func_ty, local_types, local_to_outer) =
        resolve_interface_func_slot(&c, TypeIdx(0), "load")
            .expect("wall-20 fixture: `load` func-slot must resolve");
    assert_eq!(
        func_slot, 0,
        "the interface has exactly one func-typed export; its \
         subset-local slot must be 0"
    );
    // The abstract sub-resource export lands at local slot 0 with
    // a None body — the local-slot-only path of
    // `resolve_resource_id_local` short-circuits with no direct
    // hit here, forcing the outer-preimage fallback.
    assert!(
        local_types.first().and_then(Clone::clone).is_none(),
        "local slot 0 (the sub-resource export) must have a None body"
    );
    // Wall 20 invariant: the named-export scan in
    // `resolve_interface_func_slot` layered the outer TypeIdx(1)
    // preimage onto local slot 0 by matching the
    // `Alias::InstanceExport { name: "session" }` slot against
    // the interface's type export named `session`. Without this
    // layering the trampoline's ResourceCtx would have no route
    // from local TypeIdx(0) to a valid outer resource id.
    assert_eq!(
        local_to_outer.first().copied().flatten(),
        Some(TypeIdx(1)),
        "wall-20 fix: `resolve_interface_func_slot` must lift the \
         outer `Alias::InstanceExport {{ sort: Type, name: \"session\" }}` \
         slot's TypeIdx onto the interface's abstract sub-resource local \
         slot — the trampoline consumes this via ResourceCtx.local_to_outer_res"
    );
}

// -----------------------------------------------------------------
// M15.7g (eager sentinel for unaliased SubResource exports)
// -----------------------------------------------------------------
//
// Companion to `wall_20_resolve_interface_func_slot_lifts_alias_instanceexport_onto_abstract_resource`.
// The wall-20 test pins the shape where the outer DOES alias the
// interface's SubResource; M15.7g pins the shape where the outer
// does NOT (the wac-plug shim's browser:webgpu/gpu@0.8.0 shape
// where the shim declares more resources than its Rust body
// touches). After M15.7g, `resolve_interface_func_slot` layers a
// sentinel preimage `SUBRES_SYNTH_BASE + slot` onto every
// SubResource export that the outer-alias scan left as `None` —
// so the trampoline's `resolve_resource_id_local` decodes the
// sentinel to a synthetic imported-scope `ResourceId::new(
// u32::MAX, slot)` rather than falling through to the
// last-resort M15.7f fallback branch.
#[test]
fn m15_7g_resolve_interface_func_slot_layers_sentinel_preimage_on_unaliased_subresource() {
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    use wasmcm_ir::{
        ComponentTypeExtern, DefValType, Import, InstanceTypeBody, InstanceTypeDecl, TypeBound,
        TypeDef,
    };
    // Layout mirrors the wall-20 fixture but OMITS the outer
    // `Alias::InstanceExport { sort: Type, name: "session" }` slot
    // — the interface still exports `session` as an abstract
    // SubResource, but the outer never aliased it.
    let mut c = Component::empty(0);
    let session_name = c.strings.intern("session");
    let load_name = c.strings.intern("load");
    let x_name = c.strings.intern("x");
    let load_func_ty = FuncType {
        params: alloc::boxed::Box::from([(x_name, ValType::Prim(PrimValType::U32))]),
        result: Some(ValType::Ref(TypeIdx(1))),
        is_async: false,
    };
    let iface_body = InstanceTypeBody {
        decls: alloc::boxed::Box::from([
            InstanceTypeDecl::Export {
                name: session_name,
                ty: ComponentTypeExtern::Type(TypeBound::SubResource),
            },
            InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Defined(DefValType::Own(
                TypeIdx(0),
            )))),
            InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Func(load_func_ty))),
            InstanceTypeDecl::Export {
                name: load_name,
                ty: ComponentTypeExtern::Func(TypeIdx(2)),
            },
        ]),
    };
    c.types.push(TypeDef::Instance(iface_body));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    c.imports.push(Import {
        name: wasmcm_ir::ExternName {
            name: "browser:webgpu/gpu@0.8.0".into(),
            attrs: alloc::boxed::Box::from([] as [wasmcm_ir::ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(0)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));
    // NB: no outer `Alias::InstanceExport { name: "session" }` slot
    // — the outer never touches the resource from Rust.
    let (func_slot, _func_ty, local_types, local_to_outer) =
        resolve_interface_func_slot(&c, TypeIdx(0), "load")
            .expect("M15.7g fixture: `load` func-slot must resolve");
    assert_eq!(func_slot, 0);
    assert!(
        local_types.first().and_then(Clone::clone).is_none(),
        "local slot 0 (the sub-resource export) must have a None body"
    );
    let outer0 = local_to_outer.first().copied().flatten();
    assert!(
        outer0.is_some(),
        "M15.7g: the sentinel scan must layer a preimage on the \
         unaliased SubResource local slot 0 — the trampoline's \
         ResourceCtx would otherwise have no route to a pass-through id"
    );
    let outer0 = outer0.expect("checked above");
    assert!(
        outer0.0 >= SUBRES_SYNTH_BASE,
        "M15.7g: the layered preimage for an unaliased SubResource \
         must land in the sentinel range [SUBRES_SYNTH_BASE, u32::MAX] \
         (got {outer0:?}) so `resolve_resource_id_local` decodes it \
         to a synthetic imported-scope id rather than probing \
         `type_idx_to_id` for a non-existent outer slot",
    );
    assert_eq!(
        outer0.0 - SUBRES_SYNTH_BASE,
        0,
        "M15.7g: sentinel encoding derives the resource-slot from \
         the local TypeIdx — slot 0 must decode back to slot 0 so \
         the id `ResourceId::new(u32::MAX, 0)` is stable across \
         re-entry into the same trampoline"
    );
}

// -----------------------------------------------------------------
// roadmap-post-second-adapter §A2 — type-only instance-typed
// component-level imports are architecturally equivalent to
// `ExternType::Type` imports: identity-only, no caller-supplied
// bag-of-exports needed. The runtime's import-validation gate must
// therefore auto-skip a missing entry for `ExternType::Instance(idx)`
// where `resolve_instance_type_func_count(component, idx) == Some(0)`,
// exactly like it already does for `ExternType::Type(_)`.
//
// Concrete surface: `tegmentum:tpm/types@0.1.0` — a WIT interface
// whose body declares only records + aliases + abstract resource-
// type stubs, zero function exports. Pre-A2, wamr-cm compensated by
// synthesizing stub HostCallbacks with `num_funcs = 0` in
// `build_wasmcm_import_map`; post-A2, the omission is legal at the
// runtime layer and the stub-synth loop is removed.
// -----------------------------------------------------------------
#[test]
fn resolve_instance_type_func_count_returns_zero_for_type_only_body() {
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    use wasmcm_ir::{ComponentTypeExtern, InstanceTypeBody, InstanceTypeDecl, TypeBound};
    let mut c = Component::empty(0);
    // A stand-in Defined body for a type-typed export slot.
    let variant_body =
        TypeDef::Defined(wasmcm_ir::DefValType::Variant(alloc::boxed::Box::from([
            wasmcm_ir::VariantCase {
                name: c.strings.intern("only-case"),
                ty: None,
                refines: None,
            },
        ])));
    c.types.push(variant_body);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    let err_name = c.strings.intern("some-error");
    let iface_body = InstanceTypeBody {
        decls: alloc::boxed::Box::from([
            // Type-typed export — does NOT count as a func slot.
            InstanceTypeDecl::Export {
                name: err_name,
                ty: ComponentTypeExtern::Type(TypeBound::Eq(TypeIdx(0))),
            },
            // A type-body decl — grows the local type space, does
            // NOT count as a func slot.
            InstanceTypeDecl::Type(alloc::boxed::Box::new(TypeDef::Defined(
                wasmcm_ir::DefValType::Prim(PrimValType::U32),
            ))),
        ]),
    };
    c.types.push(TypeDef::Instance(iface_body));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));
    assert_eq!(
        resolve_instance_type_func_count(&c, TypeIdx(1)),
        Some(0),
        "A2: a type-only instance-type body (no Export{{ty: Func(_)}} \
         decls) must count zero function exports so the runtime's \
         import-validation gate treats it as identity-only"
    );
}

#[test]
fn resolve_instance_type_func_count_counts_only_func_exports() {
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    use wasmcm_ir::{ComponentTypeExtern, InstanceTypeBody, InstanceTypeDecl, TypeBound};
    let mut c = Component::empty(0);
    let func_ty = FuncType {
        params: alloc::boxed::Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: false,
    };
    c.types.push(TypeDef::Func(func_ty));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    let a_name = c.strings.intern("a-func");
    let b_name = c.strings.intern("b-func");
    let ty_name = c.strings.intern("some-error");
    let iface_body = InstanceTypeBody {
        decls: alloc::boxed::Box::from([
            InstanceTypeDecl::Export {
                name: a_name,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
            InstanceTypeDecl::Export {
                name: ty_name,
                ty: ComponentTypeExtern::Type(TypeBound::Eq(TypeIdx(0))),
            },
            InstanceTypeDecl::Export {
                name: b_name,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
        ]),
    };
    c.types.push(TypeDef::Instance(iface_body));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));
    assert_eq!(
        resolve_instance_type_func_count(&c, TypeIdx(1)),
        Some(2),
        "A2: only Export{{ty: Func(_)}} decls count — type-typed \
         exports and type-body decls must be excluded"
    );
}

#[test]
fn resolve_instance_type_func_count_returns_none_for_non_instance() {
    // A Defined type-def (not an instance-type) returns None so
    // callers fall back to the general UnsatisfiedImport path.
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    let mut c = Component::empty(0);
    c.types.push(TypeDef::Defined(wasmcm_ir::DefValType::Prim(
        PrimValType::U32,
    )));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    assert_eq!(
        resolve_instance_type_func_count(&c, TypeIdx(0)),
        None,
        "A2: non-instance TypeDef must return None so the caller \
         does not accidentally auto-skip a func-typed import"
    );
}

#[test]
fn validate_ref_imports_skips_missing_entry_for_type_only_instance() {
    // End-to-end: a component with ONE instance-typed import whose
    // instance-type declares zero function exports must pass
    // `validate_ref_imports` with an empty caller map — the same
    // acceptance shape `ExternType::Type` imports already enjoyed.
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    use wasmcm_ir::{ComponentTypeExtern, Import, InstanceTypeBody, InstanceTypeDecl, TypeBound};
    let mut c = Component::empty(0);
    c.types.push(TypeDef::Defined(wasmcm_ir::DefValType::Prim(
        PrimValType::U32,
    )));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    let ty_name = c.strings.intern("some-record");
    let iface_body = InstanceTypeBody {
        decls: alloc::boxed::Box::from([InstanceTypeDecl::Export {
            name: ty_name,
            ty: ComponentTypeExtern::Type(TypeBound::Eq(TypeIdx(0))),
        }]),
    };
    c.types.push(TypeDef::Instance(iface_body));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));
    c.imports.push(Import {
        name: wasmcm_ir::ExternName {
            name: "tegmentum:tpm/types@0.1.0".into(),
            attrs: alloc::boxed::Box::from([] as [wasmcm_ir::ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(1)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));
    let empty: alloc::collections::BTreeMap<alloc::string::String, RefImportSource<'_>> =
        alloc::collections::BTreeMap::new();
    let result = crate::Runtime::<wasmcm_adapter_mock::MockEngine>::validate_ref_imports(
        &c, &empty,
    );
    assert!(
        result.is_ok(),
        "A2: validate_ref_imports must accept an empty caller map for a \
         type-only instance-typed import (zero function exports) — got {result:?}",
    );
}

#[test]
fn validate_ref_imports_still_rejects_missing_entry_for_func_carrying_instance() {
    // Adversarial companion: an instance-typed import WITH function
    // exports must still fail as UnsatisfiedImport when the caller
    // omits it — the A2 auto-skip is strictly for zero-function
    // interfaces.
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    use wasmcm_ir::{ComponentTypeExtern, Import, InstanceTypeBody, InstanceTypeDecl};
    let mut c = Component::empty(0);
    let func_ty = FuncType {
        params: alloc::boxed::Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: false,
    };
    c.types.push(TypeDef::Func(func_ty));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    let f_name = c.strings.intern("only-func");
    let iface_body = InstanceTypeBody {
        decls: alloc::boxed::Box::from([InstanceTypeDecl::Export {
            name: f_name,
            ty: ComponentTypeExtern::Func(TypeIdx(0)),
        }]),
    };
    c.types.push(TypeDef::Instance(iface_body));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));
    c.imports.push(Import {
        name: wasmcm_ir::ExternName {
            name: "iface:test/multi@0.1.0".into(),
            attrs: alloc::boxed::Box::from([] as [wasmcm_ir::ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(1)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));
    let empty: alloc::collections::BTreeMap<alloc::string::String, RefImportSource<'_>> =
        alloc::collections::BTreeMap::new();
    let result = crate::Runtime::<wasmcm_adapter_mock::MockEngine>::validate_ref_imports(
        &c, &empty,
    );
    assert!(
        matches!(result, Err(RuntimeError::UnsatisfiedImport { .. })),
        "A2: a func-carrying instance import must still raise \
         UnsatisfiedImport when the caller omits it — got {result:?}",
    );
}
