//! Phase 3 handoff demonstration — helpers and integration tests.
//!
//! The library surface here is small; the real assertions live in
//! `tests/two_thread_handoff.rs`. What is exposed is what a caller writing
//! a two-instance test needs so it does not have to hand-roll the boring
//! bits: constructing a substrate around a KV, spawning a destination
//! thread that binds to a kernel-assigned port and reports it back to the
//! source, and packaging the outcome of the destination-side restore for
//! the source thread to assert against.

#![forbid(unsafe_code)]

use std::net::TcpListener;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

use wasm_continuity::{
    ContinuityEnvelope, ContinuityEvent, Generation, ProfileRegistry, ReconciliationOutcome,
    WorkloadId,
};
use wasm_continuity_driver::{Substrate, VecAuditSink};
use wasm_continuity_example_counter::{CounterState, PendingOp, SharedKvProfile};
use wasm_continuity_kv::KvResourceProfile;
use wasm_continuity_transport::{EnvelopeChannel, HandoffAck, StreamChannel, TransportError};

/// What the destination thread observed and did during its side of the
/// handoff. The source thread inspects one of these after joining the
/// destination handle to assert cross-instance invariants.
#[derive(Debug)]
pub struct DestinationOutcome {
    /// The ack the destination handler actually returned to the transport.
    pub ack_sent: HandoffAck,
    /// The counter state decoded from the envelope's logical body when the
    /// destination restored successfully; `None` if the destination refused
    /// or the restore returned an error.
    pub restored_state: Option<CounterState>,
    /// One `(resource_id, outcome)` per reconciled resource. Empty when
    /// the strategy did not restore.
    pub reconciliations: Vec<(String, ReconciliationOutcome)>,
    /// Everything the destination audit sink observed during the restore.
    pub events: Vec<ContinuityEvent>,
    /// The transport-level result of `destination_handoff` — separate from
    /// [`Self::ack_sent`] because the transport can fail before or after
    /// the handler runs.
    pub transport_result: Result<HandoffAck, TransportError>,
}

/// Wire a substrate + shared-KV profile around an existing `Arc<KvResourceProfile>`.
#[must_use]
pub fn substrate_around(kv: &Arc<KvResourceProfile>) -> (Substrate, Arc<VecAuditSink>) {
    let mut registry = ProfileRegistry::new();
    registry.register(Box::new(SharedKvProfile::new(kv.clone())));
    let audit = Arc::new(VecAuditSink::new());
    let substrate = Substrate::new(registry).with_audit(audit.clone());
    (substrate, audit)
}

/// Behavior of the destination-side handler. Pinning this as a strategy
/// lets tests exercise different destination decisions (accept, reject
/// via preflight simulation, panic to prove the transport's re-raise
/// behavior surfaces cross-thread) without having to re-plumb the whole
/// spawn helper each time.
pub enum DestinationStrategy {
    /// Run the full restore pipeline and ack the destination's activated
    /// generation on success. This is the normal path.
    Accept,
    /// Refuse the envelope unconditionally with the given reason, without
    /// touching the KV. Used to prove the source's guard resumes on Rejected.
    Refuse(String),
}

/// Spawn a destination thread that binds to a kernel-assigned loopback
/// port, sends the port back through the returned receiver, then waits
/// for exactly one connection and runs the chosen strategy. Ownership of
/// the destination's KV handle is retained by the caller so post-handoff
/// state (counter value, journal contents) can be read after the join.
#[must_use]
pub fn spawn_destination(
    dest_kv: Arc<KvResourceProfile>,
    source_generation: Generation,
    strategy: DestinationStrategy,
) -> (JoinHandle<DestinationOutcome>, Receiver<u16>) {
    let (port_tx, port_rx): (Sender<u16>, Receiver<u16>) = mpsc::channel();
    let handle = std::thread::spawn(move || run_destination(dest_kv, source_generation, strategy, port_tx));
    (handle, port_rx)
}

#[allow(clippy::needless_pass_by_value)]
fn run_destination(
    dest_kv: Arc<KvResourceProfile>,
    source_generation: Generation,
    strategy: DestinationStrategy,
    port_tx: Sender<u16>,
) -> DestinationOutcome {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    port_tx.send(port).expect("send port");

    let (stream, _peer) = listener.accept().expect("accept");
    let mut channel = StreamChannel::new(stream);

    let (substrate, audit) = substrate_around(&dest_kv);
    let mut restored_state: Option<CounterState> = None;
    let mut reconciliations: Vec<(String, ReconciliationOutcome)> = Vec::new();
    let mut ack_sent = HandoffAck::Rejected {
        reason: "handler did not run".into(),
    };

    let transport_result = channel.destination_handoff(|envelope: &ContinuityEnvelope| {
        let ack = handle_envelope(
            envelope,
            &substrate,
            source_generation,
            &strategy,
            &mut restored_state,
            &mut reconciliations,
        );
        ack_sent = ack.clone();
        ack
    });

    DestinationOutcome {
        ack_sent,
        restored_state,
        reconciliations,
        events: audit.events(),
        transport_result,
    }
}

fn handle_envelope(
    envelope: &ContinuityEnvelope,
    substrate: &Substrate,
    source_generation: Generation,
    strategy: &DestinationStrategy,
    restored_state: &mut Option<CounterState>,
    reconciliations: &mut Vec<(String, ReconciliationOutcome)>,
) -> HandoffAck {
    if let DestinationStrategy::Refuse(reason) = strategy {
        return HandoffAck::Rejected {
            reason: reason.clone(),
        };
    }
    match substrate.restore(envelope, source_generation, None) {
        Ok(outcome) => {
            let state: Result<CounterState, _> =
                serde_json::from_slice(&envelope.body.logical_state.bytes);
            match state {
                Ok(state) => {
                    *restored_state = Some(state);
                    *reconciliations = outcome.reconciliations;
                    HandoffAck::Activated {
                        activated_generation: outcome.activated_generation,
                    }
                }
                Err(e) => HandoffAck::Rejected {
                    reason: format!("logical state decode failed: {e}"),
                },
            }
        }
        Err(e) => HandoffAck::Rejected {
            reason: format!("restore failed: {e}"),
        },
    }
}

/// The two identifiers a source and destination must share so the fence
/// guard on each end refers to the same workload. Returned together to
/// discourage constructing them out of sync.
#[derive(Clone, Copy, Debug)]
pub struct WorkloadCoordinates {
    /// Identifier the fence guard on both sides uses to scope the workload.
    pub workload_id: WorkloadId,
    /// The generation the source is about to freeze at; the destination
    /// must activate at `source_generation + 1`.
    pub source_generation: Generation,
}

impl WorkloadCoordinates {
    /// Fresh coordinates for a brand-new workload — a random
    /// [`WorkloadId`] and generation zero.
    #[must_use]
    pub fn fresh() -> Self {
        Self {
            workload_id: WorkloadId::new(),
            source_generation: Generation::zero(),
        }
    }
}

/// Convenience: return the `PendingOp` matching `op_id` if present in the
/// counter's freeze snapshot. Used by tests to correlate the pre-freeze
/// pending against the post-restore reconciliation without leaking
/// internals of `CounterState`.
#[must_use]
pub fn pending_matches(state: &CounterState, op_id: &str) -> Option<PendingOp> {
    state
        .pending
        .as_ref()
        .filter(|p| p.op_id == op_id)
        .cloned()
}
