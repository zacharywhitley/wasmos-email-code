//! Loro backend for the `wasmos:crdt@0.1.0` capability.
//!
//! First provider per design §11 rollout. Covers the baseline
//! sub-caps [`SubCap::Doc`], [`SubCap::Map`], [`SubCap::Array`],
//! [`SubCap::Text`], [`SubCap::Counter`], [`SubCap::Set`], plus the
//! extensions [`SubCap::Tree`] and [`SubCap::MovableList`].
//! [`SubCap::Awareness`] is not covered — Loro has no awareness
//! protocol; that sub-cap is served by `wasmos-crdt-yrs-provider`.
//!
//! [`SubCap::Doc`]: wasmos_crdt_provider::SubCap::Doc
//! [`SubCap::Map`]: wasmos_crdt_provider::SubCap::Map
//! [`SubCap::Array`]: wasmos_crdt_provider::SubCap::Array
//! [`SubCap::Text`]: wasmos_crdt_provider::SubCap::Text
//! [`SubCap::Counter`]: wasmos_crdt_provider::SubCap::Counter
//! [`SubCap::Set`]: wasmos_crdt_provider::SubCap::Set
//! [`SubCap::Tree`]: wasmos_crdt_provider::SubCap::Tree
//! [`SubCap::MovableList`]: wasmos_crdt_provider::SubCap::MovableList
//! [`SubCap::Awareness`]: wasmos_crdt_provider::SubCap::Awareness

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use loro::{ExportMode, LoroDoc};
use rand::RngCore;
use semver::Version;
use wasmos_crdt_provider::{
    ChangeEvent, CrdtArray, CrdtCounter, CrdtDocument, CrdtMap, CrdtMovableList, CrdtProvider,
    CrdtSet, CrdtText, CrdtTree, SubCap,
};
use wasmos_crdt_types::{CrdtError, DocConfig, FramedDelta, Path};

mod containers;
mod events;
mod value;

use containers::{
    LoroArrayAdapter, LoroCounterAdapter, LoroMapAdapter, LoroMovableListAdapter, LoroSetAdapter,
    LoroTextAdapter, LoroTreeAdapter,
};
use events::PendingBuffer;

/// Stable provider id. Stamped into every framed delta / snapshot;
/// changing it in place is a wire-breaking release.
pub const PROVIDER_ID: &str = "loro";

/// Sub-caps this provider covers. Kept as a top-level `const` so the
/// wasmos-graph resolver can inspect it without opening a document.
pub const IMPLEMENTS: &[SubCap] = &[
    SubCap::Doc,
    SubCap::Map,
    SubCap::Array,
    SubCap::Text,
    SubCap::Counter,
    SubCap::Set,
    SubCap::Tree,
    SubCap::MovableList,
];

/// The Loro backend factory.
#[derive(Debug, Default, Clone)]
pub struct LoroProvider {
    /// Shared open-document registry. Enforces the design §12.5
    /// "one handle per (instance, document-id)" rule across every
    /// document minted by this provider.
    open_docs: Arc<Mutex<HashSet<String>>>,
}

impl LoroProvider {
    /// Fresh provider with an empty open-document registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl CrdtProvider for LoroProvider {
    fn id(&self) -> &str {
        PROVIDER_ID
    }

    fn version(&self) -> Version {
        // Track the crate's own version, not Loro's. When Loro's
        // wire format bumps, we still stamp `loro` as the provider
        // id but this version moves. Consumers watching the audit
        // stream see the actual crate producing the bytes.
        env!("CARGO_PKG_VERSION")
            .parse::<Version>()
            .expect("crate version is a valid semver at build time")
    }

