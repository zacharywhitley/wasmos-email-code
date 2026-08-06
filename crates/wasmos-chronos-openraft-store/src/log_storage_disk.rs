//! Persistent on-disk `RaftLogStorage<C>` — the production swap for
//! [`crate::log_storage::MemLogStorage`].
//!
//! ADR-0015 §Rollout S6 follow-up (d). Thin re-export of
//! [`openraft_wasm_storage_disk::DiskLogStorage`] specialised on
//! [`crate::config::ChronosRaftConfig`], plus a type alias
//! [`DiskLogStorage`] that spells out the intended concrete parameter.
//!
//! # When to pick this over [`MemLogStorage`]
//!
//! - [`MemLogStorage`] is fine for tests, single-process demos, and
//!   ephemeral clusters. Faster (no `fsync`), zero on-disk footprint.
//! - [`DiskLogStorage`] is the production shape: the raft log survives
//!   process restart, `save_vote` is `fsync`-flushed by redb, and a
//!   node coming back up after a crash picks up wherever its log left
//!   off. Cost is disk latency per `append` batch — bounded by redb's
//!   commit granularity (roughly one WAL flush per raft `append` call).
//!
//! # Storage schema
//!
//! One redb file at `path`, containing:
//!
//! - `logs: u64 -> Vec<u8>` — raft log index → MessagePack-encoded
//!   `Entry<ChronosRaftConfig>`.
//! - `meta: &str -> Vec<u8>` — `"vote"` and `"last_purged"` cells,
//!   MessagePack-encoded.
//!
//! Snapshots are NOT stored in this file; snapshot persistence is the
//! state machine's problem (see [`crate::state_machine`] — the
//! MVP-shaped state machine keeps snapshots in memory and refuses
//! `install_snapshot`; see the crate `README` §Deferred for the
//! follow-up).
//!
//! # Runtime constraints
//!
//! `!Send` — clones share the underlying redb handle via
//! `Rc<RefCell<..>>`. Must run on one `tokio::task::LocalSet` (the
//! same one hosting the raft node). The
//! [`crate::store::OpenRaftChronosStore`] actor thread satisfies this
//! by hosting the raft-side work on its own `LocalSet`; the log
//! storage constructed inside the raft-factory closure never crosses
//! the actor-thread boundary.
//!
//! # Wiring recipe
//!
//! For an actor-thread-wrapped store (production), pair
//! [`DiskLogStorage`] with [`crate::network_http::HttpNetwork`] and
//! the `open_openraft_chronos_store*` factory — see the
//! [`crate::network_http`] module docs for the full example.
//!
//! For an in-process test cluster (all 3 nodes on one LocalSet), see
//! `tests/replication_disk.rs` for the exact shape: each node opens
//! its own [`DiskLogStorage`] against a fresh `tempfile::TempDir`,
//! and the [`crate::network::InProcessNetwork`] handles the RPC
//! routing via a shared [`crate::network::NodeRegistry`].
//!
//! [`MemLogStorage`]: crate::log_storage::MemLogStorage

use crate::config::ChronosRaftConfig;

/// On-disk `RaftLogStorage` for a Chronos raft node. Type alias for
/// [`openraft_wasm_storage_disk::DiskLogStorage<ChronosRaftConfig>`].
///
/// Reach for the underlying crate's docs (linked below) for the
/// storage schema and concurrency story — the wrapper adds nothing at
/// runtime, only the crate-local docs above.
///
/// [`openraft_wasm_storage_disk::DiskLogStorage<ChronosRaftConfig>`]:
///     openraft_wasm_storage_disk::DiskLogStorage
pub type DiskLogStorage = openraft_wasm_storage_disk::DiskLogStorage<ChronosRaftConfig>;

/// Re-export the underlying generic type for callers who want to
/// parametrize over their own `RaftTypeConfig` (e.g. a test that
/// swaps in a different `Node` / `NodeId` shape).
pub use openraft_wasm_storage_disk::DiskLogStorage as DiskLogStorageGeneric;
