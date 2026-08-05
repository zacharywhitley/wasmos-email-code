//! `wasmos-chronos-openraft-store` — the ADR-0015 §Rollout S6 landing.
//!
//! Provides an OpenRaft-backed replicated [`ChronosStore`] impl on top
//! of the sibling `~/git/openraft-wasm/` crates. See the crate
//! [`README.md`](../README.md) for the wiring recipe, consistency
//! model, and epoch-fencing correctness argument.
//!
//! # Public surface
//!
//! - [`config::ChronosRaftConfig`] — the concrete
//!   `openraft::RaftTypeConfig` binding.
//! - [`mutation::ChronosMutation`] / [`mutation::ChronosResponse`] —
//!   the log-entry payload vocabulary. One variant per mutating
//!   `ChronosStore` method.
//! - [`state_machine::ChronosStateMachine`] +
//!   [`state_machine::ChronosStateReader`] — the openraft-side
//!   `RaftStateMachine` impl plus the read-side handle it hands out.
//! - [`network::InProcessNetwork`] +
//!   [`network::NodeRegistry`] — the in-process transport the
//!   integration test uses (real deployments swap in a
//!   TCP/HTTP/QUIC network factory).
//! - [`store::OpenRaftChronosStore`] +
//!   [`store::open_openraft_chronos_store`] — the `Send + Sync`
//!   `ChronosStore` impl that Chronos plugs in via
//!   `InstallOptions::store` (see the README wiring recipe).
//! - [`store::OpenRaftChronosStore::is_leader`] /
//!   [`store::OpenRaftChronosStore::leader_epoch`] — the accessors
//!   Chronos's planner will call once leader-owned planning is
//!   wired in (see README "Leader-owned planning" for the Chronos-
//!   side follow-up).
//! - [`store::openraft_leader_view`] +
//!   [`store::open_openraft_chronos_store_with_leader_view`] —
//!   ADR-0015 §S6(a) landing: publish a
//!   `wasmos_chronos::leader::LeaderView` backed by this store's
//!   raft `is_leader` flag so Chronos's planner tick gates on it.
//!   Followers observe `is_leader() == false` and short-circuit
//!   their tick before touching the store, eliminating the wasted
//!   `Conflict("not leader")` write on every planner period.
//!
//! [`ChronosStore`]: wasmos_chronos::store::ChronosStore

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

pub mod config;
pub mod log_storage;
pub mod mutation;
pub mod network;
pub mod state_machine;
pub mod store;

pub use config::ChronosRaftConfig;
pub use log_storage::MemLogStorage;
pub use mutation::{
    ChronosMutation, ChronosResponse, ChronosSnapshotData, SchedulerErrorKind,
    SerializableJobsFilter, SerializableSchedulerError,
};
pub use network::{
    InProcessConnection, InProcessNetwork, InProcessNetworkError, NodeRegistry,
};
pub use state_machine::{ChronosStateMachine, ChronosStateReader};
pub use store::{
    open_openraft_chronos_store, open_openraft_chronos_store_with_leader_view,
    openraft_leader_view, ConsistencyMode, OpenRaftChronosStore,
};
