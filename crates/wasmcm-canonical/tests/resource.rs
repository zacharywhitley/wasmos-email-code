//! `own` / `borrow` flat + memory-mode round-trips.

use wasmcm_canonical::{
    flat_lift_borrow, flat_lift_own, flat_lower, flat_lower_borrow, flat_lower_own, load_borrow,
    load_own, store_borrow, store_own, store_scalar, CanonError, ComponentValue, CoreValue,
    ResourceHandle,
};

// -- flat round-trips ----------------------------------------------

#[test]
fn own_flat_round_trips() {
    let v = ComponentValue::Own(ResourceHandle::new(0x1234_5678));
    let lowered = flat_lower(&v);
    assert_eq!(lowered.len(), 1);
    let lifted = flat_lift_own(&lowered).expect("lift own");
    assert_eq!(lifted, v);
}

#[test]
fn borrow_flat_round_trips() {
    let v = ComponentValue::Borrow(ResourceHandle::new(0xDEAD_BEEF));
    let lowered = flat_lower(&v);
    assert_eq!(lowered.len(), 1);
    let lifted = flat_lift_borrow(&lowered).expect("lift borrow");
    assert_eq!(lifted, v);
}

#[test]
fn own_flat_preserves_high_bit() {
    // High-bit u32 handles must survive the i32 wire reinterpret.
    let v = ComponentValue::Own(ResourceHandle::new(u32::MAX));
    let lowered = flat_lower(&v);
    let lifted = flat_lift_own(&lowered).expect("lift own");
    assert_eq!(lifted, v);
}

#[test]
fn flat_lower_own_arm_only() {
    let borrow = ComponentValue::Borrow(ResourceHandle::new(1));
    let err = flat_lower_own(&borrow).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

#[test]
fn flat_lower_borrow_arm_only() {
    let own = ComponentValue::Own(ResourceHandle::new(1));
    let err = flat_lower_borrow(&own).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

#[test]
fn flat_lift_own_rejects_wrong_arity() {
    let err = flat_lift_own(&[]).unwrap_err();
    assert!(matches!(
        err,
        CanonError::FlatArityMismatch { expected: 1, .. }
    ));
    let err = flat_lift_own(&[CoreValue::I32(0), CoreValue::I32(1)]).unwrap_err();
    assert!(matches!(
        err,
        CanonError::FlatArityMismatch { expected: 1, .. }
    ));
}

#[test]
fn flat_lift_borrow_rejects_wrong_core_kind() {
    let err = flat_lift_borrow(&[CoreValue::I64(1)]).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

// -- memory-mode round-trips ---------------------------------------

#[test]
fn own_memory_round_trips_at_aligned_offset() {
    let mut mem = vec![0u8; 32];
    let v = ComponentValue::Own(ResourceHandle::new(0xCAFE_BABE));
    store_own(&v, &mut mem, 4).expect("store_own");
    let loaded = load_own(&mem, 4).expect("load_own");
    assert_eq!(loaded, v);
}

#[test]
fn borrow_memory_round_trips_at_aligned_offset() {
    let mut mem = vec![0u8; 32];
    let v = ComponentValue::Borrow(ResourceHandle::new(0xFEED_FACE));
    store_borrow(&v, &mut mem, 8).expect("store_borrow");
    let loaded = load_borrow(&mem, 8).expect("load_borrow");
    assert_eq!(loaded, v);
}

#[test]
fn own_store_scalar_arm_writes_little_endian_u32() {
    let mut mem = vec![0u8; 8];
    let v = ComponentValue::Own(ResourceHandle::new(0x0403_0201));
    store_scalar(&v, &mut mem, 0).expect("store_scalar own");
    assert_eq!(&mem[..4], &[0x01, 0x02, 0x03, 0x04]);
}

#[test]
fn borrow_store_scalar_arm_writes_little_endian_u32() {
    let mut mem = vec![0u8; 8];
    let v = ComponentValue::Borrow(ResourceHandle::new(0x0807_0605));
    store_scalar(&v, &mut mem, 0).expect("store_scalar borrow");
    assert_eq!(&mem[..4], &[0x05, 0x06, 0x07, 0x08]);
}

#[test]
fn store_own_rejects_borrow_arm() {
    let mut mem = vec![0u8; 8];
    let v = ComponentValue::Borrow(ResourceHandle::new(1));
    let err = store_own(&v, &mut mem, 0).unwrap_err();
    assert!(matches!(err, CanonError::TypeMismatch { .. }));
}

#[test]
fn load_own_out_of_bounds() {
    let mem = vec![0u8; 3]; // < 4 bytes
    let err = load_own(&mem, 0).unwrap_err();
    assert!(matches!(err, CanonError::OutOfBounds { .. }));
}

#[test]
fn load_borrow_at_end_of_memory() {
    let mem = vec![0u8; 4];
    load_borrow(&mem, 0).expect("in-bounds load succeeds");
}

// -- ergonomic checks ---------------------------------------------

#[test]
fn resource_handle_display_and_conversions() {
    let h: ResourceHandle = 42u32.into();
    assert_eq!(h.as_u32(), 42);
    let back: u32 = h.into();
    assert_eq!(back, 42);
}

#[test]
fn component_value_kind_str_own_and_borrow() {
    assert_eq!(
        ComponentValue::Own(ResourceHandle::new(0)).kind_str(),
        "own"
    );
    assert_eq!(
        ComponentValue::Borrow(ResourceHandle::new(0)).kind_str(),
        "borrow"
    );
}
