//! `yrs::Any` / `yrs::Out` ↔ `wasmos_crdt_types::Value` conversion.

use std::sync::Arc;

use wasmos_crdt_types::{ContainerKind, ContainerRef, CrdtError, Path, Value};
use yrs::{Any, Out as YrsValue, ReadTxn};

/// Encode a wasmos-side [`Value`] as `yrs::Any` for insertion.
///
/// Yrs's `Any` type is the JSON-shape lowest common denominator; it
/// covers every non-container [`Value`] variant directly.
///
/// # Errors
///
/// [`CrdtError::InvalidPath`] if the value is [`Value::Container`] —
/// nested containers are not settable through the map/array
/// interfaces (only readable). Callers create nested containers by
/// opening handles at deeper paths.
pub fn to_any(value: Value) -> Result<Any, CrdtError> {
    Ok(match value {
        Value::Null => Any::Null,
        Value::Bool(b) => Any::Bool(b),
        Value::S64(i) => Any::BigInt(i),
        Value::F64(f) => Any::Number(f),
        Value::String(s) => Any::String(s.into()),
        Value::Bytes(b) => Any::Buffer(Arc::from(b)),
        Value::Container(_) => {
            return Err(CrdtError::InvalidPath(
                "cannot set a container value; open a nested handle instead".into(),
            ));
        }
    })
}

/// Decode a `yrs::Out` (returned by map/array `get`) into a
/// wasmos-side [`Value`].
///
/// `parent_path` is the path prefix the caller reads under. When the
/// yrs value is a nested container, we surface it as
/// [`Value::Container`] with `parent_path + [child_key]` recorded in
/// its [`ContainerRef`]. For scalar values `child_key` is unused and
/// may be `None`.
pub fn from_yrs_value<T: ReadTxn>(
    val: YrsValue,
    txn: &T,
    parent_path: &Path,
    child_key: Option<&str>,
) -> Value {
    match val {
        YrsValue::Any(a) => any_to_value(a),
        YrsValue::YMap(_) => Value::Container(ContainerRef {
            path: extend_path(parent_path, child_key),
            kind: ContainerKind::Map,
        }),
        YrsValue::YArray(_) => Value::Container(ContainerRef {
            path: extend_path(parent_path, child_key),
            kind: ContainerKind::Array,
        }),
        YrsValue::YText(_) => Value::Container(ContainerRef {
            path: extend_path(parent_path, child_key),
            kind: ContainerKind::Text,
        }),
        // Xml* and everything else — rare in a CRDT-KV workload;
        // render as a container placeholder (Map is the conservative
        // structural default) so a consumer at least sees "there's
        // something here" rather than a silent Null. `txn` is
        // unused for these branches but kept in the signature so
        // future container-typing work (walking into the value to
        // decide its kind) can use it without an API change.
        _ => {
            let _ = txn;
            Value::Container(ContainerRef {
                path: extend_path(parent_path, child_key),
                kind: ContainerKind::Map,
            })
        }
    }
}

// `Any::Null`, `Any::Undefined`, and the composite-fallback arm all
// map to `Value::Null` but for semantically distinct reasons —
// canonical null vs. undefined vs. "we don't model this shape in
// 0.1". Keeping them as separate arms documents that.
#[allow(clippy::match_same_arms)]
fn any_to_value(a: Any) -> Value {
    match a {
        Any::Null | Any::Undefined => Value::Null,
        Any::Bool(b) => Value::Bool(b),
        Any::Number(f) => {
            // Integer-shaped f64s (whole and in the i64 range that
            // f64 can exactly represent) round-trip as S64 so wasmos
            // consumers doing arithmetic see the integer they
            // inserted. Non-integer or out-of-range values stay F64.
            //
            // The magnitude cutoff is 2^53 rather than i64::MAX
            // because larger integers are not exactly representable
            // as f64 — the cast would silently lose precision.
            const MAX_EXACT: f64 = 9_007_199_254_740_992.0; // 2^53
            if f.is_finite() && f.fract() == 0.0 && f.abs() <= MAX_EXACT {
                #[allow(clippy::cast_possible_truncation)]
                Value::S64(f as i64)
            } else {
                Value::F64(f)
            }
        }
        Any::BigInt(i) => Value::S64(i),
        Any::String(s) => Value::String((*s).to_string()),
        Any::Buffer(b) => Value::Bytes((*b).to_vec()),
        // Any::Array / Any::Map are pure-value nested shapes (JSON-
        // like, not CRDT containers). Rare in typical usage. 0.1
        // renders them as Null placeholders; a follow-up can deep-
        // convert if a consumer needs it.
        Any::Array(_) | Any::Map(_) => Value::Null,
    }
}

fn extend_path(parent: &Path, child: Option<&str>) -> Path {
    let mut out = parent.clone();
    if let Some(k) = child {
        out.push(k.to_string());
    }
    out
}
