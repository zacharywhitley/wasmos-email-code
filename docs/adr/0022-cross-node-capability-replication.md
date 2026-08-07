# ADR 0022 — Cross-node capability replication

- **Status:** Proposed
- **Date:** 2026-08-07
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/0011-capability-authority-procedures.md` (§Consequences "Cross-node consistency is single-node" — this ADR is the follow-up it names),
  `docs/adr/0012-capability-naming-grammar.md` (capability naming; no change to grammar here),
  `docs/adr/0015-chronos-scheduler.md` §Rollout S6 (the OpenRaft-backed store this ADR mirrors — same substrate, same actor-thread pattern, same epoch fencing),
  `docs/adr/0021-wasmos-host-capability-authority.md` (guest-facing `check` WIT — unchanged by this ADR; host-side wire is transparent to guests),
  `crates/wasmos-chronos-openraft-store/README.md` (reference implementation for the substrate + wiring shape),
  `crates/wasmos-capability-authority/src/store.rs` (`GrantStore` trait this ADR extends with a Raft-gated impl).

## Context

`wasmos-capability-authority` (ADR-0011) ships with a single-node
`SqliteGrantStore`: one Rust process, one SQLite file, one
authoritative view of every grant. That is the correct baseline —
capability enforcement is fail-closed, and a single-node store
maximally simplifies the correctness argument.

The gap ADR-0011 §Consequences flagged: *"Cross-node consistency
is single-node. The SQLite store is authoritative for one runtime.
A girder-clustered deployment needs a girder-continuity provider
extension to replicate grants across nodes; that is a separate
ADR when the requirement surfaces."*

Two independent forces have made the requirement surface:

1. **Chronos S6 (ADR-0015 §Rollout S6) landed** as
   `wasmos-chronos-openraft-store` — a Raft-gated replicated store
   for scheduler state. A wasmos deployment that runs Chronos on
   a cluster now has multiple nodes each holding their own view
   of the authority; a grant issued on node A but not replicated
   to node B lets node B's Chronos dispatcher permit an operation
   the operator revoked minutes ago. The Chronos claim-lease-
   epoch fencing that protects scheduler state cannot compensate
   for a divergent capability-authority view — Chronos dispatches
   only after `authority.check(...)` permits, and the authority
   is a separate substrate.

2. **The girder actor runtime** (`~/git/girder/`,
   `wasmos-chronos-girder-dispatcher`) routes actor calls to a
   remote node's actor scheduler. A caller on node A holds a
   grant for `execution.actors/dispatch`; the girder-backed
   dispatcher routes to node B, which re-checks the ambient
   principal's grants under its own authority. Without
   replication, node B rejects a call the operator explicitly
   authorized on node A.

The substrate landscape has also shifted since ADR-0011: the
sibling repos `~/git/openraft-wasm/`, `~/git/zenoh-wasm/`, and
`~/git/wasm-continuity/` are all landed and in production use by
Chronos S6 / S5(b) / S7 respectively. "A separate ADR when the
requirement surfaces" is now.

## Decision

**Add a Raft-gated `RaftGrantStore` implementing
`GrantStore`,** backed by `openraft-wasm-storage-disk` for the
log and `openraft-wasm-continuity-network-http` for the transport
— the same substrates `wasmos-chronos-openraft-store` uses. Land
as a new isolated-workspace crate
`crates/wasmos-capability-authority-openraft-store/`; wire in via
the existing `CapabilityAuthority::open_with_store` seam so a
single-node deployment continues to use `SqliteGrantStore`
unchanged.

The decision is deliberately narrow: **grant + revoke + sweep
route through Raft**; **`check` reads local replica state
directly** (sequential-consistent per node). No new WIT surface,
no change to ADR-0021's guest-facing `check` contract, no change
to ADR-0011's `wasmos.capabilities.*` procedure surface.

### Substrate: OpenRaft (not Zenoh, not girder-continuity)

Considered:

| Substrate | Fit | Verdict |
|---|---|---|
| **OpenRaft** (Chronos S6's choice) | Strong consistency, leader-owned writes, quorum commit, epoch-fenced. Matches "grants must have an agreed order — a revoke committed at term T MUST prevent a check that reads state at term T" | **Chosen** |
| Zenoh pub/sub | Eventual consistency; no leader; convergence-only. A grant published on A but not yet observed on B lets B check-permit for the revoke window — fail-open on the security surface | Rejected |
| Girder-continuity | Freeze/restore for migration; not steady-state replication | Rejected — wrong shape |
| Custom multi-master with CRDT grants | No natural CRDT shape for "revoke wins over grant" without a total order | Rejected |

OpenRaft is the honest fit: the security posture demands total
order on grant / revoke, and quorum commit is the shape OpenRaft
delivers. Chronos S6 already proved the shape works under the
sibling openraft-wasm substrate; this ADR reuses the pattern
verbatim.

### Consistency model

**Writes** (grant / revoke / sweep-expired):

- Strictly serializable via `raft.client_write`. A write returns
  only after quorum commit — a follower observing the write's
  Raft-log entry is guaranteed to observe every prior write.
- Genesis policy replays through the Raft log at leader-only
  bootstrap; followers hydrate from the leader's log or a
  snapshot.

**Reads** (`check`, `list`, projection SELECT):

- **Sequential-per-node** by default. Reads bypass Raft and hit
  the local in-memory index — the same `Arc<Mutex<Authority
  index>>` shape single-node ships today. A follower's index
  trails the leader by at most the current `commit_index` gap.
- A follower running `check` observes every mutation IT has
  applied, in Raft-log order — no torn reads within a node.
- **Linearizable-read barrier** (opt-in): expose a
  `check_linearizable(...)` variant that issues an openraft
  `ensure_linearizable()` call before reading. Round-trips to
  the leader; embedders opt in for security-critical checks
  where a check against stale state is unacceptable. NOT the
  default: the round-trip cost would multiply every ambient
  `check` on the hot path, and Chronos S6's own store settled
  on sequential-per-replica for the same reason.

The tradeoff is explicit and documented: a follower whose
`commit_index` trails the leader can permit an operation for the
duration of the trailing window. Callers where that window is
unacceptable use `check_linearizable`. Chronos's dispatch path
(the most common cross-node caller) tolerates the window — a
grant already permits execution on the *issuing* node
immediately; a same-tenant execution routed to another node
lagging by ~ms is not a new failure mode.

### Grant conflict resolution

Two ways to imagine a conflict:

1. **Two leaders race a mutation.** Impossible under Raft: only
   the current-term leader accepts `client_write`; a stale
   leader's write fails with `ForwardToLeader` before entering
   the new majority's log. Same fencing Chronos S6 uses for
   claim-lease epochs.

2. **Concurrent `grant` and `revoke` on the same
   `(principal, capability, constraints)`.** Total ordered via
   the Raft log — the later log-index wins deterministically.
   The operator-facing semantics: grant + revoke in the same
   millisecond may resolve either way, but the resolution is
   consistent across every replica and observable via the
   `wasmos.grants` projection's `revoked_at` column.

### Sweep coordination

The Chronos-scheduled sweep job (ADR-0011 §S8 landed) runs on
whichever node the Chronos planner fires it on. Under Chronos S6
with `LeaderView` gating, only the Chronos leader plans; only
its planner fires sweep-expired. The sweep's Raft-gated `revoke`
calls replicate to every follower — one sweep per pass across
the cluster, not per-node.

If Chronos and the authority run on different clusters (uncommon
but not forbidden), operators can pin the sweep job's
`PlacementPolicy` to the authority-leader; a future extension
could expose `LeaderView` from this crate for that use.

### Boot and genesis

Same shape as Chronos S6:

1. Every node starts with an empty state machine + local disk log.
2. First node initializes the raft cluster (`Raft::initialize`).
3. Subsequent nodes add-learner then promote-to-voter through the
   leader — hydration is via Raft-log replay + snapshot install
   (see the ADR-0011 §S8 sweep story: `snapshot_bytes` /
   `restore_from_snapshot` on `InMemoryStore` is the reference
   shape; this crate ships the analogous accessors for the
   authority's index state).
4. `GenesisPolicy::Explicit(grants)` replay only runs on the
   FIRST-EVER cluster boot — recorded in a Raft log entry so
   subsequent boots (including re-boots after log restore) skip
   it. This matches the Chronos S6 "singleton boot event"
   pattern.

### Migration from single-node

Existing single-node deployments migrate by:

1. Continue to use `SqliteGrantStore` unchanged (this ADR is
   additive — nothing forces the switch).
2. To migrate, operator boots the cluster with
   `open_with_migration(sqlite_path)`: the first-leader hydrates
   its state machine by reading every non-revoked grant from
   the SQLite file and applying them through Raft. Subsequent
   nodes replicate from the leader normally.
3. The SQLite file is left in place as a rollback artifact.
   Operators archive or delete it after cluster stability is
   confirmed.

No live-migration story ships in this ADR — the operator drains
mutations, points at the new store, and re-enables mutations.
Live migration (grants continuing to flow through the SQLite
store while the raft cluster hydrates) is a follow-up when the
requirement surfaces.

## Rationale

- **Reuse Chronos S6's substrate.** OpenRaft-based replicated
  storage is already a validated pattern in the workspace. Every
  design decision (actor-thread bridge for `!Send` Raft node,
  `Arc<Mutex<InMemoryX>>` for local reads, epoch-tagged
  writes, snapshot install via versioned envelope) transfers
  directly. Reinventing on a different substrate would double
  the review surface without a security or operational benefit.

- **Preserve the single-node baseline.** The overwhelming
  majority of wasmos deployments are single-node — homelab,
  dev, single-VM production. Forcing every deployment onto a
  Raft cluster to satisfy a distributed use case would inflate
  the substrate footprint for callers who don't need it. The
  `GrantStore` trait is the seam; single-node ships unchanged.

- **No WIT surface changes.** ADR-0021's guest-facing `check`
  interface takes `capability` + `constraints`; the ambient
  principal comes from `wasmos:host/invocation-context`. Nothing
  in that surface exposes whether the host's authority is
  single- or multi-node. Guests written against ADR-0021 run
  under either topology verbatim.

- **Sequential-per-node reads as default.** Making
  linearizable-read the default would penalize every ambient
  check on the hot path with a leader round-trip — Chronos S6's
  hot-path dispatcher would grind on a same-cluster check.
  Callers who need linearizable get an explicit method; callers
  who tolerate the trailing window (most) pay nothing extra.

## Consequences

- **New sibling crate:**
  `crates/wasmos-capability-authority-openraft-store/`, isolated
  workspace (own `[workspace]` block + top-level `exclude`)
  matching `wasmos-chronos-openraft-store`'s pattern. Path deps:
  `../wasmos-capability-authority`, `../../../openraft-wasm/crates/...`.

- **`GrantStore` trait gains snapshot accessors.** Symmetric to
  the ADR-0011 §S8 sweep-job landing pattern:
  `snapshot_bytes()` + `restore_from_snapshot(bytes)` with a
  default that returns `StoreError::Unsupported`. Only the
  new Raft-gated store and `SqliteGrantStore` implement them;
  the trait default keeps the seam surface additive.

- **`CapabilityAuthority` grows a `RaftLeaderView`** analogous
  to Chronos's `wasmos_chronos::leader::LeaderView` — publishes
  `is_leader() -> bool` so operators can pin
  administrative tooling to the leader. The Chronos-scheduled
  sweep job already runs on whichever Chronos node the planner
  fires — no new seam needed there.

- **Boot-time flag** (`capability_authority.storage = "sqlite" |
  "openraft"`) selects the backend. Default `"sqlite"` — a fresh
  clone of wasmos boots single-node unchanged. `"openraft"`
  requires the raft-cluster config keys.

- **Operator observability:** `wasmos.capability_authority.metrics`
  projection grows `raft_term`, `raft_index`, `is_leader` columns
  when the openraft backend is in use. Absent under sqlite —
  documented in the projection docstring.

- **No change to check-time hot path** on single-node deploys.
  The `SqliteGrantStore` is the default; the Raft-gated store is
  a distinct type.

- **Snapshot install correctness** relies on the same versioned-
  envelope pattern Chronos S6(b) shipped: 1-byte version prefix
  + `serde_json`-encoded snapshot of the authority's in-memory
  index (grants + `expires_at` + `revoked_at` per row). Version
  bump is a coordinated cluster upgrade.

- **Cross-cluster grant portability is out of scope.** A grant
  issued in cluster A cannot flow to cluster B without operator
  action — no federation, no gossip. That's a future ADR if the
  requirement surfaces (spec §Federation is un-drafted).

## Rollout

Staged so each landing is independently useful. Callers can
adopt at any stage; nothing forces the whole path.

- **S1 — scaffolding.** New crate `crates/wasmos-capability-
  authority-openraft-store/`, isolated workspace, deps set up,
  empty stub implementing `GrantStore` returning
  `Unsupported` on every method. `cargo check` clean.

- **S2 — mutation vocabulary.** `GrantAuthorityMutation` enum
  (Grant / Revoke / Delete / SweepExpired) + `GrantAuthority
  Response` with `SerializableStoreError`. Applies routed onto
  an inner `SqliteGrantStore` in the state machine (in-memory
  index rebuilt from applied rows on every restart — same
  shape Chronos S6 uses for `InMemoryStore`). Unit-tested
  standalone.

- **S3 — Raft node + read-side reader.** `RaftGrantStore`
  running the openraft node on a dedicated actor thread with
  a `LocalSet`; `Arc<Mutex<SqliteGrantStore>>` reader for
  local reads. Every `GrantStore` write method wraps
  `raft.client_write`; every read hits the reader directly.
  In-process 3-node cluster test (mirrors
  `wasmos-chronos-openraft-store/tests/replication.rs`).

- **S4 — snapshot support.** `GrantStore::snapshot_bytes` +
  `restore_from_snapshot` on `SqliteGrantStore` (SnapshotV1
  shape: Vec of every non-revoked row). `RaftSnapshotBuilder`
  + `RaftStateMachine::install_snapshot` on the state machine.
  Snapshot-round-trip test at the state-machine boundary
  (mirrors Chronos S6(b) `tests/snapshot.rs`).

- **S5 — production wiring.** `openraft-wasm-storage-disk` for
  the log; `openraft-wasm-continuity-network-http` for the
  transport. Disk-persistence test (3-node cluster with
  each node's log on a `tempfile::TempDir`; leader kill +
  restart under fresh `Raft::new` at same path; asserts
  convergence). HTTP-transport test on loopback ports.

- **S6 — bootstrap integration.** New config key
  `capability_authority.storage`; boot-time selection between
  `SqliteGrantStore` and `RaftGrantStore`; genesis-replay
  gating (only-first-boot for the raft flavor). Extend the
  ADR-0011 §S8 sweep-job registration to work against either
  backend without modification (already does — the sweep is a
  Chronos service call, not a direct store call).

- **S7 — migration helper.** `open_with_migration(sqlite_path)`
  — read every non-revoked row from a legacy SQLite store,
  replay through Raft. Documented in the crate README as a
  one-shot operator command, not a live-migration primitive.

- **S8 — linearizable-read opt-in.**
  `CapabilityAuthority::check_linearizable(...)` that issues
  `raft.ensure_linearizable()` before reading the local index.
  Not exposed on the ADR-0021 WIT surface — that would require
  extending the guest-facing `check` contract, which this ADR
  deliberately does not do. Available on the Rust surface for
  in-process callers who need it.

S1–S6 are the immediate near-term path. S7 unlocks migration
from existing deployments. S8 is opt-in-by-Rust-caller and can
land any time.

## Rejected alternatives

- **Zenoh pub/sub replication.** Eventual-only consistency
  cannot honor "a revoke committed at time T MUST prevent a
  check reading state at T." The security posture requires
  total order on grant + revoke — that's exactly what Raft
  delivers and pub/sub doesn't.

- **Girder-continuity as the replication substrate.** Girder-
  continuity's freeze/restore primitives target migration
  (single-writer failover), not steady-state N-replica
  consistency. Adopting it for grant replication would force a
  layer of "who's the writer right now?" logic that Raft already
  handles as a first-class feature (leader election).

- **Custom CRDT for grants.** No natural CRDT shape gives
  "revoke wins over grant" without a shared total order. A
  last-writer-wins CRDT loses grants issued in the same window
  as a revoke; a two-phase-set CRDT never garbage-collects
  revoked grants. Both are worse operational outcomes than
  Raft's simple total order.

- **Extend `SqliteGrantStore` with a replicating trigger.**
  Adding row-level replication to SQLite via a trigger + async
  publisher creates a "which row is authoritative right now?"
  race that Raft's log-order-is-authoritative model avoids.
  Would also duplicate work with `wasmos-chronos-openraft-
  store`'s substrate.

- **Multi-master with vector clocks.** No sane conflict
  resolution for "grant on A + revoke on B" without a total
  order. Would need a merge oracle every operator would have
  to configure — not tractable.

- **Do nothing, document as "single-node only for capability
  authority".** Rejected: Chronos S6 landed; users running
  Chronos on a cluster will discover the mismatch on their own
  and improvise. Better to ship the primitive than to punt.

## Non-goals

- **A new WIT surface.** ADR-0021's `wasmos:host/capability-
  authority.check(capability, constraints) -> decision` is
  unchanged. The host-side wire between the guest and the
  underlying store is transparent to guests.

- **Cross-cluster federation.** A grant in cluster A does not
  automatically appear in cluster B. Multi-cluster deployments
  either share one raft cluster or manually issue per-cluster
  grants. Federation is a future ADR when the requirement
  surfaces.

- **Live migration.** Migration is a one-shot operator command
  in S7. Grants continuing to flow through the legacy SQLite
  store while the raft cluster hydrates is out of scope.

- **A `check_linearizable` WIT interface.** S8 lands the Rust
  surface only. Exposing a linearizable variant to wasm guests
  would require extending ADR-0021 (add an `option<consistency>`
  argument to `check`); that's a separate ADR when the
  requirement surfaces.

- **Byzantine tolerance.** Raft is crash-fault-tolerant, not
  Byzantine-fault-tolerant. A malicious wasmos node in the
  raft cluster can commit whatever it wants. Deployment
  boundary: run every raft peer under one operator's control.

- **Auto-recovery from quorum loss.** Standard Raft posture:
  quorum loss requires manual intervention (force-configure
  membership). Documented in the crate README's ops runbook;
  no auto-magic.

## Open questions

- **Sweep coordination across an authority-independent Chronos
  cluster.** If Chronos and the authority run on different
  clusters, the sweep job's `PlacementPolicy` needs an
  authority-leader-affinity hint. Not required for the initial
  landing (co-located is the default deployment shape); a
  follow-up if the requirement surfaces.

- **Grants-projection consistency.** `wasmos.grants` projection
  SELECTs go through the local replica reader — a follower's
  projection lags the leader by the local `commit_index` gap.
  Whether to expose a projection-level linearizable-read barrier
  is deferred to actual operator feedback.

- **Multi-tenant raft-cluster carving.** A large deployment might
  want tenant-isolated authority clusters (tenant A's grants on
  cluster A, tenant B's on cluster B). No shape here; the naive
  path (one raft cluster per tenant) works but has operational
  cost. A future ADR if the requirement surfaces.
