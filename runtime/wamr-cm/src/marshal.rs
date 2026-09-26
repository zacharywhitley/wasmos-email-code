//! Bidirectional marshal between `wasmos_runtime_api::Value` and
//! `wasmcm_runtime_api::ComponentValue` (recon
//! `phase-6-11-wamr-adapter-cm-recon.md` §"Value::Resource
//! marshaling answer").
//!
//! Scope for Slice 3 (2026-09-26):
//! * Primitives — `Bool`, integers, floats, `Char`, `String`,
//!   `Unit`.
//! * `Value::Bytes` ↔ `ComponentValue::List(u8...)` (canonicalises
//!   like the wasmtime adapter does — recon §"Value::Resource
//!   marshaling answer" only mentions Own/Borrow deferral;
//!   list<u8> follows the wasmos-runtime-api's existing
//!   canonicalisation policy).
//! * `Value::List` ↔ `ComponentValue::List` — homogeneous elements
//!   marshalled recursively.
//! * `Value::Option` ↔ `ComponentValue::Option`.
//! * `Value::Result` ↔ `ComponentValue::Result`.
//! * `Value::Record` / `Value::Tuple` — the two aggregate shapes
//!   the recon's Slice 3 fixture likely exercises.
//!
//! Deferred:
//! * `Value::Resource { store_id, handle_id }` ↔
//!   `ComponentValue::{Own, Borrow}`. Recon says "resource
//!   handles minted by the runtime" invariant matches wasmcm's
//!   provider.rs:253 reject-Own-at-lower-boundary; forward
//!   marshal returns `RuntimeError::Unsupported`-style until a
//!   handle-passing workload lands. Filed in the friction
//!   ledger.
//! * `Value::Variant`, `Value::Enum`, `Value::Flags`,
//!   `Value::Map`, `Value::FixedLengthList`,
//!   `Value::ErrorContext`, `Value::Stream`, `Value::Future`,
//!   `Value::Future`, `Value::Own`, `Value::Borrow` — deferred
//!   until a workload needs them (per the "one occurrence is not
//!   evidence" rule in the friction ledger).

use bytes::Bytes;
use wasmcm_runtime_api::ComponentValue;
use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value};

/// Lower a wasmos `Value` to a wasmcm `ComponentValue` for the
/// arg or return path.
///
/// # Errors
///
/// Returns [`RuntimeError`] for value shapes not covered by
/// Slice 3 (variants / enums / flags / resources / streams /
/// futures / etc.). Callers should surface the specific missing
/// shape so a friction-ledger entry can be filed.
pub fn value_to_component(value: &Value) -> RuntimeResult<ComponentValue> {
    Ok(match value {
        Value::Unit => ComponentValue::Tuple(Vec::new()),
        Value::Bool(b) => ComponentValue::Bool(*b),
        Value::S8(v) => ComponentValue::S8(*v),
        Value::S16(v) => ComponentValue::S16(*v),
        Value::S32(v) => ComponentValue::S32(*v),
        Value::S64(v) => ComponentValue::S64(*v),
        Value::U8(v) => ComponentValue::U8(*v),
        Value::U16(v) => ComponentValue::U16(*v),
        Value::U32(v) => ComponentValue::U32(*v),
        Value::U64(v) => ComponentValue::U64(*v),
        Value::F32(v) => ComponentValue::F32(*v),
        Value::F64(v) => ComponentValue::F64(*v),
        Value::Char(v) => ComponentValue::Char(*v),
        Value::String(s) => ComponentValue::String(s.clone()),
        Value::Bytes(b) => {
            ComponentValue::List(b.iter().map(|&byte| ComponentValue::U8(byte)).collect())
        }
        Value::List(elements) => ComponentValue::List(
            elements
                .iter()
                .map(value_to_component)
                .collect::<RuntimeResult<Vec<_>>>()?,
        ),
        Value::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), value_to_component(val)?));
            }
            ComponentValue::Record(out)
        }
        Value::Tuple(elements) => ComponentValue::Tuple(
            elements
                .iter()
                .map(value_to_component)
                .collect::<RuntimeResult<Vec<_>>>()?,
        ),
        Value::Option(inner) => ComponentValue::Option(match inner {
            Some(v) => Some(Box::new(value_to_component(v)?)),
            None => None,
        }),
        Value::Result(Ok(payload)) => ComponentValue::Result(Ok(match payload {
            Some(v) => Some(Box::new(value_to_component(v)?)),
            None => None,
        })),
        Value::Result(Err(payload)) => ComponentValue::Result(Err(match payload {
            Some(v) => Some(Box::new(value_to_component(v)?)),
            None => None,
        })),
        Value::Resource { .. } => {
            // Recon §"Value::Resource marshaling answer": Slice 3
            // defers Own/Borrow at the lower boundary. Filed in
            // the friction ledger under category 'resource
            // lifetime / ownership'.
            return Err(RuntimeError::msg(
                "wamr-cm marshal: Value::Resource lowering is deferred (Slice 3 \
                 boundary) — resource handles minted by the runtime match \
                 wasmcm's provider.rs:253 reject-Own-at-lower stance. File a \
                 friction-ledger entry (docs/design/database-api/friction-ledger.md) \
                 if a workload needs handle-passing through wamr-cm.",
            ));
        }
        other => {
            return Err(RuntimeError::msg(format!(
                "wamr-cm marshal: value_to_component does not yet handle {} — \
                 file a friction-ledger entry (docs/design/database-api/friction-ledger.md) \
                 under category 'Other' if a workload needs it",
                other.kind()
            )));
        }
    })
}

