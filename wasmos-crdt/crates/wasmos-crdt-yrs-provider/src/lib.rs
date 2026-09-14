//! Yjs (yrs) backend for the `wasmos:crdt@0.1.0` capability.
//!
//! Second provider per design §11 rollout. Covers a deliberately
//! narrower set of sub-caps than the Loro provider —
//! [`SubCap::Doc`], [`SubCap::Map`], [`SubCap::Array`],
//! [`SubCap::Text`], [`SubCap::Counter`], [`SubCap::Set`], and
//! [`SubCap::Awareness`]. Notably absent:
//!
//! * [`SubCap::Tree`], [`SubCap::MovableList`] — yrs has no
//!   equivalents in its published surface.
//!
//! The missing sub-caps still exercise the resolver's "not every
//! sub-cap is covered by every provider" path (design §6, §11 P2
//! note). Consumers requesting the `crdt-consumer-full` world do
//! not resolve against this provider.
//!
//! # Counter shape
//!
//! yrs has no native counter CRDT. The [`SubCap::Counter`] coverage
//! is provided by a positive-negative counter (PN-counter) modelled
//! on a single `YMap`: each peer writes only its own
//! `pos:<client-id>` / `neg:<client-id>` key pair, so the map's
//! LWW-per-key semantics degenerate to the monotonic accumulator
//! each PN-counter peer owns and `sum(pos) - sum(neg)` is the total.
//! Adversarial overflow saturates at `i64::MAX` / `i64::MIN` rather
//! than panicking.
//!
//! [`SubCap::Doc`]: wasmos_crdt_provider::SubCap::Doc
//! [`SubCap::Map`]: wasmos_crdt_provider::SubCap::Map
//! [`SubCap::Array`]: wasmos_crdt_provider::SubCap::Array
//! [`SubCap::Text`]: wasmos_crdt_provider::SubCap::Text
//! [`SubCap::Counter`]: wasmos_crdt_provider::SubCap::Counter
//! [`SubCap::Set`]: wasmos_crdt_provider::SubCap::Set
//! [`SubCap::Awareness`]: wasmos_crdt_provider::SubCap::Awareness
//! [`SubCap::Tree`]: wasmos_crdt_provider::SubCap::Tree
//! [`SubCap::MovableList`]: wasmos_crdt_provider::SubCap::MovableList

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use rand::RngCore;
use semver::Version;
use yrs::sync::Awareness;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{ClientID, Doc, Options, ReadTxn, StateVector, Transact, Update};

use wasmos_crdt_provider::{
    ChangeEvent, CrdtArray, CrdtAwareness, CrdtCounter, CrdtDocument, CrdtMap, CrdtProvider,
    CrdtSet, CrdtText, SubCap,
};
use wasmos_crdt_types::{CrdtError, DocConfig, FramedDelta, Path};

mod awareness;
mod containers;
mod events;
mod value;

use awareness::{decode_client_id, encode_client_id, SharedAwareness, YrsAwarenessAdapter};
use containers::{
    YrsArrayAdapter, YrsCounterAdapter, YrsMapAdapter, YrsSetAdapter, YrsTextAdapter,
};
use events::Observers;

/// Stable provider id. Stamped into every framed delta / snapshot;
/// changing it in place is a wire-breaking release.
pub const PROVIDER_ID: &str = "yrs";

/// Sub-caps this provider covers. See the crate docs for the
/// deliberate omissions.
pub const IMPLEMENTS: &[SubCap] = &[
    SubCap::Doc,
    SubCap::Map,
    SubCap::Array,
    SubCap::Text,
    SubCap::Counter,
    SubCap::Set,
    SubCap::Awareness,
];

// --- Provider -------------------------------------------------------

/// The yrs backend factory.
#[derive(Debug, Default, Clone)]
pub struct YrsProvider {
    open_docs: Arc<Mutex<HashSet<String>>>,
}

impl YrsProvider {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl CrdtProvider for YrsProvider {
    fn id(&self) -> &str {
        PROVIDER_ID
    }

