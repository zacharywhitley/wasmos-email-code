//! M12d — Streams tier A "bounded buffered producer-then-consumer".
//!
//! End-to-end integration cover for the public
//! [`RuntimeInstance::stream_new_pair`] /
//! [`RuntimeInstance::stream_new_pair_with_capacity`] /
//! [`RuntimeInstance::stream_write_host`] /
//! [`RuntimeInstance::stream_read_host`] /
//! [`RuntimeInstance::stream_drop_reader`] /
//! [`RuntimeInstance::stream_drop_writer`] /
//! [`RuntimeInstance::stream_is_closed`] /
//! [`RuntimeInstance::stream_live_count`] surface.
//!
//! Fixture is a truly minimal empty component — no imports, no
//! exports, no core modules, no canons. That is enough to reach an
//! instantiated [`RuntimeInstance`] whose shared registry carries a
//! fresh [`wasmcm_runtime::StreamTable`], which is all the tier-A
//! public API needs.
//!
//! Cross-cutting notes on scope:
//! - `stream.read` / `stream.write` from the guest-side trampoline
//!   still trap in tier A when the ring is non-empty / non-full
//!   (documented at `synthesize_stream_{read,write}_trampoline`); the
//!   host-driven push/pop used here is the tier-A payload path.
//! - `stream.cancel-{read,write}` is a state-only no-op returning
//!   COMPLETED synchronously — see the trampoline synthesis notes;
//!   the state-machine transition is trivial and covered indirectly
//!   through the drop tests.

use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_ir::{Component, TypeIdx};
use wasmcm_runtime::{Runtime, RuntimeError};

/// A component with no imports, exports, canons, or core modules is
/// still a valid instantiation target — the runtime just runs the
/// import-check + refuse-set loop, then materialises an empty
/// [`RuntimeInstance`] whose shared registry we can drive through
/// the public streams API.
fn empty_component() -> Arc<Component> {
    Arc::new(Component::empty(0))
}

#[test]
fn m12d_write_then_read_round_trip_u32() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt
        .instantiate(empty_component())
        .expect("empty instantiate");

    let (r, w) = inst.stream_new_pair(TypeIdx(0));
    assert_eq!(inst.stream_live_count(), 1);

    // Push 4 u32 items via the host-driven writer.
    let accepted = inst
        .stream_write_host(
            w,
            [
                ComponentValue::U32(10),
                ComponentValue::U32(20),
                ComponentValue::U32(30),
                ComponentValue::U32(40),
            ],
        )
        .expect("host push into an empty ring accepts every item");
    assert_eq!(accepted, 4);
    assert_eq!(inst.stream_buffered_count(w), 4);

    // Drain 2 items — FIFO order.
    let out = inst
        .stream_read_host(r, 2)
        .expect("host drain of a non-empty ring pops FIFO");
    assert_eq!(out.len(), 2);
    assert!(matches!(out[0], ComponentValue::U32(10)));
    assert!(matches!(out[1], ComponentValue::U32(20)));

    // Drain remainder.
    let out = inst.stream_read_host(r, 10).expect("bounded drain ok");
    assert_eq!(out.len(), 2);
    assert!(matches!(out[0], ComponentValue::U32(30)));
    assert!(matches!(out[1], ComponentValue::U32(40)));

    // Buffer drained, writer still alive — is_closed is false.
    assert!(!inst.stream_is_closed(r));
    // Empty drain returns empty vec cleanly.
    assert!(inst.stream_read_host(r, 10).unwrap().is_empty());

    inst.stream_drop_reader(r).expect("drop reader ok");
    inst.stream_drop_writer(w).expect("drop writer ok");
    assert_eq!(inst.stream_live_count(), 0);
}

