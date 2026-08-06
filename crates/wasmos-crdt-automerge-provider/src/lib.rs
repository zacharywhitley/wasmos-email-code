//! Automerge backend for the `wasmos:crdt@0.1.0` capability.
//!
//! Third provider per design §11 rollout. Covers the baseline
//! sub-caps [`SubCap::Doc`], [`SubCap::Map`], [`SubCap::Array`],
//! [`SubCap::Text`], and [`SubCap::Counter`].
//!
//! Not covered:
//!
//! * [`SubCap::Set`] — Automerge has no dedicated set CRDT. The
//!   Loro / yrs providers model set membership on a Map with unit
//!   values (OR-set semantics); the same modelling would work here,
//!   but exposing it under the same sub-cap without provider-specific
//!   caveats would need a shared spec for the map-based encoding.
//!   Deferred to a follow-up.
//! * [`SubCap::Tree`], [`SubCap::MovableList`] — Automerge has no
//!   native equivalents. Nested maps can approximate a tree but
//!   without the cycle-prevention and move-atomicity properties the
//!   sub-cap contract implies. Deferred.
//! * [`SubCap::Awareness`] — Automerge has no awareness protocol;
//!   that sub-cap is served by `wasmos-crdt-yrs-provider`.
//!
//! Counter is where this provider stands out: Automerge's counter is
//! an integer-typed CRDT (`ScalarValue::Counter` around an `i64`),
//! unlike Loro's `f64`-based counter which loses precision above
//! `2^53`. Consumers needing exact large-integer counts should
//! prefer this provider over Loro's for that reason.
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

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use automerge::{ActorId, AutoCommit, ChangeHash};
use rand::RngCore;
use semver::Version;

use wasmos_crdt_provider::{
    ChangeEvent, CrdtArray, CrdtCounter, CrdtDocument, CrdtMap, CrdtProvider, CrdtText, SubCap,
};
use wasmos_crdt_types::{BootstrapMode, CrdtError, DocConfig, FramedDelta, Path};

mod containers;
mod events;
mod value;

use containers::{
    AutomergeArrayAdapter, AutomergeCounterAdapter, AutomergeMapAdapter, AutomergeTextAdapter,
};
use events::PendingBuffer;

/// Stable provider id. Stamped into every framed delta / snapshot;
/// changing it in place is a wire-breaking release.
pub const PROVIDER_ID: &str = "automerge";

/// Sub-caps this provider covers. See the crate docs for the
/// deliberate omissions.
pub const IMPLEMENTS: &[SubCap] = &[
    SubCap::Doc,
    SubCap::Map,
    SubCap::Array,
    SubCap::Text,
    SubCap::Counter,
];

/// Automerge's `ChangeHash` is a fixed 32-byte SHA-256; the state
/// vector wire format is a plain concatenation of hashes (no
/// per-entry length prefix needed).
const HASH_SIZE: usize = 32;

// --- Provider -------------------------------------------------------

/// The Automerge backend factory.
#[derive(Debug, Default, Clone)]
pub struct AutomergeProvider {
    /// Shared open-document registry. Enforces the design §12.5
    /// "one handle per (instance, document-id)" rule across every
    /// document minted by this provider.
    open_docs: Arc<Mutex<HashSet<String>>>,
}

impl AutomergeProvider {
    /// Fresh provider with an empty open-document registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl CrdtProvider for AutomergeProvider {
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
        // Enforce provider-pin first — no allocation if the caller
        // asked for a different provider than us.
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

        // Bootstrap-posture advisory (design §7.1). Automerge's
        // root-container identity is op-order sensitive, so a peer
        // that opens a fresh document with `Join` will materialise
        // its own root containers concurrently with whatever the
        // seeder plants — losing one side on merge. We log rather
        // than reject: `apply_delta` from the seeder still recovers
        // the correct shape as long as it lands *before* the caller
        // touches any root container locally. The design leaves
        // enforcement to the caller.
        //
        // "Fresh document" here is unambiguous: `AutoCommit::new()`
        // below is about to run and no `apply_delta` has been
        // attempted yet. There is no prior state to consult, so the
        // check is purely on the declared posture.
        match config.bootstrap {
            BootstrapMode::Auto => {}
            BootstrapMode::Seed => {
                tracing::debug!(
                    provider = PROVIDER_ID,
                    document_id = %config.document_id,
                    "bootstrap=seed: caller is the designated seeder for this document",
                );
            }
            BootstrapMode::Join => {
                tracing::warn!(
                    provider = PROVIDER_ID,
                    document_id = %config.document_id,
                    "bootstrap=join on a fresh Automerge document: root containers this \
                     peer opens before apply_delta from the seeder will materialise as \
                     concurrent plants and lose one side on merge (design §7.1)",
                );
            }
        }

