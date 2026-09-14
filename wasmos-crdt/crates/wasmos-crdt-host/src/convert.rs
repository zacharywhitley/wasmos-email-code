//! Bidirectional conversion between `wasmos-crdt-types` (Rust-native)
//! and the wasmtime-bindgen surface (WIT-mirroring types).
//!
//! The two shapes carry the same semantic content but are structurally
//! distinct — bindgen emits its own record / variant / enum types with
//! `#[component]` attributes so the Component Model canonical ABI code
//! can be derived. Keeping our public types crate free of `wasmtime`
//! is a deliberate layering choice; the cost is one hop per value.
//!
//! Every conversion is total — the two type-domains are isomorphic by
//! construction.

use wasmos_crdt_provider::{ChangeEvent as RustChangeEvent, ChangeKind as RustChangeKind};
use wasmos_crdt_types::{
    BootstrapMode as RustBootstrapMode, ContainerKind as RustContainerKind,
    ContainerRef as RustContainerRef, CrdtError as RustCrdtError, DocConfig as RustDocConfig,
    Value as RustValue,
};

use crate::bindings::wasmos::crdt::doc::{
    ChangeEvent as WitChangeEvent, ChangeKind as WitChangeKind, TextSpliceDetail,
    TreeCreateNodeDetail, TreeMoveNodeDetail,
};
use crate::bindings::wasmos::crdt::types::{
    BootstrapMode as WitBootstrapMode, ContainerKind as WitContainerKind,
    ContainerRef as WitContainerRef, CrdtError as WitCrdtError, DocConfig as WitDocConfig,
    ProviderMismatchDetail, Value as WitValue,
};

// --- ContainerKind ---------------------------------------------------

pub(crate) fn container_kind_from_wit(k: WitContainerKind) -> RustContainerKind {
    match k {
        WitContainerKind::Map => RustContainerKind::Map,
        WitContainerKind::Array => RustContainerKind::Array,
        WitContainerKind::Text => RustContainerKind::Text,
        WitContainerKind::Counter => RustContainerKind::Counter,
        WitContainerKind::Set => RustContainerKind::Set,
        WitContainerKind::Tree => RustContainerKind::Tree,
        WitContainerKind::MovableList => RustContainerKind::MovableList,
    }
}

pub(crate) fn container_kind_to_wit(k: RustContainerKind) -> WitContainerKind {
    match k {
        RustContainerKind::Map => WitContainerKind::Map,
        RustContainerKind::Array => WitContainerKind::Array,
        RustContainerKind::Text => WitContainerKind::Text,
        RustContainerKind::Counter => WitContainerKind::Counter,
        RustContainerKind::Set => WitContainerKind::Set,
        RustContainerKind::Tree => WitContainerKind::Tree,
        RustContainerKind::MovableList => WitContainerKind::MovableList,
    }
}

// --- ContainerRef ---------------------------------------------------

pub(crate) fn container_ref_from_wit(cr: WitContainerRef) -> RustContainerRef {
    RustContainerRef {
        path: cr.path,
        kind: container_kind_from_wit(cr.kind),
    }
}

pub(crate) fn container_ref_to_wit(cr: RustContainerRef) -> WitContainerRef {
    WitContainerRef {
        path: cr.path,
        kind: container_kind_to_wit(cr.kind),
    }
}

// --- Value ----------------------------------------------------------

pub(crate) fn value_from_wit(v: WitValue) -> RustValue {
    match v {
        WitValue::Null => RustValue::Null,
        WitValue::Bool(b) => RustValue::Bool(b),
        WitValue::S64(i) => RustValue::S64(i),
        WitValue::F64(f) => RustValue::F64(f),
        WitValue::String(s) => RustValue::String(s),
        WitValue::Bytes(b) => RustValue::Bytes(b),
        WitValue::Container(cr) => RustValue::Container(container_ref_from_wit(cr)),
    }
}

pub(crate) fn value_to_wit(v: RustValue) -> WitValue {
    match v {
        RustValue::Null => WitValue::Null,
        RustValue::Bool(b) => WitValue::Bool(b),
        RustValue::S64(i) => WitValue::S64(i),
        RustValue::F64(f) => WitValue::F64(f),
        RustValue::String(s) => WitValue::String(s),
        RustValue::Bytes(b) => WitValue::Bytes(b),
        RustValue::Container(cr) => WitValue::Container(container_ref_to_wit(cr)),
    }
}

// --- CrdtError ------------------------------------------------------

pub(crate) fn error_to_wit(e: RustCrdtError) -> WitCrdtError {
    match e {
        RustCrdtError::ProviderMismatch { expected, observed } => {
            WitCrdtError::ProviderMismatch(ProviderMismatchDetail { expected, observed })
        }
        RustCrdtError::AlreadyOpen(s) => WitCrdtError::AlreadyOpen(s),
        RustCrdtError::PathOutOfScope(s) => WitCrdtError::PathOutOfScope(s),
        RustCrdtError::ReadOnlyViolation(s) => WitCrdtError::ReadOnlyViolation(s),
        RustCrdtError::MissingGrant(s) => WitCrdtError::MissingGrant(s),
        RustCrdtError::InvalidPath(s) => WitCrdtError::InvalidPath(s),
        RustCrdtError::InvalidDelta(s) => WitCrdtError::InvalidDelta(s),
        RustCrdtError::Io(s) => WitCrdtError::Io(s),
    }
}

