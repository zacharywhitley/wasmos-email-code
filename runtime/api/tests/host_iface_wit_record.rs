//! ADR-0029 §Phase 6.7.d.2 — integration tests for the `WitRecord`
//! derive + its auto-integration into `#[host_iface]` (custom struct
//! types fall through to `<T as WitBridge>::from_value` /
//! `to_value` via the classifier's Custom fallback).
//!
//! Covers:
//!   1. `#[derive(WitRecord)]` on a bare struct with primitive
//!      fields — snake_case field name auto-kebabs, override via
//!      `#[wit_field("...")]`, missing/wrong-shape errors are clean.
//!   2. Nested `WitEnum` field inside a `WitRecord` — proves the
//!      unified `WitBridge` trait bridges both shapes uniformly.
//!   3. Nested `WitRecord` inside a `WitRecord` — proves recursion.
//!   4. `#[host_iface]` accepts a WitRecord-derived type as an arg
//!      and a return — same classifier fallback as WitEnum.

use wasmos_runtime_api::{
    HostCall, HostCallContext, HostCallCtxImpl, RuntimeResult, Value, WitBridge, WitEnum,
    WitRecord, host_iface,
};

struct StubCtx;
impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        _rep: u32,
    ) -> RuntimeResult<Value> {
        panic!("test handler shouldn't need new_host_resource")
    }
    fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
        panic!("test handler shouldn't need resource_rep")
    }
}

fn stub_ctx() -> HostCallContext<'static> {
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
    HostCallContext::new(boxed)
}

// ─── Derive test types ────────────────────────────────────────

/// Simplest ducklink-shape record: two primitive fields.
#[derive(Debug, PartialEq, WitRecord)]
struct Logfield {
    key: String,
    value: String,
}

/// Multi-word field exercising snake_to_kebab.
#[derive(Debug, PartialEq, WitRecord)]
struct PendingSetting {
    name: String,
    description: String,
    default_value: String, // → "default-value"
    #[wit_field("scope-override")]
    scope: String, // ← explicit override
}

/// Nested WitEnum inside a WitRecord — the load-bearing shape
/// that motivates the WitBridge unification.
#[derive(Debug, PartialEq, WitEnum)]
enum Loglevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, PartialEq, WitRecord)]
struct LogRecord {
    level: Loglevel, // ← nested WitBridge via WitEnum
    message: String,
    priority: u32,
}

/// Nested WitRecord inside a WitRecord — recursion.
#[derive(Debug, PartialEq, WitRecord)]
struct Address {
    street: String,
    city: String,
}

#[derive(Debug, PartialEq, WitRecord)]
struct Person {
    name: String,
    age: u32,
    address: Address, // ← nested WitBridge via WitRecord
}

// ─── Derive-only unit tests ───────────────────────────────────

#[test]
fn derive_to_value_produces_value_record_with_kebab_names() {
    let f = Logfield {
        key: "k".into(),
        value: "v".into(),
    };
    assert_eq!(
        f.to_value(),
        Value::Record(vec![
            ("key".to_string(), Value::String("k".into())),
            ("value".to_string(), Value::String("v".into())),
        ])
    );
}

#[test]
fn derive_from_value_lifts_record_by_name() {
    let v = Value::Record(vec![
        ("key".to_string(), Value::String("k1".into())),
        ("value".to_string(), Value::String("v1".into())),
    ]);
    assert_eq!(
        Logfield::from_value(v).unwrap(),
        Logfield {
            key: "k1".into(),
            value: "v1".into()
        }
    );
}

#[test]
fn derive_snake_case_fields_kebab_on_wire() {
    let s = PendingSetting {
        name: "opt".into(),
        description: "desc".into(),
        default_value: "def".into(),
        scope: "s".into(),
    };
    let v = s.to_value();
    let Value::Record(pairs) = v else {
        panic!("expected Record")
    };
    let names: Vec<&str> = pairs.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        vec!["name", "description", "default-value", "scope-override"]
    );
}

#[test]
fn derive_field_order_agnostic_on_lift() {
    // WIT records are unordered — the record's fields can arrive in
    // any order. `from_value` must find each field by name, not by
    // position.
    let v = Value::Record(vec![
        ("value".to_string(), Value::String("v".into())),
        ("key".to_string(), Value::String("k".into())),
    ]);
    assert_eq!(
        Logfield::from_value(v).unwrap(),
        Logfield {
            key: "k".into(),
            value: "v".into()
        }
    );
}

#[test]
fn derive_missing_field_errors_naming_type_and_field() {
    let v = Value::Record(vec![
        ("key".to_string(), Value::String("k".into())),
        // value is missing
    ]);
    let e = Logfield::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("Logfield"), "err missing type: {msg}");
    assert!(msg.contains("value"), "err missing field name: {msg}");
}

#[test]
fn derive_wrong_value_variant_errors() {
    let e = Logfield::from_value(Value::U32(1)).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("Logfield"), "err: {msg}");
    assert!(msg.contains("Value::Record"), "err: {msg}");
}

#[test]
fn derive_wrong_field_type_errors() {
    // `key` should be String but got U32 — the primitive blanket
    // WitBridge impl for String surfaces the mismatch.
    let v = Value::Record(vec![
        ("key".to_string(), Value::U32(42)),
        ("value".to_string(), Value::String("v".into())),
    ]);
    let e = Logfield::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("String"), "err missing expected type: {msg}");
}

