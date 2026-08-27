//! Value marshalling between [`wasmos_runtime_api::Value`] and
//! [`wasmtime::component::Val`].
//!
//! The one file in the LTS adapter where `wasmtime::component::Val`
//! is named. Every dynamic-invoke code path in the workspace
//! (Phase 0 inventory found 93 sites in `wasmos-runtime/src/conversions.rs`
//! alone) eventually funnels through here after Phase 4.
//!
//! ## Homogeneous vs heterogeneous lists
//!
//! Wasmtime's `Val::List` carries a `Vec<Val>` — no element-type
//! constraint at the value level; the WIT type check catches
//! heterogeneous lists later. We preserve that behaviour: an
//! `api::Value::List` translates element-by-element without a
//! same-variant check.

use wasmos_runtime_api::error::CompilationError;
use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value};
use wasmtime::component::Val;

/// Translate a portable [`Value`] into a wasmtime component [`Val`].
///
/// The wasmtime side of a `call_export` call — every arg on the way
/// in gets lowered here.
pub(crate) fn value_to_wasmtime(value: &Value) -> RuntimeResult<Val> {
    Ok(match value {
        Value::Unit => Val::Tuple(Vec::new()),
        Value::Bool(b) => Val::Bool(*b),
        Value::S8(v) => Val::S8(*v),
        Value::S16(v) => Val::S16(*v),
        Value::S32(v) => Val::S32(*v),
        Value::S64(v) => Val::S64(*v),
        Value::U8(v) => Val::U8(*v),
        Value::U16(v) => Val::U16(*v),
        Value::U32(v) => Val::U32(*v),
        Value::U64(v) => Val::U64(*v),
        Value::F32(v) => Val::Float32(*v),
        Value::F64(v) => Val::Float64(*v),
        Value::Char(c) => Val::Char(*c),
        Value::String(s) => Val::String(s.clone()),
        Value::List(elems) => Val::List(
            elems.iter().map(value_to_wasmtime).collect::<Result<Vec<_>, _>>()?,
        ),
        Value::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), value_to_wasmtime(val)?));
            }
            Val::Record(out)
        }
        Value::Tuple(elems) => Val::Tuple(
            elems.iter().map(value_to_wasmtime).collect::<Result<Vec<_>, _>>()?,
        ),
        Value::Variant { discriminant, payload } => {
            let inner = match payload {
                None => None,
                Some(v) => Some(Box::new(value_to_wasmtime(v)?)),
            };
            Val::Variant(discriminant.clone(), inner)
        }
        Value::Enum(name) => Val::Enum(name.clone()),
        Value::Option(inner) => match inner {
            None => Val::Option(None),
            Some(v) => Val::Option(Some(Box::new(value_to_wasmtime(v)?))),
        },
        Value::Result(r) => match r {
            Ok(None) => Val::Result(Ok(None)),
            Ok(Some(v)) => Val::Result(Ok(Some(Box::new(value_to_wasmtime(v)?)))),
            Err(None) => Val::Result(Err(None)),
            Err(Some(v)) => Val::Result(Err(Some(Box::new(value_to_wasmtime(v)?)))),
        },
        Value::Flags(names) => Val::Flags(names.clone()),
    })
}

/// Translate a wasmtime component [`Val`] back into a portable
/// [`Value`]. Adapter-facing — every return value from a
/// `call_export` gets lifted here.
///
/// The dual of [`value_to_wasmtime`]; the two round-trip cleanly for
/// every non-resource shape.
pub(crate) fn wasmtime_to_value(val: &Val) -> RuntimeResult<Value> {
    Ok(match val {
        Val::Bool(b) => Value::Bool(*b),
        Val::S8(v) => Value::S8(*v),
        Val::S16(v) => Value::S16(*v),
        Val::S32(v) => Value::S32(*v),
        Val::S64(v) => Value::S64(*v),
        Val::U8(v) => Value::U8(*v),
        Val::U16(v) => Value::U16(*v),
        Val::U32(v) => Value::U32(*v),
        Val::U64(v) => Value::U64(*v),
        Val::Float32(v) => Value::F32(*v),
        Val::Float64(v) => Value::F64(*v),
        Val::Char(c) => Value::Char(*c),
        Val::String(s) => Value::String(s.clone()),
        Val::List(elems) => Value::List(
            elems.iter().map(wasmtime_to_value).collect::<Result<Vec<_>, _>>()?,
        ),
        Val::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), wasmtime_to_value(val)?));
            }
            Value::Record(out)
        }
        Val::Tuple(elems) if elems.is_empty() => Value::Unit,
        Val::Tuple(elems) => Value::Tuple(
            elems.iter().map(wasmtime_to_value).collect::<Result<Vec<_>, _>>()?,
        ),
        Val::Variant(discriminant, payload) => Value::Variant {
            discriminant: discriminant.clone(),
            payload: payload
                .as_ref()
                .map(|v| Ok::<_, RuntimeError>(Box::new(wasmtime_to_value(v)?)))
                .transpose()?,
        },
        Val::Enum(name) => Value::Enum(name.clone()),
        Val::Option(inner) => Value::Option(
            inner
                .as_ref()
                .map(|v| Ok::<_, RuntimeError>(Box::new(wasmtime_to_value(v)?)))
                .transpose()?,
        ),
        Val::Result(r) => Value::Result(match r {
            Ok(None) => Ok(None),
            Ok(Some(v)) => Ok(Some(Box::new(wasmtime_to_value(v)?))),
            Err(None) => Err(None),
            Err(Some(v)) => Err(Some(Box::new(wasmtime_to_value(v)?))),
        }),
        Val::Flags(names) => Value::Flags(names.clone()),
        Val::Resource(_) => return Err(unmodelled("Val::Resource")),
        // Wasmtime 48 exposes additional Val variants for
        // preview3-adjacent surfaces (map, future, stream,
        // error-context, fixed-length-list). None are modelled in
        // wasmos-runtime-api yet — Phase 0 inventory found no
        // production consumers. Reject explicitly rather than
        // silently drop; wire in variant-by-variant when a workload
        // asks.
        Val::Map(_) => return Err(unmodelled("Val::Map (WIT map<K, V>)")),
        Val::Future(_) => return Err(unmodelled("Val::Future (component-model async future)")),
        Val::Stream(_) => return Err(unmodelled("Val::Stream (component-model async stream)")),
        Val::ErrorContext(_) => return Err(unmodelled("Val::ErrorContext (WIT error-context)")),
        Val::FixedLengthList(_) => {
            return Err(unmodelled("Val::FixedLengthList (WIT fixed-length list)"));
        }
    })
}

/// Uniform reject: build a Compilation error for a wasmtime `Val`
/// variant that [`wasmos_runtime_api::Value`] doesn't model. Every
/// message names the WIT concept so a future reader can find the
/// missing `Value` variant to add.
fn unmodelled(what: &'static str) -> RuntimeError {
    RuntimeError::Compilation(CompilationError::new(format!(
        "{what} not modelled in wasmos-runtime-api::Value; see runtime/api/src/value.rs \
         to add the corresponding variant when a workload asks."
    )))
}