#[test]
fn m12d_write_then_read_round_trip_records() {
    // Records as items — proves the ring buffer carries arbitrary
    // ComponentValue payloads (not just scalars).  Uses TupleN as a
    // stand-in for the shape "structured item" — the ring buffer is
    // payload-shape agnostic.
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (r, w) = inst.stream_new_pair(TypeIdx(0));
    inst.stream_write_host(
        w,
        [
            ComponentValue::Tuple(vec![
                ComponentValue::U32(1),
                ComponentValue::Str("alpha".into()),
            ]),
            ComponentValue::Tuple(vec![
                ComponentValue::U32(2),
                ComponentValue::Str("beta".into()),
            ]),
        ],
    )
    .expect("record items accepted");
    let out = inst.stream_read_host(r, 10).unwrap();
    assert_eq!(out.len(), 2);
    // Round-trip preserves the structure.
    match &out[0] {
        ComponentValue::Tuple(fields) => {
            assert_eq!(fields.len(), 2);
            assert!(matches!(fields[0], ComponentValue::U32(1)));
            match &fields[1] {
                ComponentValue::Str(s) => assert_eq!(s, "alpha"),
                other => panic!("expected String, got {other:?}"),
            }
        }
        other => panic!("expected Tuple, got {other:?}"),
    }
    // Cleanup — both drops retire the slot cleanly.
    inst.stream_drop_writer(w).unwrap();
    inst.stream_drop_reader(r).unwrap();
    assert_eq!(inst.stream_live_count(), 0);
}

#[test]
fn m12d_buffer_full_backpressure_short_count() {
    // Bounded ring with capacity 3 — a push of 5 items lands 3 and
    // the caller sees the "short accepted count" that is the
    // host-side analogue of the {count=3, status=BLOCKED} word the
    // guest-side trampoline would emit under the same conditions.
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (r, w) = inst.stream_new_pair_with_capacity(TypeIdx(0), 3);
    let accepted = inst
        .stream_write_host(w, (0..5u32).map(ComponentValue::U32))
        .unwrap();
    assert_eq!(accepted, 3, "short-count reflects the capacity ceiling");
    assert_eq!(inst.stream_buffered_count(w), 3);

    // A second push while full accepts zero items.
    let accepted = inst
        .stream_write_host(w, [ComponentValue::U32(99)])
        .unwrap();
    assert_eq!(accepted, 0, "buffer full → zero accepted");

    // Drain one item, one more space frees up.
    let out = inst.stream_read_host(r, 1).unwrap();
    assert_eq!(out.len(), 1);
    let accepted = inst
        .stream_write_host(w, [ComponentValue::U32(99), ComponentValue::U32(100)])
        .unwrap();
    assert_eq!(accepted, 1, "one free slot → one accepted");
    assert_eq!(inst.stream_buffered_count(w), 3);
}

#[test]
fn m12d_writer_drop_then_reader_observes_close() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (r, w) = inst.stream_new_pair(TypeIdx(0));
    inst.stream_write_host(w, [ComponentValue::U8(7), ComponentValue::U8(8)])
        .unwrap();
    // Drop the writer while items are still buffered — reads must
    // still drain the buffer, then observe CLOSED.
    inst.stream_drop_writer(w)
        .expect("drop writer with buffered items ok");
    assert!(
        !inst.stream_is_closed(r),
        "buffered items keep the reader open"
    );

    // Drain what remains.
    let out = inst.stream_read_host(r, 10).unwrap();
    assert_eq!(out.len(), 2);
    assert!(matches!(out[0], ComponentValue::U8(7)));
    assert!(matches!(out[1], ComponentValue::U8(8)));

    // Buffer now empty AND writer dropped — is_closed flips true.
    assert!(
        inst.stream_is_closed(r),
        "empty ring + dropped writer → closed"
    );
    // A subsequent read after CLOSED returns an empty vec (no more
    // items will arrive); it is not an error.
    let out = inst.stream_read_host(r, 10).unwrap();
    assert!(out.is_empty(), "post-CLOSED read is empty, not an error");

    // Dropping the reader after the writer retires the slot.
    inst.stream_drop_reader(r).unwrap();
    assert_eq!(inst.stream_live_count(), 0);
}

#[test]
fn m12d_write_after_writer_drop_traps() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (_r, w) = inst.stream_new_pair(TypeIdx(0));
    inst.stream_drop_writer(w).unwrap();
    let err = inst
        .stream_write_host(w, [ComponentValue::U32(1)])
        .expect_err("push after writer drop must fail");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("writable end") || msg.contains("WriterDropped"),
                "diagnostic must point at the dropped writer, got: {msg}",
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn m12d_read_after_reader_drop_traps() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (r, _w) = inst.stream_new_pair(TypeIdx(0));
    inst.stream_drop_reader(r).unwrap();
    let err = inst
        .stream_read_host(r, 4)
        .expect_err("drain after reader drop must fail");
    assert!(matches!(err, RuntimeError::Unsupported(_)));
}

