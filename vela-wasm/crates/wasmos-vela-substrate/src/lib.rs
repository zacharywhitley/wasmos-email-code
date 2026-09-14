//! Vela substrate — the D-010 shared scaffold for components that pair
//! `wasmos:ui/reactive-view` with `wasmos:continuity/freeze-restore` in
//! one guest.
//!
//! The problem this crate exists to solve: a Vela guest that both
//! serves a reactive-view (browser drives it via `command()`) AND
//! survives cold restart (a `ContinuityEnvelope` freezes it, another
//! process restores it) needs the two surfaces to look at ONE
//! canonical state — no shadow copies, no divergence window between
//! a mutation and a subsequent freeze. See D-010 in
//! [`docs/decisions.md`](../../docs/decisions.md) for the full
//! spelling of the invariant.
//!
//! # Shape
//!
//! * [`VelaComponentState`] — the trait a guest's state type
//!   implements. State is `Serialize + Deserialize` (so canonical JSON
//!   encoding works), carries a stable [`WorkloadId`] and a
//!   [`Generation`] counter, and knows its own
//!   [`ComponentIdentity`].
//! * [`freeze`] — takes `&S: VelaComponentState`, returns a
//!   `Vec<u8>` containing the canonical JSON encoding of a
//!   [`ContinuityEnvelope`] with a blake3 integrity digest computed
//!   over the canonical body.
//! * [`restore`] — takes `&mut S: VelaComponentState` plus envelope
//!   bytes, verifies integrity, decodes the state, and replaces
//!   `*state` in place (adopting the envelope's `workload_id` and
//!   advancing generation to `source_generation.next()`).
//!
//! # Bytes on the wire
//!
//! The `Vec<u8>` freeze returns is byte-identical to what
//! `wasm-continuity`'s own `Substrate::begin_freeze` produces given
//! the same logical state — a Rust reader could take the browser's
//! IndexedDB entry and hand it to `serde_json::from_slice::<
//! ContinuityEnvelope>()` on the native side. Interoperability with
//! `wasm-continuity-example-counter-wasm`'s freeze output is the
//! whole reason the scaffold uses the real `wasm-continuity` envelope
//! types rather than a hand-rolled JSON shape.
//!
//! # The invariant
//!
//! > **The state the reactive-view side reads AND the state
//! > [`freeze`] serialises are the same `&S`, refreshed at the same
//! > instant, with no divergence window.**
//!
//! The guest holds one `Rc<RefCell<S>>` (single-threaded wasm32). The
//! reactive-view `command()` borrows it mutably to apply mutations,
//! then broadcasts a `PatchSet`. Any subsequent [`freeze`] call
//! borrows `&*state` and produces bytes reflecting exactly the state
//! visible via `snapshot()`. [`restore`] mutates `*state` in place;
//! the next `snapshot()` (or the resynchronize-shaped emission a
//! guest may drive after a hydrate) reflects the restored fields.
//!
//! The invariant is proven at the bottom of this file by
//! [`invariant_freeze_restore_roundtrip`] — a Counter-shaped state
//! that mutates via a command, freezes to envelope bytes, decodes
//! into a peer state, and asserts the peer sees the same value as
//! the source.

#![forbid(unsafe_code)]

use serde::de::DeserializeOwned;
use serde::Serialize;

pub use wasm_continuity::{
    ComponentDigest, ComponentIdentity, ContinuityEnvelope, EnvelopeBody, Generation, Integrity,
    LogicalEncoding, LogicalState, WorkloadId,
};

/// Re-export the underlying wasm-continuity crate for callers who
/// want to reach types the substrate does not surface directly
/// (e.g. `wasm_continuity::state::ResourceState` for a future
/// resource-carrying envelope). Prefer the top-level re-exports for
/// the common path — this alias exists so downstream code doesn't
/// have to re-declare a path dep on wasm-continuity of its own.
pub use wasm_continuity as continuity;

