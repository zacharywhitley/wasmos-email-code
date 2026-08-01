//! Placeholder loader — Slice A.
//!
//! Fabricates a UUIDv7 handle for every `load` call and stores the
//! caller-supplied metadata on a [`ComponentRecord`]. **No wasmtime
//! or wasm-cm linkage.** Slice B replaces
//! [`load_into_registry`] with a real
//! `wasmtime::component::Component::from_binary` call that populates
//! `sha256` / `size` from the decoded bytes and picks a lane per the
//! `wasmos-cm-selector` output.
//!
//! Kept as a module rather than a free function on
//! [`crate::registry::Registry`] so the wasmtime-integrated version
//! can grow its own state (parse caches, digest map) without
//! forcing every downstream `Registry` consumer through a Slice-B
//! shape change.

use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use crate::registry::{ComponentRecord, LaneHint, Registry};

/// Load-time result: the fabricated component id + the record that
/// went into the registry. `procedures.rs` returns the id; the
/// caller-visible record is exposed for tests and future audit logs.
#[derive(Debug, Clone)]
pub struct LoadOutcome {
    /// UUIDv7 handle assigned by the loader.
    pub component_id: Uuid,
    /// The record inserted into the registry.
    pub record: ComponentRecord,
}

/// Insert a fabricated component record into `registry` and return
/// the assigned handle + a clone of the stored record.
///
/// `source_envelope` and `provenance` are stored verbatim; Slice A
/// does not parse either. Slice B will decode `source_envelope` to
/// resolve bytes for `wasmtime::component::Component::from_binary`
/// and compute `sha256` / `size`.
pub fn load_into_registry(
    registry: &mut Registry,
    name: String,
    source_envelope: String,
    provenance: String,
    principal: String,
) -> LoadOutcome {
    let component_id = Uuid::now_v7();
    let loaded_at_ns = wall_clock_ns();
    let record = ComponentRecord {
        id: component_id,
        name,
        source_envelope,
        provenance,
        sha256: String::new(),
        size: 0,
        loaded_at_ns,
        principal,
        lane: LaneHint::Unresolved,
    };
    registry.insert_component(record.clone());
    LoadOutcome {
        component_id,
        record,
    }
}

/// Wall-clock nanoseconds since Unix epoch. `SystemTime::now()`
/// pre-1970 wraps to 0 (`duration_since` fails); non-monotonic
/// clock jumps are the caller's problem — audit records already
/// carry the correlation id for ordering purposes.
fn wall_clock_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_assigns_unique_uuids() {
        let mut r = Registry::new();
        let a = load_into_registry(
            &mut r,
            "a".into(),
            "{}".into(),
            "{}".into(),
            "p".into(),
        );
        let b = load_into_registry(
            &mut r,
            "b".into(),
            "{}".into(),
            "{}".into(),
            "p".into(),
        );
        assert_ne!(a.component_id, b.component_id);
        assert_eq!(r.component_count(), 2);
    }

    #[test]
    fn load_stores_caller_metadata_verbatim() {
        let mut r = Registry::new();
        let out = load_into_registry(
            &mut r,
            "my-name".into(),
            r#"{"path":"/opt/foo.wasm"}"#.into(),
            r#"{"signer":"alice"}"#.into(),
            "principal-x".into(),
        );
        assert_eq!(out.record.name, "my-name");
        assert_eq!(out.record.source_envelope, r#"{"path":"/opt/foo.wasm"}"#);
        assert_eq!(out.record.provenance, r#"{"signer":"alice"}"#);
        assert_eq!(out.record.principal, "principal-x");
        assert_eq!(out.record.sha256, "");
        assert_eq!(out.record.size, 0);
        assert_eq!(out.record.lane, LaneHint::Unresolved);
    }
}