    fn implements(&self) -> &'static [SubCap] {
        IMPLEMENTS
    }

    fn open(&self, config: DocConfig) -> Result<Box<dyn CrdtDocument>, CrdtError> {
        // `config.bootstrap` is accepted-and-ignored here: Loro's
        // root-container identity is name-derived (`get_map("nodes")`
        // yields the same container-id on every peer), so the
        // concurrent-plant hazard the flag addresses does not apply.
        // See design §7.1 and the Automerge provider for the
        // backend where the flag surfaces as a warning.

        // Enforce provider-pin: if the caller supplied a provider-id,
        // it must match this provider before we allocate anything.
        if let Some(pinned) = &config.provider_id {
            if pinned != PROVIDER_ID {
                return Err(CrdtError::ProviderMismatch {
                    expected: pinned.clone(),
                    observed: PROVIDER_ID.to_string(),
                });
            }
        }

        // Enforce single-open per (instance, document-id).
        {
            let mut open = self
                .open_docs
                .lock()
                .map_err(|e| CrdtError::Io(format!("open-registry lock poisoned: {e}")))?;
            if !open.insert(config.document_id.clone()) {
                return Err(CrdtError::AlreadyOpen(config.document_id.clone()));
            }
        }

        // Instantiate. `LoroDoc::new` picks a random peer-id if we
        // don't override — but we want deterministic control over
        // that value so it round-trips through the interface.
        let doc = LoroDoc::new();
        let peer_id_u64 = match &config.peer_id {
            Some(raw) => decode_peer_id(raw)?,
            None => mint_peer_id(),
        };
        doc.set_peer_id(peer_id_u64)
            .map_err(|e| CrdtError::Io(format!("loro set_peer_id({peer_id_u64}) failed: {e}")))?;

        // Wire the root subscription BEFORE handing the doc out so
        // every subsequent mutation (local or imported) shows up in
        // the pending buffer. The Subscription handle lives on the
        // document struct — dropping the document unsubscribes.
        let (pending, root_sub) = events::subscribe(&doc);

        Ok(Box::new(LoroDocument {
            doc,
            document_id: config.document_id,
            peer_id_bytes: encode_peer_id(peer_id_u64),
            open_registry: Arc::clone(&self.open_docs),
            pending,
            _root_sub: root_sub,
        }))
    }
}

/// Loro's peer-id is a `u64` (design §12.4 documents this). The WIT
/// wire type is `list<u8>`; we encode LE, decode LE. An 8-byte slice
/// is required.
fn encode_peer_id(pid: u64) -> Vec<u8> {
    pid.to_le_bytes().to_vec()
}

fn decode_peer_id(raw: &[u8]) -> Result<u64, CrdtError> {
    let bytes: [u8; 8] = raw.try_into().map_err(|_| {
        CrdtError::InvalidDelta(format!(
            "loro peer-id must be 8 bytes (u64 LE); got {} byte(s)",
            raw.len()
        ))
    })?;
    Ok(u64::from_le_bytes(bytes))
}

/// Loro accepts any non-zero `u64` as a peer-id. We stay in the
/// low-32-bit range so the value fits comfortably in JS `Number`
/// consumers (some browser-side loro tooling still uses it) and
/// avoid the zero sentinel that Loro reserves for "unset".
fn mint_peer_id() -> u64 {
    let mut rng = rand::thread_rng();
    let candidate = loop {
        let v = rng.next_u32();
        if v != 0 {
            break v;
        }
    };
    u64::from(candidate)
}

// --- Document -------------------------------------------------------

/// A live Loro-backed CRDT document. Framing lives here — the raw
/// Loro payload is wrapped with the crate-wide `WMCRDT01` magic and
/// this provider's id (design §7) on every export, and unwrapped +
/// mismatch-checked on every import.
struct LoroDocument {
    doc: LoroDoc,
    document_id: String,
    peer_id_bytes: Vec<u8>,
    open_registry: Arc<Mutex<HashSet<String>>>,
    /// Shared buffer the root-subscription callback pushes into and
    /// [`Self::take_pending_changes`] drains.
    pending: PendingBuffer,
    /// Root subscription handle. Dropping it unsubscribes the
    /// callback; we keep it alive for the document's lifetime so
    /// events keep flowing into `pending`. The underscore signals
    /// "held for RAII, never read".
    _root_sub: loro::Subscription,
}

impl Drop for LoroDocument {
    fn drop(&mut self) {
        // Best-effort registry cleanup. A poisoned mutex here just
        // means the process is already unwinding; leaving the entry
        // in the set is safe (the process going away is the fastest
        // way for the id to become available again anyway).
        if let Ok(mut open) = self.open_registry.lock() {
            open.remove(&self.document_id);
        }
    }
}

impl LoroDocument {
    /// Serialise the current version vector as bytes for exporting a
    /// delta or handing to a peer.
    fn state_vv_bytes(&self) -> Vec<u8> {
        self.doc.state_vv().encode()
    }
}