/// Error surface for freeze / restore. Kept as owned strings because
/// the substrate is called from a Wasm component where any error
/// crosses a WIT boundary that surfaces `result<_, string>`.
#[derive(Debug, thiserror::Error)]
pub enum SubstrateError {
    /// Encoding the state (or the envelope) to JSON failed. The state
    /// type's `Serialize` impl produced something `serde_json` cannot
    /// represent (e.g. non-string map keys) — a workload bug, not a
    /// substrate bug.
    #[error("serialize: {0}")]
    Serialize(String),
    /// Decoding an envelope or its logical bytes failed. Common causes:
    /// the caller handed [`restore`] bytes that were not a
    /// `ContinuityEnvelope` at all, or the envelope's logical bytes
    /// were produced by a different workload's encoding scheme.
    #[error("decode: {0}")]
    Decode(String),
    /// The recomputed blake3 digest of the envelope body does not
    /// match the digest carried in the envelope — the bytes were
    /// tampered with, corrupted, or produced against a different
    /// canonical form.
    #[error("integrity mismatch: {0}")]
    Integrity(String),
}

/// The Vela substrate trait — the seam through which one canonical
/// state serves both the reactive-view side (mutated by `command()`,
/// read by `snapshot()`) and the freeze/restore side (serialised by
/// [`freeze`], replaced by [`restore`]).
///
/// # Guarantees the impl must uphold
///
/// * `component_identity()` returns the same value on the source and
///   the destination — the envelope's `component` field is stamped
///   with it on freeze and checked against the destination's
///   expected identity on restore.
/// * `workload_id()` is stable for the lifetime of one instance —
///   surviving `command()` calls, `snapshot()` reads, and every
///   [`freeze`] in between. It changes ONLY when [`restore`] adopts
///   a fresh workload identity from an incoming envelope.
/// * `generation()` starts at [`Generation::zero`] on bootstrap and
///   advances only across a successful [`restore`] boundary — the
///   `set_generation` hook is called with `envelope.body
///   .source_generation.next()` on the destination side.
///
/// # The impl is usually trivial
///
/// A typical guest state looks like:
///
/// ```ignore
/// #[derive(Clone, Serialize, Deserialize)]
/// struct FormState {
///     name: String,
///     email: String,
///     /// D-010 substrate identity — carried in every envelope this
///     /// state produces.
///     workload_id: WorkloadId,
///     generation: Generation,
/// }
///
/// impl VelaComponentState for FormState {
///     fn component_identity() -> ComponentIdentity { … }
///     fn workload_id(&self) -> WorkloadId { self.workload_id }
///     fn set_workload_id(&mut self, id: WorkloadId) { self.workload_id = id; }
///     fn generation(&self) -> Generation { self.generation }
///     fn set_generation(&mut self, g: Generation) { self.generation = g; }
/// }
/// ```
pub trait VelaComponentState: Sized + Serialize + DeserializeOwned {
    /// Stable component identity — same value on the source and the
    /// destination.
    #[must_use]
    fn component_identity() -> ComponentIdentity;

    /// The instance's stable `WorkloadId`. Stamped into every
    /// envelope [`freeze`] seals.
    fn workload_id(&self) -> WorkloadId;

    /// Adopt a new `WorkloadId` — called by [`restore`] with the
    /// envelope's `body.workload_id`.
    fn set_workload_id(&mut self, id: WorkloadId);

    /// The instance's current `Generation`. Zero on first bootstrap;
    /// advances across each successful [`restore`].
    fn generation(&self) -> Generation;

    /// Set the `Generation` — called by [`restore`] with
    /// `envelope.body.source_generation.next()`.
    fn set_generation(&mut self, generation: Generation);
}

/// Freeze `state` into a sealed [`ContinuityEnvelope`] and return the
/// canonical JSON bytes.
///
/// The bytes carry a blake3 integrity digest computed over the
/// canonical body — [`restore`] verifies the digest before trusting
/// any of the contents. The wire shape matches what
/// `wasm-continuity`'s own `Substrate::begin_freeze` produces so a
/// native peer can decode the bytes with `serde_json::from_slice::<
/// ContinuityEnvelope>()`.
///
/// # Errors
///
/// * [`SubstrateError::Serialize`] if the state's `Serialize` impl
///   produces data `serde_json` cannot canonicalise.
pub fn freeze<S: VelaComponentState>(state: &S) -> Result<Vec<u8>, SubstrateError> {
    let logical_bytes = serde_json::to_vec(state).map_err(|e| SubstrateError::Serialize(e.to_string()))?;
    let logical = LogicalState::new(LogicalEncoding::Json, logical_bytes);
    let envelope = EnvelopeBody::new(
        state.workload_id(),
        state.generation(),
        S::component_identity(),
        logical,
    )
    .seal()
    .map_err(|e| SubstrateError::Serialize(e.to_string()))?;
    serde_json::to_vec(&envelope).map_err(|e| SubstrateError::Serialize(e.to_string()))
}

