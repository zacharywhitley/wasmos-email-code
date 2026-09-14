# Multi-node sessions — in-house options addendum

Status: design investigation, round 16. No code.
Scope: evaluates the three in-house options against the baseline
in `docs/design/multi-node-sessions.md` (Redis `--kv-backend`,
~600–900 LoC). Baseline numbers (4 MiB warm store, KV-granular
guest state) are cited, not re-derived.

## Summary

**`openraft-wasm`** is a wasm-component Raft state machine plus
host crates pairing `wasm-continuity` envelopes with an openraft
cluster; the multi-node network wire is left to the embedder.
**`wasmos-crdt`** is a WIT capability (`wasmos:crdt@0.1.0`)
exposing CRDT documents to guests via Loro / yrs / Automerge /
rust-crdt providers — a container, not a transport (sync via
`export-state` / `apply-delta`). **`zenoh-wasm`** is the full
Zenoh 1.9.0 protocol engine compiled to `wasm32-wasip2`, opening
real sessions against unmodified native `zenohd`, with pub/sub +
get/queryable and unbounded sample sizes.

## `openraft-wasm` as the session substrate

**Integration**: `openraft-wasm-continuity` — wasmos-httpd
becomes a Raft peer, `Request::PutEnvelope(session_id, blob)`,
state machine `BTreeMap<SessionId, Envelope>` on every replica.

**Consistency**: linearizable. **Blob**: same class of ceiling
as etcd — no hard 1.5 MiB cap, but 4 MiB entries strain the
Raft log; snapshot-based transfer helps at higher network cost.

**Ops**: highest. Peer identity, membership config, log/snapshot
disk, Raft-network transport
(`openraft-wasm-continuity-network-http` exists but is not
battle-tested). "One more thing to run" becomes "wasmos-httpd IS
the cluster".

**Failure**: split-brain-immune; quorum outage freezes writes
fleet-wide. Single-node bootstraps (size 1) cleanly.

## `wasmos-crdt` as the session substrate

**Integration**: not a substrate — an *interface change*. Guests
import `wasmos:crdt/doc` alongside `wasi:keyvalue`; session
state IS a CRDT document; the gateway moves deltas.

**Consistency**: eventual (commutative). **Blob**: irrelevant —
CRDT deltas are small.

**Ops**: still needs a transport. Design docs are explicit:
peer-to-peer sync is out of scope. `wasmos-crdt` is the
container; deltas still ride Redis Pub/Sub or Zenoh or a Raft log.

**Failure**: AP; no split-brain (CRDT merges are conflict-free).
But every guest becomes CRDT-aware — breaks "bring any
`wasi:http/proxy` component".

## `zenoh-wasm` as the session substrate

**Integration**: `--kv-backend zenoh://…` — a `wasi:keyvalue`
implementation backed by a Zenoh session's `put` / `get` /
`queryable`. Guests still see plain `wasi:keyvalue`; the host
binding fans out to the mesh (Zenoh's storage-manager plugins do
exactly this).

**Consistency**: eventual, HLC-ordered LWW (M53 timestamps).
**Blob**: unbounded — samples routinely carry MB payloads.

**Ops**: lowest incremental. Peers self-mesh — no leader
election, no membership file. Deploy mode 1: every wasmos node
is a peer. Deploy mode 2: point at a `zenohd`. Wasm bits proven
by `zenoh-wasm-m4b`.

**Failure**: partition-tolerant — each side keeps serving from
local cache; on heal HLCs pick a winner. Single-node = peer-mode
with no endpoints, same binary.

## Comparison matrix

| Row | Consistency | Integration shape | ≤10 MiB blob | Ops burden | Single-node graceful | Wasm-native |
|-----|-------------|-------------------|--------------|------------|----------------------|-------------|
| **openraft-wasm** | Linearizable | Gateway becomes Raft peer | Snapshot-only | High | Yes (bootstrap 1) | Component + host |
| **wasmos-crdt** | Eventual (CRDT) | Guest interface change | Fine (deltas) | Medium — needs transport | Yes | WIT + host providers |
| **zenoh-wasm** | Eventual (HLC-LWW) | `--kv-backend zenoh://…` behind `wasi:keyvalue` | Native | Low (self-mesh) | Yes (peer, no endpoints) | Component + host |
| **Redis (baseline)** | Sequential | `--kv-backend redis://…` behind `wasi:keyvalue` | Uncomfortable ≥1 MiB | Medium (Sentinel/Cluster) | Falls back to mem | No — external |

## Recommendation

**Ship `--kv-backend zenoh://…` in place of the baseline's
Redis recommendation.** Same flag shape, same `wasi:keyvalue`
guest contract, same ~600–900 LoC ceiling — but the backing
store is an in-tree wasm component, self-meshing, and
size-unbounded. Zenoh queryable maps to `store.get`; `put` to
`put`; `batch` to a burst; `atomics` to HLC-LWW at key
granularity (or a CAS-queryable for RMW).

`wasmos-crdt` is complementary at a different layer — a
`--crdt-provider loro` grant when a real guest asks for
collaborative CRDT-shaped state. Not a warm-session replacement.

`openraft-wasm` is the wrong fit for warm sessions (write path
too heavy for best-effort cache) but stays the right tool for
`wasm-continuity`-envelope durability — its intended use, a
separate arc.

## Follow-up build round

Scope: `--kv-backend zenoh://<endpoint>` on top of the trait
already sketched in the baseline round.

**Flag**:
```
--kv-backend zenoh://[peer|router]/<endpoint>[?key-prefix=wasmos]
```

**Files**:

| File | Change | LoC |
|------|--------|----:|
| `crates/cli/src/kv.rs` | `KvBackend` trait (baseline plan) | 200 |
| `crates/cli/src/kv_zenoh.rs` (new) | `ZenohKvBackend`: one session at startup, one queryable per bucket, put/get/delete via samples, batch as burst, atomics via HLC-LWW | 350 |
| `crates/cli/src/serve.rs`, `gateway.rs` | Flag wiring + capability grant | 80 |
| `crates/cli/Cargo.toml` | Add `zenoh-wasm-*` path deps behind `zenoh-backend` feature | 15 |
| `crates/cli/src/metrics.rs` | `wasmos_kv_backend_up`, `wasmos_zenoh_samples_total` | 60 |
| Tests | Round-trip against in-process Zenoh peer; multi-node round-trip across two peers | 150 |

Total ~850 LoC — same order as the baseline Redis round, plus
one two-peer integration harness.

**Non-goals**: warm-store snapshot handoff (unchanged from
baseline); CRDT provider integration; openraft continuity.