impl CrdtDocument for LoroDocument {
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
        self.doc
            .import(framed.payload)
            .map(|_status| ())
            .map_err(|e| CrdtError::InvalidDelta(format!("loro import failed: {e}")))
    }

    fn export_state(&self) -> Vec<u8> {
        // Loro cannot fail on Snapshot export in normal operation;
        // if it does, we surface an empty framed payload — the peer
        // will decode the frame and see an empty inner blob, which
        // Loro's import treats as a no-op. The design's audit path
        // (§9) will surface the io error if we log one at this
        // provider-crate level in a follow-up.
        let payload = self.doc.export(ExportMode::Snapshot).unwrap_or_default();
        FramedDelta::encode(PROVIDER_ID, &payload)
    }

    fn export_delta_since(&self, state_vector: &[u8]) -> Vec<u8> {
        // We accept both framed and raw state-vectors on input — a
        // peer that just persisted `state_vector()` bytes hands the
        // framed form back; a same-provider peer may hand raw bytes
        // from its own Loro. Decode-if-framed keeps both paths
        // working.
        let raw_vv = match FramedDelta::decode(state_vector) {
            Ok(f) if f.provider_id == PROVIDER_ID => Cow::Borrowed(f.payload),
            Ok(_) => return FramedDelta::encode(PROVIDER_ID, &[]),
            Err(_) => Cow::Borrowed(state_vector),
        };
        let Ok(vv) = loro::VersionVector::decode(&raw_vv) else {
            return FramedDelta::encode(PROVIDER_ID, &[]);
        };
        let payload = self
            .doc
            .export(ExportMode::Updates {
                from: Cow::Borrowed(&vv),
            })
            .unwrap_or_default();
        FramedDelta::encode(PROVIDER_ID, &payload)
    }

    fn state_vector(&self) -> Vec<u8> {
        // Frame it so a cross-provider hand-off fails fast on the
        // other side rather than producing garbage deltas.
        let raw = self.state_vv_bytes();
        FramedDelta::encode(PROVIDER_ID, &raw)
    }

    fn take_pending_changes(&mut self) -> Vec<ChangeEvent> {
        // Drain the buffer the `subscribe_root` callback populates.
        // See `events` module for the DiffEvent → ChangeEvent
        // translation table.
        //
        // A poisoned mutex here (from a callback panic) is treated
        // as "no changes to hand out this round" — a subsequent
        // call will observe the fresh state naturally once new
        // events arrive.
        self.pending
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    fn open_map(&mut self, at: Path) -> Result<Box<dyn CrdtMap + '_>, CrdtError> {
        Ok(Box::new(LoroMapAdapter::open(&self.doc, at)?))
    }

    fn open_array(&mut self, at: Path) -> Result<Box<dyn CrdtArray + '_>, CrdtError> {
        Ok(Box::new(LoroArrayAdapter::open(&self.doc, at)?))
    }

    fn open_text(&mut self, at: Path) -> Result<Box<dyn CrdtText + '_>, CrdtError> {
        Ok(Box::new(LoroTextAdapter::open(&self.doc, at)?))
    }

    fn open_counter(&mut self, at: Path) -> Result<Box<dyn CrdtCounter + '_>, CrdtError> {
        Ok(Box::new(LoroCounterAdapter::open(&self.doc, at)?))
    }

    fn open_set(&mut self, at: Path) -> Result<Box<dyn CrdtSet + '_>, CrdtError> {
        Ok(Box::new(LoroSetAdapter::open(&self.doc, at)?))
    }

    fn open_tree(&mut self, at: Path) -> Result<Box<dyn CrdtTree + '_>, CrdtError> {
        Ok(Box::new(LoroTreeAdapter::open(&self.doc, at)?))
    }

    fn open_movable_list(&mut self, at: Path) -> Result<Box<dyn CrdtMovableList + '_>, CrdtError> {
        Ok(Box::new(LoroMovableListAdapter::open(&self.doc, at)?))
    }

    // open_awareness — Loro has no awareness protocol; the default
    // impl returning MissingGrant is the correct answer here.
}

#[cfg(test)]
// Tests use `.err().expect(...)` on `Result<Box<dyn CrdtDocument>, _>`
// and similar because the boxed trait objects do not implement
// `Debug`, which `.unwrap_err()` needs. Adding `Debug` to the trait
// surface is a wide change; keeping the local pattern here is
// cleaner.
#[allow(clippy::err_expect)]
mod tests {
    use super::*;
    use wasmos_crdt_types::{BootstrapMode, Value};

    fn provider() -> LoroProvider {
        LoroProvider::new()
    }

    #[test]
    fn identity_and_pinning() {
        let p = provider();
        let doc = p
            .open(DocConfig {
                document_id: "d".into(),
                provider_id: Some("loro".into()),
                peer_id: None,
                // Bootstrap posture is a no-op on Loro (root name =
                // identity); the open must still succeed with any
                // variant set.
                bootstrap: BootstrapMode::Seed,
            })
            .unwrap();
        assert_eq!(doc.document_id(), "d");
        assert_eq!(doc.provider_id(), "loro");
        assert_eq!(doc.peer_id().len(), 8);
    }