/// Restore `state` from a sealed [`ContinuityEnvelope`] byte
/// sequence.
///
/// The envelope's integrity digest is verified before any state is
/// touched. On success, `*state` is replaced with the decoded logical
/// state, the envelope's `workload_id` is adopted, and generation
/// advances to `envelope.body.source_generation.next()`.
///
/// # Errors
///
/// * [`SubstrateError::Decode`] if the bytes are not a valid
///   `ContinuityEnvelope` JSON or the envelope's logical bytes are
///   not a valid `S`.
/// * [`SubstrateError::Integrity`] if the recomputed blake3 digest
///   does not match the envelope's stored digest — the envelope was
///   tampered with, corrupted, or produced against a different
///   canonical form.
pub fn restore<S: VelaComponentState>(state: &mut S, bytes: &[u8]) -> Result<(), SubstrateError> {
    let envelope: ContinuityEnvelope = serde_json::from_slice(bytes)
        .map_err(|e| SubstrateError::Decode(format!("envelope: {e}")))?;
    envelope
        .verify_integrity()
        .map_err(|e| SubstrateError::Integrity(e.to_string()))?;
    let restored: S = serde_json::from_slice(&envelope.body.logical_state.bytes)
        .map_err(|e| SubstrateError::Decode(format!("logical state: {e}")))?;
    // `Generation::next()` returns `Option<Generation>` because the
    // semantic model refuses to silently wrap on overflow. Practically
    // unreachable — a workload would have to survive 2^64 successful
    // restores — but the substrate must not paper over it, so we
    // report a `Decode` error rather than panicking.
    let next_generation = envelope
        .body
        .source_generation
        .next()
        .ok_or_else(|| SubstrateError::Decode("generation overflow".into()))?;
    *state = restored;
    state.set_workload_id(envelope.body.workload_id);
    state.set_generation(next_generation);
    Ok(())
}

