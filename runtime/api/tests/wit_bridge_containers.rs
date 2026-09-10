//! ADR-0029 §Phase 6.7.d.2.b — integration tests for the container
//! blanket `WitBridge` impls (Option<T>, Vec<T>, Bytes).
//!
//! Two layers of coverage:
//!   1. Round-trip each blanket impl directly against `Value`.
//!   2. Use each shape as a field type in a `#[derive(WitRecord)]`
//!      struct — proves the field-lift/lower path composes with
//!      the derive's field-by-field `<FIELD_TY as WitBridge>::…`
//!      delegation.
//!
//! Also proves `Bytes`-as-field-type gives `Value::Bytes` on the
//! wire, distinct from `Vec<u8>` which gives `Value::List(Value::U8*)`.
//! Wire-interchangeable in adapters but distinct in Rust
//! consumer code — consumers pick the shape that fits their
//! semantics.

use wasmos_runtime_api::{Bytes, Value, WitBridge, WitEnum, WitRecord};

// ─── Direct WitBridge round-trip tests ────────────────────────

#[test]
fn option_primitive_round_trips() {
    let a: Option<u32> = Some(42);
    let v = a.to_value();
    assert_eq!(v, Value::Option(Some(Box::new(Value::U32(42)))));
    assert_eq!(Option::<u32>::from_value(v).unwrap(), Some(42));

    let n: Option<u32> = None;
    let v = n.to_value();
    assert_eq!(v, Value::Option(None));
    assert_eq!(Option::<u32>::from_value(v).unwrap(), None);
}

#[test]
fn option_of_string_round_trips() {
    let a: Option<String> = Some("hi".into());
    let v = a.to_value();
    assert_eq!(v, Value::Option(Some(Box::new(Value::String("hi".into())))));
    assert_eq!(
        Option::<String>::from_value(v).unwrap(),
        Some("hi".to_string())
    );
}

#[test]
fn vec_primitive_maps_to_value_list() {
    let v = vec![1u32, 2, 3];
    let out = v.to_value();
    assert_eq!(
        out,
        Value::List(vec![Value::U32(1), Value::U32(2), Value::U32(3)])
    );
    assert_eq!(Vec::<u32>::from_value(out).unwrap(), vec![1u32, 2, 3]);
}

#[test]
fn vec_of_string_round_trips() {
    let v = vec!["a".to_string(), "b".to_string()];
    let out = v.to_value();
    assert_eq!(
        out,
        Value::List(vec![Value::String("a".into()), Value::String("b".into()),])
    );
    assert_eq!(
        Vec::<String>::from_value(out).unwrap(),
        vec!["a".to_string(), "b".to_string()]
    );
}

#[test]
fn vec_of_u8_uses_list_of_u8_not_bytes() {
    // Load-bearing distinction: Vec<u8> as a WitBridge type takes
    // the generic Vec<T> blanket, NOT a Bytes special-case. If a
    // consumer wants Value::Bytes semantics, they use the Bytes
    // newtype.
    let v = vec![1u8, 2, 3];
    let out = v.to_value();
    assert_eq!(
        out,
        Value::List(vec![Value::U8(1), Value::U8(2), Value::U8(3)])
    );
    // Round-trip via Value::List.
    assert_eq!(Vec::<u8>::from_value(out).unwrap(), vec![1u8, 2, 3]);
}

#[test]
fn bytes_field_type_uses_value_bytes() {
    let b = Bytes::from(vec![10u8, 20, 30]);
    let out = b.to_value();
    assert_eq!(out, Value::Bytes(Bytes::from(vec![10u8, 20, 30])));
    let lifted = Bytes::from_value(out).unwrap();
    assert_eq!(lifted, Bytes::from(vec![10u8, 20, 30]));
}

#[test]
fn option_wrong_outer_variant_errors() {
    let e = Option::<u32>::from_value(Value::U32(1)).unwrap_err();
    assert!(e.to_string().contains("Value::Option"), "err: {e}");
}

#[test]
fn option_inner_type_mismatch_errors() {
    // Value::Option(Some(String("bad"))) but T is u32.
    let v = Value::Option(Some(Box::new(Value::String("bad".into()))));
    let e = Option::<u32>::from_value(v).unwrap_err();
    // The inner error comes from the primitive u32 WitBridge impl.
    let msg = e.to_string();
    assert!(msg.contains("U32"), "err missing expected inner: {msg}");
}

