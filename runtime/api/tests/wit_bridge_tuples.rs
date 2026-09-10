//! Integration tests for the tuple blanket `WitBridge` impls
//! (arities 2-6). Structured as three layers:
//!
//!   1. Round-trip each arity against `Value::Tuple` directly —
//!      proves the macro-generated impl matches what a caller
//!      constructs by hand.
//!   2. Error paths — arity mismatch on the outer Value, wrong
//!      outer Value variant, per-position type mismatch.
//!   3. Tuple as a `WitRecord` field type — proves the derive's
//!      per-field `<FIELD_TY as WitBridge>::…` delegation
//!      composes over the new blankets.

use wasmos_runtime_api::{Value, WitBridge, WitEnum, WitRecord};

// ─── Direct round-trip per arity ─────────────────────────────

#[test]
fn arity_2_primitives_round_trips() {
    let t: (u32, String) = (7, "hi".into());
    let v = t.to_value();
    assert_eq!(
        v,
        Value::Tuple(vec![Value::U32(7), Value::String("hi".into())])
    );
    assert_eq!(
        <(u32, String)>::from_value(v).unwrap(),
        (7u32, "hi".to_string())
    );
}

#[test]
fn arity_3_mixed_kinds() {
    let t: (bool, i64, char) = (true, -1_000_000, 'W');
    let v = t.to_value();
    assert_eq!(
        v,
        Value::Tuple(vec![
            Value::Bool(true),
            Value::S64(-1_000_000),
            Value::Char('W')
        ])
    );
    assert_eq!(
        <(bool, i64, char)>::from_value(v).unwrap(),
        (true, -1_000_000i64, 'W')
    );
}

#[test]
fn arity_4_and_5_and_6_round_trip() {
    // Cover the remaining arities with a compact per-shape check.
    let t4: (u8, u16, u32, u64) = (1, 2, 3, 4);
    assert_eq!(
        <(u8, u16, u32, u64)>::from_value(t4.to_value()).unwrap(),
        t4
    );

    let t5: (bool, u32, String, f32, i8) = (true, 100, "x".into(), 2.5, -3);
    assert_eq!(
        <(bool, u32, String, f32, i8)>::from_value(t5.to_value()).unwrap(),
        t5
    );

    let t6: (u32, u32, u32, u32, u32, u32) = (1, 2, 3, 4, 5, 6);
    assert_eq!(
        <(u32, u32, u32, u32, u32, u32)>::from_value(t6.to_value()).unwrap(),
        t6
    );
}

#[test]
fn tuple_of_value_passes_raw_values_through() {
    // Value itself impls WitBridge (identity bridge, Phase 6.7.d.2)
    // — proves the tuple blanket's `T: WitBridge` bound composes
    // over the identity impl.
    let t: (Value, Value) = (Value::U32(1), Value::String("x".into()));
    let v = t.to_value();
    assert_eq!(
        v,
        Value::Tuple(vec![Value::U32(1), Value::String("x".into())])
    );
    let lifted = <(Value, Value)>::from_value(v).unwrap();
    assert_eq!(lifted, (Value::U32(1), Value::String("x".into())));
}

// ─── Error paths ─────────────────────────────────────────────

#[test]
fn wrong_outer_variant_errors_naming_arity() {
    // A non-Tuple Value passed to <(u32, u32)>::from_value.
    let e = <(u32, u32)>::from_value(Value::U32(1)).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("Value::Tuple"), "err missing expected: {msg}");
    assert!(msg.contains("2-tuple"), "err missing arity: {msg}");
}

#[test]
fn arity_mismatch_errors_naming_declared_and_actual() {
    // Value::Tuple with 3 elements, but Rust type is (u32, u32).
    let v = Value::Tuple(vec![Value::U32(1), Value::U32(2), Value::U32(3)]);
    let e = <(u32, u32)>::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("expected 2 elements"), "err: {msg}");
    assert!(msg.contains("got 3"), "err: {msg}");
}

#[test]
fn per_position_type_mismatch_names_the_element_index() {
    // Element 1 is String, but Rust type expects u32 at position 1.
    let v = Value::Tuple(vec![Value::U32(1), Value::String("bad".into())]);
    let e = <(u32, u32)>::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("element 1"), "err missing position: {msg}");
    assert!(
        msg.contains("U32"),
        "err missing expected inner type: {msg}"
    );
}

// ─── Nested composition ──────────────────────────────────────

#[derive(Debug, PartialEq, WitEnum)]
enum Priority {
    Low,
    High,
}

#[derive(Debug, PartialEq, WitRecord)]
struct Job {
    name: String,
    // Tuple-typed field — the WitRecord derive's per-field
    // `<FIELD_TY as WitBridge>::from_value / to_value`
    // delegation now covers this via the new blanket.
    slot: (u32, u32),
    // Tuple with a nested WitEnum element — proves the
    // recursion works across marker traits.
    priority_pair: (Priority, Priority),
}

#[test]
fn wit_record_with_tuple_fields_round_trips() {
    let j = Job {
        name: "backfill".into(),
        slot: (17, 42),
        priority_pair: (Priority::High, Priority::Low),
    };
    let v = j.to_value();
    let Value::Record(pairs) = &v else {
        panic!("expected Record")
    };

    let find = |name: &str| {
        pairs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v)
            .unwrap()
    };
    assert_eq!(
        find("slot"),
        &Value::Tuple(vec![Value::U32(17), Value::U32(42)])
    );
    assert_eq!(
        find("priority-pair"),
        &Value::Tuple(vec![Value::Enum("high".into()), Value::Enum("low".into()),])
    );

    let lifted = Job::from_value(v).unwrap();
    assert_eq!(lifted, j);
}

#[test]
fn wit_record_tuple_field_arity_mismatch_surfaces_via_derive() {
    // Send a 3-element tuple for a 2-element `slot` field.
    // The WitRecord derive's per-field lift bubbles up the
    // tuple blanket's arity-mismatch error unchanged.
    let v = Value::Record(vec![
        ("name".into(), Value::String("j".into())),
        (
            "slot".into(),
            Value::Tuple(vec![Value::U32(1), Value::U32(2), Value::U32(3)]),
        ),
        (
            "priority-pair".into(),
            Value::Tuple(vec![Value::Enum("high".into()), Value::Enum("low".into())]),
        ),
    ]);
    let e = Job::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(
        msg.contains("2 elements") || msg.contains("2-tuple"),
        "err: {msg}"
    );
    assert!(msg.contains("got 3"), "err: {msg}");
}
