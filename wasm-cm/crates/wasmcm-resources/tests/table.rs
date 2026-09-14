//! Generational resource-table behaviour.

use wasmcm_resources::{
    pack_handle, unpack_handle, InstanceOwner, ResourceError, ResourceHandle, ResourceTable,
    MAX_SLOTS,
};

use wasmcm_ir::CoreValType;

fn table() -> ResourceTable {
    ResourceTable::new(CoreValType::I32, InstanceOwner::new(0))
}

// -- allocation / rep / drop happy paths -----------------------------

#[test]
fn new_own_returns_distinct_handles_for_distinct_reps() {
    let mut t = table();
    let h1 = t.new_own(42).expect("first alloc");
    let h2 = t.new_own(99).expect("second alloc");
    assert_ne!(
        h1, h2,
        "distinct allocations should return distinct handles"
    );
    assert_eq!(t.live_count(), 2);
}

#[test]
fn rep_returns_stored_value() {
    let mut t = table();
    let h = t.new_own(0xDEAD_BEEF).expect("alloc");
    assert_eq!(t.rep(h).expect("rep"), 0xDEAD_BEEF);
}

#[test]
fn drop_own_returns_stored_value() {
    let mut t = table();
    let h = t.new_own(1234).expect("alloc");
    let rep = t.drop_own(h).expect("drop");
    assert_eq!(rep, 1234);
    assert_eq!(t.live_count(), 0);
}

#[test]
fn drop_own_makes_slot_recyclable() {
    let mut t = table();
    let h = t.new_own(10).expect("alloc");
    let _ = t.drop_own(h).expect("drop");
    let h2 = t.new_own(20).expect("realloc");
    // Slot ordinal should be the same — free-list is LIFO.
    let (slot_a, _) = unpack_handle(h);
    let (slot_b, _) = unpack_handle(h2);
    assert_eq!(slot_a, slot_b, "recycled slot ordinal should match");
    assert_eq!(t.rep(h2).expect("rep after recycle"), 20);
}

// -- generational safety ------------------------------------------

#[test]
fn dropping_bumps_generation() {
    let mut t = table();
    let h = t.new_own(1).expect("alloc");
    let (_, gen_before) = unpack_handle(h);
    let _ = t.drop_own(h).expect("drop");
    let h2 = t.new_own(2).expect("realloc");
    let (_, gen_after) = unpack_handle(h2);
    assert_ne!(gen_before, gen_after, "recycle should bump generation");
}

#[test]
fn stale_rep_after_drop_fails() {
    let mut t = table();
    let h = t.new_own(1).expect("alloc");
    let _ = t.drop_own(h).expect("drop");
    let err = t.rep(h).unwrap_err();
    assert!(
        matches!(err, ResourceError::StaleHandle { .. }),
        "stale rep should fail, got {err:?}"
    );
}

#[test]
fn stale_rep_after_recycle_fails() {
    let mut t = table();
    let h = t.new_own(1).expect("alloc");
    let _ = t.drop_own(h).expect("drop");
    let _ = t.new_own(2).expect("realloc"); // recycles the slot
                                            // The old handle now points at a slot with a different generation.
    let err = t.rep(h).unwrap_err();
    assert!(matches!(err, ResourceError::StaleHandle { .. }));
}

#[test]
fn double_drop_fails() {
    let mut t = table();
    let h = t.new_own(1).expect("alloc");
    let _ = t.drop_own(h).expect("first drop");
    let err = t.drop_own(h).unwrap_err();
    assert!(matches!(err, ResourceError::StaleHandle { .. }));
}

#[test]
fn forged_handle_out_of_bounds() {
    let t = table();
    // Never allocated anything — slot 5 is out of bounds.
    let forged = pack_handle(5, 0);
    let err = t.rep(forged).unwrap_err();
    assert!(matches!(err, ResourceError::SlotOutOfBounds { .. }));
}

// -- borrow-lease counter --------------------------------------