    fn version(&self) -> Version {
        env!("CARGO_PKG_VERSION")
            .parse::<Version>()
            .expect("crate version is a valid semver at build time")
    }

    fn implements(&self) -> &'static [SubCap] {
        IMPLEMENTS
    }

    fn open(&self, config: DocConfig) -> Result<Box<dyn CrdtDocument>, CrdtError> {
        // `config.bootstrap` is accepted-and-ignored here: yrs's
        // root-container identity is name-derived
        // (`get_or_insert_map("nodes")` yields the same container on
        // every peer), so the concurrent-plant hazard the flag
        // addresses does not apply. See design §7.1 and the Automerge
        // provider for the backend where the flag surfaces as a
        // warning.

        if let Some(pinned) = &config.provider_id {
            if pinned != PROVIDER_ID {
                return Err(CrdtError::ProviderMismatch {
                    expected: pinned.clone(),
                    observed: PROVIDER_ID.to_string(),
                });
            }
        }

        {
            let mut open = self
                .open_docs
                .lock()
                .map_err(|e| CrdtError::Io(format!("open-registry lock poisoned: {e}")))?;
            if !open.insert(config.document_id.clone()) {
                return Err(CrdtError::AlreadyOpen(config.document_id.clone()));
            }
        }

        let client_id = match &config.peer_id {
            Some(raw) => decode_client_id(raw)?,
            None => mint_client_id(),
        };
        let doc = Doc::with_options(Options {
            client_id,
            ..Options::default()
        });
        let peer_id_bytes = encode_client_id(client_id);

        // Awareness owns a clone of the same doc — yrs's Doc is
        // `#[repr(transparent)]` over an internally-shared store,
        // so clones observe the same document state.
        let awareness: SharedAwareness = Arc::new(Mutex::new(Awareness::new(doc.clone())));

        Ok(Box::new(YrsDocument {
            doc,
            awareness,
            document_id: config.document_id,
            peer_id_bytes,
            open_registry: Arc::clone(&self.open_docs),
            // Fine-grained observer registry — see `events` module
            // for the per-container-on-open shape and the caveat
            // about containers the caller has never opened.
            observers: Observers::new(),
        }))
    }
}

/// Mint a random 53-bit `ClientID`. Non-zero for the same reason the
/// Loro provider avoids zero — a zero id in some yjs implementations
/// is treated as "unset".
fn mint_client_id() -> ClientID {
    let mut rng = rand::thread_rng();
    let mask = (1u64 << 53) - 1;
    let candidate = loop {
        let v = rng.next_u64() & mask;
        if v != 0 {
            break v;
        }
    };
    ClientID::new(candidate)
}

// --- Document -------------------------------------------------------

/// A live yrs-backed CRDT document. Awareness sits alongside the doc
/// so `open_awareness` returns a handle that shares the local
/// awareness state across calls.
pub struct YrsDocument {
    doc: Doc,
    awareness: SharedAwareness,
    document_id: String,
    peer_id_bytes: Vec<u8>,
    open_registry: Arc<Mutex<HashSet<String>>>,
    /// Per-root-container observer registry. Populated lazily by
    /// `open_map` / `open_array` / `open_text` / `open_set` — the
    /// first open on a given root installs an observer that pushes
    /// [`ChangeEvent`]s into the shared pending buffer.
    observers: Observers,
}

impl Drop for YrsDocument {
    fn drop(&mut self) {
        if let Ok(mut open) = self.open_registry.lock() {
            open.remove(&self.document_id);
        }
    }
}

impl CrdtDocument for YrsDocument {
    fn document_id(&self) -> &str {
        &self.document_id
    }

    fn provider_id(&self) -> &str {
        PROVIDER_ID
    }

    fn peer_id(&self) -> &[u8] {
        &self.peer_id_bytes
    }

