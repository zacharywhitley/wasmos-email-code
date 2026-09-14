//! `crdts` (rust-crdt) backend for the `wasmos:crdt@0.1.0` capability.
//!
//! Fourth provider per design §11 rollout. Deliberately narrow:
//! covers [`SubCap::Doc`], [`SubCap::Counter`], and [`SubCap::Set`]
//! only — no map / array / text / tree / movable-list / awareness.
//! Justification (design §11 P4): some workloads want a bare
//! PN-counter or OR-set and shouldn't pay the document-model tax the
//! richer providers carry.
//!
//! # Wire shape
//!
//! rust-crdt is a **state-based** CRDT library — every primitive
//! implements [`crdts::CvRDT`] with a total `merge(&mut self, other)`.
//! We expose the full document state as the wire payload:
//!
//! * [`CrdtDocument::export_state`] serialises the entire in-memory
//!   `DocState` as bincode (with `DefaultOptions` — varint integer
//!   encoding), frames it under the crate-wide `WMCRDT01` magic +
//!   this provider's id, and returns those bytes. See the
//!   `bincode_opts` doc-comment inside the crate for why varint
//!   bincode is picked over both fixint bincode and serde_json.
//! * [`CrdtDocument::apply_delta`] decodes the frame, checks the
//!   provider stamp, deserialises the `DocState`, and merges each
//!   named primitive into its local counterpart. `merge` is
//!   commutative, associative, and idempotent, so re-applying the
//!   same bytes is a safe no-op.
//! * [`CrdtDocument::export_delta_since`] returns the same bytes as
//!   [`CrdtDocument::export_state`]. State-based CRDTs have no cheap
//!   delta form without dot-context tracking; the `state_vector`
//!   argument is documented as ignored here.
//! * [`CrdtDocument::state_vector`] returns an empty framed payload.
//!   There is nothing meaningful for a peer to compare against —
//!   every export is a full state — and framing it keeps the
//!   cross-provider mismatch check uniform.
//!
//! # Peer identity
//!
//! rust-crdt is generic over an [`crdts::Actor`] type. We fix
//! `Actor = u64` for every primitive this provider exposes, matching
//! the Loro provider's peer-id shape. The WIT `list<u8>` peer-id
//! wire form is 8 bytes little-endian; a caller supplying a peer-id
//! of any other length is rejected.
//!
//! [`SubCap::Doc`]: wasmos_crdt_provider::SubCap::Doc
//! [`SubCap::Counter`]: wasmos_crdt_provider::SubCap::Counter
//! [`SubCap::Set`]: wasmos_crdt_provider::SubCap::Set

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use bincode::Options as _;
use crdts::{CvRDT, Orswot, PNCounter};
use rand::RngCore;
use semver::Version;
use serde::{Deserialize, Serialize};

use wasmos_crdt_provider::{ChangeEvent, CrdtCounter, CrdtDocument, CrdtProvider, CrdtSet, SubCap};
use wasmos_crdt_types::{CrdtError, DocConfig, FramedDelta, Path};

mod containers;
mod events;

use containers::{CrdtsCounterAdapter, CrdtsSetAdapter};
use events::PendingBuffer;

/// Stable provider id. Stamped into every framed delta / snapshot;
/// changing it in place is a wire-breaking release.
pub const PROVIDER_ID: &str = "crdts";

/// Sub-caps this provider covers. See the crate docs for the
/// deliberate omissions — everything except counter and set surfaces
/// [`CrdtError::MissingGrant`] via the trait's default methods.
pub const IMPLEMENTS: &[SubCap] = &[SubCap::Doc, SubCap::Counter, SubCap::Set];

/// bincode options: variable-length integer encoding + little-endian
/// byte order. Varint encoding is a large win here — a representative
/// medium workload (10 peers × 100 increments × 20 set entries) drops
/// from 8.8 KB (fixint bincode) or 6.7 KB (serde_json) to 2.6 KB
/// (varint bincode) because VClock entries store a `u64` counter that
/// varint-encodes to 1–2 bytes for typical values instead of the
/// full 8. `DefaultOptions::new()` gives us varint + LE.
fn bincode_opts() -> impl bincode::Options + Copy {
    bincode::DefaultOptions::new()
}

// --- Document state -------------------------------------------------