#[test]
fn drop_with_outstanding_borrows_fails() {
    let mut t = table();
    let h = t.new_own(1).expect("alloc");
    t.entry_mut(h).expect("entry_mut").num_lends = 1;
    let err = t.drop_own(h).unwrap_err();
    assert!(matches!(
        err,
        ResourceError::OutstandingBorrows { lends: 1, .. }
    ));
}

#[test]
fn drop_after_borrows_released_succeeds() {
    let mut t = table();
    let h = t.new_own(1).expect("alloc");
    t.entry_mut(h).expect("entry_mut").num_lends = 2;
    t.entry_mut(h).expect("entry_mut").num_lends -= 2;
    let rep = t.drop_own(h).expect("drop after release");
    assert_eq!(rep, 1);
}

// -- handle packing --------------------------------------------

#[test]
fn pack_unpack_round_trip() {
    for slot in [0u32, 1, 42, 0xFFFF] {
        for gen_ in [0u32, 1, 0x0BAD, 0xFFFF] {
            let h = pack_handle(slot, gen_);
            assert_eq!(unpack_handle(h), (slot, gen_));
        }
    }
}

// -- table metadata ---------------------------------------------

#[test]
fn table_reports_rep_ty_and_owner() {
    let owner = InstanceOwner::new(7);
    let t = ResourceTable::new(CoreValType::I32, owner);
    assert_eq!(t.rep_ty(), CoreValType::I32);
    assert_eq!(t.owner(), owner);
}

// -- exhaustion ------------------------------------------------

#[test]
fn table_full_after_max_slots_live() {
    // Skip when the cap would OOM CI — the constant is 65536 which is
    // fine (~megabytes of Vec<SlotState>). Still, keep the assertion
    // sharp by allocating only up to the cap and one past.
    let mut t = table();
    for i in 0..MAX_SLOTS {
        let _ = t
            .new_own(i as u64)
            .unwrap_or_else(|_| panic!("alloc {i} should succeed"));
    }
    let err = t.new_own(0).unwrap_err();
    assert!(matches!(err, ResourceError::TableFull(_)));
    assert_eq!(t.live_count(), MAX_SLOTS);
}

// -- ResourceHandle newtype sanity -----------------------------

#[test]
fn resource_handle_newtype_conversions() {
    let h: ResourceHandle = 0xAABB_CCDD.into();
    assert_eq!(h.as_u32(), 0xAABB_CCDD);
}

// -- ownership-checked drop (M6 cross-component) ----------------

#[test]
fn drop_own_by_matching_owner_succeeds() {
    let owner = InstanceOwner::new(7);
    let mut t = ResourceTable::new(CoreValType::I32, owner);
    let h = t.new_own(1).expect("alloc");
    let rep = t.drop_own_by(h, owner).expect("matching-owner drop");
    assert_eq!(rep, 1);
    assert_eq!(t.live_count(), 0);
}

#[test]
fn drop_own_by_wrong_owner_rejects() {
    let minter = InstanceOwner::new(3);
    let intruder = InstanceOwner::new(4);
    let mut t = ResourceTable::new(CoreValType::I32, minter);
    let h = t.new_own(1).expect("alloc");
    let err = t.drop_own_by(h, intruder).unwrap_err();
    match err {
        ResourceError::WrongOwner {
            minter: m,
            caller: c,
            ..
        } => {
            assert_eq!(m, 3);
            assert_eq!(c, 4);
        }
        other => panic!("expected WrongOwner, got {other:?}"),
    }
    // Handle must still be alive — a rejected drop is a no-op.
    assert_eq!(t.live_count(), 1);
    assert_eq!(t.rep(h).expect("still alive"), 1);
}

#[test]
fn owning_instance_of_reports_minter() {
    let minter = InstanceOwner::new(9);
    let mut t = ResourceTable::new(CoreValType::I32, minter);
    let h = t.new_own(1).expect("alloc");
    assert_eq!(t.owning_instance_of(h).expect("owner"), minter);
}

