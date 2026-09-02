//! ADR-0029 D2 polish (2026-09-02) — WitBridge / WitBridgeCtx
//! coverage for `[T; N]` (WIT `list<T, N>` shape) against
//! [`Value::FixedLengthList`].
//!
//! Round-trips each shape directly through the blanket impls,
//! covers arity-mismatch + wrong-variant diagnostics, and
//! verifies that `[T; N]` composes as a field of a
//! `#[derive(WitRecord)]` struct so consumers can use it in
//! structured shapes.

use wasmos_runtime_api::{Value, WitBridge, WitRecord};

// ─── Direct WitBridge round-trip ──────────────────────────────

#[test]
fn fixed_length_list_of_u32_round_trips() {
    let arr: [u32; 3] = [10, 20, 30];
    let v = arr.to_value();
    assert_eq!(
        v,
        Value::FixedLengthList(vec![Value::U32(10), Value::U32(20), Value::U32(30)])
    );
    let back: [u32; 3] = WitBridge::from_value(v).unwrap();
    assert_eq!(back, arr);
}

#[test]
fn fixed_length_list_of_string_round_trips() {
    let arr: [String; 2] = ["a".into(), "b".into()];
    let v = arr.to_value();
    assert_eq!(
        v,
        Value::FixedLengthList(vec![
            Value::String("a".into()),
            Value::String("b".into()),
        ])
    );
    let back: [String; 2] = WitBridge::from_value(v).unwrap();
    assert_eq!(back, arr);
}

#[test]
fn fixed_length_list_zero_length_is_valid() {
    let empty: [u8; 0] = [];
    let v = empty.to_value();
    assert_eq!(v, Value::FixedLengthList(vec![]));
    let back: [u8; 0] = WitBridge::from_value(v).unwrap();
    assert_eq!(back, empty);
}

// ─── Arity-mismatch diagnostic ────────────────────────────────

#[test]
fn wrong_arity_names_expected_and_observed_counts() {
    let too_short =
        Value::FixedLengthList(vec![Value::U32(1), Value::U32(2)]);
    let err = <[u32; 3] as WitBridge>::from_value(too_short).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("expected 3"), "err: {msg}");
    assert!(msg.contains("got 2"), "err: {msg}");

    let too_long = Value::FixedLengthList(vec![
        Value::U32(1),
        Value::U32(2),
        Value::U32(3),
        Value::U32(4),
    ]);
    let err = <[u32; 3] as WitBridge>::from_value(too_long).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("expected 3"), "err: {msg}");
    assert!(msg.contains("got 4"), "err: {msg}");
}

// ─── Wrong-variant diagnostic ─────────────────────────────────

#[test]
fn wrong_value_variant_names_expected_variant() {
    // Value::List (not FixedLengthList) must not silently accept.
    let list = Value::List(vec![Value::U32(1), Value::U32(2), Value::U32(3)]);
    let err = <[u32; 3] as WitBridge>::from_value(list).unwrap_err();
    assert!(
        err.to_string().contains("FixedLengthList"),
        "err: {err}"
    );
}

// ─── Compose as a WitRecord field ─────────────────────────────

#[derive(Debug, PartialEq, WitRecord)]
struct Rgba {
    name: String,
    channels: [u8; 4],
}

#[test]
fn fixed_length_list_as_wit_record_field() {
    let rec = Rgba {
        name: "cyan".into(),
        channels: [0, 255, 255, 255],
    };
    let v = rec.to_value();
    let back: Rgba = WitBridge::from_value(v).unwrap();
    assert_eq!(back, rec);
}
