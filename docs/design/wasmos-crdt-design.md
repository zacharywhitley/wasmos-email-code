# wasmos-crdt — Design Document

**Status**: Draft 3 — 0.1 substantially landed. All four providers
(Loro, yrs, Automerge, rust-crdt), the host-side registry, and
change-event subscriptions across every backend are in tree and
tested. Open items are ergonomic follow-ups (§12 status lines) rather
than shape decisions.
**Owner**: Zachary Whitley (@zacharywhitley).
**Related ADRs**: wasmos ADR-0006 (bootstrap phases), ADR-0012
(capability grammar), ADR-0015 (Chronos), ADR-0016 (audit).
This document does not itself constitute an ADR; a matching ADR entry
will be filed in the `wasmos` repo once the interface stabilises past
the questions in §12.

---

## 1. Purpose

Give wasmos a **portable, provider-neutral CRDT capability**. Guest
components should be able to open, mutate, and sync CRDT documents
through a WIT interface without pinning to a particular CRDT library.
The wasmos `ProviderRegistry` picks a concrete backend — Loro, `yrs`,
Automerge, or the hand-composed primitives from `rust-crdt`, all four
shipped in 0.1 — based on the manifest's declared sub-capability
closure.

The capability is *general-purpose*: the same interface serves shared
KV state (for the continuity substrate), live topology views (for the
control plane's `RunningGraph`), cache-index metadata (for the artifact
cache), and any future collaborative-editing surface.

## 2. Non-goals

- **Not a new CRDT algorithm.** Every backend is a published Rust
  library. Novel merge semantics are out of scope.
- **Not a cross-library sync bridge.** Loro bytes cannot be applied to
  a Yjs document. The interface makes provider identity explicit; a
  bridge that translates between wire formats is not planned.
- **Not a networking layer.** Transport (Zenoh, WebSocket, WebRTC,
  hand-carried snapshots) is delivered by other wasmos capabilities.
  This capability speaks in opaque delta bytes and version vectors and
  leaves shipping them to peers to the caller.
- **Not tied to arborist.** The bespoke tree CRDT in
  `arborist/plugins/treering/src/crdt/` is welded to arborist's typed
  CST arena and does not lift out; nothing here depends on it.

## 3. Constraints

The design must satisfy these, in decreasing order of hardness:

1. **Provider swap without consumer edits.** A component depending on
   `wasmos:crdt/map` must not need a rebuild when the resolver picks a
   different provider for it.
2. **WIT-shaped values.** All types crossing the interface must be
   expressible in WIT 0.2 (no ad-hoc trait objects, no borrowed
   lifetimes leaking into the wire).
3. **Guest-side WASM friendly.** The core interface must compile
   cleanly for `wasm32-unknown-unknown` and `wasm32-wasip1/wasm32-wasip2`
   consumers. Host-only escape hatches are permissible only when
   labelled as such.
4. **wasmos provider-registry pattern.** Providers must register as
   `wasmos_capability::Provider` values and participate in the
   Phase 6 resolution + explanation surface from `wasmos-graph`.
5. **Capability grammar (ADR-0012).** Sub-caps must be independently
   grantable (`wasmos:crdt/map`, `wasmos:crdt/text`, `wasmos:crdt/tree`
   are distinct grants).
6. **Provider-branded state.** A CRDT document opened under provider
   *X* cannot be silently reopened under provider *Y*; misuse must be
   a typed error, not a mid-op crash.
7. **Auditability (ADR-0016).** Document create / destroy / cap-denied
   events should surface through the existing `AuditSink` used by
   Chronos and the capability authority.

## 4. Backend landscape

Feature coverage of the four candidate crates, condensed. The
right-hand column is what the WIT interface must accommodate to keep
each of them a viable provider without leaking library-specific shapes.

| Feature | Loro | yrs | Automerge | rust-crdt (`crdts`) | WIT accommodation |
|---|:-:|:-:|:-:|:-:|---|
| Map | ✅ | ✅ | ✅ | ✅ | `interface map` |
| List / Array | ✅ | ✅ | ✅ | ~ | `interface array` (see §5.2) |
| Text | ✅ | ✅ | ✅ | ❌ | `interface text` |
| Counter | ✅ | ✅ (PN-counter on YMap) | ✅ | ✅ | `interface counter` |
| Set | ~ | ~ | ~ | ✅ (`ORSet`) | `interface set` |
| Tree | ✅ | ~ (XmlFragment) | ~ (nested map) | ❌ | `interface tree` (opt) |
| Movable List | ✅ | ❌ | ~ (rm+add) | ❌ | `interface movable-list` (opt) |
| Awareness (presence) | ~ | ✅ | ❌ | ❌ | `interface awareness` (opt) |
| Delta / op sync | ✅ | ✅ | ✅ | state-based | `list<u8>` deltas + state-vector |
| WASM target | ✅ | ✅ | ✅ | ✅ | required |
| License | MIT | MIT | MIT | Apache-2.0 | dual MIT / Apache-2 façade |

The universal baseline is **Map, List, Text, Counter**. Anything
richer is an extension interface a provider may opt into.

## 5. Architecture

Three WIT layers.

### 5.1 Core (mandatory)

`interface doc` — universal document surface. Every provider
implements this. It exposes:

- Document lifecycle: constructor with `doc-config`, drop.
- Wire I/O: `apply-delta`, `export-state`, `export-delta-since`,
  `state-vector`.
- Change subscription: `subscribe` returning a `change-stream` handle.

Bytes on the wire are opaque `list<u8>`. Consumers do not attempt to
inspect them; providers version their own encoding.

### 5.2 Typed sub-interfaces (optional per provider)

Each is an independent WIT interface, granted as its own sub-cap.
The WIT-file names carry an `-ops` suffix (`map-ops`, `array-ops`,
`text-ops`, `counter-ops`, `set-ops`) because `map` / `set` / `list`
collide with WIT-reserved type keywords; the suffix is a naming
discipline, not semantic, and applied uniformly so every sub-interface
reads as "operations for a T container":

- `map-ops` — string-keyed map of `value` (see §5.4).
- `array-ops` — indexed sequence: insert, delete, get, len, iter.
- `text-ops` — insert, delete, splice, `to-string`.
- `counter-ops` — increment, decrement, value.
- `set-ops` — add, remove, contains, iter.

Handles into containers (`map-handle`, `array-handle`, …) are opened
from a `document` at a `path: list<string>` (see §12.2). Path syntax
is provider-neutral: each element is a container key at that level.
Providers translate to their internal shape (Loro's `LoroMap` handles,
Yjs's `YMap`, Automerge's `ObjId`).

### 5.3 Extensions (optional, provider-specific but shape-neutral)

Interfaces that only some backends implement:

- `tree-ops` — parent/child moves with cycle prevention. Loro
  today; potentially Automerge tomorrow.
- `movable-list-ops` — order-preserving concurrent moves. Loro
  today; nobody else.
- `awareness-ops` — presence / cursor / ephemeral state. Yjs
  today; not modelled by others.

These live in the same package (`wasmos:crdt`) as separate WIT
interfaces so their absence is a resolver-time decision, not an
`unimplemented!()` at runtime.

### 5.4 Shared value type

The value crossing typed sub-interfaces:

```wit
variant value {
  null,
  bool(bool),
  s64(s64),
  f64(f64),
  string(string),
  bytes(list<u8>),
  container(container-ref),   // pointer to a nested map/array/text/…
}

record container-ref {
  path: path,                 // path = list<string>, see §12.2
  kind: container-kind,
}

enum container-kind {
  map, array, text, counter, set, tree, movable-list,
}
```

Rationale: matches the JSON-shape lowest common denominator of
Automerge / Yjs / Loro. Nested containers are referred to by path
rather than embedded, so the wire type stays small and providers keep
their own object identity.

## 6. Provider contract

Providers register via a Rust trait mirroring the existing
`wasmos-continuity-provider` shape:

```rust
// wasmos-crdt-provider
pub trait CrdtProvider: Send + Sync {
    fn id(&self) -> &str;                       // e.g. "loro", "yrs"
    fn version(&self) -> semver::Version;
    fn implements(&self) -> &'static [SubCap];  // which sub-ifaces
    fn open(&self, config: DocConfig)
        -> Result<Box<dyn CrdtDocument>, CrdtError>;
}

pub enum SubCap {
    Doc, Map, Array, Text, Counter, Set,
    Tree, MovableList, Awareness,
}
```

Registration follows the wasmos ProviderRegistry pattern from
`wasmos-continuity-provider`:

```rust
// crates/wasmos-crdt-loro-provider/src/lib.rs
pub fn provider() -> Provider {
    Provider::new("wasmos:crdt")
        .implements("wasmos:crdt/doc@0.1.0")
        .implements("wasmos:crdt/map-ops@0.1.0")
        .implements("wasmos:crdt/array-ops@0.1.0")
        .implements("wasmos:crdt/text-ops@0.1.0")
        .implements("wasmos:crdt/counter-ops@0.1.0")
        .implements("wasmos:crdt/set-ops@0.1.0")
        .implements("wasmos:crdt/tree-ops@0.1.0")           // loro-only
        .implements("wasmos:crdt/movable-list-ops@0.1.0")   // loro-only
        .rank(RankHint::Prefer)
}
```