// --- DocConfig ------------------------------------------------------

pub(crate) fn doc_config_from_wit(c: WitDocConfig) -> RustDocConfig {
    RustDocConfig {
        document_id: c.document_id,
        provider_id: c.provider_id,
        peer_id: c.peer_id,
        bootstrap: bootstrap_mode_from_wit(c.bootstrap),
    }
}

pub(crate) fn bootstrap_mode_from_wit(m: WitBootstrapMode) -> RustBootstrapMode {
    match m {
        WitBootstrapMode::Auto => RustBootstrapMode::Auto,
        WitBootstrapMode::Seed => RustBootstrapMode::Seed,
        WitBootstrapMode::Join => RustBootstrapMode::Join,
    }
}

// --- ChangeEvent ----------------------------------------------------

pub(crate) fn change_event_to_wit(e: RustChangeEvent) -> WitChangeEvent {
    WitChangeEvent {
        path: e.path,
        kind: change_kind_to_wit(e.kind),
    }
}

fn change_kind_to_wit(k: RustChangeKind) -> WitChangeKind {
    match k {
        RustChangeKind::MapSet(s) => WitChangeKind::MapSet(s),
        RustChangeKind::MapDelete(s) => WitChangeKind::MapDelete(s),
        RustChangeKind::ArrayInsert(i) => WitChangeKind::ArrayInsert(i),
        RustChangeKind::ArrayDelete(i) => WitChangeKind::ArrayDelete(i),
        RustChangeKind::TextSplice {
            at,
            deleted,
            inserted_len,
        } => WitChangeKind::TextSplice(TextSpliceDetail {
            at,
            deleted,
            inserted_len,
        }),
        RustChangeKind::CounterDelta(d) => WitChangeKind::CounterDelta(d),
        RustChangeKind::SetAdd(s) => WitChangeKind::SetAdd(s),
        RustChangeKind::SetDelete(s) => WitChangeKind::SetDelete(s),
        RustChangeKind::ContainerCreated(k) => {
            WitChangeKind::ContainerCreated(container_kind_to_wit(k))
        }
        RustChangeKind::ContainerDestroyed => WitChangeKind::ContainerDestroyed,
        RustChangeKind::TreeCreateNode { node, parent } => {
            WitChangeKind::TreeCreateNode(TreeCreateNodeDetail { node, parent })
        }
        RustChangeKind::TreeMoveNode { node, new_parent } => {
            WitChangeKind::TreeMoveNode(TreeMoveNodeDetail { node, new_parent })
        }
        RustChangeKind::TreeDeleteNode { node } => WitChangeKind::TreeDeleteNode(node),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_kind_roundtrips() {
        for k in [
            RustContainerKind::Map,
            RustContainerKind::Array,
            RustContainerKind::Text,
            RustContainerKind::Counter,
            RustContainerKind::Set,
            RustContainerKind::Tree,
            RustContainerKind::MovableList,
        ] {
            let back = container_kind_from_wit(container_kind_to_wit(k));
            assert_eq!(back, k);
        }
    }

    #[test]
    fn value_roundtrips_across_variants() {
        let cases = [
            RustValue::Null,
            RustValue::Bool(true),
            RustValue::S64(-42),
            RustValue::F64(2.5),
            RustValue::String("hello".into()),
            RustValue::Bytes(vec![1, 2, 3]),
            RustValue::Container(RustContainerRef {
                path: vec!["a".into(), "b".into()],
                kind: RustContainerKind::Map,
            }),
        ];
        for v in cases {
            let back = value_from_wit(value_to_wit(v.clone()));
            assert_eq!(back, v);
        }
    }

    #[test]
    fn error_maps_provider_mismatch_detail() {
        let rust = RustCrdtError::ProviderMismatch {
            expected: "loro".into(),
            observed: "yrs".into(),
        };
        match error_to_wit(rust) {
            WitCrdtError::ProviderMismatch(d) => {
                assert_eq!(d.expected, "loro");
                assert_eq!(d.observed, "yrs");
            }
            other => panic!("expected ProviderMismatch, got {other:?}"),
        }
    }

    #[test]
    fn doc_config_from_wit_carries_all_fields() {
        let wit = WitDocConfig {
            document_id: "doc-1".into(),
            provider_id: Some("loro".into()),
            peer_id: Some(vec![1; 8]),
            bootstrap: WitBootstrapMode::Seed,
        };
        let rust = doc_config_from_wit(wit);
        assert_eq!(rust.document_id, "doc-1");
        assert_eq!(rust.provider_id.as_deref(), Some("loro"));
        assert_eq!(rust.peer_id.as_deref(), Some(&[1u8; 8][..]));
        assert!(matches!(rust.bootstrap, RustBootstrapMode::Seed));
    }

    #[test]
    fn change_event_translates_text_splice_detail() {
        let rust = RustChangeEvent {
            path: vec!["notes".into()],
            kind: RustChangeKind::TextSplice {
                at: 3,
                deleted: 0,
                inserted_len: 5,
            },
        };
        let wit = change_event_to_wit(rust);
        assert_eq!(wit.path, vec!["notes".to_string()]);
        match wit.kind {
            WitChangeKind::TextSplice(d) => {
                assert_eq!(d.at, 3);
                assert_eq!(d.deleted, 0);
                assert_eq!(d.inserted_len, 5);
            }
            other => panic!("expected TextSplice, got {other:?}"),
        }
    }
}