    fn apply_delta(&mut self, bytes: &[u8]) -> Result<(), CrdtError> {
        let framed = FramedDelta::decode(bytes)?;
        if framed.provider_id != PROVIDER_ID {
            return Err(CrdtError::ProviderMismatch {
                expected: PROVIDER_ID.to_string(),
                observed: framed.provider_id.to_string(),
            });
        }
        let update = Update::decode_v2(framed.payload)
            .map_err(|e| CrdtError::InvalidDelta(format!("yrs update decode: {e}")))?;
        let mut txn = self.doc.transact_mut();
        txn.apply_update(update)
            .map_err(|e| CrdtError::InvalidDelta(format!("yrs apply_update: {e}")))
    }

    fn export_state(&self) -> Vec<u8> {
        let txn = self.doc.transact();
        let payload = txn.encode_state_as_update_v2(&StateVector::default());
        FramedDelta::encode(PROVIDER_ID, &payload)
    }

    fn export_delta_since(&self, state_vector: &[u8]) -> Vec<u8> {
        // Same policy as the Loro provider: accept both framed and
        // raw state-vectors on input. Framed bytes from a different
        // provider surface an empty framed payload (a peer will
        // reject on apply_delta) rather than throwing here — the
        // caller of export_delta_since is us, and the mismatch is
        // caught downstream by the receiving peer.
        let raw_sv = match FramedDelta::decode(state_vector) {
            Ok(f) if f.provider_id == PROVIDER_ID => f.payload.to_vec(),
            Ok(_) => return FramedDelta::encode(PROVIDER_ID, &[]),
            Err(_) => state_vector.to_vec(),
        };
        let Ok(sv) = StateVector::decode_v2(&raw_sv) else {
            return FramedDelta::encode(PROVIDER_ID, &[]);
        };
        let txn = self.doc.transact();
        let payload = txn.encode_state_as_update_v2(&sv);
        FramedDelta::encode(PROVIDER_ID, &payload)
    }

    fn state_vector(&self) -> Vec<u8> {
        let txn = self.doc.transact();
        let raw = txn.state_vector().encode_v2();
        FramedDelta::encode(PROVIDER_ID, &raw)
    }

    fn take_pending_changes(&mut self) -> Vec<ChangeEvent> {
        // Drain the buffer the per-root-container observers populate.
        // A poisoned mutex (from a callback panic) is treated as "no
        // changes this round" — the next call will observe the fresh
        // state as soon as new events arrive. See `events` module for
        // the observer-flavour translation table and the caveat about
        // containers this side has never opened.
        //
        // Text splice `deleted` / `inserted_len` units are in the
        // doc's `OffsetKind` (default: UTF-8 bytes). This differs
        // from the Loro provider's Unicode-scalar semantics; the
        // difference is documented on the design's §12.1 change-log
        // entry.
        self.observers
            .pending
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    fn open_map(&mut self, at: Path) -> Result<Box<dyn CrdtMap + '_>, CrdtError> {
        Ok(Box::new(YrsMapAdapter::open(
            self.doc.clone(),
            at,
            &self.observers,
        )?))
    }

    fn open_array(&mut self, at: Path) -> Result<Box<dyn CrdtArray + '_>, CrdtError> {
        Ok(Box::new(YrsArrayAdapter::open(
            self.doc.clone(),
            at,
            &self.observers,
        )?))
    }

    fn open_text(&mut self, at: Path) -> Result<Box<dyn CrdtText + '_>, CrdtError> {
        Ok(Box::new(YrsTextAdapter::open(
            self.doc.clone(),
            at,
            &self.observers,
        )?))
    }

    fn open_set(&mut self, at: Path) -> Result<Box<dyn CrdtSet + '_>, CrdtError> {
        Ok(Box::new(YrsSetAdapter::open(
            self.doc.clone(),
            at,
            &self.observers,
        )?))
    }

    fn open_counter(&mut self, at: Path) -> Result<Box<dyn CrdtCounter + '_>, CrdtError> {
        Ok(Box::new(YrsCounterAdapter::open(
            self.doc.clone(),
            at,
            &self.observers,
        )?))
    }

    fn open_awareness(&mut self) -> Result<Box<dyn CrdtAwareness + '_>, CrdtError> {
        Ok(Box::new(YrsAwarenessAdapter::new(Arc::clone(
            &self.awareness,
        ))))
    }

    // open_tree / open_movable_list — the default impls returning
    // MissingGrant are the correct answer here.
}