The resolver (`wasmos-graph` Phase 6) picks a provider such that
every declared sub-cap in the manifest closure is covered by a
*single* provider — mixing providers per document is not supported
(see §7).

## 7. Interop and provider branding

CRDT wire formats are library-specific. Two consequences flow from
this:

1. **Document state carries its provider stamp.** `doc-config`
   accepts an optional `provider-id`; if omitted, the resolver's pick
   is stamped in at open time. Restore from a snapshot (via the
   continuity substrate) refuses to open under a different
   `provider-id` and returns `crdt-error::provider-mismatch`.
2. **`apply-delta` is provider-checked.** A delta blob is prefixed
   with a fixed 8-byte magic (`b"WMCRDT01"`) followed by a
   provider-id length + bytes and then the raw provider-native
   delta. `apply-delta` rejects blobs whose provider-id does not
   match the document's stamp with the same typed error.

The framing is defined by this crate (not by any single provider) so
the mismatch check is uniform across backends. The framing overhead
is fixed and small (≤ 32 B) relative to real delta payloads.

An explicit sub-cap `wasmos:crdt/interop-ops@0.1.0` is defined and
ships as a **value-level bridge** (landed 2026-08-06, see the §14
change-log entry of the same date). The bridge reads every named
root container from a source `CrdtDocument` and reconstructs the
equivalent tree on a target `CrdtDocument` via the trait surface —
Map / Array / Text / Counter / Set are covered for any
(source, target) pair, including same-provider round-trips.

**Wire-format translation is still out of scope.** Loro bytes still
don't decode into a yrs document; a caller who wants that would need
a wire-format translator no backend supports today, and modelling
it prematurely would still constrain the mainline interface. What
the value-level bridge deliberately does *not* preserve:

- **Causal history.** The target starts fresh — no per-op
  provenance, no vector clocks, no `state_vector` continuity across
  the hop.
- **Per-peer attribution.** A source `PNCounter<u64>` carrying
  contributions from N peers arrives at the target as a single
  `increment(total)` from the target's local peer.
- **Tree / movable-list migration.** Both kinds are Loro-only on
  either side today, so a value-level bridge has nothing to
  translate; passing a `Tree` or `MovableList` root surfaces a
  legible skip in the returned `BridgeReport` instead of an error.

### 7.1 Root-container identity

Root-container identity is not uniform across backends and consumers
need to know which shape they are getting.

Loro and yrs address root containers by name globally:
`get_map("nodes")` on two independent peers yields the same
container-id — the name IS the identity, no coordination needed.
Automerge does not work this way. `open_map(["nodes"])` materialises
`ROOT["nodes"]` as its own op, so two peers that each call it before
syncing concurrently create two different maps at that slot; on merge
one loses. The name is a slot key, not an identity. This is inherent
to Automerge's op-log model — the provider cannot paper over it
without wrapping every root container in a synthetic identity layer,
which would leak into the wire format and break Automerge tooling
that reads the same document directly.

The **canonical bootstrap pattern** for wasmos consumers matches the
one continuity-substrate consumers already use for freeze/restore
initialisation: one peer is designated the seeder, creates the
initial document shape (planting zero-value contents into each root
container as needed), and other peers sync in from that seeder before
making local edits. On Loro/yrs the pattern is redundant but harmless;
on Automerge it is load-bearing. Consumers who skip it get
concurrent-bootstrap divergence on Automerge (one side's container
plus its early writes lose on merge) and just-works semantics on
Loro/yrs.

**Landed 2026-08-05** as `DocConfig::bootstrap: BootstrapMode` (see
the change-log entry of the same date). Three variants:

- `BootstrapMode::Auto` (default) — no advice supplied. Every
  provider behaves exactly as it did before the flag existed;
  existing callers upgrading through `..Default::default()` see no
  new warnings.
- `BootstrapMode::Seed` — this peer is planting the initial document
  shape. Automerge logs a `tracing::debug!` acknowledging the intent;
  Loro / yrs / crdts accept and ignore.
- `BootstrapMode::Join` — this peer is joining an existing document
  and expects to sync in before making local edits. Automerge logs a
  `tracing::warn!` naming the concurrent-plant hazard; Loro / yrs /
  crdts accept and ignore.

The warning is advisory, not a hard error. Consumers who ignore it
get Automerge's original behaviour; consumers who set `Seed` on
exactly one peer avoid the concurrent-plant hazard. Enforcement is
left to the caller because the "right" recovery differs by workload
(retry after an `apply_delta`, block until sync, warn-and-continue,
etc.).

## 8. Capability grammar (ADR-0012)

Each sub-interface is a grantable cap. Manifest fragments look like:

```toml
[capabilities."wasmos:crdt/doc@0.1.0"]
scope = { document-id = "topology" }

[capabilities."wasmos:crdt/map-ops@0.1.0"]
scope = { document-id = "topology", path-prefix = "/nodes" }

[capabilities."wasmos:crdt/tree-ops@0.1.0"]
scope = { document-id = "topology", path-prefix = "/hierarchy" }
```

Scope keys the capability grants understand:

- `document-id: string` — the logical document; providers keyspace
  their storage by this.
- `path-prefix: string` — restrict a typed handle to a subtree of
  the document.
- `writable: bool` — default `true` for typed handles, `false`
  downgrades to read-only ops.

Denials go through the same denial-counter path Chronos uses
(`wasmos-metrics::DenialCounter`), so a component denied
`wasmos:crdt/map-ops` shows up in the same aggregates as one denied
`wasmos:chronos/dispatch`.

## 9. Audit (ADR-0016)

The provider emits `AuditEvent`s at:

- `crdt-document-open` — document-id, provider-id, peer-id, sub-caps
  granted.
- `crdt-document-close` — document-id, cumulative bytes in/out.
- `crdt-cap-denied` — document-id, sub-cap, scope,
  reason (path-out-of-scope, read-only-violation, missing-grant).
- `crdt-provider-mismatch` — document-id, expected provider-id,
  observed provider-id (fires on `apply-delta` and restore).

Delta content is **not** audited by default; it can be arbitrarily
large and often sensitive. A per-document flag
(`audit-deltas: bool`, default `false`) can promote deltas to the
audit stream when a workload's security posture demands it.

## 10. Persistence, snapshots, and continuity integration

CRDT documents plug into the existing `wasmos:continuity` substrate
rather than defining their own storage:

- `document::export-state()` is the snapshot payload the
  `safe-point` / `freeze` handlers already write.
- On `restore`, continuity hands the payload back and the provider
  reconstitutes the document with the same `provider-id` stamp.
- The KV profile in `wasm-continuity-kv` remains authoritative for
  ordinary KV state; CRDT documents are a separate document class
  (`substrate.crdt.<document-id>`) so the provider can keyspace
  storage without colliding with KV keys.

No new storage backend is introduced.

## 11. Rollout

Phased, matching the wasmos convention of shipping the WIT + one
provider before generalising:

- **P0 — WIT + types crate.** Land `wit/wasmos-crdt.wit`, the
  shared `wasmos-crdt-types`, and the `wasmos-crdt-provider` trait
  crate. *Landed 2026-08-05* — no provider yet at land time; the
  host-side registry crate (`wasmos-crdt-registry`) followed as its
  own landing (see change-log entry "Registry landed") once the
  trait shape was validated by P1/P2.