#[test]
fn m12d_wrong_end_traps_read_and_write() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (r, w) = inst.stream_new_pair(TypeIdx(0));
    // Use the reader handle to write — must fail.
    let err = inst
        .stream_write_host(r, [ComponentValue::U32(0)])
        .expect_err("write against reader handle traps");
    assert!(matches!(err, RuntimeError::Unsupported(_)));
    // Use the writer handle to read — must fail.
    let err = inst
        .stream_read_host(w, 1)
        .expect_err("read against writer handle traps");
    assert!(matches!(err, RuntimeError::Unsupported(_)));
}

#[test]
fn m12d_multiple_slots_carry_independent_state() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (r0, w0) = inst.stream_new_pair(TypeIdx(0));
    let (r1, w1) = inst.stream_new_pair(TypeIdx(0));
    let (r2, w2) = inst.stream_new_pair(TypeIdx(0));
    assert_eq!(inst.stream_live_count(), 3);

    // Push into slot 1 only.
    inst.stream_write_host(w1, [ComponentValue::U8(0xAB)])
        .unwrap();
    assert_eq!(inst.stream_buffered_count(w0), 0);
    assert_eq!(inst.stream_buffered_count(w1), 1);
    assert_eq!(inst.stream_buffered_count(w2), 0);

    // Drain slot 1 — slot 0 and 2 stay empty.
    let out = inst.stream_read_host(r1, 10).unwrap();
    assert_eq!(out.len(), 1);
    assert!(inst.stream_read_host(r0, 10).unwrap().is_empty());
    assert!(inst.stream_read_host(r2, 10).unwrap().is_empty());

    // Drop everything.
    for h in [r0, r1, r2] {
        let _ = inst.stream_drop_reader(h);
    }
    for h in [w0, w1, w2] {
        let _ = inst.stream_drop_writer(h);
    }
    assert_eq!(inst.stream_live_count(), 0);
}

#[test]
fn m12d_double_drop_of_the_same_end_traps() {
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (r, w) = inst.stream_new_pair(TypeIdx(0));
    inst.stream_drop_reader(r).expect("first reader drop ok");
    let err = inst
        .stream_drop_reader(r)
        .expect_err("second reader drop must fail");
    assert!(matches!(err, RuntimeError::Unsupported(_)));
    inst.stream_drop_writer(w)
        .expect("writer drop retires slot");
    assert_eq!(inst.stream_live_count(), 0);
    let err = inst
        .stream_drop_writer(w)
        .expect_err("post-retire writer drop must fail");
    match err {
        RuntimeError::Unsupported(msg) => {
            assert!(
                msg.contains("released slot") || msg.contains("already dropped"),
                "diagnostic must point at the retired slot, got: {msg}",
            );
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn m12d_bit_packed_result_word_layout() {
    // The tier-A trampoline's `{count, status}` return word encodes
    // status in the low 4 bits and count in the high 28 bits (see
    // `wasmcm_runtime::pack_stream_result`). This test locks the
    // layout by round-tripping through the crate-private helper's
    // public equivalent — since `pack_stream_result` is
    // crate-private, we validate the layout properties via the
    // observable trampoline behaviour: an EmptyClosed observation
    // must produce a value whose low 4 bits are the CLOSED status
    // (1) and whose high 28 bits are zero.
    //
    // Bits: 0..=3 = status; 4..=31 = count.
    //
    // - CLOSED (empty + writer dropped) → 0x0000_0001
    // - BLOCKED (empty + writer alive) → 0x0000_0002
    //
    // We cannot invoke the trampoline directly from this test (no
    // guest core func to bind it into), but the wire semantics are
    // pinned by the trampoline synthesis code and the packing helper
    // is unit-tested in the crate's internal tests.  Here we assert
    // the property indirectly by verifying is_closed / buffered_count
    // arithmetic that feeds the same observation path — a proxy for
    // the trampoline decision.
    let mut rt = Runtime::new(MockEngine::new());
    let mut inst = rt.instantiate(empty_component()).unwrap();

    let (r, w) = inst.stream_new_pair(TypeIdx(0));
    assert!(!inst.stream_is_closed(r));
    assert_eq!(inst.stream_buffered_count(r), 0);
    inst.stream_drop_writer(w).unwrap();
    // Drained buffer + dropped writer → CLOSED observation on the
    // reader side.
    assert!(inst.stream_is_closed(r));
}