        // Peer identity — Automerge's `ActorId` carries the raw
        // bytes verbatim through `From<Vec<u8>>` / `to_bytes`, so the
        // WIT `list<u8>` round-trip is exact.
        let actor = match &config.peer_id {
            Some(raw) => {
                if raw.is_empty() {
                    return Err(CrdtError::InvalidDelta(
                        "automerge peer-id must be non-empty (ActorId cannot be zero-length)"
                            .into(),
                    ));
                }
                ActorId::from(raw.clone())
            }
            None => mint_actor(),
        };
        let peer_id_bytes = actor.to_bytes().to_vec();

        let mut doc = AutoCommit::new();
        doc.set_actor(actor);

        Ok(Box::new(AutomergeDocument {
            doc: Arc::new(Mutex::new(doc)),
            document_id: config.document_id,
            peer_id_bytes,
            open_registry: Arc::clone(&self.open_docs),
            pending: events::new_pending(),
        }))
    }
}

/// Mint a random 16-byte `ActorId`. Automerge documents `ActorId` as
/// "a sequence of bytes; by default we use a uuid which can be nicely
/// stack allocated" — 16 bytes matches that convention and keeps the
/// tinyvec inline (no heap allocation).
fn mint_actor() -> ActorId {
    let mut buf = [0u8; 16];
    // Reject the all-zero case for the same reason the Loro provider
    // avoids a zero peer-id: some downstream tooling treats zero as
    // "unset" and misroutes the doc's own writes.
    loop {
        rand::thread_rng().fill_bytes(&mut buf);
        if buf.iter().any(|&b| b != 0) {
            break;
        }
    }
    ActorId::from(buf)
}

// --- Document -------------------------------------------------------

/// A live Automerge-backed CRDT document. Framing lives here — the
/// raw Automerge payload is wrapped with the crate-wide `WMCRDT01`
/// magic and this provider's id (design §7) on every export, and
/// unwrapped + mismatch-checked on every import.
///
/// The `Arc<Mutex<AutoCommit>>` is shared with every open container
/// adapter — see `containers.rs` for why the interior-mutability
/// shape is required.
pub struct AutomergeDocument {
    doc: Arc<Mutex<AutoCommit>>,
    document_id: String,
    peer_id_bytes: Vec<u8>,
    open_registry: Arc<Mutex<HashSet<String>>>,
    /// Shared buffer that [`events::harvest`] pushes translated
    /// change events into and [`Self::take_pending_changes`] drains.
    /// See [`events`] for the observation shape used
    /// (`AutoCommit::diff_incremental`, harvested opportunistically
    /// on `take_pending_changes` and `apply_delta`).
    pending: PendingBuffer,
}

impl Drop for AutomergeDocument {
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

/// Encode a `Vec<ChangeHash>` as a plain concatenation of 32-byte
/// hashes. Fixed-size records mean no per-entry length prefix; the
/// outer frame's payload length is the sole delimiter.
fn encode_heads(heads: &[ChangeHash]) -> Vec<u8> {
    let mut out = Vec::with_capacity(heads.len() * HASH_SIZE);
    for h in heads {
        out.extend_from_slice(h.as_ref());
    }
    out
}

/// Decode the concatenated form back into a `Vec<ChangeHash>`. Rejects
/// inputs whose length is not a multiple of `HASH_SIZE` — that
/// indicates either a foreign provider's state-vector or an outright
/// wire error, both of which callers surface upstream by treating the
/// export as empty.
fn decode_heads(bytes: &[u8]) -> Option<Vec<ChangeHash>> {
    if !bytes.len().is_multiple_of(HASH_SIZE) {
        return None;
    }
    let mut heads = Vec::with_capacity(bytes.len() / HASH_SIZE);
    for chunk in bytes.chunks_exact(HASH_SIZE) {
        // chunks_exact guarantees the length; try_from cannot fail.
        heads.push(ChangeHash::try_from(chunk).ok()?);
    }
    Some(heads)
}

impl CrdtDocument for AutomergeDocument {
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
        let mut g = self
            .doc
            .lock()
            .map_err(|e| CrdtError::Io(format!("automerge doc mutex poisoned: {e}")))?;
        // `load_incremental` accepts both full snapshots (from
        // `save`) and incremental updates (from `save_after` /
        // `save_incremental`) — one code path covers both wire
        // shapes. `AutoCommit::load_incremental` writes into the
        // doc's internal `PatchLog`, which the harvest step below
        // drains into our shared `pending` buffer so a subsequent
        // `take_pending_changes` sees the remote-origin events.
        g.load_incremental(framed.payload)
            .map(|_op_count| ())
            .map_err(|e| CrdtError::InvalidDelta(format!("automerge load_incremental: {e}")))?;
        events::harvest(&mut g, &self.pending);
        Ok(())
    }