- **P1 — Loro provider.** Ships `doc`, `map`, `array`, `text`,
  `counter`, `set`, `tree`, `movable-list`. First real consumer:
  the RunningGraph pilot in the wasmos control plane (topology as
  a Loro tree). *Landed 2026-08-05* — scope reductions carried over
  into follow-ups:
    * `set` is modelled on `LoroMap` with `Null` values
      (OR-set semantics under Loro's map).
    * Awareness sub-cap is not covered — Loro has no awareness
      protocol; the yrs provider in P2 will fill that gap.
- **P2 — yrs provider.** Ships `doc`, `map`, `array`, `text`,
  `counter`, `set`, `awareness`. Forces the "not every sub-cap is
  covered by every provider" path through the resolver — this is
  the test we want. *Landed 2026-08-05* — scope calls carried over:
    * `counter` covered via a positive-negative counter (PN-counter,
      Shapiro et al. 2011) modelled on a single `YMap`. Each peer
      writes only its own `pos:<client-id>` / `neg:<client-id>` key
      pair, so yrs's LWW-per-key semantics degenerate to the
      monotonic accumulator each PN-counter peer owns.
      `sum(pos) - sum(neg)` is the total; adversarial overflow
      saturates rather than panicking.
    * `tree` and `movable-list` **not** covered — no yrs
      equivalents. Consumers requesting `crdt-consumer-full` will
      not resolve against this provider.
    * `awareness` uses `yrs::sync::Awareness` (yrs 0.27's built-in;
      the standalone `y-sync` crate pins yrs 0.17). We encode local
      state as a flat JSON object with base64-encoded values so the
      WIT `list<u8>` payload survives yrs's string-typed state.
- **P3 — Automerge provider.** Ships `doc`, `map`, `array`, `text`,
  `counter`. Enables Automerge sync-protocol consumers (existing
  automerge-repo integrations) without changing the WIT. *Landed
  2026-08-05* — scope calls carried over:
    * Wire form uses Automerge's own `save()` / `save_after(heads)`
      / `load_incremental()` shape rather than the interactive
      `sync::SyncState` protocol — a single request/response
      matches the WIT `apply-delta` / `export-delta-since`
      surface without leaking bidirectional-negotiation state
      into the trait. Consumers that need the sync-message
      protocol can still layer it over the framed byte channel.
    * `state_vector()` is a plain concatenation of 32-byte
      `ChangeHash` values, framed under the crate-wide
      `WMCRDT01` magic like every other provider. No per-entry
      length prefix is needed because hashes are fixed-size.
    * Peer identity is `ActorId.to_bytes()` verbatim (the WIT
      `list<u8>`). Non-zero bytes required; an empty peer-id is
      rejected. Default-minted actors are 16 bytes to stay
      inline in Automerge's `TinyVec<[u8; 16]>`.
    * Counter is the headline sub-cap here — Automerge's
      counter is integer-native (`i64`), so wasmos consumers
      needing exact large-integer counts (2^60 test in the
      unit suite) should resolve against this provider over
      Loro's `f64`-based one.
    * `set`, `tree`, `movable-list`, `awareness` **not**
      covered — Automerge has no native set/tree/movable-list
      CRDT and no awareness protocol; the map-based set
      encoding used by Loro/yrs would need a shared spec
      before it could be exposed here without provider-specific
      caveats, and that is deferred.
    * `take-pending-changes` now delivers real events (2026-08-05
      landing) via `AutoCommit::diff_incremental` harvested
      per-mutation from the container adapters and on
      `apply_delta`; see §12.1 status line for the shape.
    * Path handling is root-slot only (v0.1); Automerge stores
      root-level containers as properties of the `ROOT` map, so
      `path=["nodes"]` maps to `ROOT["nodes"]` as a Map/List/
      Text object or, for counters, a `ScalarValue::Counter`
      slot planted at open time.
    * Root-container identity behaves differently under Automerge
      than under Loro/yrs — `open_map(["nodes"])` on two peers
      before they sync creates two divergent containers rather
      than converging on one. Documented in §7.1; wasmos consumers
      should follow the single-writer bootstrap pattern to avoid
      it. The `two_peer_sync.rs` integration tests seed on one
      peer and sync before the first concurrent write for exactly
      this reason.
- **P4 — rust-crdt primitives provider.** Ships `counter`, `set`
  only. Justification: some workloads want a simple LWW / OR-set
  and shouldn't pay a document-model tax. Optional; may never ship
  if no consumer materialises. *Landed 2026-08-05* — scope calls
  carried over:
    * `counter` covered via `crdts::PNCounter<u64>`. Peer identity
      is `u64` for every primitive; the WIT `list<u8>` wire is
      8-byte LE, matching the Loro peer-id shape. `PNCounter::read`
      returns `BigInt`; the adapter clamps overflow at `i64::MAX` /
      `i64::MIN` at the trait boundary via a saturating cast rather
      than panicking. Negative deltas fold into the opposite
      direction so `inc_many` / `dec_many` (which want `u64` steps)
      never see a negative count.
    * `set` covered via `crdts::Orswot<String, u64>` — a native
      OR-set-without-tombstones. Add derives an `AddCtx` on each
      call from the current set clock; remove derives an `RmCtx`
      from the member's per-element clock so an observed-remove
      "sees" every prior add. Removing an absent element is a
      no-op.
    * Wire is state-based (the only shape rust-crdt supports
      without a home-rolled dot-context tracker): every
      `export_state` serialises the whole in-memory `DocState`
      (`HashMap<String, PNCounter>` + `HashMap<String, Orswot>`)
      as bincode with `DefaultOptions` (varint integer encoding),
      framed under the crate-wide `WMCRDT01` magic + the
      `"crdts"` provider id. Varint bincode was picked over both
      fixint bincode and serde_json after a probe: on a medium
      workload (10 peers × 100 increments × 20 set entries) the
      three come in at 2.6 KB / 8.8 KB / 6.7 KB respectively —
      VClock entries store `u64` counters that typically
      varint-encode to 1–2 bytes instead of the full 8.
      `export_delta_since(_)` ignores its state-vector argument
      and returns the full state — documented in the trait impl
      doc-comment. `state_vector()` returns an empty framed
      payload for the same reason; the frame stays so
      cross-provider hand-off still fails fast via the
      provider-mismatch check downstream.
    * State-based merge is commutative + associative +
      idempotent, so re-applying the same snapshot bytes is a
      safe no-op — locked by an `idempotent` integration test.
    * Path handling is root-slot only (rust-crdt has no
      nested-container model). Empty and multi-level paths return
      `crdt-error::invalid-path`.
    * `map`, `array`, `text`, `tree`, `movable-list`, and
      `awareness` **not** covered — the trait's default
      `MissingGrant` impls are the correct answer for this
      provider. `open_map_reports_missing_grant` locks that
      boundary as a typed error rather than a panic.
    * `take-pending-changes` returns empty vec at P4 land time.
      A follow-up landed the state-based translation (see the
      "state-based change-event translation for the rust-crdt
      provider" change-log entry below).
    * Registry integration test surface updated in the follow-up
      landing (see change-log entry "P4 registry integration"
      below): the two-provider test file was renamed to
      `three_provider_resolution.rs`; crdts registers with
      `RankHint::Fallback` so it never beats Loro (Prefer) or yrs
      (Neutral) on a rank tie and only wins the pinned path.

## 12. Open questions — resolved for 0.1

Each question below carries the Draft 1 discussion and the Draft 2
decision. Reopen with a follow-up ADR entry once P1/P2 experience
argues against the current call.

1. **Change subscription shape** — Draft 1 weighed polling,
   `wasi:io/poll`, and callbacks. **Decision**: polling
   (`take-pending-changes: func() -> list<change-event>`). Rationale:
   only shape that works uniformly across the three current adapters
   (Wasmtime, WAMR, JS host) without waiting on wasip3 streams.
   Revisit once `wasi:io/streams` stabilises across all three.
   *Status 2026-08-05*: all four providers now deliver real events
   into this call. Loro via `subscribe_root` on the `LoroDoc`, yrs
   via per-container `MapRef`/`ArrayRef`/`TextRef::observe`
   handlers installed lazily on `open_*`, Automerge via
   `AutoCommit::diff_incremental` harvested per-mutation from the
   container adapters and on `apply_delta`, and crdts (rust-crdt)
   via a **dual-path** shape — local mutations push directly from
   the container adapters (`increment`/`decrement`/`add`/`remove` —
   one-to-one intent-preserving translation), while remote
   `apply_delta` reconstructs events by snapshotting each merged
   primitive before/after and diffing the reads (`PNCounter::read`
   BigInt totals; `Orswot::read().val` `HashSet<String>`).
   Coarseness contract: crdts's state-based diff is coarser than
   the callback-driven backends — a batch of remote counter
   contributions from multiple peers surfaces as a single scalar
   `CounterDelta` rather than one per peer or per op; consumers
   wanting per-peer attribution should pick Loro / yrs / Automerge.
   yrs's observer keying is *path-based* (`Vec<String>` + flavour),
   so a nested container at `["outer", "inner"]` gets its own
   observer distinct from any parent-path observer above it, and
   the emitted `ChangeEvent.path` carries the full path from the
   document root. Loro surfaces every root-container change; yrs
   surfaces changes on containers the caller has opened
   (fine-grained observer contract — a remote peer touching a
   never-opened container does not surface until the caller opens
   it, at which point subsequent events flow normally); Automerge —
   being pull-based — surfaces every patch in the doc's `PatchLog`
   regardless of which containers have local handles, matching
   Loro's coverage rather than yrs's fine-grained one; crdts emits
   only for the two primitive types it covers (Counter, Set), each
   at a single-element `[name]` path (rust-crdt has no
   nested-container model). Text splice units differ per backend
   (Loro: Unicode scalars; yrs: UTF-8 bytes, per the doc's default
   `OffsetKind::Bytes`; Automerge: Unicode code points, matching
   the default `TextEncoding::UnicodeCodePoint`) — the WIT
   `text-splice-detail` fields deliberately don't specify a unit
   so consumers reading a provider-branded event stream stay honest
   about the underlying backend. Tree diffs on the Loro side now
   surface as the three flat variants `TreeCreateNode` /
   `TreeMoveNode` / `TreeDeleteNode` (added 2026-08-05, see
   change-log entry); yrs / Automerge / rust-crdt providers do not
   model a tree CRDT, so the tree variants are Loro-only in
   practice today. All three callback / diff backends now emit
   [`ChangeKind::ContainerCreated`] events for planted map / list /
   text (plus counter on Loro, which models a native counter
   container). Automerge sources these from `PutMap` / `PutSeq`
   patches whose value is an object or `ScalarValue::Counter`;
   Loro from `Diff::Map` `updated` entries and `Diff::List`
   `Insert` items carrying a `ValueOrContainer::Container(_)`;
   yrs from `EntryChange::Inserted` / `Change::Added` payloads
   whose `Out` variant is `YMap` / `YArray` / `YText`. The event
   path names the **new** container (parent path + slot) on all
   three backends. Loro / Automerge see every plant regardless of
   what's been opened; yrs only sees the plant if the parent
   container's observer is already installed (documented
   fine-grained observer contract). The rust-crdt provider does
   not model nested containers and therefore never emits this
   variant. Root-container get-or-insert (`open_map(["outer"])`
   on a fresh document) does not surface `ContainerCreated` on
   any backend — Loro/yrs treat named root handles as ambient
   and Automerge drops empty-path patches.
2. **Path syntax** — string with escapes vs component list.
   **Decision**: `type path = list<string>`. Correctness (keys
   containing `/`, `\`, `.` become non-issues) beats the small
   per-call encoding cost. Providers translate to their internal
   handle-lookup shape.

   *Nested-container semantics — landed 2026-08-05.* A path of
   length `N` walks the document root through `N-1` map
   intermediates to a terminal container of the requested kind.
   Semantics are **implicit create-or-open** (matches the
   ergonomics of both Loro's `ensure_mergeable_*` and yrs's
   `get_or_insert_*` at root, extended down the walk): missing
   intermediates and the terminal are created as the requested
   kind on first open; an existing container whose kind differs at
   any hop returns `crdt-error::invalid-path` with a message
   naming the observed vs. requested kinds. Intermediates on the
   walk are always Maps because the path is `list<string>` (only
   maps have string-keyed children). Empty paths remain rejected —
   neither backend's model has an unnamed root container to hand
   out. Setting a `value::container` on a map or array is
   **rejected** in 0.1 (both providers): reference-semantics for
   pre-existing containers leak across scopes in confusing ways;
   consumers create nested containers by opening a handle at the
   deeper path directly, not by embedding a `container-ref` value.
3. **Document identity across restarts** — free-form string vs
   UUIDv5 in a well-known namespace. **Decision**: free-form
   `string` at the WIT layer; the *provider* is free to intern it
   as a UUIDv5 under a `wasmos:crdt:document` namespace for
   deterministic hashing, but consumers see a string. Matches the
   Chronos style of exposing string-typed ids over the wire while
   generating deterministically inside.
4. **Peer-id lifecycle** — provider-native peer-id vs shared opaque
   token. **Decision**: `option<list<u8>>` in `doc-config`. When
   absent, the provider mints a peer-id on first open and stamps it
   into the state; continuity restore round-trips the stamped value.
   Providers document their own peer-id encoding (Loro: 8-byte
   `u64` LE; Yjs: variable-length client-id; Automerge: ActorId
   bytes) but the consumer never has to interpret them.
5. **Concurrent open in the same instance** — one handle per
   `(instance, document-id)` vs unrestricted. **Decision**: one
   handle per `(instance, document-id)`. Opening a second time
   returns `crdt-error::already-open`. This matches Yjs and
   Automerge's expectations and does not lose functionality
   under Loro. Revisit if a workload forces multi-handle sharing
   inside one instance.

## 13. Alternatives considered

- **Adopt arborist's `plugins/treering` CRDT directly.** Rejected:
  it is welded to arborist's typed CST arena, hardcodes
  eg-walker-style ops for tree structure, and would require a full
  extraction pass just to sit behind the WIT. Faster to build on a
  general-purpose backend.
- **Pick a single library and skip the provider layer.** Rejected:
  a general-purpose wasmos capability outlives any single library
  bet; the provider layer costs one indirection and buys backend
  independence for the projected life of wasmos.
- **Model the interface as `wasmos:continuity` extensions.**
  Rejected: continuity is single-writer snapshot-shaped; retro-
  fitting CRDT merge semantics into it would either bloat continuity
  or leave CRDT documents second-class. Keeping them separate lets
  each capability stay small.
- **Automerge + autosurgeon as the single backend, no WIT layer.**
  Rejected on both `list-movable` semantics (automerge models moves
  as remove+insert, losing intent) and op-log growth (bad fit for
  cache-index metadata that churns).

## 14. Change log

- **2026-08-05 — Draft 1.** Initial write-up. Covers §1–§13.
  Blockers for Draft 2: resolution of §12 (change-subscription
  shape, path syntax, peer-id lifecycle).
- **2026-08-05 — Draft 2.** Resolved §12.1–§12.5 for 0.1: polling
  subscription, `list<string>` path, string-typed document-id
  (provider-side UUIDv5 optional), provider-minted peer-id with
  continuity round-trip, one handle per (instance, document-id).
  Also folded the CRDT-list interface rename (`list` collides with
  the WIT built-in `list<T>`; renamed to `array`) into §5.2 and §4.
  Ready for P0 (WIT + types + provider trait).
- **2026-08-05 — P1 landed.** Loro provider (`wasmos-crdt-
  loro-provider`) covers doc + map + array + text + counter + set +
  tree + movable-list; awareness stays uncovered pending yrs. Six
  integration tests validate framing, provider-mismatch rejection,
  concurrent-edit convergence for map / text / tree. Documented
  scope reductions folded into §11 P1 bullet.
- **2026-08-05 — P2 landed.** yrs provider (`wasmos-crdt-yrs-
  provider`) covers doc + map + array + text + set + awareness.
  Counter, tree, movable-list deliberately absent — first exercise
  of the resolver's "not every sub-cap is covered" path
  (three unit tests assert `MissingGrant` on each). Seven
  integration tests parallel Loro's plus the awareness-roundtrip
  test. Awareness uses yrs 0.27's built-in `yrs::sync::Awareness`
  (the standalone y-sync crate pins yrs 0.17). Cross-provider
  delta rejection verified against synthetic `loro`-framed input
  — the two providers' framing is uniform even though their wire
  formats are incompatible.
- **2026-08-05 — P3 landed.** Automerge provider
  (`wasmos-crdt-automerge-provider`) covers doc + map + array +
  text + counter. Third exercise of the resolver's "not every
  sub-cap is covered" path — set / tree / movable-list /
  awareness are deliberately absent. Six integration tests
  parallel Loro's plus a counter-concurrent-increments
  convergence test that exercises Automerge's integer-native
  counter (the sub-cap where this provider outperforms Loro's
  `f64`-based one). Framing uses the `save()` /
  `save_after(heads)` / `load_incremental()` wire shape rather
  than the interactive sync protocol; state-vector encoding is
  a plain concatenation of 32-byte `ChangeHash` values framed
  under the crate-wide `WMCRDT01` magic. Peer identity is
  `ActorId` bytes verbatim (16-byte default, matching
  Automerge's inline `TinyVec` layout). Cross-provider delta
  rejection verified against synthetic `loro`-framed input —
  three-provider framing is uniform even though the wire
  formats are pairwise incompatible.
- **2026-08-05 — yrs counter sub-cap.** Follow-up on the P2
  scope call: `wasmos-crdt-yrs-provider` now covers
  `wasmos:crdt/counter-ops@0.1.0` via a PN-counter modelled on a
  single `YMap`. Keys are the flat `pos:<client-id>` /
  `neg:<client-id>` scheme (chosen over nested `YMap { pos, neg }`
  because nested-container plumbing is not yet in the 0.1 provider
  path handling); values are `Any::BigInt(i64)`; each peer only
  writes its own two keys so LWW-per-key is exact. `value()`
  walks the map once, summing pos and neg with `saturating_add`;
  adversarial overflow clamps at `i64::MAX` / `i64::MIN` rather
  than panicking. Two provider-level unit tests plus four
  two-peer integration tests (single-writer snapshot roundtrip,
  concurrent `+3` / `+5` → `+8`, concurrent `+5` / `−2` → `+3`,
  zero-then-decrement → `−4`). Registry integration test surface
  updated in lockstep: `counter_request_picks_loro_uniquely`
  became `counter_request_prefers_loro_over_yrs` (both providers
  qualify; Loro still wins on Prefer with a `ChosenByRank`
  reason); `counter_plus_awareness_finds_nobody...` was replaced
  by `tree_plus_awareness_finds_nobody...` to keep the "no
  single provider covers X + Y" pattern (tree is loro-only,
  awareness is yrs-only); the pinned-yrs missing-sub-cap test now
  uses `Tree` in place of `Counter`. §4 backend matrix reflects
  the new coverage; §11 P2 landing note updated to remove the
  "counter absent" caveat.
- **2026-08-05 — Change events landed.** `take-pending-changes`
  no longer returns an empty vec on either provider. Loro wires a
  single `subscribe_root` on the `LoroDoc` at open time; the
  callback translates each `ContainerDiff` into one or more
  `ChangeEvent`s and pushes them into an `Arc<Mutex<Vec<ChangeEvent>>>`
  that the polling method drains. Root and nested containers both
  surface — the callback reads the walked path straight off
  `ContainerDiff::path` (see the 2026-08-05 nested-events follow-up
  below); the original landing shipped with root-only translation
  as a v0.1-single-element-path shortcut, promptly widened once
  the nested-container adapters landed. yrs wires per-root-container
  observers (`MapRef`/`ArrayRef`/`TextRef::observe`) installed
  lazily on the first `open_map`/`open_array`/`open_text`/
  `open_set` for a given root — chosen over a single
  `Doc::observe_update_v2` because typed events translate directly
  to the `ChangeKind` variants without re-decoding opaque update
  bytes. The fine-grained shape matches Loro's granularity; the
  cost is a documented caveat — a remote peer touching a
  never-opened container on this side does not surface until the
  caller opens it. Translation tables and precision notes
  (counter `f64→i64` saturating cast on Loro; text splice unit
  divergence — Loro Unicode scalars vs yrs UTF-8 bytes) live in
  the two provider `events` modules. Loro adds 9 integration
  tests (`local_{map_set,map_delete,text_insert,text_delete,
  array_ops,counter_increment}_surfaces_*`, plus
  `apply_delta_surfaces_events_on_receiver`,
  `concurrent_edits_surface_on_apply`, `second_drain_returns_empty`);
  yrs adds 10 (parallel coverage plus `local_set_ops_surface_*`
  and `reopening_container_does_not_double_fire`). yrs's counter
  initially surfaced as `MapSet(pos:<client>)` / `MapSet(neg:
  <client>)` events since it's modelled on a Map — that leakage
  was resolved in the 2026-08-05 events follow-up below via an
  `ObservedAs::Counter` observer flavour that sums the pos/neg
  deltas per callback fire. §12.1 decision line updated to
  reflect the delivered shape; §11 P1/P2 stub caveats removed.
- **2026-08-05 — Loro change events cover nested containers.**
  Follow-up to the change-events landing above: the Loro callback
  no longer skips diffs on `ContainerID::Normal` targets. Every
  `ContainerDiff` already carries a walked `path: &[(ContainerID,
  Index)]` populated by Loro at event-dispatch time (same arena
  walk `LoroDoc::get_path_to_container` would take, without the
  extra state-lock hop). The callback maps that segment vector to
  the wasmos `Path` (`Vec<String>`) by projecting each `Index`
  through `Display`: `Key(k) → k`, `Seq(n) → decimal`, `Node(id)
  → peer@counter`. Root diffs continue to produce `[name]`; nested
  diffs now surface at the full `[outer, inner, …]` path, matching
  the walkers landed by the nested-paths change. Empty paths (a
  rare "detached / not-yet-reachable" case Loro documents on
  `get_path_to_container`) skip silently rather than emit a
  zero-length wasmos path. Tree diffs stayed skipped at this landing
  purely because no matching flat `ChangeKind` variant existed yet;
  that gap was closed in the 2026-08-05 tree-events follow-up
  further down.
  4 new integration tests (`nested_{map_set,array_insert,
  text_insert}_surfaces_at_full_path` plus
  `apply_delta_surfaces_nested_events_on_receiver`).
- **2026-08-05 — Registry landed.** `wasmos-crdt-registry`
  crate — `CrdtRegistry` with `register(provider, rank)` and
  `pick(&[SubCap]) -> Result<Pick, PickFailure>`. Rank hint
  (`Prefer` / `Neutral` / `Fallback`) with registration-order
  tie-break inside a tier; explicit `Pick` explanation
  (`UniqueMatch` vs `ChosenByRank { rank, others }`) and
  `PickFailure::explain()` matching the wasmos-graph Phase 6
  pick-explanation shape. 9 unit tests + 8 integration tests
  (`tests/two_provider_resolution.rs` with loro + yrs registered):
  baseline picks Loro (Prefer), counter/tree pick Loro uniquely,
  awareness picks yrs uniquely, `counter + awareness` fails with
  per-provider missing-cap rejections, `open(cfg, requested)`
  wires the pick through to a live document, pinning bypasses
  rank but is still coverage-checked before dispatch. Registry
  goes before wasmos-graph integration — that maps
  `PickFailure::explain()` into the ResolvedGraph explanation
  surface in a follow-up ADR in the wasmos repo.
- **2026-08-05 — Nested-container paths landed.** Both
  `wasmos-crdt-loro-provider` and `wasmos-crdt-yrs-provider` now
  accept `path: list<string>` with `len >= 1`; empty paths remain
  rejected. Semantics: implicit create-or-open (§12.2 landed
  note). Loro walker uses `LoroMap::ensure_mergeable_*` per hop;
  yrs walker uses `MapRef::insert(&mut txn, key, <Prelim>::default())`
  after a `get(txn, key)` kind check. Kind mismatch at any hop —
  intermediate or terminal — returns `crdt-error::invalid-path`
  naming the observed vs. requested kinds. `value::container` on
  set/insert stays rejected in 0.1: consumers open a nested handle
  at the deeper path instead. 8 new unit tests (4 per provider)
  plus 2 integration tests exercising round-trip through
  export-state / apply-delta.
- **2026-08-05 — Loro movable-list uses native identity.** The item
  ids surfaced by `movable-list::insert` are now hex-encoded Loro
  `Cursor` bytes (`loro::cursor::Cursor::encode`), decoded back on
  `delete` / `move-item` and resolved to the current index via
  `LoroDoc::get_cursor_pos`. Replaces the interim position-derived
  synthetic scheme, which stored per-adapter `id → last-known-index`
  state that did not survive the natural open-mutate-drop pattern
  and would have addressed the wrong element after a remote insert
  even if it had. New integration test
  `movable_list_id_survives_remote_shift` exercises the concurrent-
  shift case that the synthetic scheme failed on.
- **2026-08-05 — P4 landed.** rust-crdt primitives provider
  (`wasmos-crdt-crdts-provider`) covers doc + counter + set only —
  the deliberately-narrow surface documented in §11 P4. Counter is
  `crdts::PNCounter<u64>`; set is `crdts::Orswot<String, u64>`;
  peer identity is a u64 encoded as 8-byte LE (matching Loro's
  wire shape). Fourth exercise of the resolver's "not every
  sub-cap is covered" path — map / array / text / tree /
  movable-list / awareness all deliberately absent and surface
  `MissingGrant` (locked by `open_map_reports_missing_grant`).
  Wire is state-based (the only shape rust-crdt supports without
  a home-rolled dot-context tracker): every `export_state`
  serialises the whole in-memory `DocState` as bincode, framed
  under the crate-wide `WMCRDT01` magic + the `"crdts"` provider
  id. `export_delta_since(_)` ignores its state-vector argument
  and returns the full state; `state_vector()` returns an empty
  framed payload — both documented in the trait impl. State-based
  merge is commutative + associative + idempotent, locked by a
  double-apply integration test. Nine integration tests cover
  snapshot roundtrip / concurrent-increment / mixed +/-
  convergence / idempotency for counter, add-remove / observed-
  remove / snapshot-elements convergence for set, plus the
  cross-provider mismatch and missing-grant boundary. Registry
  integration test surface picked up in the follow-up landing
  documented below ("P4 registry integration").
- **2026-08-05 — yrs `CounterDelta` translation + nested-container
  observers.** Two related follow-ups on the change-event surface,
  landed together. First, `ObservedAs::Counter` variant added to
  the yrs provider's observer registry: the counter's backing
  `YMap` events are now translated into a single scalar
  `ChangeKind::CounterDelta(i64)` per callback fire rather than
  leaking the raw `MapSet(pos:<client>)` / `MapSet(neg:<client>)`
  events. Batching is *per-callback* (yrs fires observers once per
  committed transaction): `c.increment(3); c.increment(5)`
  produces two events `CounterDelta(3)` + `CounterDelta(5)`
  because each mutation opens its own `transact_mut`; a remote
  `apply_delta` carrying multiple pos/neg updates sums to one
  `CounterDelta`. Delta math on `Updated` uses
  `new.saturating_sub(old)`; `pos:` contributes positively,
  `neg:` negatively; every step uses saturating arithmetic so an
  adversarial overflow clamps at `i64::MAX` / `i64::MIN` matching
  the `value()` policy. Second, observer keying moved from
  `(root_name: String, flavour)` to `(path: Vec<String>,
  flavour)`; the `if path.len() == 1` gate on every adapter is
  gone so nested Map/Array/Text/Set/Counter containers register
  their own observers and emit `ChangeEvent`s at their full path.
  Five new integration tests
  (`counter_local_increment_surfaces_counter_delta`,
  `counter_apply_delta_surfaces_counter_delta_on_receiver`,
  `nested_{map_set,text_insert,counter_increment}_surfaces_at_full_path`);
  §12.1 status line updated to note the path-based keying.
- **2026-08-05 — Loro tree mutations surface as `ChangeKind`.**
  Follow-up to the change-events landing above: `Diff::Tree` no
  longer skips. The Loro callback walks the batch's
  `TreeDiff::diff: Vec<TreeDiffItem>` and translates each item's
  `TreeExternalDiff` action — `Create { parent, .. }` →
  `TreeCreateNode { node, parent }`, `Move { parent, .. }` →
  `TreeMoveNode { node, new_parent }`, `Delete { .. }` →
  `TreeDeleteNode { node }`. Node ids surface as
  `TreeID::to_string()` (`peer@counter`), the same shape
  `LoroTreeAdapter` already hands back from `create_node`, so a
  consumer can feed a `TreeCreateNode.node` straight back into
  `tree.move_node(node, …)` without conversion. `TreeParentId::Root`
  maps to `None` (the natural "no parent" the caller passed to
  `create_node`); `TreeParentId::Deleted` and `TreeParentId::Unexist`
  also collapse to `None` — neither is round-trippable through
  `move_node`, matching the projection `LoroTreeAdapter::parent`
  already applies. Emission order within a batch follows Loro's
  `TreeDiff::diff` order, which is the causal order the underlying
  operations were applied in (append-order in
  `loro_internal::delta::tree::TreeDiff::compose`); a parent-create
  therefore precedes its child-create in the emitted stream,
  matching the order a downstream consumer needs to rebuild a
  mirror tree. `ChangeKind` grew three variants
  (`TreeCreateNode { node, parent }`,
  `TreeMoveNode { node, new_parent }`, `TreeDeleteNode { node }`);
  the WIT `change-kind` variant grew the matching three arms via
  new `tree-create-node-detail` / `tree-move-node-detail` records
  plus a bare-string `tree-delete-node(string)` (single-field
  variants don't need a named record). Five new integration tests
  in `crates/wasmos-crdt-loro-provider/tests/change_events.rs`
  (`local_tree_create_node_surfaces_tree_create_node`,
  `local_tree_child_create_surfaces_with_parent`,
  `local_tree_move_node_surfaces_tree_move_node`,
  `local_tree_delete_node_surfaces_tree_delete_node`,
  `apply_delta_surfaces_tree_events_on_receiver`). §12.1 status
  line updated: tree diffs are no longer skipped on the Loro side;
  yrs/Automerge/rust-crdt providers do not model a tree CRDT, so
  the new variants are Loro-only in practice today.
- **2026-08-05 — P4 registry integration.** The rust-crdt provider is
  now wired into the registry's integration test surface and the
  `shared_config` example alongside Loro and yrs. Rank choice:
  `RankHint::Fallback` — matches the design §11 P4 language that
  this provider "may never ship if no consumer materialises", keeps
  every rank-tie outcome stable (Loro still wins the counter and set
  requests both providers already covered), and reserves the crdts
  document surface for callers who pin it explicitly. Test file
  renamed `two_provider_resolution.rs` → `three_provider_resolution.rs`.
  Two existing tests changed: `counter_request_prefers_loro_over_yrs`
  → `counter_request_prefers_loro_over_yrs_and_crdts` with the
  `others` list now `[yrs, crdts]`; `tree_plus_awareness_finds_nobody...`
  extended to assert crdts appears in `considered` with `missing =
  Tree` (first uncovered sub-cap in request order). Three new tests:
  `set_request_prefers_loro_with_two_other_qualifying_providers`
  (mirrors the counter shape on set), `pinning_crdts_bypasses_rank_for_counter_and_set`
  (Fallback rank overridden by an explicit pin on a doc + counter +
  set request), `counter_only_pick_with_crdts_pinned_uses_crdts`
  (Fallback rank overridden by an explicit pin on a doc + counter
  request the resolver would otherwise route to Loro). The other
  six tests (`baseline_request_prefers_loro`,
  `awareness_request_picks_yrs_uniquely`,
  `tree_request_picks_loro_uniquely`,
  `open_writes_to_the_picked_provider`,
  `open_with_pinned_provider_bypasses_rank`,
  `open_with_pinned_provider_missing_sub_cap_errors`) pass
  unchanged — crdts misses at least one sub-cap in each of those
  requests. The `[with counter]` line of the `shared_config`
  example's narration now reads
  `— rank Prefer, other qualifying providers: yrs, crdts`; the
  tree + awareness failure demo continues to fire because crdts
  covers neither.
- **2026-08-05 — Automerge change events landed.**
  `wasmos-crdt-automerge-provider::take_pending_changes` no longer
  returns an empty vec — the new `events` module translates
  Automerge patches into `ChangeEvent`s and drains them into a
  shared `Arc<Mutex<Vec<ChangeEvent>>>` on the document. Wire is
  `AutoCommit::diff_incremental()` harvested opportunistically:
  every container-adapter mutation (`map.set`, `array.insert`,
  `text.splice_text`, `counter.increment`, …) runs one
  `diff_incremental` after its op is applied so
  `AutoCommit`'s naturally-batched transactions become
  per-mutation commits — without that step, a `push; push;
  delete` sequence would coalesce inside Automerge's
  `patch_builder` into a single `Insert` patch with a trimmed
  value list and the individual events would never surface.
  `apply_delta` runs the same harvest so remote-origin patches
  land in the same buffer. Chose `diff_incremental` over an
  observer pattern because Automerge 0.10 exposes no callback
  surface — the observation model is pull-based (`make_patches`,
  `diff_incremental`), and the internal `PatchLog` already
  captures ops from local `Transactable` calls *and* from
  `load_incremental` uniformly, so no per-container observer
  bookkeeping is needed. Translation table lives in
  `events::translate_patch` and covers `PutMap` / `DeleteMap` /
  `PutSeq` / `Insert` / `SpliceText` / `DeleteSeq` (parent-type
  disambiguation on the DeleteSeq → Text/List route via
  `AutoCommit::object_type`) / `Increment` — `PutMap`/`PutSeq`
  with an object or `ScalarValue::Counter` value emit
  `ContainerCreated` rather than `MapSet`/`PutSeq`; empty-path
  events (patches on the unnamed root) are dropped so consumers
  only see events at wasmos-addressable paths. Nine integration
  tests parallel the Loro / yrs coverage plus a
  `nested_map_set_surfaces_at_full_path` case that mints a nested
  structure through a bare `AutoCommit`, wraps it as a wasmos
  framed delta, and `apply_delta`s it into the wasmos document to
  exercise the multi-hop path walker. §12.1 status line updated;
  §11 P3 stub caveat removed.
- **2026-08-05 — crdts change events landed (state-based diff
  shape).** `wasmos-crdt-crdts-provider::take_pending_changes`
  now returns real events instead of the P4 empty-vec stub.
  rust-crdt is state-based (`crdts::CvRDT::merge` is the entire
  mutation surface for a remote update), so there is no per-op
  observation callback to hook. The provider ships a *dual-path*
  shape:
  * **Path A (local mutations)** — the container adapters
    (`CrdtsCounterAdapter`, `CrdtsSetAdapter`) push a
    [`ChangeEvent`] directly into the document's
    `Arc<Mutex<Vec<ChangeEvent>>>` pending buffer after each
    `increment`/`decrement`/`add`/`remove` call. This is
    intent-preserving one-to-one translation: the adapter knows
    exactly which op was requested and emits the matching
    `CounterDelta`/`SetAdd`/`SetDelete`. `decrement(n)` emits
    `CounterDelta(-n)` with saturating negation for the
    `n == i64::MAX` corner.
  * **Path B (remote `apply_delta`)** — `apply_delta` snapshots
    each named primitive's read view before merge, merges, then
    diffs the two readings and emits reconstructed events.
    Counter uses `PNCounter::read` (BigInt); if the total
    changed, emit a single `CounterDelta(post - pre)` saturated
    to `i64`. Set uses `Orswot::read().val` (`HashSet<String>`);
    elements in `post \ pre` become `SetAdd`, elements in
    `pre \ post` become `SetDelete`. Idempotent re-apply is
    naturally quiet: `pre == post` on the second merge produces
    no events.
  Path B is coarser than the callback-driven backends: a batch
  of remote counter contributions from multiple peers collapses
  into a single scalar `CounterDelta` because the diff observes
  the net effect on the local total, not the per-peer or per-op
  breakdown. Consumers wanting per-peer attribution should pick
  Loro / yrs / Automerge. Every crdts event carries a
  single-element `[name]` path — rust-crdt has no
  nested-container model (`root_slot` rejects `len != 1`
  paths). Eight integration tests
  (`local_counter_increment_surfaces_counter_delta`,
  `local_counter_decrement_surfaces_negative_delta`,
  `local_set_{add,remove}_surfaces_set_{add,delete}`,
  `apply_delta_surfaces_counter_delta_diff`,
  `apply_delta_surfaces_set_add_and_delete_from_diff`,
  `idempotent_apply_delta_stays_quiet_on_second_apply`,
  `second_drain_returns_empty`). §11 P4 stub caveat rewritten;
  §12.1 status line now names all four delivering providers.
- **2026-08-05 — ContainerCreated parity across Loro / yrs.**
  Closes the §12.1 follow-up flagged earlier ("Loro and yrs
  currently don't emit ContainerCreated at all"). Both providers
  now translate container-plant events into
  [`ChangeKind::ContainerCreated`] with the same path shape the
  Automerge provider uses: parent path + slot, i.e. the new
  container's own path. Loro sources these from the existing
  `subscribe_root` batch — `Diff::Map` `updated` entries carrying
  a `Some(ValueOrContainer::Container(_))` and `Diff::List`
  `Insert` items carrying a container payload become
  ContainerCreated instead of the pre-existing MapSet /
  ArrayInsert; a `Container::Counter` / `Container::Tree` /
  `Container::MovableList` payload lands with the corresponding
  wasmos `ContainerKind`. To make the plant observable
  immediately after `open_*` (rather than waiting for a
  subsequent mutation to trigger `AutoCommit`'s buffer flush),
  `walk_to_parent_map` and the walker macro now call
  `doc.commit()` right after any newly-planted intermediate or
  terminal — a no-op when no plant happened, so pre-existing
  containers pay nothing. yrs sources ContainerCreated from the
  per-container observer callbacks — `EntryChange::Inserted` /
  `EntryChange::Updated` on Map flavour whose new-value `Out`
  variant is `YMap` / `YArray` / `YText`, and `Change::Added`
  values with the same discrimination on the Array observer. The
  Set flavour never sees a container (adapter writes `Any::Null`
  only) so it stays on the SetAdd route. Two new caveats
  documented on the yrs `events` module: the fine-grained
  observer contract means the **parent** container must have been
  opened at least once for the plant to surface (no observer
  covers an un-opened parent); and root-container get-or-insert
  does not surface ContainerCreated on either backend — Loro/yrs
  treat named root handles as ambient (matches Automerge's
  empty-path drop). Five integration tests per provider
  (`nested_map_plant_surfaces_container_created`,
  `nested_array_plant_surfaces_container_created`,
  `nested_text_plant_surfaces_container_created`,
  `deeply_nested_plant_surfaces_at_immediate_parent`,
  `apply_delta_surfaces_container_created_on_receiver`) plus a
  Loro-specific `nested_counter_plant_surfaces_container_created`
  covering the native counter container. §12.1 status line
  updated; the follow-up caveat is resolved.
- **2026-08-05 — Benchmarks landed.** New crate
  `wasmos-crdt-bench` stands up a criterion-based suite across
  the four registered providers. Six groups: `map_insert`
  (100 / 1 000 / 10 000 entries, Loro / yrs / Automerge),
  `map_read` (10 000-entry population, 256 pseudo-random gets,
  same three providers), `text_splice` (1 000 fixed 10-byte
  chunks, same three), `counter_increment` (10 000 `+1` calls,
  all four), `snapshot_roundtrip` (`export_state` +
  `apply_delta` on a medium map+text workload for the op-based
  three, counter+set for crdts), and `concurrent_merge`
  (two peers × 100 disjoint edits then bidirectional
  `export_delta_since` / `apply_delta`; op-based three use maps,
  crdts uses OR-set). Not wired into CI — consumers run
  `cargo bench -p wasmos-crdt-bench` and read the HTML reports
  criterion writes under `target/criterion/`. Fairness caveats
  are documented in the harness comments and the crate README:
  yrs's counter is a `YMap`-based PN-counter (three map ops per
  `increment`, expected to run behind the other three on the
  counter group); crdts is state-based (`export_delta_since`
  transfers full state on every sync, O(state) rather than
  O(new-ops)); and Loro's `f64` counter matches Automerge's
  `i64` throughput but loses precision above `2^53` (a
  correctness constraint that never surfaces in the bench
  range but always matters at pick-a-backend time).
- **2026-08-05 — Second worked example landed.** A
  `collab_document` example
  (`crates/wasmos-crdt-registry/examples/collab_document.rs`, runnable
  via `cargo run --example collab_document -p wasmos-crdt-registry`)
  exercises the sub-caps `shared_config` leaves out: Text
  (concurrent title inserts), Counter (concurrent votes summing to
  five), and Tree (concurrent section moves). Each phase asserts
  cross-peer convergence and dumps one host's
  `take_pending_changes` stream so the reader watches the
  change-event surface flow. Tree is Loro-only, so the resolver
  picks Loro naturally without an explicit pin — the example runs
  through the same three-provider registry `shared_config` builds.
  Observations worth noting: (a) the Counter stream reads the
  local-per-op / imported-batched split cleanly — three self +1
  events plus one lump-sum +2 on host A, mirrored the other way on
  host B; (b) the Tree stream after two divergent moves surfaces
  ten events on the receiver (a delete-then-recreate reconciliation
  pass plus the moves themselves), which is Loro's honest tree-diff
  shape, not a wasmos-crdt translation gap. README updated to list
  both examples under a shared "Try it" heading.
- **2026-08-05 — Contributor docs landed.** Two new files at the
  top level. `CONTRIBUTING.md` is the entry point: how the tree
  gets built (the multi-agent fan-out pattern that explains the
  same-day change-log clustering, with the standard-PR path
  called out equally), the `make test` / `make lint` /
  `make fmt` / `make ci` cargo-plus-act loop, the workspace
  clippy-pedantic + `#![forbid(unsafe_code)]` conventions, and
  conventional-commit discipline. `docs/adding-a-provider.md` is
  the recipe distilled from the P1/P2/P3/P4 landings: crate
  layout, `PROVIDER_ID` + `IMPLEMENTS` const shape, framing
  contract (`FramedDelta::encode` on export, `decode` +
  `ProviderMismatch` on import), peer-identity encoding (each
  provider's chosen shape flattened to `list<u8>` at the wire),
  the `Arc<Mutex<HashSet<String>>>` single-open registry, the
  four change-event shapes the existing providers landed
  (Loro single-subscription, yrs per-container observers,
  Automerge pull-based diff, rust-crdt local-emit + pre/post-
  diff), registration into
  `three_provider_resolution.rs` + `shared_config.rs`, and the
  two-peer-sync + change-events integration-test baselines. Both
  documents are prose-first and pointer-heavy; they reference the
  existing provider crates by path rather than inlining code
  larger than a ten-line skeleton.
- **2026-08-05 — `DocConfig::bootstrap` landed.** Closes the §7.1
  deferred follow-up. New WIT enum `bootstrap-mode` with variants
  `auto` / `seed` / `join` and a matching `bootstrap` field on
  `doc-config`; mirrored in Rust as `BootstrapMode` on `DocConfig`
  with `#[derive(Default)]` selecting `Auto` so existing callers
  upgrading through `..Default::default()` see no behaviour change.
  Provider posture: Automerge is the only backend where root-
  container identity is op-order sensitive, so it logs a
  `tracing::warn!` on `Join` against a fresh document (naming the
  concurrent-plant hazard the design §7.1 note describes) and a
  `tracing::debug!` on `Seed` acknowledging the seeder intent;
  Loro / yrs / crdts accept the field, ignore it, and document at
  the `open()` call site that their root-container identity is
  name-derived. `tracing` added as a dep to the Automerge provider
  only — the other three don't need to log anything. Five new
  tests: `bootstrap_mode_default_is_auto` in
  `wasmos-crdt-types` locks the `Default` selection;
  `automerge_join_on_fresh_doc_logs_warning`,
  `automerge_seed_is_silent_operation`, and
  `automerge_auto_is_silent_operation` in the Automerge provider
  cover the three postures via `tracing-test`'s `#[traced_test]`
  attribute (installs a subscriber and gives us `logs_contain`);
  the four provider `identity_and_pinning` unit tests each open
  with `BootstrapMode::Seed` as a case, proving the field is
  accepted without breaking the open path. The warning is advisory
  — apply_delta from the seeder still recovers the correct shape as
  long as it lands before the joining peer touches any root
  container locally. §7.1 rewritten to move the "deferred" line
  into a "landed" note documenting the three variants.
- **2026-08-05 — Benchmark baseline captured.** Ran the full
  `wasmos-crdt-bench` suite on an Apple M2 Max / macOS 15.5 /
  `rustc 1.97.1 stable` release build; per-group medians and a
  fastest-to-slowest ordering per group are now written up under
  "Baseline results" in `crates/wasmos-crdt-bench/README.md`.
  Headline surprise: yrs edges Loro on `counter_increment`
  (~11 ms vs ~18 ms per 10 000 ops), contradicting the harness's
  a-priori "yrs should be noticeably slower on counter" prediction
  — the prediction is left in place as an honest before/after
  contrast rather than rewritten out.
- **2026-08-05 — Host bindings landed.** `wasmos-crdt-host` crate:
  wasmtime host-side WIT bindings for the `crdt-consumer` world
  backed by `CrdtRegistry`. Wasmtime `47.0.3` with the
  `component-model + runtime + cranelift` features; the `bindgen!`
  macro emits per-interface `Host` / `HostDocument` /
  `HostMapHandle` / … traits plus a top-level
  `CrdtConsumer::add_to_linker` that gets rewrapped as
  `wasmos_crdt_host::add_to_linker(&mut Linker<HostCrdt>)`. The
  `HasData` marker is `HostCrdtData` with
  `type Data<'a> = &'a mut HostCrdt`, so `impl Host* for &mut
  HostCrdt` covers every dispatch. Resource-table shape: `document`
  → `DocEntry { inner: Result<Box<dyn CrdtDocument>, CrdtError>,
  fallback_document_id, fallback_provider_id }`, and each container
  handle → `HandleEntry { doc_rep, path }` — every guest call
  re-opens the container through the parent document's trait
  method, because `Box<dyn CrdtMap + '_>` borrows the doc for its
  lifetime and cannot survive across guest calls. Bindgen marker
  enums (`Document`, `MapHandle`, …) are unconstructible, so
  `Resource<T>` is cast by rep at the ABI boundary
  (`Resource::new_own(rep)`). The WIT `document.constructor` has no
  return type, so a failed `CrdtRegistry::open` is stored inside the
  resource; identity accessors return the config-supplied strings
  and the first fallible method surfaces the underlying error.
  `OpenError` collapses into `CrdtError::MissingGrant` /
  `CrdtError::Io` because the WIT `crdt-error` variant has no
  distinct "no provider registered" case. Convert helpers in
  `convert.rs` do total translations (`Value`, `CrdtError`,
  `DocConfig`, `ChangeEvent`, `ContainerKind`, `ContainerRef`); 5
  unit tests exercise the round-trips. Test surface (15 total): 8
  unit + 7 integration (`tests/host_wiring.rs`) — `add_to_linker`
  is idempotency-checked; a `Store<HostCrdt>` roundtrips through
  `HostCrdt::new`; the resource-table cast is exercised by opening
  a document, opening a map/text handle, doing get/set/insert
  cycles, and confirming `state_vector` / `export_state` return
  nonempty bytes after a write; a "poisoned document" test
  registers no providers, opens the doc, and asserts the fallback
  identity accessors plus the first fallible method surface the
  error. Guest-component integration deferred — needs a separate
  `wit-bindgen` guest crate and a `wasm32-wasip2` toolchain, out of
  scope for 0.1. Non-scope: JS/WAMR bindings, guest-side
  wit-bindgen scaffold, `wasmos_capability::Provider` bridge.
- **2026-08-06 — `wasmos:crdt/interop-ops@0.1.0` value-level bridge
  landed.** Closes the §7 "reserved but not shipped" slot with the
  honest 0.1 shape: a `wasmos-crdt-interop` crate whose
  `ValueBridge` reads every named root container from a source
  `CrdtDocument` and reconstructs the equivalent tree on a target
  `CrdtDocument`, using only the trait surface. Any (source,
  target) pair the trait covers is legal, including same-provider
  round-trips (the design flags the more-efficient
  `state_vector` / `export_state` / `apply_delta` path as a
  should-prefer). Coverage: Map / Array / Text / Counter / Set,
  which is every container kind implemented by more than one
  backend. Tree and MovableList in the caller's roots list surface
  as `BridgeSkip` entries in the returned `BridgeReport` — both are
  Loro-only source *and* target, so cross-backend translation has
  nothing to compare against. New WIT interface `interop-ops` with
  `bridge-root` / `bridge-skip` / `bridge-report` records + a
  `bridge(source, target, roots)` fn, exported from `crdt-provider`
  and imported by `crdt-consumer-full`. New `SubCap::Interop`
  variant on the provider trait — the resolver machinery now sees
  interop as a first-class capability. Rust surface: `CrdtInterop`
  trait, `ValueBridge` struct, `BridgeRoot` / `BridgeReport` /
  `BridgeSkip` / `BridgeError` value types; deps limited to
  `wasmos-crdt-types` + `wasmos-crdt-provider` + `thiserror` at
  compile time — every backend provider crate is a **dev-dep only**
  because bridging works over trait objects. Wire-format
  translation stays out of scope; the framing mismatch remains the
  honest error a caller sees when it tries to apply a Loro delta
  to a yrs document. Ten tests: five unit
  (`bridge_report_is_default_clean`, `total_bridged_sums_every_kind`,
  `render_path_joins_components`, `render_path_with_key_brackets_key`,
  `bridge_root_new_stores_fields`) + five integration
  (`loro_to_yrs_bridges_map_and_text`,
  `yrs_to_loro_bridges_counter_and_set`,
  `automerge_to_crdts_bridges_counter_only`,
  `bridge_skips_unsupported_kinds_and_reports`,
  `bridge_within_same_provider_still_works`) covering all four
  registered providers as source and as target. Explicit
  `roots: &[BridgeRoot]` argument chosen over a trait-side
  `list_roots(&self)` method because adding a listing API would
  require every backend to expose an iteration primitive it doesn't
  have today (Loro's arena walker, yrs's `Doc::root_refs`,
  Automerge's `Automerge::keys` on ROOT, rust-crdt's separate
  `DocState.counters` / `.sets` maps — four distinct shapes);
  documented as a future revision candidate. §7 rewritten to move
  the "reserved but not shipped" line into a "landed as a
  value-level bridge; wire-format translation still out of scope"
  note documenting the non-goals.
- **2026-08-06 — Guest-component integration test landed.** Closes
  the deferred host-bindings follow-up. New crate
  `wasmos-crdt-guest-example` (kept outside the workspace via
  `workspace.exclude` plus a nested `[workspace]` stub in its own
  manifest, because its `wit-bindgen-rt` dependency does not
  compile on the host toolchain) exports a single
  `run(document-id: string) -> string` from an `example:crdt-guest`
  package that imports `wasmos:crdt/doc + map-ops + array-ops +
  text-ops + counter-ops + set-ops` — the same six sub-interfaces
  the host-side `crdt-consumer` binding covers. The guest opens a
  document under the caller-supplied id (provider pinned to
  `"loro"`), opens a `["config"]` map and a `["stats"]` counter,
  writes `log_level=info` + `count=42` + `+7`/`-2`, reads them
  back, and returns a compact JSON-shaped summary. Built with
  `cargo-component` 0.21.1 (wraps `wit-bindgen` + `wasm-tools
  component new`) — cargo-component's `[package.metadata.component
  .target.dependencies]` block points at the repo-root `wit/`
  directly so the wasmos:crdt WIT is not duplicated in the guest's
  own `wit/deps/`. The compiled artefact lands at
  `crates/wasmos-crdt-guest-example/target/wasm32-wasip1/release/
  wasmos_crdt_guest_example.wasm` and carries wasi:cli / wasi:io
  imports from the wasip1 → component adapter alongside the
  wasmos:crdt imports the guest actually uses. New feature
  `guest` on `wasmos-crdt-host` gates the integration test
  (`tests/guest_integration.rs`); it pulls in `wasmtime-wasi = 47`
  as an optional dep so the WASI imports can be satisfied by
  `wasmtime_wasi::p2::add_to_linker_sync` alongside the CRDT
  bindings. The test uses a bespoke `TestState { host: HostCrdt,
  wasi_ctx: WasiCtx, wasi_table: ResourceTable }` and wires the
  host bindings via the underlying
  `bindings::CrdtConsumer::add_to_linker::<TestState, HostCrdtData>
  (linker, |s| &mut s.host)` — the top-level `add_to_linker`
  wrapper hardcodes `T = HostCrdt` and cannot host WASI alongside.
  On first run the test shells out to `cargo component build
  --release`; if `cargo-component` or a `wasm32-wasip1` target is
  missing the test emits a "install these to run this" diagnostic
  and passes rather than failing. Two tests: the round-trip
  assertion on every field in the summary, plus a deterministic-
  across-instances check that instantiates the guest twice with
  different document ids and confirms both paths return the same
  counter/map/log_level values. `make guest-test` runs the pair.
  Deliberately NOT wired into CI (`.github/workflows/ci.yml`
  unchanged): the wasm toolchain would triple the CI base image
  size and the surface the test locks is stable ABI shape, not
  something that regresses without a corresponding source change
  visible in the workspace-level `host_wiring.rs` suite. README
  `Host embedder` section + `CONTRIBUTING.md` "Guest-component
  integration test" section document the local-run recipe.
