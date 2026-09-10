//! ADR-0029 §Phase 6.7.d.3 — integration tests for the `WitVariant`
//! derive + its auto-integration into `#[host_iface]` (custom
//! Rust enums with payloaded cases fall through to the classifier's
//! Custom fallback via `WitBridge`).
//!
//! Covers:
//!   1. Derive-only round-trips for each supported case shape
//!      (unit, single-field tuple, named-field struct) with
//!      auto-kebab-cased case names + `#[wit_case("...")]` override.
//!   2. Nested `WitEnum` / `WitRecord` inside a variant case —
//!      proves the unified `WitBridge` recursion.
//!   3. Error taxonomy: wrong outer `Value` variant, unknown case,
//!      missing payload for a payloaded case, unexpected payload
//!      on a unit case, missing field in a named-field case.
//!   4. `#[host_iface]` accepts a WitVariant type as arg + return.

use wasmos_runtime_api::{
    HostCall, HostCallContext, HostCallCtxImpl, RuntimeResult, Value, WitBridge, WitEnum,
    WitRecord, WitVariant, host_iface,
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

#[derive(Debug, PartialEq, WitEnum)]
enum Loglevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, PartialEq, WitRecord)]
struct Fields {
    key: String,
    value: String,
}

/// All three case shapes on one enum — plus an explicit override.
#[derive(Debug, PartialEq, WitVariant)]
enum ExtensionRequest {
    // Unit case.
    Shutdown,
    // Single-field tuple case (nested WitEnum payload).
    Log(Loglevel),
    // Single-field tuple case with primitive payload.
    Bump(u32),
    // Named-field ("struct") case with nested WitEnum + primitive.
    LogFields {
        level: Loglevel,
        message: String,
    },
    // Named-field case with a WitRecord payload field.
    Annotate {
        target: String,
        fields: Fields,
    },
    // Explicit case-name override.
    #[wit_case("open-connection")]
    OpenConn(String),
}

// ─── Derive-only round-trip tests ─────────────────────────────

#[test]
fn variant_unit_case_round_trips() {
    let e = ExtensionRequest::Shutdown;
    let v = e.to_value();
    assert_eq!(
        v,
        Value::Variant {
            discriminant: "shutdown".into(),
            payload: None,
        }
    );
    assert_eq!(
        ExtensionRequest::from_value(v).unwrap(),
        ExtensionRequest::Shutdown
    );
}

#[test]
fn variant_single_tuple_wit_enum_payload_round_trips() {
    let e = ExtensionRequest::Log(Loglevel::Warn);
    let v = e.to_value();
    assert_eq!(
        v,
        Value::Variant {
            discriminant: "log".into(),
            payload: Some(Box::new(Value::Enum("warn".into()))),
        }
    );
    assert_eq!(
        ExtensionRequest::from_value(v).unwrap(),
        ExtensionRequest::Log(Loglevel::Warn)
    );
}

#[test]
fn variant_single_tuple_primitive_payload_round_trips() {
    let e = ExtensionRequest::Bump(7);
    let v = e.to_value();
    assert_eq!(
        v,
        Value::Variant {
            discriminant: "bump".into(),
            payload: Some(Box::new(Value::U32(7))),
        }
    );
    assert_eq!(
        ExtensionRequest::from_value(v).unwrap(),
        ExtensionRequest::Bump(7)
    );
}

#[test]
fn variant_named_field_case_round_trips() {
    let e = ExtensionRequest::LogFields {
        level: Loglevel::Error,
        message: "boom".into(),
    };
    let v = e.to_value();
    assert_eq!(
        v,
        Value::Variant {
            discriminant: "log-fields".into(),
            payload: Some(Box::new(Value::Record(vec![
                ("level".into(), Value::Enum("error".into())),
                ("message".into(), Value::String("boom".into())),
            ]))),
        }
    );
    assert_eq!(
        ExtensionRequest::from_value(v).unwrap(),
        ExtensionRequest::LogFields {
            level: Loglevel::Error,
            message: "boom".into(),
        }
    );
}

#[test]
fn variant_named_field_case_with_nested_wit_record_field() {
    let e = ExtensionRequest::Annotate {
        target: "connection".into(),
        fields: Fields {
            key: "k".into(),
            value: "v".into(),
        },
    };
    let v = e.to_value();
    let Value::Variant {
        discriminant,
        payload,
    } = &v
    else {
        panic!("expected Value::Variant, got {v:?}");
    };
    assert_eq!(discriminant, "annotate");
    let Some(boxed) = payload else {
        panic!("payload missing")
    };
    let Value::Record(pairs) = boxed.as_ref() else {
        panic!("payload not a Record");
    };
    // `fields` field is itself a Value::Record — recursed WitBridge.
    let fields_v = &pairs.iter().find(|(n, _)| n == "fields").unwrap().1;
    assert!(
        matches!(fields_v, Value::Record(_)),
        "fields not a nested Record: {fields_v:?}"
    );
    // Round-trip.
    let lifted = ExtensionRequest::from_value(v).unwrap();
    assert_eq!(lifted, e);
}