#[test]
fn owning_instance_of_stale_handle_fails() {
    let mut t = table();
    let h = t.new_own(1).expect("alloc");
    let _ = t.drop_own(h).expect("drop");
    let err = t.owning_instance_of(h).unwrap_err();
    assert!(matches!(err, ResourceError::StaleHandle { .. }));
}

// -- begin_lend / end_lend (M6 borrow-scope enforcement) --------

#[test]
fn begin_lend_bumps_num_lends_and_returns_rep() {
    let owner = InstanceOwner::new(1);
    let mut t = ResourceTable::new(CoreValType::I32, owner);
    let h = t.new_own(0x1234).expect("alloc");
    let rep = t.begin_lend(h, owner).expect("lend");
    assert_eq!(rep, 0x1234);
    assert_eq!(t.entry_mut(h).expect("entry").num_lends, 1);
}

#[test]
fn begin_lend_wrong_owner_rejects() {
    let minter = InstanceOwner::new(1);
    let intruder = InstanceOwner::new(2);
    let mut t = ResourceTable::new(CoreValType::I32, minter);
    let h = t.new_own(1).expect("alloc");
    let err = t.begin_lend(h, intruder).unwrap_err();
    assert!(matches!(err, ResourceError::WrongOwner { .. }));
    // Rejection must not have bumped num_lends.
    assert_eq!(t.entry_mut(h).expect("entry").num_lends, 0);
}

#[test]
fn end_lend_decrements_and_reallows_drop() {
    let owner = InstanceOwner::new(1);
    let mut t = ResourceTable::new(CoreValType::I32, owner);
    let h = t.new_own(1).expect("alloc");
    let _ = t.begin_lend(h, owner).expect("lend");
    // Drop while borrowed is refused.
    assert!(matches!(
        t.drop_own(h).unwrap_err(),
        ResourceError::OutstandingBorrows { lends: 1, .. }
    ));
    // Release the lease and try again.
    t.end_lend(h).expect("release");
    assert_eq!(t.entry_mut(h).expect("entry").num_lends, 0);
    let rep = t.drop_own(h).expect("drop after release");
    assert_eq!(rep, 1);
}

#[test]
fn end_lend_underflow_rejects() {
    let mut t = table();
    let h = t.new_own(1).expect("alloc");
    let err = t.end_lend(h).unwrap_err();
    match err {
        ResourceError::BorrowUnderflow { slot: 0 } => {}
        other => panic!("expected BorrowUnderflow, got {other:?}"),
    }
}

#[test]
fn drop_own_by_with_outstanding_borrows_reports_borrows_arm() {
    // With owner correct AND borrows outstanding, the diagnostic is
    // "outstanding borrows" — the wrong-owner check is out of the way
    // and the borrow-scope arm fires.
    let owner = InstanceOwner::new(1);
    let mut t = ResourceTable::new(CoreValType::I32, owner);
    let h = t.new_own(1).expect("alloc");
    let _ = t.begin_lend(h, owner).expect("lend");
    let err = t.drop_own_by(h, owner).unwrap_err();
    assert!(matches!(err, ResourceError::OutstandingBorrows { .. }));
}

#[test]
fn drop_own_by_wrong_owner_wins_over_outstanding_borrows() {
    // Wrong-owner check runs BEFORE the borrow-count check so a
    // wrong-owner drop of a borrowed handle surfaces the ownership
    // violation, which is the more useful diagnostic.
    let minter = InstanceOwner::new(1);
    let intruder = InstanceOwner::new(2);
    let mut t = ResourceTable::new(CoreValType::I32, minter);
    let h = t.new_own(1).expect("alloc");
    let _ = t.begin_lend(h, minter).expect("lend");
    let err = t.drop_own_by(h, intruder).unwrap_err();
    assert!(matches!(err, ResourceError::WrongOwner { .. }));
}
