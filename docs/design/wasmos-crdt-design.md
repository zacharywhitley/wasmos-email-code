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

### 11.1 Host-side dual wasip2 + wasip3 support

The `wasmos:crdt` WIT interface is deliberately WASI-version-neutral:
no `wasi:io` imports, no `stream<T>`, no `future<T>`. That neutrality
means the same host binary — the same `wasmos-crdt-host` crate — can
wire a guest component through either the wasip2 or the wasip3 WASI
ABI without touching the CRDT surface at all. Only the linker-wiring
step branches.

Two mutually-additive Cargo features encode the split on the host
crate:

- `guest-wasip2` — pulls in `wasmtime-wasi` with the `p2` feature and
  wires `wasmtime_wasi::p2::add_to_linker_sync` alongside the CRDT
  bindings. This is the ABI the shipped guest example targets today
  (via cargo-component + `wasm32-wasip1`), where the wasip1 →
  component adapter emits `wasi:cli/0.2` / `wasi:io/0.2` imports.
- `guest-wasip3` — pulls in `wasmtime-wasi` with the `p3` feature and
  wires `wasmtime_wasi::p3::add_to_linker`. Also enables
  `wasmtime/component-model-async` + `wasmtime/component-model-bytes`
  because the p3 canonical-ABI lowerings depend on them. Compiles
  cleanly today; the runtime test is scaffolded but `#[ignore]d`
  because no `wasm32-wasip3` rustc target exists yet and
  `cargo-component` 0.21.1 has no wasip3 build path either. The
  `wasmtime_wasi::p3` module is marked *"experimental, unstable and
  incomplete"* by upstream, so this feature carries the same caveat.

The `WasiView` trait wasmtime-wasi exposes is shared across both
versions — a single `impl WasiView for TestState` satisfies both
linker wire-ups. That is why the split lives on the linker call and
not on the store data.

`guest = ["guest-wasip2"]` remains as a backwards-compatibility alias
so callers that previously did `--features guest` see no behaviour
change. New callers targeting wasip3 opt in with `--features
guest-wasip3` explicitly.

The **change-event → `wasi:io/streams` migration** noted in §12.1 as
a "revisit once `wasi:io/streams` stabilises" follow-up remains
deferred. The dual-target support here is host-side plumbing only;
the WIT interface stays polling-shaped, and the decision to move
`take-pending-changes` to a stream shape is a separate one gated on
`wasi:io/0.3` semantics settling across wasmtime, WAMR, and the JS
host.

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

See [`CHANGELOG.md`](../../CHANGELOG.md) at the repo root. This
section previously held the running change log; it was moved out of
the design doc when it grew past ~30 entries because entries are
release-shaped notes rather than design decisions.