#[test]
fn vec_wrong_outer_variant_errors() {
    let e = Vec::<u32>::from_value(Value::U32(1)).unwrap_err();
    assert!(e.to_string().contains("Value::List"), "err: {e}");
}

#[test]
fn vec_inner_element_mismatch_errors() {
    let v = Value::List(vec![Value::U32(1), Value::String("bad".into())]);
    let e = Vec::<u32>::from_value(v).unwrap_err();
    assert!(e.to_string().contains("U32"), "err: {e}");
}

#[test]
fn bytes_wrong_outer_variant_errors() {
    let e = Bytes::from_value(Value::U32(1)).unwrap_err();
    assert!(e.to_string().contains("Value::Bytes"), "err: {e}");
}

// ─── Container fields in WitRecord structs ────────────────────

#[derive(Debug, PartialEq, WitEnum)]
enum Priority {
    Low,
    Normal,
    High,
}

#[derive(Debug, PartialEq, WitRecord)]
struct Message {
    subject: String,
    tags: Vec<String>,         // ← Vec<primitive> field
    attachments: Vec<Bytes>,   // ← Vec of blob fields (nested container)
    priorities: Vec<Priority>, // ← Vec of WitEnum
    reply_to: Option<String>,  // ← Option<primitive>
    parent_id: Option<u64>,    // ← Option<primitive> (different variant)
    payload: Bytes,            // ← blob field (Value::Bytes shape)
    checksum: Vec<u8>,         // ← list-of-U8 shape (Value::List)
}

#[test]
fn wit_record_with_container_fields_round_trips() {
    let m = Message {
        subject: "Hi".into(),
        tags: vec!["urgent".into(), "work".into()],
        attachments: vec![Bytes::from(vec![1u8, 2]), Bytes::from(vec![3u8])],
        priorities: vec![Priority::High, Priority::Normal],
        reply_to: Some("boss@x".into()),
        parent_id: None,
        payload: Bytes::from(vec![0xDE, 0xAD]),
        checksum: vec![0xBE, 0xEF],
    };
    let v = m.to_value();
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

    // Cross-check per-field wire shape.
    assert_eq!(find("subject"), &Value::String("Hi".into()));
    assert_eq!(
        find("tags"),
        &Value::List(vec![
            Value::String("urgent".into()),
            Value::String("work".into())
        ])
    );
    assert_eq!(
        find("reply-to"),
        &Value::Option(Some(Box::new(Value::String("boss@x".into())))),
        "snake_case → kebab-case field name"
    );
    assert_eq!(find("parent-id"), &Value::Option(None));
    assert_eq!(
        find("payload"),
        &Value::Bytes(Bytes::from(vec![0xDE, 0xAD])),
        "Bytes field type gives Value::Bytes"
    );
    assert_eq!(
        find("checksum"),
        &Value::List(vec![Value::U8(0xBE), Value::U8(0xEF)]),
        "Vec<u8> field type gives Value::List of Value::U8 (NOT Value::Bytes)"
    );
    // The nested-WitEnum-in-Vec field: Vec<Priority> gives
    // Value::List of Value::Enum.
    assert_eq!(
        find("priorities"),
        &Value::List(vec![
            Value::Enum("high".into()),
            Value::Enum("normal".into())
        ])
    );

    // Round-trip.
    let lifted = Message::from_value(v).unwrap();
    assert_eq!(lifted, m);
}

#[test]
fn wit_record_field_missing_error_still_names_field() {
    // Regression guard: after the container blanket impls, the
    // record-derive's own missing-field error path still fires.
    let v = Value::Record(vec![
        ("subject".to_string(), Value::String("x".into())),
        // ... everything else missing
    ]);
    let e = Message::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("Message"), "err missing type: {msg}");
    assert!(
        msg.contains("tags") || msg.contains("payload"),
        "err naming missing field: {msg}"
    );
}

#[test]
fn wit_record_container_field_inner_mismatch_surfaces_cleanly() {
    // A `tags` field whose Value::List contains a non-String
    // element — the Vec<T> blanket impl surfaces the primitive's
    // "expected String" error.
    let v = Value::Record(vec![
        ("subject".to_string(), Value::String("x".into())),
        ("tags".to_string(), Value::List(vec![Value::U32(1)])),
        // rest are irrelevant — derive checks fields in declaration order
    ]);
    let e = Message::from_value(v).unwrap_err();
    assert!(e.to_string().contains("String"), "err: {e}");
}
