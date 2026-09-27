//! Path B 3.9 Option 1 (2026-09-27) — bidirectional converter
//! between `wasmos_runtime_api::Value` (the runtime-API-level
//! value type consumers see) and
//! `wasmcm_canonical::ComponentValue` (the canonical-ABI
//! machinery's value type).
//!
//! The two enums cover the same set of WIT value shapes but
//! differ in a few carrier details:
//!
//! * `ComponentValue::Enum` carries `{ case, case_index }`;
//!   `Value::Enum` carries just `String`. Lowering needs a WIT
//!   type context to compute `case_index`; without one, we set
//!   it to `0` — the wasmcm-canonical lift path treats the
//!   label as authoritative for wire generation, so an index
//!   mismatch is a diagnostic rather than a correctness bug.
//! * `ComponentValue::Variant` similarly carries `case_index`.
//! * `ComponentValue::Str` vs `Value::String` — trivial rename.
//! * `ComponentValue::Bytes(Arc<[u8]>)` vs
//!   `Value::Bytes(bytes::Bytes)` — both are ref-counted byte
//!   slabs; conversion is a copy for now (Slice 3.9 Option 1a
//!   follow-on could share the backing Arc).
//! * `ComponentValue::Own` / `Borrow` vs `Value::Resource
//!   { store_id, handle_id }` — Resource carries a store id
//!   the canonical layer does not know about; on lower we
//!   pack `handle_id.low32` as the `ResourceHandle` (the
//!   canonical layer treats the handle as opaque). On lift
//!   we set `store_id: 0` since the canonical layer has no
//!   store concept.
//! * `Value::Unit` has no `ComponentValue` counterpart — a WIT
//!   `-> ()` returns an empty tuple in the canonical ABI,
//!   which lowers to zero flat slots. We map `Value::Unit`
//!   → `ComponentValue::Tuple(Vec::new())` in both
//!   directions.
//!
//! Resource, stream, future, and error-context arms are
//! `#[non_exhaustive]` on `ComponentValue`; converters for
//! them land in follow-on slices when a workload asks. The
//! current converter covers the scalar + string/bytes + list
//! + record + tuple + variant + option + result + enum +
//! flags surface, which is what most WIT signatures actually
//! use.

use alloc::sync::Arc;

use wasmcm_canonical::value::ComponentValue;
use wasmos_runtime_api::Value;

extern crate alloc;

/// Lower a `wasmos-runtime-api::Value` to
/// `wasmcm-canonical::ComponentValue`. Errors when the value
/// carries a shape wasmcm-canonical does not yet expose (e.g.
/// stream, future). `case_index` on Enum / Variant arms is
/// set to 0 — the caller should pair with a WIT type context
/// if the specific index matters for wire framing.
pub fn value_to_component(v: &Value) -> Result<ComponentValue, String> {
    Ok(match v {
        Value::Unit => ComponentValue::Tuple(Vec::new()),
        Value::Bool(b) => ComponentValue::Bool(*b),
        Value::S8(x) => ComponentValue::S8(*x),
        Value::S16(x) => ComponentValue::S16(*x),
        Value::S32(x) => ComponentValue::S32(*x),
        Value::S64(x) => ComponentValue::S64(*x),
        Value::U8(x) => ComponentValue::U8(*x),
        Value::U16(x) => ComponentValue::U16(*x),
        Value::U32(x) => ComponentValue::U32(*x),
        Value::U64(x) => ComponentValue::U64(*x),
        Value::F32(x) => ComponentValue::F32(*x),
        Value::F64(x) => ComponentValue::F64(*x),
        Value::Char(c) => ComponentValue::Char(*c),
        Value::String(s) => ComponentValue::Str(s.clone()),
        Value::Bytes(b) => ComponentValue::Bytes(Arc::from(b.as_ref())),
        Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(value_to_component(it)?);
            }
            ComponentValue::List(out)
        }
        Value::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), value_to_component(val)?));
            }
            ComponentValue::Record(out)
        }
        Value::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(value_to_component(it)?);
            }
            ComponentValue::Tuple(out)
        }
        Value::Variant {
            discriminant,
            payload,
        } => ComponentValue::Variant {
            case: discriminant.clone(),
            case_index: 0, // caller pairs with WIT type context if needed
            payload: match payload {
                Some(inner) => Some(Box::new(value_to_component(inner)?)),
                None => None,
            },
        },
        Value::Enum(label) => ComponentValue::Enum {
            case: label.clone(),
            case_index: 0,
        },
        Value::Option(opt) => ComponentValue::Option(match opt {
            Some(inner) => Some(Box::new(value_to_component(inner)?)),
            None => None,
        }),
        Value::Result(res) => ComponentValue::Result(match res {
            Ok(opt) => Ok(match opt {
                Some(inner) => Some(Box::new(value_to_component(inner)?)),
                None => None,
            }),
            Err(opt) => Err(match opt {
                Some(inner) => Some(Box::new(value_to_component(inner)?)),
                None => None,
            }),
        }),
        Value::Flags(labels) => ComponentValue::Flags(labels.clone()),
        Value::Resource { handle_id, .. } => {
            #[allow(clippy::cast_possible_truncation)]
            let handle = (*handle_id & 0xFFFF_FFFF) as u32;
            ComponentValue::Own(wasmcm_canonical::resource::ResourceHandle::new(handle))
        }
        // Runtime-API variants not yet mapped to
        // ComponentValue. Map, FixedLengthList, ErrorContext,
        // Future, Stream — all wait for a workload before we
        // build converter arms. Signalling the gap loudly
        // beats silently mapping to a defaulted arm.
        Value::Map(_) => {
            return Err("value_to_component: Value::Map has no ComponentValue \
                        counterpart yet (maps aren't standard WIT)"
                .to_string())
        }
        Value::FixedLengthList(_) => {
            return Err("value_to_component: Value::FixedLengthList not yet \
                        mapped — would need canonical-ABI fixed-list arm"
                .to_string())
        }
        Value::ErrorContext { .. } => {
            return Err("value_to_component: Value::ErrorContext requires \
                        wasmcm-canonical's error-context resource arm"
                .to_string())
        }
        Value::Future { .. } => {
            return Err("value_to_component: Value::Future requires \
                        wasmcm-canonical's async streams arm"
                .to_string())
        }
        Value::Stream { .. } => {
            return Err("value_to_component: Value::Stream requires \
                        wasmcm-canonical's async streams arm"
                .to_string())
        }
    })
}

