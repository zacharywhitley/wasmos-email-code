//! `automerge::ScalarValue` / `automerge::Value` ↔
//! `wasmos_crdt_types::Value` conversion.
//!
//! Kept in its own module so the trait impls in `containers.rs` stay
//! focused on container semantics rather than repetitive plumbing.

use automerge::{ObjType, ScalarValue, Value as AmValue};
use wasmos_crdt_types::{ContainerKind, ContainerRef, CrdtError, Path, Value};

/// Encode a wasmos-side [`Value`] as an `automerge::ScalarValue` for
/// insertion into a map / list slot.
///
/// # Errors
///
/// * [`CrdtError::InvalidPath`] if the value is [`Value::Container`] —
///   nested containers are not settable through the map / array
///   interfaces (only readable). Callers create nested containers by
///   opening handles at deeper paths, which v0.1 does not yet expose.
pub fn to_scalar(value: Value) -> Result<ScalarValue, CrdtError> {
    Ok(match value {
        Value::Null => ScalarValue::Null,
        Value::Bool(b) => ScalarValue::Boolean(b),
        Value::S64(i) => ScalarValue::Int(i),
        Value::F64(f) => ScalarValue::F64(f),
        Value::String(s) => ScalarValue::Str(s.into()),
        Value::Bytes(b) => ScalarValue::Bytes(b),
        Value::Container(_) => {
            return Err(CrdtError::InvalidPath(
                "cannot set a container value; open a nested handle instead".into(),
            ));
        }
    })
}

/// Decode an `automerge::Value` (returned by map / list `get`) into a
/// wasmos-side [`Value`].
///
/// `parent_path` is the path prefix the caller reads under. When the
/// underlying value is a nested container (Map / List / Text) we
/// surface it as [`Value::Container`] with `parent_path + [child_key]`
/// recorded in its [`ContainerRef`]. For scalar values `child_key` is
/// unused and may be `None`.
///
/// Automerge's [`ScalarValue::Counter`] surfaces here as a plain
/// [`Value::S64`] holding the counter's current value — from the
/// wasmos [`Value`] point of view a counter's cell reads as its
/// current integer count. Distinguishing counter-typed slots from
/// plain integer slots would require a wire-level tag that neither
/// Loro nor yrs need to expose.
#[allow(clippy::match_same_arms)]
pub fn from_am_value(val: AmValue<'_>, parent_path: &Path, child_key: Option<&str>) -> Value {
    match val {
        AmValue::Scalar(cow) => scalar_to_value(cow.as_ref()),
        AmValue::Object(obj_type) => Value::Container(ContainerRef {
            path: extend_path(parent_path, child_key),
            kind: obj_type_to_kind(obj_type),
        }),
    }
}

/// Scalar-only conversion; used where a nested-container return
/// cannot occur (e.g. reading a counter that's been asserted to hold
/// an integer-typed scalar).
#[allow(clippy::match_same_arms)]
pub(crate) fn scalar_to_value(sv: &ScalarValue) -> Value {
    match sv {
        // `Null` and `Unknown` both surface as `Value::Null` but for
        // semantically distinct reasons — a real null vs. "we don't
        // model this future-automerge scalar shape in 0.1". Keeping
        // them as separate arms documents the intent.
        ScalarValue::Null => Value::Null,
        ScalarValue::Boolean(b) => Value::Bool(*b),
        ScalarValue::Int(i) => Value::S64(*i),
        ScalarValue::Uint(u) => {
            // Round-trip through i64 where safe; saturate at
            // i64::MAX for values that overflow. Automerge uses
            // separate Int / Uint scalar-value discriminants but
            // the wasmos [`Value`] surface exposes only signed
            // integers (matches the WIT `s64` type).
            Value::S64(i64::try_from(*u).unwrap_or(i64::MAX))
        }
        ScalarValue::F64(f) => Value::F64(*f),
        ScalarValue::Str(s) => Value::String(s.to_string()),
        ScalarValue::Bytes(b) => Value::Bytes(b.clone()),
        // Counter: surface the current integer value; the counter's
        // increment semantics are exposed through the typed
        // `CrdtCounter` handle, not through the map-value shape.
        ScalarValue::Counter(c) => Value::S64(i64::from(c)),
        // Timestamp: expose as the milliseconds-since-epoch integer
        // Automerge stores. Consumers wanting typed timestamps
        // handle the conversion themselves; the wire type stays
        // small.
        ScalarValue::Timestamp(t) => Value::S64(*t),
        ScalarValue::Unknown { .. } => Value::Null,
    }
}

fn extend_path(parent: &Path, child: Option<&str>) -> Path {
    let mut out = parent.clone();
    if let Some(k) = child {
        out.push(k.to_string());
    }
    out
}

// `ObjType::Map` and `ObjType::Table` both surface as
// [`ContainerKind::Map`] because Automerge's Table is documented as
// "identical to Map, retained for backwards compatibility"; keeping
// them as separate arms preserves that mapping intent explicitly.
#[allow(clippy::match_same_arms)]
fn obj_type_to_kind(t: ObjType) -> ContainerKind {
    match t {
        ObjType::Map => ContainerKind::Map,
        ObjType::Table => ContainerKind::Map,
        ObjType::List => ContainerKind::Array,
        ObjType::Text => ContainerKind::Text,
    }
}