    fn export_state(&self) -> Vec<u8> {
        let payload = match self.doc.lock() {
            Ok(mut g) => g.save(),
            Err(_) => Vec::new(),
        };
        FramedDelta::encode(PROVIDER_ID, &payload)
    }

    fn export_delta_since(&self, state_vector: &[u8]) -> Vec<u8> {
        // Accept both framed and raw state-vectors on input — same
        // policy as the Loro/yrs providers. A framed state-vector
        // from a different provider surfaces an empty payload rather
        // than throwing here; the receiving peer's `apply_delta`
        // catches the mismatch downstream.
        let raw_heads_bytes = match FramedDelta::decode(state_vector) {
            Ok(f) if f.provider_id == PROVIDER_ID => f.payload.to_vec(),
            Ok(_) => return FramedDelta::encode(PROVIDER_ID, &[]),
            Err(_) => state_vector.to_vec(),
        };
        let Some(heads) = decode_heads(&raw_heads_bytes) else {
            return FramedDelta::encode(PROVIDER_ID, &[]);
        };
        let payload = match self.doc.lock() {
            Ok(mut g) => g.save_after(&heads),
            Err(_) => Vec::new(),
        };
        FramedDelta::encode(PROVIDER_ID, &payload)
    }

    fn state_vector(&self) -> Vec<u8> {
        let raw = match self.doc.lock() {
            Ok(mut g) => encode_heads(&g.get_heads()),
            Err(_) => Vec::new(),
        };
        // Frame it so a cross-provider hand-off fails fast on the
        // other side rather than producing garbage deltas.
        FramedDelta::encode(PROVIDER_ID, &raw)
    }

    fn take_pending_changes(&mut self) -> Vec<ChangeEvent> {
        // Harvest first so any patches recorded by local mutations
        // through the container adapters — those don't drain the
        // internal PatchLog themselves — surface in this drain. Then
        // hand the accumulated buffer back and reset it.
        //
        // A poisoned doc mutex is treated as "no new events to
        // harvest this round" (same posture as `apply_delta`'s guard
        // handling). A poisoned pending mutex on the drain step
        // yields an empty vec — a subsequent call recovers naturally
        // once fresh events arrive.
        if let Ok(mut g) = self.doc.lock() {
            events::harvest(&mut g, &self.pending);
        }
        self.pending
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    fn open_map(&mut self, at: Path) -> Result<Box<dyn CrdtMap + '_>, CrdtError> {
        Ok(Box::new(AutomergeMapAdapter::open(
            Arc::clone(&self.doc),
            Arc::clone(&self.pending),
            at,
        )?))
    }

    fn open_array(&mut self, at: Path) -> Result<Box<dyn CrdtArray + '_>, CrdtError> {
        Ok(Box::new(AutomergeArrayAdapter::open(
            Arc::clone(&self.doc),
            Arc::clone(&self.pending),
            at,
        )?))
    }

    fn open_text(&mut self, at: Path) -> Result<Box<dyn CrdtText + '_>, CrdtError> {
        Ok(Box::new(AutomergeTextAdapter::open(
            Arc::clone(&self.doc),
            Arc::clone(&self.pending),
            at,
        )?))
    }

    fn open_counter(&mut self, at: Path) -> Result<Box<dyn CrdtCounter + '_>, CrdtError> {
        Ok(Box::new(AutomergeCounterAdapter::open(
            Arc::clone(&self.doc),
            Arc::clone(&self.pending),
            at,
        )?))
    }

    // open_set / open_tree / open_movable_list / open_awareness —
    // the default impls returning MissingGrant are the correct answer
    // for this provider.
}

#[cfg(test)]
// Tests use `.err().expect(...)` on `Result<Box<dyn CrdtDocument>, _>`
// and similar because the boxed trait objects do not implement
// `Debug`, which `.unwrap_err()` needs — same pattern as the Loro /
// yrs providers.
#[allow(clippy::err_expect)]
mod tests {
    use super::*;
    use wasmos_crdt_types::Value;

    fn provider() -> AutomergeProvider {
        AutomergeProvider::new()
    }