#[test]
fn variant_explicit_case_name_override_wins() {
    let e = ExtensionRequest::OpenConn("db://x".into());
    let v = e.to_value();
    assert_eq!(
        v,
        Value::Variant {
            discriminant: "open-connection".into(),
            payload: Some(Box::new(Value::String("db://x".into()))),
        }
    );
    assert_eq!(
        ExtensionRequest::from_value(v).unwrap(),
        ExtensionRequest::OpenConn("db://x".into())
    );
    // The default kebab-cased form (`"open-conn"`) is NOT accepted —
    // the override replaces, not augments.
    let alt = Value::Variant {
        discriminant: "open-conn".into(),
        payload: Some(Box::new(Value::String("x".into()))),
    };
    assert!(ExtensionRequest::from_value(alt).is_err());
}

// ─── Error taxonomy ───────────────────────────────────────────

#[test]
fn variant_wrong_outer_value_errors_naming_type() {
    let e = ExtensionRequest::from_value(Value::U32(1)).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("ExtensionRequest"), "err missing type: {msg}");
    assert!(
        msg.contains("Value::Variant"),
        "err missing expected variant: {msg}"
    );
}

#[test]
fn variant_unknown_case_names_expected_set() {
    let v = Value::Variant {
        discriminant: "unknown-case".into(),
        payload: None,
    };
    let e = ExtensionRequest::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(
        msg.contains("unknown-case"),
        "err missing offending case: {msg}"
    );
    // Expected set should list several of the known cases.
    assert!(msg.contains("shutdown"), "err missing expected set: {msg}");
    assert!(
        msg.contains("log-fields"),
        "err missing expected set: {msg}"
    );
}

#[test]
fn variant_payloaded_case_missing_payload_errors() {
    let v = Value::Variant {
        discriminant: "log".into(),
        payload: None,
    };
    let e = ExtensionRequest::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("log"), "err missing case name: {msg}");
    assert!(
        msg.contains("payload"),
        "err missing payload context: {msg}"
    );
}

#[test]
fn variant_unit_case_with_unexpected_payload_errors() {
    let v = Value::Variant {
        discriminant: "shutdown".into(),
        payload: Some(Box::new(Value::U32(1))),
    };
    let e = ExtensionRequest::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("shutdown"), "err missing case: {msg}");
    assert!(
        msg.contains("unit case"),
        "err missing unit-case context: {msg}"
    );
}

#[test]
fn variant_struct_case_missing_field_errors() {
    let v = Value::Variant {
        discriminant: "log-fields".into(),
        payload: Some(Box::new(Value::Record(vec![
            // level is missing
            ("message".into(), Value::String("m".into())),
        ]))),
    };
    let e = ExtensionRequest::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("ExtensionRequest"), "err missing type: {msg}");
    assert!(msg.contains("level"), "err missing field name: {msg}");
}

#[test]
fn variant_struct_case_wrong_payload_type_errors() {
    // log-fields expects a Value::Record payload; sending U32
    // triggers the "payload was not a Record" branch.
    let v = Value::Variant {
        discriminant: "log-fields".into(),
        payload: Some(Box::new(Value::U32(1))),
    };
    let e = ExtensionRequest::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("Value::Record"), "err: {msg}");
    assert!(msg.contains("log-fields"), "err: {msg}");
}

// ─── #[host_iface] + WitVariant integration ───────────────────

struct RequestHost;

#[host_iface]
impl RequestHost {
    // WitVariant arg + return — reaches the classifier's Custom
    // fallback via the WitBridge trait (same code path as
    // WitEnum + WitRecord).
    async fn handle(
        &self,
        _ctx: &mut HostCallContext<'_>,
        r: ExtensionRequest,
    ) -> RuntimeResult<ExtensionRequest> {
        Ok(r) // echo
    }
}

#[tokio::test]
async fn host_iface_wit_variant_unit_case_round_trips() {
    let b = RequestHost;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "handle",
            vec![Value::Variant {
                discriminant: "shutdown".into(),
                payload: None,
            }],
        )
        .await
        .expect("call");
    assert_eq!(
        out,
        vec![Value::Variant {
            discriminant: "shutdown".into(),
            payload: None,
        }]
    );
}

#[tokio::test]
async fn host_iface_wit_variant_named_field_case_round_trips() {
    let b = RequestHost;
    let mut ctx = stub_ctx();
    let inp = Value::Variant {
        discriminant: "log-fields".into(),
        payload: Some(Box::new(Value::Record(vec![
            ("level".into(), Value::Enum("warn".into())),
            ("message".into(), Value::String("boom".into())),
        ]))),
    };
    let out = b
        .call(&mut ctx, "handle", vec![inp.clone()])
        .await
        .expect("call");
    assert_eq!(out, vec![inp]);
}

#[tokio::test]
async fn host_iface_wit_variant_error_propagates() {
    let b = RequestHost;
    let mut ctx = stub_ctx();
    // Wrong outer Value variant surfaces WitVariant's own error
    // via `?` — the classifier doesn't wrap it further.
    let e = b
        .call(&mut ctx, "handle", vec![Value::U32(1)])
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("ExtensionRequest"), "err: {msg}");
    assert!(msg.contains("Value::Variant"), "err: {msg}");
}