    #[test]
    fn wrong_provider_id_rejected() {
        let p = provider();
        let err = p
            .open(DocConfig {
                document_id: "d".into(),
                provider_id: Some("yrs".into()),
                peer_id: None,
                ..Default::default()
            })
            .err()
            .expect("expected error");
        match err {
            CrdtError::ProviderMismatch { expected, observed } => {
                assert_eq!(expected, "yrs");
                assert_eq!(observed, "loro");
            }
            other => panic!("expected ProviderMismatch, got {other:?}"),
        }
    }

    #[test]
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
    fn reopen_after_drop_ok() {
        let p = provider();
        let first = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        drop(first);
        let _second = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .expect("reopen after drop should succeed");
    }

    #[test]
    fn peer_id_round_trip() {
        let p = provider();
        let raw_peer = [7u8, 0, 0, 0, 0, 0, 0, 0];
        let doc = p
            .open(DocConfig {
                document_id: "d".into(),
                provider_id: None,
                peer_id: Some(raw_peer.to_vec()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(doc.peer_id(), &raw_peer[..]);
    }

    #[test]
    fn wrong_length_peer_id_rejected() {
        let p = provider();
        let err = p
            .open(DocConfig {
                document_id: "d".into(),
                provider_id: None,
                peer_id: Some(vec![1, 2, 3]),
                ..Default::default()
            })
            .err()
            .expect("expected error");
        assert!(matches!(err, CrdtError::InvalidDelta(_)));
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
        let mut m = doc.open_map(vec!["users".into()]).unwrap();
        m.set("alice", Value::S64(42)).unwrap();
        m.set("bob", Value::String("hi".into())).unwrap();
        assert_eq!(m.get("alice"), Some(Value::S64(42)));
        assert_eq!(m.get("bob"), Some(Value::String("hi".into())));
        assert_eq!(m.len(), 2);
        m.delete("alice").unwrap();
        assert!(m.get("alice").is_none());
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn set_container_value_rejected() {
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
    fn nested_map_at_two_levels() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        // Auto-create intermediate + terminal on first open.
        {
            let mut m = doc.open_map(vec!["outer".into(), "inner".into()]).unwrap();
            m.set("k", Value::S64(7)).unwrap();
        }
        // Reopen the same nested path — must see the stored value.
        let m2 = doc.open_map(vec!["outer".into(), "inner".into()]).unwrap();
        assert_eq!(m2.get("k"), Some(Value::S64(7)));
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
    fn kind_mismatch_at_terminal_returns_invalid_path() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        // Create the terminal as a map first.
        {
            let _m = doc.open_map(vec!["root".into(), "child".into()]).unwrap();
        }
        // Then request the same slot as an array — must fail with a
        // kind-mismatch InvalidPath, not silently reinterpret.
        let err = doc
            .open_array(vec!["root".into(), "child".into()])
            .err()
            .expect("expected InvalidPath for kind mismatch at terminal");
        let msg = match err {
            CrdtError::InvalidPath(msg) => msg,
            other => panic!("expected InvalidPath, got {other:?}"),
        };
        assert!(
            msg.contains("Array") && msg.contains("Map"),
            "message should name both kinds; got {msg:?}"
        );
    }

    #[test]
    fn kind_mismatch_at_intermediate_returns_invalid_path() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        // Seed the intermediate as an array container under the root.
        {
            let mut root = doc.open_map(vec!["root".into()]).unwrap();
            // Set a scalar at "leaf" — walking into it as a map must
            // fail (intermediates must be Maps).
            root.set("leaf", Value::S64(1)).unwrap();
        }
        let err = doc
            .open_map(vec!["root".into(), "leaf".into(), "deeper".into()])
            .err()
            .expect("expected InvalidPath for scalar intermediate");
        assert!(matches!(err, CrdtError::InvalidPath(msg) if msg.contains("scalar")));
    }

    #[test]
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
    fn implements_covers_documented_sub_caps() {
        let p = provider();
        let covered: HashSet<_> = p.implements().iter().copied().collect();
        for cap in [
            SubCap::Doc,
            SubCap::Map,
            SubCap::Array,
            SubCap::Text,
            SubCap::Counter,
            SubCap::Set,
            SubCap::Tree,
            SubCap::MovableList,
        ] {
            assert!(covered.contains(&cap), "loro should cover {cap}");
        }
        assert!(!covered.contains(&SubCap::Awareness));
    }

    #[test]
    fn version_parses() {
        let p = provider();
        let v = p.version();
        assert_eq!(v.major, 0);
        assert_eq!(v.minor, 1);
    }
}