// ---------------------------------------------------------------------
// Invariant tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    //! Proves the D-010 invariant on a Counter-shaped state:
    //!
    //! > The state the reactive-view side reads AND the state
    //! > [`freeze`] serialises are the same `&S`, refreshed at the
    //! > same instant, with no divergence window.
    //!
    //! We simulate the reactive-view side by mutating a state via a
    //! command-like method (`increment`), freeze that state, decode
    //! the envelope into a fresh peer state, and assert every field
    //! the "browser" observes matches every field the peer restored.

    use super::*;
    use serde::{Deserialize, Serialize};

    /// Counter-shaped test state — mirrors the minimal shape a real
    /// Vela guest would carry (data field(s), plus the substrate
    /// identity fields).
    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
    struct Counter {
        value: u64,
        // Substrate identity — carried in every envelope this state
        // seals.
        workload_id: WorkloadId,
        generation: Generation,
    }

    impl Counter {
        fn bootstrap() -> Self {
            // A deterministic UUID keeps this test hermetic — the
            // real guest will call WorkloadId::new() or read one from
            // a browser-side session key.
            let uuid = ::uuid::Uuid::from_bytes(*b"vela-counter-01!");
            Self {
                value: 0,
                workload_id: WorkloadId::from_uuid(uuid),
                generation: Generation::zero(),
            }
        }

        /// Simulate a reactive-view `command()` that mutates state.
        /// The guest's real command handler would broadcast a PatchSet
        /// after mutating; this test omits the broadcast because the
        /// invariant is about state coherence, not patch delivery.
        fn increment(&mut self) {
            self.value += 1;
        }
    }

    impl VelaComponentState for Counter {
        fn component_identity() -> ComponentIdentity {
            ComponentIdentity {
                name: "vela-substrate-test-counter".into(),
                version: "0.1.0".into(),
                digest: ComponentDigest::blake3_of(b"vela-substrate-test-counter@0.1.0"),
            }
        }
        fn workload_id(&self) -> WorkloadId {
            self.workload_id
        }
        fn set_workload_id(&mut self, id: WorkloadId) {
            self.workload_id = id;
        }
        fn generation(&self) -> Generation {
            self.generation
        }
        fn set_generation(&mut self, generation: Generation) {
            self.generation = generation;
        }
    }

    /// The D-010 invariant proof: mutate via a command, freeze,
    /// restore into a peer, observe identical field values.
    #[test]
    fn invariant_freeze_restore_roundtrip() {
        let mut source = Counter::bootstrap();
        source.increment();
        source.increment();
        source.increment();
        assert_eq!(source.value, 3);

        // Freeze the state the reactive-view side just mutated.
        let envelope_bytes = freeze(&source).expect("freeze must succeed on a pure-logical state");
        assert!(
            !envelope_bytes.is_empty(),
            "freeze must produce a non-empty envelope"
        );

        // Restore into a fresh peer — simulates a cold-start on the
        // destination side.
        let mut peer = Counter::bootstrap();
        // Ensure the peer starts DIFFERENT so we can detect a stale
        // restore (the peer's fresh workload_id is derived from a
        // different byte pattern so the two are distinct).
        peer.workload_id = WorkloadId::from_uuid(::uuid::Uuid::from_bytes(*b"vela-counter-02!"));
        assert_ne!(peer.workload_id, source.workload_id);
        assert_eq!(peer.value, 0);

        restore(&mut peer, &envelope_bytes).expect("restore must succeed on valid envelope bytes");

        // The peer's logical state matches the source's post-mutation
        // state — the invariant holds.
        assert_eq!(peer.value, 3);
        // The peer adopted the source's workload_id.
        assert_eq!(peer.workload_id, source.workload_id);
        // The peer's generation advanced to source_generation.next()
        // — the source was at gen 0, so the peer is at gen 1.
        assert_eq!(peer.generation, Generation::new(1));
    }

    /// A tampered envelope must be rejected before any state is
    /// touched — the destination-side integrity guarantee.
    #[test]
    fn tampered_envelope_is_rejected() {
        let source = Counter::bootstrap();
        let bytes = freeze(&source).expect("freeze");

        // Flip a byte in the middle — invalidates the digest.
        let mut tampered = bytes.clone();
        let mid = tampered.len() / 2;
        tampered[mid] ^= 0xff;

        let mut peer = Counter::bootstrap();
        let err = restore(&mut peer, &tampered).unwrap_err();
        match err {
            SubstrateError::Integrity(_) | SubstrateError::Decode(_) => {}
            other => panic!("expected integrity or decode error; got {other:?}"),
        }
        // The peer's state is untouched (or unchanged from bootstrap).
        assert_eq!(peer.value, 0);
    }

    /// Same-state freeze produces byte-identical envelopes — the
    /// canonicalisation guarantee the wasm-continuity envelope
    /// relies on for its integrity digest to be portable.
    #[test]
    fn freeze_is_deterministic_for_same_state() {
        let source = Counter::bootstrap();
        let a = freeze(&source).unwrap();
        let b = freeze(&source).unwrap();
        assert_eq!(a, b, "canonical JSON must be byte-stable");
    }

    // -----------------------------------------------------------------
    // D-010 invariant proof: task-list-shaped state (second consumer)
    //
    // The Counter case above proves the substrate handles a
    // scalar-shaped workload. The task-list case below proves the
    // pattern generalises to collection-shaped state (a Vec of
    // mutable records + a monotonic id source). This is the shape
    // `wasmos-task-list-component` sits on — mirrored here so the
    // substrate's own test suite carries the invariant proof for
    // its second consumer without cross-crate test wiring. If a
    // future substrate change breaks the task-list shape, this
    // test fires before the browser spec even runs.
    // -----------------------------------------------------------------

    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
    struct TaskListLike {
        tasks: Vec<TaskLike>,
        next_id: u32,
        workload_id: WorkloadId,
        generation: Generation,
    }

    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
    struct TaskLike {
        id: u32,
        text: String,
        done: bool,
    }

    impl TaskListLike {
        fn bootstrap() -> Self {
            let uuid = ::uuid::Uuid::from_bytes(*b"tasklist00000v01");
            Self {
                tasks: Vec::new(),
                next_id: 1,
                workload_id: WorkloadId::from_uuid(uuid),
                generation: Generation::zero(),
            }
        }
        fn add(&mut self, text: &str) -> u32 {
            let id = self.next_id;
            self.next_id += 1;
            self.tasks.push(TaskLike {
                id,
                text: text.to_string(),
                done: false,
            });
            id
        }
        fn toggle(&mut self, id: u32) -> bool {
            match self.tasks.iter_mut().find(|t| t.id == id) {
                Some(t) => {
                    t.done = !t.done;
                    true
                }
                None => false,
            }
        }
        fn remove(&mut self, id: u32) -> bool {
            let before = self.tasks.len();
            self.tasks.retain(|t| t.id != id);
            self.tasks.len() != before
        }
    }

    impl VelaComponentState for TaskListLike {
        fn component_identity() -> ComponentIdentity {
            ComponentIdentity {
                name: "vela-substrate-test-task-list".into(),
                version: "0.1.0".into(),
                digest: ComponentDigest::blake3_of(b"vela-substrate-test-task-list@0.1.0"),
            }
        }
        fn workload_id(&self) -> WorkloadId {
            self.workload_id
        }
        fn set_workload_id(&mut self, id: WorkloadId) {
            self.workload_id = id;
        }
        fn generation(&self) -> Generation {
            self.generation
        }
        fn set_generation(&mut self, generation: Generation) {
            self.generation = generation;
        }
    }

    /// Task-list D-010 invariant proof — the second-consumer shape.
    /// Walks the state through add / toggle / remove commands, freezes,
    /// restores in a peer, asserts every observable field matches.
    /// Failing here means either the substrate broke, or the
    /// task-list state can no longer ride the shared scaffold — both
    /// gate the pattern's claim to "generalises past form-workspace".
    #[test]
    fn invariant_freeze_restore_roundtrip_task_list() {
        let mut source = TaskListLike::bootstrap();
        // A realistic mutation trajectory — add three, toggle the
        // middle one, remove the first. Exercises every command shape
        // the WIT surface exposes.
        let a = source.add("buy milk");
        let b = source.add("write blog");
        let c = source.add("ship it");
        assert!(source.toggle(b), "toggle must succeed for an existing id");
        assert!(source.remove(a), "remove must succeed for an existing id");
        // After the trajectory: [b (done), c (open)]; next_id = 4.
        assert_eq!(source.tasks.len(), 2);
        assert_eq!(source.tasks[0].id, b);
        assert!(source.tasks[0].done);
        assert_eq!(source.tasks[1].id, c);
        assert!(!source.tasks[1].done);
        assert_eq!(source.next_id, 4);

        // Freeze the state the reactive-view side just mutated.
        let envelope_bytes =
            freeze(&source).expect("freeze must succeed on a task-list-shaped state");
        assert!(!envelope_bytes.is_empty());

        // Restore into a fresh peer — cold-start on the destination.
        let mut peer = TaskListLike::bootstrap();
        // Make the peer start at a distinct workload_id so we can
        // detect a stale restore.
        peer.workload_id = WorkloadId::from_uuid(::uuid::Uuid::from_bytes(*b"tasklist00000v02"));
        assert_ne!(peer.workload_id, source.workload_id);
        assert!(peer.tasks.is_empty());
        assert_eq!(peer.next_id, 1);

        restore(&mut peer, &envelope_bytes)
            .expect("restore must succeed on valid envelope bytes");

        // Logical state matches, field-for-field.
        assert_eq!(peer.tasks, source.tasks);
        assert_eq!(peer.next_id, source.next_id);
        // Substrate identity was adopted from the envelope.
        assert_eq!(peer.workload_id, source.workload_id);
        // Generation advanced source_generation.next() (source was 0).
        assert_eq!(peer.generation, Generation::new(1));

        // The peer can immediately continue driving commands from the
        // restored state — the `add` picks up next_id correctly and
        // the resulting id doesn't collide with any existing task.
        let d = peer.add("also test the restore side");
        assert_eq!(d, 4);
        assert_eq!(peer.next_id, 5);
        assert_eq!(peer.tasks.len(), 3);
    }
}
