//! In-process `RaftNetworkFactory` — routes AppendEntries / Vote /
//! InstallSnapshot RPCs between raft nodes that live in the same
//! process by looking each target's `openraft::Raft` handle up in a
//! shared registry and calling the corresponding method directly.
//!
//! Same shape openraft-wasm-continuity's `network` module ships. Copied
//! here (instead of taking a dep on that crate) so this crate doesn't
//! transitively pull in `wasm-continuity` — the envelope-shaped state
//! machine sitting next to `InProcessNetwork` there. The two networks
//! are word-for-word interchangeable at the wire level; the copy is
//! narrow enough (~150 lines, no envelope specifics) that maintenance
//! drift is a low risk.
//!
//! # Constraints
//!
//! - Single-threaded openraft only (workspace's `single-threaded`
//!   feature). The registry uses `Rc<RefCell<..>>`; every raft task
//!   must live on one `tokio::task::LocalSet`.
//! - No quiesce / partition-simulation surface here (unlike the
//!   sibling `InProcessNetwork` in openraft-wasm-continuity). The
//!   smoke test's leader-failover scenario uses `Raft::shutdown` to
//!   drop the leader; a partition-based leader-election test is a
//!   follow-up.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

use openraft::error::{RPCError, ReplicationClosed, StreamingError, Unreachable};
use openraft::network::v2::RaftNetworkV2;
use openraft::network::{RPCOption, RaftNetworkFactory};
use openraft::raft::{
    AppendEntriesRequest, AppendEntriesResponse, SnapshotResponse, VoteRequest, VoteResponse,
};
use openraft::storage::Snapshot;
use openraft::type_config::alias::VoteOf;
use openraft::{OptionalSend, Raft, RaftTypeConfig};

/// Shared handle registry keyed by [`RaftTypeConfig::NodeId`].
pub struct NodeRegistry<C: RaftTypeConfig> {
    nodes: RefCell<BTreeMap<C::NodeId, Arc<Raft<C>>>>,
}

impl<C: RaftTypeConfig> Default for NodeRegistry<C> {
    fn default() -> Self {
        Self {
            nodes: RefCell::new(BTreeMap::new()),
        }
    }
}

impl<C: RaftTypeConfig> NodeRegistry<C> {
    /// A fresh, empty registry.
    #[must_use]
    pub fn new() -> Rc<Self> {
        Rc::new(Self::default())
    }

    /// Register a node's raft handle.
    pub fn register(&self, node_id: C::NodeId, raft: Arc<Raft<C>>) {
        self.nodes.borrow_mut().insert(node_id, raft);
    }

    /// Drop a node's raft handle (used during shutdown).
    pub fn remove(&self, node_id: &C::NodeId) -> Option<Arc<Raft<C>>> {
        self.nodes.borrow_mut().remove(node_id)
    }

    fn get(&self, node_id: &C::NodeId) -> Option<Arc<Raft<C>>> {
        self.nodes.borrow().get(node_id).cloned()
    }
}

/// [`RaftNetworkFactory`] that hands out [`InProcessConnection`]s
/// bound to a shared [`NodeRegistry`].
pub struct InProcessNetwork<C: RaftTypeConfig> {
    registry: Rc<NodeRegistry<C>>,
}

impl<C: RaftTypeConfig> InProcessNetwork<C> {
    /// Wrap a shared registry.
    #[must_use]
    pub fn new(registry: Rc<NodeRegistry<C>>) -> Self {
        Self { registry }
    }
}

impl<C: RaftTypeConfig> RaftNetworkFactory<C> for InProcessNetwork<C> {
    type Network = InProcessConnection<C>;

    async fn new_client(&mut self, target: C::NodeId, _node: &C::Node) -> Self::Network {
        InProcessConnection {
            target,
            registry: Rc::clone(&self.registry),
        }
    }
}

/// A per-target connection — resolves each RPC by looking `target` up
/// in the registry and calling straight through.
pub struct InProcessConnection<C: RaftTypeConfig> {
    target: C::NodeId,
    registry: Rc<NodeRegistry<C>>,
}

impl<C: RaftTypeConfig> InProcessConnection<C> {
    fn peer(&self) -> Result<Arc<Raft<C>>, InProcessNetworkError> {
        self.registry
            .get(&self.target)
            .ok_or(InProcessNetworkError::PeerUnknown)
    }
}

/// Errors the in-process transport surfaces up to openraft. Both
/// variants get boxed into `RPCError::Unreachable` — openraft
/// tolerates unreachable peers and just retries.
#[derive(Debug)]
pub enum InProcessNetworkError {
    /// The target `NodeId` isn't in the registry (either not yet
    /// registered or already removed / shut down).
    PeerUnknown,
}

impl std::fmt::Display for InProcessNetworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PeerUnknown => f.write_str("in-process network: peer not registered"),
        }
    }
}

impl std::error::Error for InProcessNetworkError {}

impl<C: RaftTypeConfig> RaftNetworkV2<C> for InProcessConnection<C> {
    async fn append_entries(
        &mut self,
        rpc: AppendEntriesRequest<C>,
        _option: RPCOption,
    ) -> Result<AppendEntriesResponse<C>, RPCError<C>> {
        let peer = self
            .peer()
            .map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))?;
        peer.append_entries(rpc)
            .await
            .map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))
    }

    async fn vote(
        &mut self,
        rpc: VoteRequest<C>,
        _option: RPCOption,
    ) -> Result<VoteResponse<C>, RPCError<C>> {
        let peer = self
            .peer()
            .map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))?;
        peer.vote(rpc)
            .await
            .map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))
    }

    async fn full_snapshot(
        &mut self,
        vote: VoteOf<C>,
        snapshot: Snapshot<C>,
        _cancel: impl Future<Output = ReplicationClosed> + OptionalSend + 'static,
        _option: RPCOption,
    ) -> Result<SnapshotResponse<C>, StreamingError<C>> {
        let peer = self
            .peer()
            .map_err(|e| StreamingError::Unreachable(Unreachable::new(&e)))?;
        peer.install_full_snapshot(vote, snapshot)
            .await
            .map_err(|e| StreamingError::Unreachable(Unreachable::new(&e)))
    }
}