/// In-memory state carried across the wire on every `export_state`.
///
/// The two independent maps mirror rust-crdt's model — there is no
/// composite "document" type in the crate, so we keep the two
/// primitive kinds in separate maps addressed by their root name.
/// Colliding a counter name with a set name is legal and produces
/// two independent CRDTs at that name; callers should not do this
/// but the wire shape does not need a discriminator to remain
/// consistent.
///
/// `HashMap` (rather than `BTreeMap`) is fine here: the wire shape
/// does not need a deterministic byte ordering — peers merge state
/// regardless of iteration order, and the interior CRDT state
/// (`Orswot::entries` in particular) is itself a `HashMap`, so
/// picking `BTreeMap` on the outside would not produce a globally
/// deterministic encoding anyway.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(crate) struct DocState {
    pub(crate) counters: HashMap<String, PNCounter<u64>>,
    pub(crate) sets: HashMap<String, Orswot<String, u64>>,
}

// --- Provider -------------------------------------------------------

/// The rust-crdt backend factory.
#[derive(Debug, Default, Clone)]
pub struct CrdtsProvider {
    /// Shared open-document registry. Enforces the design §12.5
    /// "one handle per (instance, document-id)" rule across every
    /// document minted by this provider.
    open_docs: Arc<Mutex<HashSet<String>>>,
}

impl CrdtsProvider {
    /// Fresh provider with an empty open-document registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl CrdtProvider for CrdtsProvider {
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
        // `config.bootstrap` is accepted-and-ignored here: rust-crdt's
        // primitives (PNCounter, Orswot) are keyed by name at the
        // provider surface — there is no "root container" to plant
        // concurrently. See design §7.1 and the Automerge provider
        // for the backend where the flag surfaces as a warning.

        // Provider-pin: reject cross-provider requests before we
        // allocate anything.
        if let Some(pinned) = &config.provider_id {
            if pinned != PROVIDER_ID {
                return Err(CrdtError::ProviderMismatch {
                    expected: pinned.clone(),
                    observed: PROVIDER_ID.to_string(),
                });
            }
        }

        // Single-open per (instance, document-id).
        {
            let mut open = self
                .open_docs
                .lock()
                .map_err(|e| CrdtError::Io(format!("open-registry lock poisoned: {e}")))?;
            if !open.insert(config.document_id.clone()) {
                return Err(CrdtError::AlreadyOpen(config.document_id.clone()));
            }
        }

        let peer_id = match &config.peer_id {
            Some(raw) => decode_peer_id(raw)?,
            None => mint_peer_id(),
        };

        Ok(Box::new(CrdtsDocument {
            document_id: config.document_id,
            peer_id,
            peer_id_bytes: encode_peer_id(peer_id),
            open_registry: Arc::clone(&self.open_docs),
            state: DocState::default(),
            pending: events::new_buffer(),
        }))
    }
}

/// Encode the u64 actor as 8-byte little-endian for the WIT wire.
fn encode_peer_id(pid: u64) -> Vec<u8> {
    pid.to_le_bytes().to_vec()
}

/// Decode an 8-byte little-endian peer-id. Any other length is
/// rejected — the interface uses a fixed shape here to match Loro's.
fn decode_peer_id(raw: &[u8]) -> Result<u64, CrdtError> {
    let bytes: [u8; 8] = raw.try_into().map_err(|_| {
        CrdtError::InvalidDelta(format!(
            "crdts peer-id must be 8 bytes (u64 LE); got {} byte(s)",
            raw.len()
        ))
    })?;
    Ok(u64::from_le_bytes(bytes))
}

/// Mint a random non-zero peer-id. Zero is avoided so a stale
/// `Default::default()` doc-config that never set a peer never
/// collides with a legitimately-minted one.
fn mint_peer_id() -> u64 {
    let mut rng = rand::thread_rng();
    loop {
        let candidate = u64::from(rng.next_u32());
        if candidate != 0 {
            break candidate;
        }
    }
}

// --- Document -------------------------------------------------------

/// A live rust-crdt-backed CRDT document. Framing lives here — the
/// raw bincode-encoded `DocState` is wrapped with the crate-wide
/// `WMCRDT01` magic and this provider's id (design §7) on every
/// export, and unwrapped + mismatch-checked on every import.
pub struct CrdtsDocument {
    document_id: String,
    peer_id: u64,
    peer_id_bytes: Vec<u8>,
    open_registry: Arc<Mutex<HashSet<String>>>,
    state: DocState,
    /// Shared buffer of pending change-events. Local mutations
    /// (via the container adapters) push directly; `apply_delta`
    /// pushes reconstructed events by diffing pre/post state on
    /// each merged primitive. Drained by
    /// [`Self::take_pending_changes`]. See [`crate::events`] for
    /// the dual-path shape.
    pending: PendingBuffer,
}

impl Drop for CrdtsDocument {
    fn drop(&mut self) {
        // Best-effort registry cleanup — a poisoned mutex here just
        // means the process is unwinding; leaving the entry is safe.
        if let Ok(mut open) = self.open_registry.lock() {
            open.remove(&self.document_id);
        }
    }
}

