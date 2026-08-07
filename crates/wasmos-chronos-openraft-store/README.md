# wasmos-chronos-openraft-store

ADR-0015 §Rollout **S6 landing** — an OpenRaft-backed
`wasmos_chronos::store::ChronosStore` implementation.

Every mutating call (`create_job`, `materialize_occurrences`,
`create_execution`, …) travels through the Raft log; only after the
mutation is committed by a Raft quorum does the caller see `Ok(..)`.
Reads bypass the Raft path and hit the local applied state-machine
replica directly.

## Crate layout

- `src/config.rs` — `ChronosRaftConfig`: concrete
  `openraft::RaftTypeConfig` binding (D = `ChronosMutation`,
  R = `ChronosResponse`, `AsyncRuntime = TokioRuntime`).
- `src/mutation.rs` — `ChronosMutation` + `ChronosResponse` + a
  `SerializableSchedulerError` carrier. One variant per mutating
  `ChronosStore` method.
- `src/state_machine.rs` — `ChronosStateMachine<C>` and its
  `ChronosStateReader` handle. Implements `RaftStateMachine<C>` +
  `RaftSnapshotBuilder<C>` (snapshot builder is a stub — see
  [Snapshotting](#snapshotting)).
- `src/log_storage.rs` — in-crate `MemLogStorage<C>` (mirror of
  `openraft-wasm-storage::MemLogStorage`; see the Cargo.toml note for
  why we don't take that dep transitively).
- `src/log_storage_disk.rs` — [`DiskLogStorage`] re-export of
  `openraft-wasm-storage-disk::DiskLogStorage<ChronosRaftConfig>`.
  The production on-disk log; see [Storage backends](#storage-backends).
- `src/network.rs` — `NodeRegistry<C>` + `InProcessNetwork<C>` for
  the smoke test.
- `src/network_http.rs` — [`HttpNetwork`] / [`HttpConnection`] +
  `bind` / `serve_node` re-exports of
  `openraft-wasm-continuity-network-http`. Production HTTP transport;
  see [Transports](#transports).
- `src/store.rs` — `OpenRaftChronosStore` and the
  `open_openraft_chronos_store()` factory. The `Send + Sync`
  `ChronosStore` façade over a raft node that runs on a dedicated
  actor thread.
- `tests/replication.rs` — 3-node in-process cluster smoke test
  (memory log + in-process transport).
- `tests/replication_disk.rs` — 3-node cluster smoke with the
  production on-disk log (`DiskLogStorage`); kills the leader, then
  restarts it under a fresh `Raft::new` handle at the SAME disk path
  and asserts convergence.
- `tests/replication_http.rs` — 3-node cluster smoke over the
  production HTTP transport (`HttpNetwork` + `serve_node` on real
  loopback sockets).

## Storage backends

Pick a log storage at raft-factory construction time:

| backend | when | trait |
|---|---|---|
| [`MemLogStorage`] | tests, in-process demos, ephemeral clusters | zero deps, no `fsync`, faster |
| [`DiskLogStorage`] | production nodes that must survive restart | redb-backed, `fsync`-flushed per commit |

Both satisfy `RaftLogStorage<ChronosRaftConfig>`; the store code is
agnostic. `DiskLogStorage::open(path)` opens (or creates) a redb file
at `path`; a returning node's log picks up where the crash left off.

```rust,ignore
use wasmos_chronos_openraft_store::{DiskLogStorage, ChronosRaftConfig};
let log: DiskLogStorage = DiskLogStorage::open("/var/lib/wasmos-chronos/node-1/raft.redb")?;
```

Snapshots are NOT stored in this file — see [Snapshotting](#snapshotting).

## Transports

Pick a network factory at raft-factory construction time:

| transport | when | trait |
|---|---|---|
| [`InProcessNetwork`] | tests where all nodes share one process / `LocalSet` | shared `NodeRegistry`, direct method dispatch |
| [`HttpNetwork`] | production nodes across hosts | reqwest client + hyper server, JSON over HTTP/1 |

`HttpNetwork` derives each peer's endpoint from
`BasicNode::addr` — populate the initial membership map with
`http://host:port` (or `https://…` with `serve_node_tls`). The
[`serve_node`] async loop binds a hyper server on a caller-supplied
`std::net::TcpListener` (obtained via [`bind`], synchronously, so
`127.0.0.1:0` callers can discover the actual port before spawning
the serve loop).

```rust,ignore
use wasmos_chronos_openraft_store::{bind, serve_node, HttpNetwork};
let (bound, listener) = bind("0.0.0.0:8081".parse()?)?;
let network: HttpNetwork = HttpNetwork::new();
// ... Raft::new(node_id, cfg, network, log, sm).await? ...
tokio::task::spawn_local(async move { serve_node(listener, raft).await; });
```

TLS via [`serve_node_tls`] / [`bind_tls`] with a [`TlsConfig`]
(cert + key `PathBuf`s). Chunked-snapshot delivery via
`HttpNetwork::with_snapshot_chunk_size` — see the sibling crate's
docs for the full wire-format detail.

## Wiring recipe — booting a 3-node cluster and plugging it into Chronos

The `OpenRaftChronosStore` is a drop-in for `wasmos_chronos::store::
InMemoryStore` / `SqliteStore` at Chronos's `InstallOptions::store`
seam. Each node in a Chronos cluster gets:

```rust
use std::sync::Arc;
use openraft::{BasicNode, Config, Raft};
use wasmos_chronos_openraft_store::{
    open_openraft_chronos_store, ChronosRaftConfig, ChronosStateMachine,
    InProcessNetwork, MemLogStorage, NodeRegistry,
};

// (executed on the actor thread — the `!Send` raft parts never
// cross the outer boundary)
let raft_factory = move || {
    let sm: ChronosStateMachine<ChronosRaftConfig> = ChronosStateMachine::new();
    let reader = sm.reader();
    let log = MemLogStorage::<ChronosRaftConfig>::new();
    let network = InProcessNetwork::<ChronosRaftConfig>::new(registry);
    let config = Arc::new(Config { /* … */ }.validate().unwrap());
    let raft = tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(async {
            Raft::new(node_id, config, network, log, sm).await.unwrap()
        })
    });
    Arc::new(raft)
};
let reader = /* the ChronosStateReader captured before moving sm */;

let store = open_openraft_chronos_store(raft_factory, reader);
// `store: Arc<dyn wasmos_chronos::store::ChronosStore>` — hand to
// Chronos's `InstallOptions::store` seam.
```

Bring three of them up on three nodes, wire a `NodeRegistry`-shaped
network between them, and call `raft.initialize(members)` once on the
seed node — the same shape `tests/replication.rs` uses.

## Consistency model

| operation kind | guarantee | how enforced |
|---|---|---|
| write (`create_job`, `materialize_occurrences`, `create_execution`, …) | strictly serializable across the cluster | `raft.client_write` returns only after Raft-quorum commit; followers apply in log order |
| read (`get_job`, `list_jobs`, `scan_due_jobs`, `scan_all_*`, …) | sequential per replica; **not** linearizable across the cluster | reads hit `Arc<Mutex<InMemoryStore>>` on the local node; a lagging follower observes an older view |

The linearizable-read barrier (`Raft::ensure_linearizable().await`
before the read) is deliberately not shipped in the MVP — it requires
a channel round-trip into the actor thread the same way writes do,
and would add ~1 RTT to every read. Chronos's read surface today is
tolerant of bounded staleness (list-jobs / list-occurrences pages,
projection SELECTs). A `ConsistencyMode::Linearizable` opt-in is
carved out in the public API but returns nothing yet — landing it is
a small follow-up if a real caller demands it.

## Epoch-fencing correctness argument

Chronos's `Claim` type (Chronos §Data model) carries a monotonic
`lease_epoch` — the fence value that lets a new leader reject writes
from a stale leader after failover.

Under this store, `lease_epoch = (raft.term, entry.index)`:

- **Raft `term` is strictly monotone across leader changes**: a new
  election bumps the term, and the old leader's `term` is by
  definition lower. The old leader's `client_write` fails with
  `ForwardToLeader` — the stale write never enters the new majority's
  log.
- **Raft `entry.index` is strictly monotone within a term**: the
  leader assigns indices in order, and the state machine applies in
  index order. The `(term, index)` pair is thus a total order across
  the whole cluster's history.

`OpenRaftChronosStore::leader_epoch()` publishes the term this
replica last observed; `is_leader()` gates on
`metrics.state == Leader`. The Chronos planner (once its leader-gate
seam lands — see [Deferred](#deferred) below) can therefore run
`raft.term` epoch-fenced planning ticks and be guaranteed that any
claim it issues either commits at this term or is superseded by the
new leader's term at apply time.

## Operator-visible failure modes

- **`SchedulerError::Conflict("not leader; current leader hint: ..")`** —
  the caller pushed a mutation to a follower. Retry against the node
  named in the hint. The Chronos planner's leader-gate will normally
  prevent this; ad-hoc admin calls need to know which node is leader
  (either via metrics scrape or by inspecting `is_leader()` on each).
- **`SchedulerError::InternalError("raft client_write failed: ..")`** —
  the raft layer surfaced an error the store didn't recognize. Most
  common: election in progress (no leader yet). Retry with backoff.
- **`SchedulerError::InternalError("chronos-openraft actor thread has exited")`** —
  the actor thread panicked. The store is unrecoverable; a supervisor
  should terminate and re-spawn the process.
- **Snapshot-install requested** — the state-machine returns
  `install_snapshot: not implemented`. Under the current wiring
  (`SnapshotPolicy::Never`, no membership churn) this cannot fire;
  landing it is a follow-up.

## Leader-owned planning (ADR-0015 §S6(a) — landed)

Chronos's `Planner::tick` now consults a
`wasmos_chronos::leader::LeaderView` slot at the top of each tick;
followers short-circuit with an empty `PlannerReport` before touching
the store, eliminating the wasted `Conflict("not leader")` round-trip
on every planner period. This crate publishes the raft-backed view
through three shapes:

```rust
use std::sync::Arc;
use wasmos_chronos::install::{install_all, InstallOptions};
use wasmos_chronos_openraft_store::{
    open_openraft_chronos_store_with_leader_view, openraft_leader_view,
    OpenRaftChronosStore,
};

// Preferred: get the store and the leader-view in one call.
let (store, leader_view) =
    open_openraft_chronos_store_with_leader_view(raft_factory, reader);

let handles = install_all(
    store,
    clock,
    procedure_dispatcher,
    InstallOptions {
        leader_view: Some(leader_view),
        ..InstallOptions::default()
    },
);

// Late-swap shape: consensus backend attached AFTER Chronos boot.
// `handles.set_leader_view` accepts anything satisfying `LeaderView`.
let store_handle: Arc<OpenRaftChronosStore> = /* held by outer runtime */;
handles.set_leader_view(openraft_leader_view(&store_handle));
```

The view holds an `Arc<AtomicBool>` cloned out of the store's
`is_leader` cell — the actor thread continues updating it from the
raft `WatchReceiver`, so the view stays live for the store's lifetime.
`LeaderView::is_leader()` is one relaxed-with-Acquire atomic load; the
planner's per-tick lock+load is negligible.

## Deferred

- **Snapshotting.** `RaftStateMachine::install_snapshot` refuses; the
  builder returns an empty payload. The immediate blocker is
  Chronos-side: `wasmos_chronos::store::InMemoryStore` does not expose
  its internal `State` shape for serialization, and forking a
  `Serialize`-friendly mirror inside this crate would double the
  storage surface and drift on every upstream schema change. Landing
  it correctly needs one of:
    - An upstream `InMemoryStore::snapshot_bytes(&self) -> Vec<u8>`
      accessor + a paired `apply_snapshot(bytes)` — the openraft-side
      `RaftStateMachine::install_snapshot` then wraps the accessor.
    - Or exposing the `State` type in `wasmos_chronos::store` so it
      can be `#[derive(Serialize, Deserialize)]`ed there.
  Until either lands, `SnapshotPolicy::Never` + no membership churn
  is the operationally safe wiring (the current smoke fixtures use
  this). A follower that falls arbitrarily far behind cannot catch
  up by snapshot install — a full log replay from the last
  checkpoint is the only recovery path.
- **Production transport.** ✅ Landed via
  [`network_http`] — `HttpNetwork` + `serve_node`. Also
  [`serve_node_tls`] for rustls termination and chunked-snapshot
  delivery via `HttpNetwork::with_snapshot_chunk_size`.
- **On-disk log.** ✅ Landed via [`log_storage_disk::DiskLogStorage`].
  The state-machine-disk sibling
  (`openraft-wasm-continuity-state-machine-disk`) is *not* wired
  because its schema is envelope-shaped for the wasm-continuity
  workload; adapting it to Chronos state is the same forking cost
  as the snapshot problem above.
- **`ConsistencyMode::Linearizable` read path.** Enum variant exists;
  the code path doesn't. Landing means a channel round-trip into the
  actor thread to await `raft.ensure_linearizable()` before the read.

## Isolation rationale

Own `[workspace]` block + top-level `exclude` — same discipline
`wasmos-chronos-admin-client` and `wasmos-chronos-girder-dispatcher`
use. Openraft (git dep) pulls `openraft-macros`, `anyerror`,
`derive_more`, and pins its own tokio feature-union; letting that
graph into `cargo check --workspace` would balloon the top-level walk
without any downstream in-workspace consumer. Downstream Chronos
embedders link this crate as a normal path dep at boot.

Openraft is pinned to the exact git rev `~/git/openraft-wasm/` uses
(`548a4496a0a2201548dbd36b95049147c793bf4d`). Without the pin, cargo
resolves a newer `main`-branch commit whose trait shape (missing
`WatchReceiver::borrow_and_update`, added `rand::Rng` bound on
`ThreadLocalRng`) openraft-wasm-runtime hasn't been updated for.
Update in lockstep with the sibling repo.

## Running the smoke test

```
cd crates/wasmos-chronos-openraft-store
cargo test --test replication -- --nocapture
```

Expected output surfaces the three scenarios: initial leader
election, `alpha` replication across three nodes, leader failover to
a different node, and `beta` committing on the new leader with
`alpha` still present on the two survivors (proving no
duplicate-dispatch after failover).
