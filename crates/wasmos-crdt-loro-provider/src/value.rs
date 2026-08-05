//! `LoroValue` ↔ `wasmos_crdt_types::Value` conversion.
//!
//! Kept in its own module so the trait impls stay focused on
//! container semantics rather than repetitive plumbing.

use loro::{ContainerType, LoroValue, ValueOrContainer};
use wasmos_crdt_types::{ContainerKind, ContainerRef, CrdtError, Path, Value};

/// Wrap a wasmos-side [`Value`] into a Loro-side [`LoroValue`].
///
/// # Errors
///
/// Returns [`CrdtError::InvalidPath`] if the value is a
/// [`Value::Container`] — nested containers are not settable through
/// this interface (only readable). Callers create nested containers
/// by opening handles at deeper paths.
pub fn to_loro(value: Value) -> Result<LoroValue, CrdtError> {
    Ok(match value {
        Value::Null => LoroValue::Null,
        Value::Bool(b) => LoroValue::Bool(b),
        Value::S64(i) => LoroValue::I64(i),
        Value::F64(f) => LoroValue::Double(f),
        Value::String(s) => LoroValue::String(s.into()),
        Value::Bytes(b) => LoroValue::Binary(b.into()),
        Value::Container(_) => {
            return Err(CrdtError::InvalidPath(
                "cannot set a container value; open a nested handle instead".into(),
            ));
        }
    })
}

/// Unwrap a Loro-side [`ValueOrContainer`] into a wasmos-side
/// [`Value`]. Container refs surface as [`Value::Container`] with the
/// path they were read from and the matching [`ContainerKind`].
///
/// `parent_path` is the path prefix the caller reads under; a
/// container child gets `parent_path + [child_key]` recorded in its
/// returned [`ContainerRef`]. `child_key` is the map-key / list-index
/// / etc. that led to this value; for scalar values it is unused and
/// may be `None`.
#[must_use]
// `LoroValue::Null` and the composite-fallback arm both map to
// `Value::Null` but for semantically distinct reasons — real null vs.
// "we don't model this shape in 0.1". Keeping them as separate arms
// documents that; merging on the identical body would erase the
// intent.
#[allow(clippy::match_same_arms)]
pub fn from_loro(voc: ValueOrContainer, parent_path: &Path, child_key: Option<&str>) -> Value {
    match voc {
        ValueOrContainer::Value(v) => match v {
            LoroValue::Null => Value::Null,
            LoroValue::Bool(b) => Value::Bool(b),
            LoroValue::I64(i) => Value::S64(i),
            LoroValue::Double(f) => Value::F64(f),
            LoroValue::String(s) => Value::String((*s).clone()),
            LoroValue::Binary(b) => Value::Bytes((*b).clone()),
            // Loro composite-value fallbacks (embedded lists / maps
            // as pure values, not container references) — rare in
            // typical CRDT usage. We render them as a best-effort
            // placeholder for 0.1; a follow-up can deep-convert if a
            // consumer needs it. Container values without a live
            // handle also fall through here — conservative Map kind
            // avoids a spurious specific-kind claim on a value we
            // can't type-verify.
            LoroValue::List(_) | LoroValue::Map(_) | LoroValue::Container(_) => Value::Null,
        },
        ValueOrContainer::Container(c) => Value::Container(ContainerRef {
            path: extend_path(parent_path, child_key),
            kind: container_type_to_kind(c.get_type()),
        }),
    }
}

fn extend_path(parent: &Path, child: Option<&str>) -> Path {
    let mut out = parent.clone();
    if let Some(k) = child {
        out.push(k.to_string());
    }
    out
}

// `ContainerType::Map` and `ContainerType::Unknown(_)` map to the
// same wasmos kind but for semantically distinct reasons (a real
// known map vs. a future Loro type we do not model yet). Keeping
// them as separate arms documents that intent.
#[allow(clippy::match_same_arms)]
fn container_type_to_kind(t: ContainerType) -> ContainerKind {
    match t {
        ContainerType::Map => ContainerKind::Map,
        ContainerType::List => ContainerKind::Array,
        ContainerType::Text => ContainerKind::Text,
        ContainerType::Counter => ContainerKind::Counter,
        ContainerType::Tree => ContainerKind::Tree,
        ContainerType::MovableList => ContainerKind::MovableList,
        // Loro's `Unknown` variant covers container types this
        // provider version does not model yet; render as Map (the
        // safest structural default) rather than panicking so
        // upgrading Loro cannot brick this provider.
        ContainerType::Unknown(_) => ContainerKind::Map,
    }
}