// yrs's `Doc` and y-sync's `Awareness` both carry manual
// `unsafe impl Send + Sync` upstream (see yrs 0.27 doc.rs and
// y-sync 0.4 awareness.rs). That is why `YrsDocument` — which
// only holds these + the mutex/registry Send types — satisfies
// the `CrdtDocument: Send` bound without any local unsafe.

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_crdt_types::{BootstrapMode, Value};

    fn provider() -> YrsProvider {
        YrsProvider::new()
    }

    #[test]
    fn identity_and_pinning() {
        let p = provider();
        let doc = p
            .open(DocConfig {
                document_id: "d".into(),
                provider_id: Some("yrs".into()),
                peer_id: None,
                // Bootstrap posture is a no-op on yrs (root name =
                // identity); the open must still succeed with any
                // variant set.
                bootstrap: BootstrapMode::Seed,
            })
            .unwrap();
        assert_eq!(doc.document_id(), "d");
        assert_eq!(doc.provider_id(), "yrs");
        assert_eq!(doc.peer_id().len(), 8);
    }

    #[test]
    #[allow(clippy::err_expect)]
    fn wrong_provider_id_rejected() {
        let p = provider();
        let err = p
            .open(DocConfig {
                document_id: "d".into(),
                provider_id: Some("loro".into()),
                peer_id: None,
                ..Default::default()
            })
            .err()
            .expect("expected error");
        match err {
            CrdtError::ProviderMismatch { expected, observed } => {
                assert_eq!(expected, "loro");
                assert_eq!(observed, "yrs");
            }
            other => panic!("expected ProviderMismatch, got {other:?}"),
        }
    }

    #[test]
    #[allow(clippy::err_expect)]
    fn already_open_rejected() {
        let p = provider();
        let _first = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let err = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .err()
            .expect("expected error");
        assert!(matches!(err, CrdtError::AlreadyOpen(id) if id == "d"));
    }

    #[test]
    fn map_basic_roundtrip() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let mut m = doc.open_map(vec!["m".into()]).unwrap();
        m.set("k", Value::S64(42)).unwrap();
        m.set("s", Value::String("hi".into())).unwrap();
        assert_eq!(m.get("k"), Some(Value::S64(42)));
        assert_eq!(m.get("s"), Some(Value::String("hi".into())));
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn counter_opens_ok_and_starts_at_zero() {
        // Counter is now covered via a PN-counter modelled on YMap.
        // The `MissingGrant` path stays for tree / movable-list; the
        // matching assertions live below.
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let c = doc.open_counter(vec!["c".into()]).unwrap();
        assert_eq!(c.value(), 0);
    }

    #[test]
    fn counter_increment_and_decrement_roundtrip() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let mut c = doc.open_counter(vec!["c".into()]).unwrap();
        c.increment(5).unwrap();
        c.decrement(2).unwrap();
        assert_eq!(c.value(), 3);
        c.decrement(10).unwrap();
        assert_eq!(c.value(), -7);
    }

    #[test]
    #[allow(clippy::err_expect)]
    fn tree_reports_missing_grant() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let err = doc
            .open_tree(vec!["t".into()])
            .err()
            .expect("expected error");
        assert!(matches!(err, CrdtError::MissingGrant(_)));
    }

    #[test]
    #[allow(clippy::err_expect)]
    fn movable_list_reports_missing_grant() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let err = doc
            .open_movable_list(vec!["m".into()])
            .err()
            .expect("expected error");
        assert!(matches!(err, CrdtError::MissingGrant(_)));
    }

    #[test]
    fn awareness_is_covered() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let mut a = doc.open_awareness().unwrap();
        a.set_local("cursor", b"5").unwrap();
        // Our own peer-id should appear in `peers()` after we set
        // some local state.
        assert!(!a.peers().is_empty());
    }

    #[test]
    fn nested_map_at_two_levels() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        {
            let mut m = doc.open_map(vec!["outer".into(), "inner".into()]).unwrap();
            m.set("k", Value::S64(9)).unwrap();
        }
        let m2 = doc.open_map(vec!["outer".into(), "inner".into()]).unwrap();
        assert_eq!(m2.get("k"), Some(Value::S64(9)));
    }

    #[test]
    fn nested_array_inside_nested_map() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        {
            let mut a = doc
                .open_array(vec!["root".into(), "mid".into(), "items".into()])
                .unwrap();
            a.push(Value::String("first".into())).unwrap();
            a.push(Value::S64(2)).unwrap();
        }
        let a2 = doc
            .open_array(vec!["root".into(), "mid".into(), "items".into()])
            .unwrap();
        assert_eq!(a2.len(), 2);
        assert_eq!(a2.get(0), Some(Value::String("first".into())));
        assert_eq!(a2.get(1), Some(Value::S64(2)));
    }

    #[test]
    #[allow(clippy::err_expect)]
    fn kind_mismatch_at_terminal_returns_invalid_path() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        {
            let _m = doc.open_map(vec!["root".into(), "child".into()]).unwrap();
        }
        let err = doc
            .open_array(vec!["root".into(), "child".into()])
            .err()
            .expect("expected InvalidPath for kind mismatch");
        let msg = match err {
            CrdtError::InvalidPath(msg) => msg,
            other => panic!("expected InvalidPath, got {other:?}"),
        };
        assert!(
            msg.contains("Map") && msg.contains("Array"),
            "message should name both kinds; got {msg:?}"
        );
    }

    #[test]
    #[allow(clippy::err_expect)]
    fn kind_mismatch_at_intermediate_returns_invalid_path() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        {
            let mut root = doc.open_map(vec!["root".into()]).unwrap();
            root.set("leaf", Value::S64(1)).unwrap();
        }
        let err = doc
            .open_map(vec!["root".into(), "leaf".into(), "deeper".into()])
            .err()
            .expect("expected InvalidPath for scalar intermediate");
        assert!(matches!(err, CrdtError::InvalidPath(msg) if msg.contains("scalar")));
    }

    #[test]
    #[allow(clippy::err_expect)]
    fn empty_path_rejected() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let err = doc.open_map(Vec::new()).err().expect("expected error");
        assert!(matches!(err, CrdtError::InvalidPath(_)));
    }

    #[test]
    #[allow(clippy::err_expect)]
    fn set_container_value_rejected() {
        // Parity with the Loro provider — inserting a Value::Container
        // is rejected as InvalidPath. Reference semantics for
        // pre-existing containers are deferred past 0.1 (see design
        // §12.2).
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let mut m = doc.open_map(vec!["m".into()]).unwrap();
        let err = m
            .set(
                "x",
                Value::Container(wasmos_crdt_types::ContainerRef {
                    path: vec!["m".into(), "x".into()],
                    kind: wasmos_crdt_types::ContainerKind::Map,
                }),
            )
            .err()
            .expect("expected error");
        assert!(matches!(err, CrdtError::InvalidPath(_)));
    }

    #[test]
    fn implements_matches_documented_sub_caps() {
        let p = provider();
        let covered: HashSet<_> = p.implements().iter().copied().collect();
        for cap in [
            SubCap::Doc,
            SubCap::Map,
            SubCap::Array,
            SubCap::Text,
            SubCap::Counter,
            SubCap::Set,
            SubCap::Awareness,
        ] {
            assert!(covered.contains(&cap), "yrs should cover {cap}");
        }
        for cap in [SubCap::Tree, SubCap::MovableList] {
            assert!(!covered.contains(&cap), "yrs should NOT cover {cap}");
        }
    }
}