    #[test]
    fn identity_and_pinning() {
        let p = provider();
        let doc = p
            .open(DocConfig {
                document_id: "d".into(),
                provider_id: Some("automerge".into()),
                peer_id: None,
                bootstrap: BootstrapMode::Seed,
            })
            .unwrap();
        assert_eq!(doc.document_id(), "d");
        assert_eq!(doc.provider_id(), "automerge");
        // Default-minted actor is 16 bytes (see mint_actor).
        assert_eq!(doc.peer_id().len(), 16);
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
                assert_eq!(observed, "automerge");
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
        // Any non-empty byte string is a valid ActorId — Automerge's
        // convention is 16 bytes but the type itself is variable.
        let raw_peer = b"my-actor-16bytes".to_vec();
        let doc = p
            .open(DocConfig {
                document_id: "d".into(),
                provider_id: None,
                peer_id: Some(raw_peer.clone()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(doc.peer_id(), &raw_peer[..]);
    }

    #[test]
    fn empty_peer_id_rejected() {
        let p = provider();
        let err = p
            .open(DocConfig {
                document_id: "d".into(),
                provider_id: None,
                peer_id: Some(Vec::new()),
                ..Default::default()
            })
            .err()
            .expect("expected error");
        assert!(matches!(err, CrdtError::InvalidDelta(_)));
    }

    // The bootstrap-mode advisory (design §7.1). Warning/debug
    // messages fire through `tracing`; the `#[traced_test]` macro
    // installs a subscriber and gives us `logs_contain` + `logs_assert`
    // to inspect the captured output. `tracing-test` is a dev-only
    // dep — production consumers install their own subscriber.
    #[test]
    #[tracing_test::traced_test]
    fn automerge_join_on_fresh_doc_logs_warning() {
        let p = provider();
        let _doc = p
            .open(DocConfig {
                document_id: "join-doc".into(),
                bootstrap: BootstrapMode::Join,
                ..Default::default()
            })
            .unwrap();
        assert!(
            logs_contain("bootstrap=join on a fresh Automerge document"),
            "expected join warning to fire on fresh document open",
        );
        assert!(
            logs_contain("join-doc"),
            "warning should carry the document id",
        );
    }

    #[test]
    #[tracing_test::traced_test]
    fn automerge_seed_is_silent_operation() {
        let p = provider();
        let _doc = p
            .open(DocConfig {
                document_id: "seed-doc".into(),
                bootstrap: BootstrapMode::Seed,
                ..Default::default()
            })
            .unwrap();
        // Seed acknowledges at debug level (not warn/error). The
        // `logs_contain` shape treats the whole captured output as
        // one string; we just want to confirm no WARN-level
        // concurrent-plant message showed up.
        assert!(
            !logs_contain("bootstrap=join on a fresh Automerge document"),
            "seed posture must not emit the join warning",
        );
    }

    #[test]
    #[tracing_test::traced_test]
    fn automerge_auto_is_silent_operation() {
        let p = provider();
        let _doc = p
            .open(DocConfig {
                document_id: "auto-doc".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(
            !logs_contain("bootstrap="),
            "Auto posture is the pre-flag default and must emit nothing",
        );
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
    fn nested_path_rejected_for_now() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let err = doc
            .open_map(vec!["outer".into(), "inner".into()])
            .err()
            .expect("expected error");
        assert!(matches!(err, CrdtError::InvalidPath(_)));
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
    fn set_and_tree_and_awareness_report_missing_grant() {
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        for got in [
            doc.open_set(vec!["s".into()]).err(),
            doc.open_tree(vec!["t".into()]).err(),
            doc.open_movable_list(vec!["m".into()]).err(),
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
    fn counter_survives_large_integer() {
        // The whole point of using Automerge for counters: `2^60`
        // round-trips exactly. Loro's f64 counter loses precision
        // above 2^53 (matched by tests in the Loro provider).
        let p = provider();
        let mut doc = p
            .open(DocConfig {
                document_id: "d".into(),
                ..Default::default()
            })
            .unwrap();
        let mut c = doc.open_counter(vec!["big".into()]).unwrap();
        let big: i64 = 1 << 60;
        c.increment(big).unwrap();
        assert_eq!(c.value(), big);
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
        ] {
            assert!(covered.contains(&cap), "automerge should cover {cap}");
        }
        for cap in [
            SubCap::Set,
            SubCap::Tree,
            SubCap::MovableList,
            SubCap::Awareness,
        ] {
            assert!(!covered.contains(&cap), "automerge should NOT cover {cap}");
        }
    }

    #[test]
    fn version_parses() {
        let p = provider();
        let v = p.version();
        assert_eq!(v.major, 0);
        assert_eq!(v.minor, 1);
    }
}
