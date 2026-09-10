//! Integration tests for the HashMap + BTreeMap blanket
//! `WitBridge` impls. Both map to `Value::Map(Vec<(Value, Value)>)`.
//!
//! Three layers:
//!   1. Direct round-trip for each type with primitive + custom
//!      key/value combinations.
//!   2. BTreeMap's wire-order property (key-sorted) — the
//!      diff-stable half of the pair.
//!   3. Error paths + WitRecord field composition.

use std::collections::{BTreeMap, HashMap};

use wasmos_runtime_api::{Value, WitBridge, WitEnum, WitRecord};

// ─── HashMap round-trip ──────────────────────────────────────

#[test]
fn hashmap_string_to_u32_single_entry_round_trips() {
    // Single entry avoids HashMap iteration-order concerns.
    let m: HashMap<String, u32> = [("count".to_string(), 42u32)].into_iter().collect();
    let v = m.to_value();
    assert_eq!(
        v,
        Value::Map(vec![(Value::String("count".into()), Value::U32(42)),])
    );
    assert_eq!(HashMap::<String, u32>::from_value(v).unwrap(), m);
}

#[test]
fn hashmap_wit_enum_key_composes() {
    #[derive(Debug, PartialEq, Eq, Hash, WitEnum)]
    enum Kind {
        Alpha,
        Beta,
    }
    let m: HashMap<Kind, u32> = [(Kind::Beta, 7u32)].into_iter().collect();
    let v = m.to_value();
    assert_eq!(
        v,
        Value::Map(vec![(Value::Enum("beta".into()), Value::U32(7)),])
    );
    assert_eq!(HashMap::<Kind, u32>::from_value(v).unwrap(), m);
}

#[test]
fn hashmap_wire_duplicate_keys_last_wins() {
    // Wire delivers two (k, v) pairs with the same key — the
    // WIT type-check probably rejects this upstream, but the
    // blanket handles it via HashMap::insert (last-write-wins).
    let v = Value::Map(vec![
        (Value::String("k".into()), Value::U32(1)),
        (Value::String("k".into()), Value::U32(2)),
    ]);
    let m = HashMap::<String, u32>::from_value(v).unwrap();
    assert_eq!(m.len(), 1);
    assert_eq!(m.get("k").copied(), Some(2));
}

// ─── BTreeMap round-trip + wire-order ────────────────────────

#[test]
fn btreemap_string_to_u32_multi_entry_round_trips_sorted() {
    // BTreeMap iteration is key-sorted → wire order is
    // predictable. Load-bearing for diff-stable tests.
    let m: BTreeMap<String, u32> = [
        ("b".to_string(), 2u32),
        ("a".into(), 1u32),
        ("c".into(), 3u32),
    ]
    .into_iter()
    .collect();
    let v = m.to_value();
    // Sorted alphabetically by key: a, b, c.
    assert_eq!(
        v,
        Value::Map(vec![
            (Value::String("a".into()), Value::U32(1)),
            (Value::String("b".into()), Value::U32(2)),
            (Value::String("c".into()), Value::U32(3)),
        ])
    );
    assert_eq!(BTreeMap::<String, u32>::from_value(v).unwrap(), m);
}

#[test]
fn btreemap_wire_order_ignored_on_lift() {
    // Wire delivers pairs in arbitrary order; BTreeMap sorts
    // internally + emits sorted on lower.
    let v = Value::Map(vec![
        (Value::String("z".into()), Value::U32(26)),
        (Value::String("a".into()), Value::U32(1)),
    ]);
    let m = BTreeMap::<String, u32>::from_value(v).unwrap();
    // Iteration order is now sorted.
    let keys: Vec<&String> = m.keys().collect();
    assert_eq!(keys, vec![&"a".to_string(), &"z".to_string()]);
}

// ─── Error paths ─────────────────────────────────────────────

#[test]
fn map_wrong_outer_variant_errors() {
    let e = HashMap::<String, u32>::from_value(Value::U32(1)).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("Value::Map"), "err missing expected: {msg}");
    assert!(msg.contains("HashMap"), "err missing type context: {msg}");
}

#[test]
fn map_key_type_mismatch_names_the_context() {
    // Value::Map pair with a non-String key, but Rust type
    // expects String — the inner error surfaces with "key:"
    // wrapping.
    let v = Value::Map(vec![(Value::U32(999), Value::U32(1))]);
    let e = HashMap::<String, u32>::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("key:"), "err missing key context: {msg}");
    assert!(msg.contains("String"), "err missing expected inner: {msg}");
}

#[test]
fn map_value_type_mismatch_names_the_context() {
    let v = Value::Map(vec![(
        Value::String("k".into()),
        Value::String("not-a-u32".into()),
    )]);
    let e = HashMap::<String, u32>::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("value:"), "err missing value context: {msg}");
    assert!(msg.contains("U32"), "err missing expected inner: {msg}");
}

// ─── Composition inside WitRecord ────────────────────────────

#[derive(Debug, PartialEq, WitRecord)]
struct Config {
    name: String,
    // A HashMap<String, u32> field — proves the WitRecord
    // derive's per-field WitBridge delegation reaches the
    // blanket. Kept to a single entry to avoid HashMap
    // iteration-order flakiness across test runs.
    options: HashMap<String, u32>,
    // BTreeMap field — diff-stable wire output.
    limits: BTreeMap<String, u64>,
}

#[test]
fn wit_record_with_map_fields_round_trips() {
    let opts: HashMap<String, u32> = [("verbose".to_string(), 1u32)].into_iter().collect();
    let limits: BTreeMap<String, u64> =
        [("max-mem".to_string(), 1024u64), ("max-cpu".into(), 8u64)]
            .into_iter()
            .collect();
    let c = Config {
        name: "svc".into(),
        options: opts,
        limits: limits.clone(),
    };
    let v = c.to_value();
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
    let limits_v = find("limits");
    // BTreeMap → sorted wire pairs by key: max-cpu, max-mem.
    assert_eq!(
        limits_v,
        &Value::Map(vec![
            (Value::String("max-cpu".into()), Value::U64(8)),
            (Value::String("max-mem".into()), Value::U64(1024)),
        ])
    );

    let lifted = Config::from_value(v).unwrap();
    assert_eq!(lifted, c);
}