/// Lift a `wasmcm-canonical::ComponentValue` to
/// `wasmos-runtime-api::Value`. Errors when the input carries
/// a shape not yet mapped (stream / future / error-context).
pub fn component_to_value(v: &ComponentValue) -> Result<Value, String> {
    Ok(match v {
        ComponentValue::Bool(b) => Value::Bool(*b),
        ComponentValue::S8(x) => Value::S8(*x),
        ComponentValue::S16(x) => Value::S16(*x),
        ComponentValue::S32(x) => Value::S32(*x),
        ComponentValue::S64(x) => Value::S64(*x),
        ComponentValue::U8(x) => Value::U8(*x),
        ComponentValue::U16(x) => Value::U16(*x),
        ComponentValue::U32(x) => Value::U32(*x),
        ComponentValue::U64(x) => Value::U64(*x),
        ComponentValue::F32(x) => Value::F32(*x),
        ComponentValue::F64(x) => Value::F64(*x),
        ComponentValue::Char(c) => Value::Char(*c),
        ComponentValue::Str(s) => Value::String(s.clone()),
        ComponentValue::Bytes(b) => Value::Bytes(bytes::Bytes::copy_from_slice(b)),
        ComponentValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(component_to_value(it)?);
            }
            Value::List(out)
        }
        ComponentValue::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), component_to_value(val)?));
            }
            Value::Record(out)
        }
        ComponentValue::Tuple(items) => {
            // Empty tuple ↔ Value::Unit for `-> ()` returns.
            if items.is_empty() {
                Value::Unit
            } else {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(component_to_value(it)?);
                }
                Value::Tuple(out)
            }
        }
        ComponentValue::Variant {
            case, payload, ..
        } => Value::Variant {
            discriminant: case.clone(),
            payload: match payload {
                Some(inner) => Some(Box::new(component_to_value(inner)?)),
                None => None,
            },
        },
        ComponentValue::Enum { case, .. } => Value::Enum(case.clone()),
        ComponentValue::Option(opt) => Value::Option(match opt {
            Some(inner) => Some(Box::new(component_to_value(inner)?)),
            None => None,
        }),
        ComponentValue::Result(res) => Value::Result(match res {
            Ok(opt) => Ok(match opt {
                Some(inner) => Some(Box::new(component_to_value(inner)?)),
                None => None,
            }),
            Err(opt) => Err(match opt {
                Some(inner) => Some(Box::new(component_to_value(inner)?)),
                None => None,
            }),
        }),
        ComponentValue::Flags(labels) => Value::Flags(labels.clone()),
        ComponentValue::Own(handle) | ComponentValue::Borrow(handle) => {
            Value::Resource {
                store_id: 0,
                handle_id: u64::from(handle.as_u32()),
            }
        }
        other => {
            return Err(format!(
                "component_to_value: unsupported ComponentValue arm: {other:?}"
            ))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalars_roundtrip() {
        let cases = [
            Value::Bool(true),
            Value::S8(-1),
            Value::S16(-2),
            Value::S32(-3),
            Value::S64(-4),
            Value::U8(1),
            Value::U16(2),
            Value::U32(3),
            Value::U64(4),
            Value::F32(1.5),
            Value::F64(2.5),
            Value::Char('A'),
        ];
        for v in &cases {
            let cv = value_to_component(v).unwrap();
            let back = component_to_value(&cv).unwrap();
            assert_eq!(&back, v);
        }
    }

    #[test]
    fn string_roundtrips() {
        let v = Value::String("hi".to_string());
        let cv = value_to_component(&v).unwrap();
        assert!(matches!(&cv, ComponentValue::Str(s) if s == "hi"));
        assert_eq!(component_to_value(&cv).unwrap(), v);
    }

    #[test]
    fn bytes_roundtrips() {
        let v = Value::Bytes(bytes::Bytes::from_static(&[1, 2, 3]));
        let cv = value_to_component(&v).unwrap();
        assert!(matches!(&cv, ComponentValue::Bytes(b) if b.as_ref() == &[1u8, 2, 3]));
        assert_eq!(component_to_value(&cv).unwrap(), v);
    }

    #[test]
    fn unit_maps_to_empty_tuple() {
        let cv = value_to_component(&Value::Unit).unwrap();
        assert!(matches!(&cv, ComponentValue::Tuple(v) if v.is_empty()));
        assert_eq!(component_to_value(&cv).unwrap(), Value::Unit);
    }

    #[test]
    fn record_roundtrips() {
        let v = Value::Record(vec![
            ("x".into(), Value::S32(1)),
            ("y".into(), Value::S32(2)),
        ]);
        let cv = value_to_component(&v).unwrap();
        assert_eq!(component_to_value(&cv).unwrap(), v);
    }

    #[test]
    fn list_of_records_roundtrips() {
        let v = Value::List(vec![
            Value::Record(vec![("k".into(), Value::U32(1))]),
            Value::Record(vec![("k".into(), Value::U32(2))]),
        ]);
        let cv = value_to_component(&v).unwrap();
        assert_eq!(component_to_value(&cv).unwrap(), v);
    }

    #[test]
    fn variant_with_payload_roundtrips() {
        let v = Value::Variant {
            discriminant: "some".into(),
            payload: Some(Box::new(Value::U32(42))),
        };
        let cv = value_to_component(&v).unwrap();
        assert_eq!(component_to_value(&cv).unwrap(), v);
    }

    #[test]
    fn option_roundtrips() {
        assert_eq!(
            component_to_value(&value_to_component(&Value::Option(None)).unwrap())
                .unwrap(),
            Value::Option(None)
        );
        let some = Value::Option(Some(Box::new(Value::S32(7))));
        assert_eq!(
            component_to_value(&value_to_component(&some).unwrap()).unwrap(),
            some
        );
    }

    #[test]
    fn result_roundtrips() {
        let ok = Value::Result(Ok(Some(Box::new(Value::U32(1)))));
        let err = Value::Result(Err(Some(Box::new(Value::Enum("bad".into())))));
        for v in [ok, err] {
            let back =
                component_to_value(&value_to_component(&v).unwrap()).unwrap();
            assert_eq!(back, v);
        }
    }

    #[test]
    fn flags_roundtrips() {
        let v = Value::Flags(vec!["a".into(), "b".into()]);
        let cv = value_to_component(&v).unwrap();
        assert_eq!(component_to_value(&cv).unwrap(), v);
    }

    #[test]
    fn enum_roundtrips_via_label_only() {
        // case_index dropped on the way back — Value::Enum
        // only carries the label. That's an acceptable loss
        // for the runtime-API surface.
        let v = Value::Enum("green".into());
        let cv = value_to_component(&v).unwrap();
        assert!(matches!(&cv, ComponentValue::Enum { case, .. } if case == "green"));
        assert_eq!(component_to_value(&cv).unwrap(), v);
    }

    #[test]
    fn resource_lowers_to_own_with_zero_store_id_on_lift() {
        // Resource → Own preserves handle_id.low32; on the
        // lift back store_id is 0 (canonical layer has no
        // store concept).
        let v = Value::Resource {
            store_id: 42,
            handle_id: 0xAABB,
        };
        let cv = value_to_component(&v).unwrap();
        let back = component_to_value(&cv).unwrap();
        assert_eq!(
            back,
            Value::Resource {
                store_id: 0,
                handle_id: 0xAABB
            }
        );
    }
}