/// Lift a wasmcm `ComponentValue` back into a wasmos `Value` for
/// the return-value path.
///
/// # Errors
///
/// Returns [`RuntimeError`] for value shapes Slice 3 doesn't
/// cover. The canonicalisation policy for `list<u8>` mirrors
/// wasmos-runtime-api's convention: a `ComponentValue::List`
/// whose elements are all `ComponentValue::U8` folds into
/// `Value::Bytes` in preference to `Value::List(vec![Value::U8,
/// ...])`.
pub fn component_to_value(cv: &ComponentValue) -> RuntimeResult<Value> {
    Ok(match cv {
        ComponentValue::Bool(b) => Value::Bool(*b),
        ComponentValue::S8(v) => Value::S8(*v),
        ComponentValue::S16(v) => Value::S16(*v),
        ComponentValue::S32(v) => Value::S32(*v),
        ComponentValue::S64(v) => Value::S64(*v),
        ComponentValue::U8(v) => Value::U8(*v),
        ComponentValue::U16(v) => Value::U16(*v),
        ComponentValue::U32(v) => Value::U32(*v),
        ComponentValue::U64(v) => Value::U64(*v),
        ComponentValue::F32(v) => Value::F32(*v),
        ComponentValue::F64(v) => Value::F64(*v),
        ComponentValue::Char(v) => Value::Char(*v),
        ComponentValue::String(s) => Value::String(s.clone()),
        ComponentValue::List(elements) => {
            // Canonicalise byte-list to Value::Bytes per the
            // wasmos-runtime-api convention (runtime/api/src/value.rs
            // §"Marshal convention" — list<u8> always lifts to
            // Value::Bytes).
            if !elements.is_empty()
                && elements
                    .iter()
                    .all(|e| matches!(e, ComponentValue::U8(_)))
            {
                let mut bytes = Vec::with_capacity(elements.len());
                for e in elements {
                    if let ComponentValue::U8(b) = e {
                        bytes.push(*b);
                    }
                }
                Value::Bytes(Bytes::from(bytes))
            } else {
                Value::List(
                    elements
                        .iter()
                        .map(component_to_value)
                        .collect::<RuntimeResult<Vec<_>>>()?,
                )
            }
        }
        ComponentValue::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), component_to_value(val)?));
            }
            Value::Record(out)
        }
        ComponentValue::Tuple(elements) => {
            if elements.is_empty() {
                // `tuple<>` canonicalises to Value::Unit per the wasmos
                // convention (Value::Unit doc-comment references "WIT's
                // empty tuple").
                Value::Unit
            } else {
                Value::Tuple(
                    elements
                        .iter()
                        .map(component_to_value)
                        .collect::<RuntimeResult<Vec<_>>>()?,
                )
            }
        }
        ComponentValue::Option(inner) => Value::Option(match inner {
            Some(v) => Some(Box::new(component_to_value(v)?)),
            None => None,
        }),
        ComponentValue::Result(Ok(payload)) => Value::Result(Ok(match payload {
            Some(v) => Some(Box::new(component_to_value(v)?)),
            None => None,
        })),
        ComponentValue::Result(Err(payload)) => Value::Result(Err(match payload {
            Some(v) => Some(Box::new(component_to_value(v)?)),
            None => None,
        })),
        other => {
            return Err(RuntimeError::msg(format!(
                "wamr-cm marshal: component_to_value does not yet handle {} — \
                 file a friction-ledger entry (docs/design/database-api/friction-ledger.md) \
                 under category 'Other' if a workload needs it",
                other.kind_str()
            )));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitives_roundtrip() {
        // Pick a mix that exercises every integer width, float, char,
        // string, bool, unit.
        let cases: Vec<Value> = vec![
            Value::Unit,
            Value::Bool(true),
            Value::Bool(false),
            Value::S8(-1),
            Value::S16(-2),
            Value::S32(-3),
            Value::S64(-4),
            Value::U8(5),
            Value::U16(6),
            Value::U32(7),
            Value::U64(8),
            Value::F32(1.5),
            Value::F64(2.5),
            Value::Char('猫'),
            Value::String("hello, wamr-cm".to_string()),
        ];
        for input in &cases {
            let cv = value_to_component(input).expect("lower");
            let back = component_to_value(&cv).expect("lift");
            // Note: Value::Unit lowers to `Tuple([])` and lifts back
            // to Value::Unit via the empty-tuple canonicalisation
            // rule.
            assert_eq!(*input, back, "roundtrip differed for {input:?}");
        }
    }

    #[test]
    fn bytes_canonicalise_to_bytes_not_list() {
        // Value::Bytes → ComponentValue::List(U8...) → Value::Bytes.
        // Round-trip lift always canonicalises to Bytes; the recon
        // notes wasmos-runtime-api's own convention pins this shape.
        let original = Value::Bytes(Bytes::from_static(&[1, 2, 3, 255]));
        let cv = value_to_component(&original).expect("lower");
        match &cv {
            ComponentValue::List(elems) => {
                assert_eq!(elems.len(), 4);
                for (idx, e) in elems.iter().enumerate() {
                    match e {
                        ComponentValue::U8(_) => {}
                        _ => panic!("elem {idx} not U8: {e:?}"),
                    }
                }
            }
            _ => panic!("bytes lowered to non-list: {cv:?}"),
        }
        let back = component_to_value(&cv).expect("lift");
        assert_eq!(back, original, "bytes did not round-trip to Bytes shape");
    }

    #[test]
    fn nested_lists_and_records_roundtrip() {
        let inner_record = Value::Record(vec![
            ("id".to_string(), Value::U32(42)),
            ("name".to_string(), Value::String("wamr".to_string())),
        ]);
        let outer = Value::List(vec![inner_record.clone(), inner_record.clone()]);
        let cv = value_to_component(&outer).expect("lower");
        let back = component_to_value(&cv).expect("lift");
        assert_eq!(back, outer);
    }

    #[test]
    fn option_result_roundtrip() {
        let some = Value::Option(Some(Box::new(Value::U32(1))));
        let none: Value = Value::Option(None);
        let ok_payload = Value::Result(Ok(Some(Box::new(Value::String("ok".to_string())))));
        let err_none: Value = Value::Result(Err(None));
        for v in [some, none, ok_payload, err_none] {
            let cv = value_to_component(&v).expect("lower");
            let back = component_to_value(&cv).expect("lift");
            assert_eq!(back, v);
        }
    }

    #[test]
    fn resource_lowering_returns_friction_ledger_error() {
        // Per recon §"Value::Resource marshaling answer": Own/Borrow
        // deferral is the sanctioned Slice-3 stance. Test it lands
        // as an error rather than a silent pass.
        let value = Value::Resource {
            store_id: 1,
            handle_id: 2,
        };
        let err = value_to_component(&value).expect_err("Own/Borrow deferred");
        let msg = err.to_string();
        assert!(
            msg.contains("resource") && msg.contains("friction-ledger"),
            "err message does not point at friction ledger: {msg}"
        );
    }
}