impl CrdtDocument for CrdtsDocument {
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
        // An empty payload is a legal "nothing to merge" — this is
        // the shape `export_delta_since` returns for a peer that is
        // already up-to-date on the state-based wire. Treat it as a
        // no-op rather than a decode error.
        if framed.payload.is_empty() {
            return Ok(());
        }
        let incoming: DocState = bincode_opts()
            .deserialize(framed.payload)
            .map_err(|e| CrdtError::InvalidDelta(format!("bincode decode: {e}")))?;

        // Merge each named primitive. State-based merge is
        // commutative + associative + idempotent, so ordering and
        // repetition are safe. Around each merge we snapshot the
        // local primitive's read-view, merge, then diff — this is
        // the Path B (pre/post-state diff) branch of the
        // change-event surface; see [`crate::events`] for the
        // per-kind rules and coarseness caveats.
        for (name, other_counter) in incoming.counters {
            let local = self.state.counters.entry(name.clone()).or_default();
            let pre = events::counter_snapshot(local);
            local.merge(other_counter);
            let post = events::counter_snapshot(local);
            events::diff_counter(&self.pending, &name, &pre, &post);
        }
        for (name, other_set) in incoming.sets {
            let local = self.state.sets.entry(name.clone()).or_default();
            let pre = events::set_snapshot(local);
            local.merge(other_set);
            let post = events::set_snapshot(local);
            events::diff_set(&self.pending, &name, &pre, &post);
        }
        Ok(())
    }

    fn export_state(&self) -> Vec<u8> {
        // bincode serialisation only surfaces I/O errors from a
        // custom writer; the default in-memory writer is infallible
        // for `Serialize` types we control. If it does surface an
        // error we frame an empty payload — the peer decodes and
        // sees "nothing to merge", matching the empty-payload path
        // in `apply_delta`.
        let payload = bincode_opts().serialize(&self.state).unwrap_or_default();
        FramedDelta::encode(PROVIDER_ID, &payload)
    }

    fn export_delta_since(&self, _state_vector: &[u8]) -> Vec<u8> {
        // State-based CRDTs have no cheap delta form without a
        // dot-context tracker — the natural "delta" is the full
        // state. We ignore `state_vector` and hand back the full
        // export. Consumers wanting bandwidth-efficient sync should
        // pick loro / yrs / automerge, all of which have op-based
        // wire shapes; this provider trades that for a bare
        // primitive surface.
        self.export_state()
    }

    fn state_vector(&self) -> Vec<u8> {
        // No comparable state-vector exists for a state-based CRDT
        // without leaking every dot-context on the wire; the frame
        // is kept so a cross-provider hand-off still fails fast
        // downstream via the provider-mismatch check.
        FramedDelta::encode(PROVIDER_ID, &[])
    }

    fn take_pending_changes(&mut self) -> Vec<ChangeEvent> {
        // Drain the buffer that both the container adapters (Path A)
        // and `apply_delta` (Path B) push into. See the
        // [`crate::events`] module docs for the dual-path shape and
        // the state-based coarseness caveat on `CounterDelta`.
        events::drain(&self.pending)
    }

    fn open_counter(&mut self, at: Path) -> Result<Box<dyn CrdtCounter + '_>, CrdtError> {
        let name = root_slot(&at)?.to_string();
        // Clone the pending-buffer handle *before* we borrow the
        // state map — the `entry(...)` borrow is exclusive on
        // `self.state.counters`, which would otherwise prevent us
        // from touching `self.pending` for the clone. The Arc
        // itself lives independently of the map borrow.
        let pending = Arc::clone(&self.pending);
        let pnc = self.state.counters.entry(name.clone()).or_default();
        Ok(Box::new(CrdtsCounterAdapter::new(
            pnc,
            self.peer_id,
            name,
            pending,
        )))
    }

    fn open_set(&mut self, at: Path) -> Result<Box<dyn CrdtSet + '_>, CrdtError> {
        let name = root_slot(&at)?.to_string();
        let pending = Arc::clone(&self.pending);
        let orswot = self.state.sets.entry(name.clone()).or_default();
        Ok(Box::new(CrdtsSetAdapter::new(
            orswot,
            self.peer_id,
            name,
            pending,
        )))
    }

    // open_map / open_array / open_text / open_tree / open_movable_list
    // / open_awareness — all deliberately absent. The trait's default
    // MissingGrant impls are the correct answer for this provider.
}

// --- Path helpers ---------------------------------------------------