#[test]
fn derive_extra_fields_silently_ignored() {
    // WIT records: extra fields on the wire are the WIT type-
    // system's problem, not the derive's. The derive lifts only
    // the fields it knows about.
    let v = Value::Record(vec![
        ("key".to_string(), Value::String("k".into())),
        ("value".to_string(), Value::String("v".into())),
        ("unknown".to_string(), Value::Bool(true)),
    ]);
    assert_eq!(
        Logfield::from_value(v).unwrap(),
        Logfield {
            key: "k".into(),
            value: "v".into()
        }
    );
}

#[test]
fn nested_wit_enum_inside_wit_record_round_trips() {
    // The load-bearing test for the WitBridge unification —
    // a WitRecord field of a WitEnum type dispatches through
    // WitBridge and works both ways.
    let r = LogRecord {
        level: Loglevel::Warn,
        message: "hi".into(),
        priority: 5,
    };
    let v = r.to_value();
    assert_eq!(
        v,
        Value::Record(vec![
            ("level".to_string(), Value::Enum("warn".into())),
            ("message".to_string(), Value::String("hi".into())),
            ("priority".to_string(), Value::U32(5)),
        ])
    );
    let lifted = LogRecord::from_value(v).unwrap();
    assert_eq!(lifted, r);
}

#[test]
fn nested_wit_record_inside_wit_record_round_trips() {
    let p = Person {
        name: "Alice".into(),
        age: 30,
        address: Address {
            street: "Main St".into(),
            city: "Springfield".into(),
        },
    };
    let v = p.to_value();
    let Value::Record(top) = &v else {
        panic!("expected Record")
    };
    // The address field itself must be a Value::Record.
    let addr_v = &top.iter().find(|(n, _)| n == "address").unwrap().1;
    let Value::Record(_) = addr_v else {
        panic!("address must be Record")
    };
    let lifted = Person::from_value(v).unwrap();
    assert_eq!(lifted, p);
}

// ─── #[host_iface] + WitRecord integration ────────────────────

struct RecordHost;

#[host_iface]
impl RecordHost {
    // Custom struct as an arg + return — reaches the classifier's
    // Custom fallback via the WitBridge trait.
    async fn echo(&self, _ctx: &mut HostCallContext<'_>, f: Logfield) -> RuntimeResult<Logfield> {
        Ok(f)
    }

    // Nested WitEnum-in-WitRecord end-to-end via #[host_iface].
    async fn log(&self, _ctx: &mut HostCallContext<'_>, r: LogRecord) -> RuntimeResult<u32> {
        Ok(r.priority.saturating_mul(10))
    }

    // Mixed: WitRecord arg + primitive arg.
    async fn register(
        &self,
        _ctx: &mut HostCallContext<'_>,
        setting: PendingSetting,
        enabled: bool,
    ) -> RuntimeResult<String> {
        Ok(format!(
            "{}={} enabled={enabled}",
            setting.name, setting.default_value
        ))
    }
}

#[tokio::test]
async fn host_iface_lifts_wit_record_arg_and_wraps_wit_record_return() {
    let b = RecordHost;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "echo",
            vec![Value::Record(vec![
                ("key".to_string(), Value::String("k".into())),
                ("value".to_string(), Value::String("v".into())),
            ])],
        )
        .await
        .expect("call");
    assert_eq!(
        out,
        vec![Value::Record(vec![
            ("key".to_string(), Value::String("k".into())),
            ("value".to_string(), Value::String("v".into())),
        ])]
    );
}

#[tokio::test]
async fn host_iface_wit_record_arg_error_propagates_via_question_mark() {
    let b = RecordHost;
    let mut ctx = stub_ctx();
    // Missing `value` field — WitBridge's own error message
    // surfaces (naming type + field), no macro wrapping.
    let e = b
        .call(
            &mut ctx,
            "echo",
            vec![Value::Record(vec![(
                "key".to_string(),
                Value::String("k".into()),
            )])],
        )
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("Logfield"), "err missing type: {msg}");
    assert!(msg.contains("value"), "err missing field: {msg}");
}

#[tokio::test]
async fn host_iface_nested_wit_enum_in_wit_record_arg_lifts() {
    let b = RecordHost;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "log",
            vec![Value::Record(vec![
                ("level".to_string(), Value::Enum("error".into())),
                ("message".to_string(), Value::String("hi".into())),
                ("priority".to_string(), Value::U32(3)),
            ])],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(30)]);
}

#[tokio::test]
async fn host_iface_wit_record_arg_mixed_with_primitive() {
    let b = RecordHost;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "register",
            vec![
                Value::Record(vec![
                    ("name".to_string(), Value::String("opt-x".into())),
                    ("description".to_string(), Value::String("desc".into())),
                    ("default-value".to_string(), Value::String("42".into())),
                    ("scope-override".to_string(), Value::String("local".into())),
                ]),
                Value::Bool(true),
            ],
        )
        .await
        .expect("call");
    assert_eq!(
        out,
        vec![Value::String("opt-x=42 enabled=true".into())],
        "WitRecord arg + primitive arg + primitive return must all dispatch"
    );
}
