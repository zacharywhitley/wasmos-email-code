//! Integration tests for the `()` + `Result<T, E>` blanket
//! `WitBridge` impls.
//!
//! Three layers:
//!
//!   1. Direct round-trip against `Value::Unit` / `Value::Result`
//!      for each combination of payloads.
//!   2. The `None`-payload lift path exercised — a Rust
//!      `Result<(), E>` receiving a wire `Ok(None)` value MUST
//!      lift cleanly via `<() as WitBridge>::from_value(Value::Unit)`.
//!   3. Both types composing as WitRecord fields — proves the
//!      derive's per-field WitBridge delegation reaches them.

use wasmos_runtime_api::{Value, WitBridge, WitEnum, WitRecord};

// ─── () round-trip ───────────────────────────────────────────

#[test]
fn unit_to_value_is_value_unit() {
    assert_eq!(().to_value(), Value::Unit);
}

#[test]
fn unit_from_value_unit_ok() {
    assert_eq!(<()>::from_value(Value::Unit).unwrap(), ());
}

#[test]
fn unit_from_value_wrong_variant_errors() {
    let e = <()>::from_value(Value::U32(1)).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("Value::Unit"), "err missing expected: {msg}");
    assert!(msg.contains("()") || msg.contains("Unit"), "err missing type: {msg}");
}

// ─── Result<T, E> round-trip — both payloaded ───────────────

#[test]
fn result_primitives_ok_round_trips() {
    let r: Result<u32, String> = Ok(42);
    let v = r.to_value();
    assert_eq!(v, Value::Result(Ok(Some(Box::new(Value::U32(42))))));
    assert_eq!(
        <Result<u32, String>>::from_value(v).unwrap(),
        Ok::<u32, String>(42)
    );
}

#[test]
fn result_primitives_err_round_trips() {
    let r: Result<u32, String> = Err("boom".into());
    let v = r.to_value();
    assert_eq!(v, Value::Result(Err(Some(Box::new(Value::String("boom".into()))))));
    assert_eq!(
        <Result<u32, String>>::from_value(v).unwrap(),
        Err::<u32, String>("boom".to_string())
    );
}

#[test]
fn result_of_wit_enum_composes() {
    #[derive(Debug, PartialEq, WitEnum)]
    enum Kind {
        Alpha,
        Beta,
    }
    let r: Result<Kind, u32> = Ok(Kind::Beta);
    let v = r.to_value();
    assert_eq!(v, Value::Result(Ok(Some(Box::new(Value::Enum("beta".into()))))));
    assert_eq!(<Result<Kind, u32>>::from_value(v).unwrap(), Ok(Kind::Beta));
}

// ─── Result<(), E> — the WIT `result<_, E>` compatibility path ─

#[test]
fn result_unit_ok_to_value_uses_some_value_unit() {
    // Lower: Rust `Ok(())` always emits `Ok(Some(Box::new(Value::Unit)))`
    // — never `Ok(None)`. Adapters may normalise this at the
    // wire layer if their WIT shape uses the no-payload variant.
    let r: Result<(), String> = Ok(());
    let v = r.to_value();
    assert_eq!(v, Value::Result(Ok(Some(Box::new(Value::Unit)))));
    assert_eq!(<Result<(), String>>::from_value(v).unwrap(), Ok(()));
}

#[test]
fn result_unit_ok_from_none_lifts_via_value_unit_indirection() {
    // Lift: wire `Ok(None)` (the WIT `result<_, E>` shape) must
    // lift cleanly to Rust `Ok(())`. The design has this work
    // via `<() as WitBridge>::from_value(Value::Unit)` — a
    // `None` payload gets substituted for Value::Unit before
    // delegating to the inner type's WitBridge.
    let v = Value::Result(Ok(None));
    assert_eq!(<Result<(), String>>::from_value(v).unwrap(), Ok(()));
}

#[test]
fn result_unit_ok_from_none_fails_when_ok_type_is_not_unit() {
    // wire `Ok(None)` with Rust `Result<u32, String>` — u32's
    // WitBridge doesn't accept Value::Unit, so from_value on
    // Value::Unit errors with u32's own diagnostic. The
    // Result blanket wraps that error naming the "Ok payload"
    // context.
    let v = Value::Result(Ok(None));
    let e = <Result<u32, String>>::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("Ok payload"), "err missing context: {msg}");
    assert!(msg.contains("U32"), "err missing inner type: {msg}");
}

#[test]
fn result_err_from_none_lifts_when_err_type_is_unit() {
    // Symmetric to the ok-payload path — wire `Err(None)` with
    // Rust `Result<u32, ()>` lifts to Rust `Err(())`.
    let v = Value::Result(Err(None));
    assert_eq!(<Result<u32, ()>>::from_value(v).unwrap(), Err(()));
}

#[test]
fn result_wrong_outer_variant_errors() {
    let e = <Result<u32, String>>::from_value(Value::U32(1)).unwrap_err();
    assert!(
        e.to_string().contains("Value::Result"),
        "err: {e}"
    );
}

// ─── Nested composition in a WitRecord field ────────────────

#[derive(Debug, PartialEq, WitEnum)]
enum Priority {
    Low,
    High,
}

#[derive(Debug, PartialEq, WitRecord)]
struct JobStatus {
    name: String,
    // Result-typed field.
    outcome: Result<Priority, String>,
    // Unit-typed field.
    ack: (),
}

#[test]
fn wit_record_with_result_field_round_trips() {
    let s = JobStatus {
        name: "backfill".into(),
        outcome: Ok(Priority::High),
        ack: (),
    };
    let v = s.to_value();
    let Value::Record(pairs) = &v else { panic!("expected Record") };
    let find = |name: &str| pairs.iter().find(|(n, _)| n == name).map(|(_, v)| v).unwrap();
    assert_eq!(
        find("outcome"),
        &Value::Result(Ok(Some(Box::new(Value::Enum("high".into())))))
    );
    assert_eq!(find("ack"), &Value::Unit);
    let lifted = JobStatus::from_value(v).unwrap();
    assert_eq!(lifted, s);
}

#[test]
fn wit_record_with_result_field_err_arm_round_trips() {
    let s = JobStatus {
        name: "backfill".into(),
        outcome: Err("throttled".into()),
        ack: (),
    };
    let lifted = JobStatus::from_value(s.to_value()).unwrap();
    assert_eq!(lifted, s);
}