/// Extract the single root-slot name from a `path`. rust-crdt has no
/// nested-container model, so anything other than a length-1 path is
/// rejected with [`CrdtError::InvalidPath`].
pub(crate) fn root_slot(path: &Path) -> Result<&str, CrdtError> {
    match path.len() {
        1 => Ok(path[0].as_str()),
        0 => Err(CrdtError::InvalidPath(
            "empty path (crdts provider requires a root-slot name)".into(),
        )),
        _ => Err(CrdtError::InvalidPath(
            "nested paths not supported by crdts provider (rust-crdt has no nested-container model)"
                .into(),
        )),
    }
}

#[cfg(test)]
// Tests use `.err().expect(...)` on `Result<Box<dyn CrdtDocument>, _>`
// because the boxed trait objects do not implement `Debug`, matching
// the pattern used by the loro / yrs / automerge provider tests.
#[allow(clippy::err_expect)]
mod tests {
    use super::*;
    use wasmos_crdt_types::BootstrapMode;

    fn provider() -> CrdtsProvider {
        CrdtsProvider::new()
    }

    #[test]
    fn identity_and_pinning() {
        let p = provider();
        let doc = p
            .open(DocConfig {
                document_id: "d".into(),
                provider_id: Some("crdts".into()),
                peer_id: None,
                // Bootstrap posture is a no-op on rust-crdt (state-
                // based primitives keyed by name); the open must
                // still succeed with any variant set.
                bootstrap: BootstrapMode::Seed,
            })
            .unwrap();
        assert_eq!(doc.document_id(), "d");
        assert_eq!(doc.provider_id(), "crdts");
        assert_eq!(doc.peer_id().len(), 8);
    }

    #[test]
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
                assert_eq!(observed, "crdts");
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
    fn empty_path_rejected() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let err = doc.open_counter(Vec::new()).err().expect("expected error");
        assert!(matches!(err, CrdtError::InvalidPath(_)));
    }

    #[test]
    fn nested_path_rejected() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let err = doc
            .open_counter(vec!["outer".into(), "inner".into()])
            .err()
            .expect("expected error");
        assert!(matches!(err, CrdtError::InvalidPath(_)));
    }

    #[test]
    fn map_and_array_and_text_and_tree_and_movable_list_and_awareness_report_missing_grant() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        for got in [
            doc.open_map(vec!["m".into()]).err(),
            doc.open_array(vec!["a".into()]).err(),
            doc.open_text(vec!["t".into()]).err(),
            doc.open_tree(vec!["r".into()]).err(),
            doc.open_movable_list(vec!["l".into()]).err(),
            doc.open_awareness().err(),
        ] {
            let e = got.expect("expected error");
            assert!(
                matches!(e, CrdtError::MissingGrant(_)),
                "expected MissingGrant, got {e:?}"
            );
        }
    }

    #[test]
    fn counter_basic_integer_ops() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let mut c = doc.open_counter(vec!["hits".into()]).unwrap();
        assert_eq!(c.value(), 0);
        c.increment(5).unwrap();
        c.increment(7).unwrap();
        c.decrement(3).unwrap();
        assert_eq!(c.value(), 9);
    }

    #[test]
    fn set_basic_add_remove() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let mut s = doc.open_set(vec!["tags".into()]).unwrap();
        assert_eq!(s.len(), 0);
        assert!(s.is_empty());
        s.add("alpha").unwrap();
        s.add("beta").unwrap();
        assert_eq!(s.len(), 2);
        assert!(s.contains("alpha"));
        assert!(!s.contains("gamma"));
        s.remove("alpha").unwrap();
        assert_eq!(s.len(), 1);
        assert!(!s.contains("alpha"));
    }

    #[test]
    fn implements_matches_documented_sub_caps() {
        let p = provider();
        let covered: HashSet<_> = p.implements().iter().copied().collect();
        for cap in [SubCap::Doc, SubCap::Counter, SubCap::Set] {
            assert!(covered.contains(&cap), "crdts should cover {cap}");
        }
        for cap in [
            SubCap::Map,
            SubCap::Array,
            SubCap::Text,
            SubCap::Tree,
            SubCap::MovableList,
            SubCap::Awareness,
        ] {
            assert!(!covered.contains(&cap), "crdts should NOT cover {cap}");
        }
    }

    #[test]
    fn version_parses() {
        let p = provider();
        let v = p.version();
        assert_eq!(v.major, 0);
        assert_eq!(v.minor, 1);
    }

    #[test]
    fn empty_payload_apply_is_noop() {
        // `state_vector()` returns an empty framed payload; feeding
        // it back through `apply_delta` on either side is a no-op —
        // this test locks that invariant.
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let empty_frame = FramedDelta::encode(PROVIDER_ID, &[]);
        doc.apply_delta(&empty_frame)
            .expect("empty payload should apply cleanly");
    }
}
