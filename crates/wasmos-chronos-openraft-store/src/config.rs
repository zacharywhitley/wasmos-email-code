//! Raft type configuration for the Chronos state machine.
//!
//! Binds openraft's associated types to Chronos's mutation vocabulary
//! (`crate::mutation::ChronosMutation` / `ChronosResponse` /
//! `ChronosSnapshotData`), fixes the async runtime to
//! `openraft::impls::TokioRuntime` (which under the workspace's
//! `single-threaded` openraft build routes through `tokio::task::
//! spawn_local` on a `LocalSet`), and picks `u64` for `NodeId` /
//! `Term` — matching every other openraft-wasm-continuity test config
//! this codebase already runs against.

use openraft::{BasicNode, Entry, RaftTypeConfig};

use crate::mutation::{ChronosMutation, ChronosResponse, ChronosSnapshotData};

/// Concrete [`openraft::RaftTypeConfig`] for a Chronos cluster.
///
/// # Type-alias summary
///
/// | slot | value | why |
/// |---|---|---|
/// | `D` | [`ChronosMutation`] | The log-entry payload — one variant per `ChronosStore` write. |
/// | `R` | [`ChronosResponse`] | The state-machine reply — one variant per write's result shape. |
/// | `Node` | `BasicNode` | Opaque address blob — the transport is caller-supplied so no per-node metadata is needed here. |
/// | `NodeId` | `u64` | Small, `Copy`, hashable. Matches sibling openraft-wasm tests. |
/// | `SnapshotData` | [`ChronosSnapshotData`] | JSON-encoded snapshot of the entire in-memory store. |
/// | `AsyncRuntime` | `TokioRuntime` | Under `single-threaded`, uses `spawn_local`; must run in a `LocalSet`. |
///
/// Not a doctested type — `RaftTypeConfig` is a marker trait openraft
/// hangs associated types off, so there's nothing to construct.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct ChronosRaftConfig;

impl RaftTypeConfig for ChronosRaftConfig {
    type D = ChronosMutation;
    type R = ChronosResponse;
    type Node = BasicNode;
    type NodeId = u64;
    type Term = u64;
    type LeaderId = openraft::impls::leader_id_adv::LeaderId<Self>;
    type Vote = openraft::impls::Vote<Self>;
    type Entry = Entry<Self>;
    type SnapshotData = ChronosSnapshotData;
    type AsyncRuntime = openraft::impls::TokioRuntime;
    type Responder<T: 'static> = openraft::impls::OneshotResponder<Self, T>;
    type ErrorSource = anyerror::AnyError;
}
