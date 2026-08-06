//! HTTP-backed `RaftNetworkFactory` — the production swap for
//! [`crate::network::InProcessNetwork`].
//!
//! ADR-0015 §Rollout S6 follow-up (c). Thin re-export of
//! [`openraft_wasm_continuity_network_http::HttpNetwork`] plus
//! [`openraft_wasm_continuity_network_http::server::serve_node`] /
//! [`openraft_wasm_continuity_network_http::server::bind`],
//! specialised on [`crate::config::ChronosRaftConfig`].
//!
//! # When to pick this over [`InProcessNetwork`]
//!
//! - [`InProcessNetwork`] routes RPCs by looking each target's
//!   `Arc<Raft<C>>` up in a shared registry and calling straight
//!   through. Fine for the smoke test (`tests/replication.rs`) and
//!   any deployment where every raft node lives in the same process.
//! - [`HttpNetwork`] is the production shape: each RPC serializes to
//!   JSON and POSTs at the peer's hyper server on a real socket.
//!   Zero shared registry — each peer's endpoint travels alongside
//!   the raft membership as [`openraft::BasicNode::addr`], and the
//!   client dials it lazily.
//!
//! # Wire format
//!
//! JSON over HTTP/1. See
//! [`openraft_wasm_continuity_network_http`]'s crate doc for the
//! endpoint table and out-of-scope notes (TLS via
//! [`openraft_wasm_continuity_network_http::server::serve_node_tls`];
//! chunked snapshots via
//! [`openraft_wasm_continuity_network_http::HttpNetwork::with_snapshot_chunk_size`]).
//!
//! # Addressing peers
//!
//! `ChronosRaftConfig::Node = BasicNode`. Populate each entry's
//! `BasicNode::addr` at cluster bootstrap with either a bare
//! `host:port` or an absolute `http[s]://` URL — the transport
//! prepends `http://` when the scheme is missing. The default
//! `BasicNode::default()` value (`localhost` with no port) will
//! not resolve to a working socket.
//!
//! # Runtime constraints
//!
//! Same as the sibling: the `HttpNetwork` factory is `Send`, but
//! `HttpConnection` (the per-peer RPC client) is `!Send` under the
//! workspace's `single-threaded` openraft build because raft's own
//! request/response futures are `!Send`. The hyper server has to run
//! on the same `tokio::task::LocalSet` where the raft node lives —
//! [`serve_node`] uses `tokio::task::spawn_local` internally.
//!
//! # Wiring recipe
//!
//! For a full in-process 3-node HTTP smoke, see
//! `tests/replication_http.rs`. In production, each node runs in its
//! own OS process and follows this shape:
//!
//! 1. `let (bound, listener) = bind(addr).expect("bind raft socket");`
//!    — synchronously bind on `addr` so the port is known before the
//!    async serve loop starts.
//! 2. Build a raft-factory closure that runs on the actor thread:
//!    - `let sm: ChronosStateMachine<ChronosRaftConfig> = ChronosStateMachine::new();`
//!    - `let log = DiskLogStorage::open(&data_dir).expect("open log");`
//!    - `let network: HttpNetwork = HttpNetwork::new();`
//!    - `let raft = Raft::new(node_id, config, network, log, sm).await.unwrap();`
//!    - `tokio::task::spawn_local(async move { serve_node(listener, raft.clone()).await; });`
//!    - Return `Arc::new(raft)`.
//! 3. Hand the closure into [`crate::open_openraft_chronos_store_with_leader_view`].
//!
//! Each peer's endpoint is populated in the initial membership map as
//! `BasicNode { addr: format!("http://{host}:{port}") }`; the client
//! side dials that URL lazily on the first RPC.
//!
//! [`InProcessNetwork`]: crate::network::InProcessNetwork

use crate::config::ChronosRaftConfig;

/// HTTP-backed `RaftNetworkFactory` for a Chronos raft cluster.
///
/// Type alias for
/// [`openraft_wasm_continuity_network_http::HttpNetwork<ChronosRaftConfig>`].
/// See that crate for the underlying wire format, timeout knobs, and
/// chunked-snapshot opt-in.
pub type HttpNetwork = openraft_wasm_continuity_network_http::HttpNetwork<ChronosRaftConfig>;

/// Per-peer HTTP RPC connection. Openraft caches one of these per
/// target; each RPC re-uses the shared `reqwest::Client` inside.
/// Alias for
/// [`openraft_wasm_continuity_network_http::HttpConnection<ChronosRaftConfig>`].
pub type HttpConnection = openraft_wasm_continuity_network_http::HttpConnection<ChronosRaftConfig>;

/// Re-export the underlying generic types for callers who want to
/// parametrize over their own `RaftTypeConfig`.
pub use openraft_wasm_continuity_network_http::{
    HttpConnection as HttpConnectionGeneric, HttpNetwork as HttpNetworkGeneric,
};

/// Sync-bind on `addr` and return `(bound_addr, listener)`. Load-bearing
/// so a caller passing `127.0.0.1:0` can discover the port before
/// spawning [`serve_node`]. Re-exported from the sibling crate; see
/// [`openraft_wasm_continuity_network_http::server::bind`].
pub use openraft_wasm_continuity_network_http::server::bind;

/// Async-serve raft RPCs on `listener` — dispatches each POST to the
/// supplied `Arc<Raft<C>>` handle. Runs forever until the underlying
/// `TcpListener` errors; spawn via `tokio::task::spawn_local` on the
/// LocalSet that owns the raft node. Re-exported from the sibling
/// crate; see [`openraft_wasm_continuity_network_http::server::serve_node`].
pub use openraft_wasm_continuity_network_http::server::serve_node;

/// TLS variants — bind + serve behind rustls. Re-exported so a
/// production wiring can pick between plaintext (dev / behind an L4
/// terminator) and native TLS termination without an extra hop.
pub use openraft_wasm_continuity_network_http::server::{bind_tls, serve_node_tls, TlsConfig};
