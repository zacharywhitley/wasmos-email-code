# Adding a new provider

Distilled from the P1 (Loro), P2 (yrs), P3 (Automerge), and P4
(rust-crdt) landings. Follow these steps and the resulting crate
plugs into the resolver, the shared example, and the change-event
subscription surface without any special-casing in
`wasmos-crdt-registry`.

Reference implementations, in order of decreasing coverage —
useful when you're deciding which one your new provider looks
most like:

- `crates/wasmos-crdt-loro-provider/` — richest surface (every
  sub-cap except awareness). Single-callback change events.
- `crates/wasmos-crdt-yrs-provider/` — narrower than Loro; the only
  awareness provider. Per-container observers.
- `crates/wasmos-crdt-automerge-provider/` — no callback surface at
  all; pull-based patch diffing.
- `crates/wasmos-crdt-crdts-provider/` — narrowest coverage
  (counter + set only). State-based wire shape; dual-path change
  events. This is what "minimum viable provider" looks like.

## What you need before starting

- **A CRDT library that fits the JSON-shape value model** (design
  §5.4). Map, array, text, counter, and set are the shapes the
  interface knows how to translate through. Tree and movable-list
  are Loro-only so far; if your library has an equivalent it can
  cover those sub-caps too, but you can ship a useful provider
  without them.
- **Rust-native.** Provider crates depend on `wasmos-crdt-provider`
  and `wasmos-crdt-types`, both plain Rust; the WIT layer sits
  above. If your library only speaks C, plan the FFI shim as its
  own crate and depend on it.
- **A sync surface — state-based or op-based.** State-based
  providers (see rust-crdt) return the full serialised state on
  every `export_delta_since` and document the argument as ignored.
  Op-based providers (Loro / yrs / Automerge) use their own
  version-vector shape and return the incremental payload. Both
  routes are supported; framing is uniform either way.

## Crate layout

Mirror an existing provider — the same file names carry
approximately the same responsibilities across all four:

```text
crates/wasmos-crdt-<name>-provider/
├── Cargo.toml
├── src/
│   ├── lib.rs          # provider struct, IMPLEMENTS, open(), document impl
│   ├── containers.rs   # per-sub-cap adapters (CrdtMap, CrdtCounter, ...)
│   ├── value.rs        # optional: Value ↔ backend-native value translation
│   └── events.rs       # optional: change-event translation
└── tests/
    ├── two_peer_sync.rs
    └── change_events.rs
```

`value.rs` and `events.rs` are optional in principle — the crdts
provider skips `value.rs` because it only serves counters and sets,
neither of which carries a `Value`. Every provider that ships
change-event coverage has an `events.rs`.

Cargo boilerplate mirrors `wasmos-crdt-loro-provider/Cargo.toml`:
inherit `version` / `edition` / `license` / `authors` / `repository`
from the workspace, depend on `wasmos-crdt-types` and
`wasmos-crdt-provider` by path, add your backend, and inherit
`[lints]` from the workspace so clippy pedantic is on.

Register the new crate in the top-level `Cargo.toml` `[workspace]
members` list.

## Trait obligations

Every provider implements `CrdtProvider` on a factory struct and
returns a `Box<dyn CrdtDocument>` from `open`. The two consts you
expose at the top of `lib.rs` are what makes the provider inspectable
without instantiating it:

```rust
/// Stable provider id. Stamped into every framed delta / snapshot;
/// changing it in place is a wire-breaking release.
pub const PROVIDER_ID: &str = "yourname";

/// Sub-caps this provider covers. Kept as a top-level `const` so the
/// resolver can inspect it without opening a document.
pub const IMPLEMENTS: &[SubCap] = &[
    SubCap::Doc,
    SubCap::Counter,
    // ...
];
```

`CrdtDocument`'s typed `open_*` methods (`open_map`, `open_array`,
`open_text`, `open_counter`, `open_set`, `open_tree`,
`open_movable_list`, `open_awareness`) default to
`CrdtError::MissingGrant`. Override only the ones your provider
covers; the resolver will refuse to route requests for sub-caps
you don't list in `IMPLEMENTS`, so the two views stay in agreement.

## Framing contract

Every byte payload crossing the interface goes through
`wasmos_crdt_types::FramedDelta`. On export:

```rust
fn export_state(&self) -> Vec<u8> {
    let payload = self.doc.serialise_however_you_do();
    FramedDelta::encode(PROVIDER_ID, &payload)
}
```

On import, decode the frame and reject provider mismatches with the
canonical typed error:

```rust
fn apply_delta(&mut self, bytes: &[u8]) -> Result<(), CrdtError> {
    let framed = FramedDelta::decode(bytes)?;
    if framed.provider_id != PROVIDER_ID {
        return Err(CrdtError::ProviderMismatch {
            expected: PROVIDER_ID.to_string(),
            observed: framed.provider_id.to_string(),
        });
    }
    self.doc.import(framed.payload).map_err(...)
}
```

`state_vector` and `export_delta_since` also frame their output —
even when the payload is empty (state-based providers) — so a
cross-provider hand-off fails fast at the mismatch check on the
other side rather than shipping garbage bytes.

## Peer identity

Providers pick their own peer-id shape but expose it as `list<u8>`
on the WIT wire. Existing conventions:

- Loro: `u64` little-endian, 8 bytes.
- yrs: `ClientID` (a `u64`), 8 bytes LE.
- Automerge: `ActorId.to_bytes()` verbatim; 16-byte default.
- rust-crdt: `u64` LE, 8 bytes (matching Loro's shape).

Two rules regardless of encoding: reject a caller-supplied peer-id
whose byte length doesn't match your provider's expected size with
`CrdtError::InvalidDelta` naming the observed length; and mint a
non-zero peer-id when the caller passes `peer_id: None`, so
continuity restore round-trips through the interface.

## Single-open registry

Design §12.5 says one handle per `(instance, document-id)`. The
uniform implementation:

```rust
#[derive(Debug, Default, Clone)]
pub struct YourProvider {
    open_docs: Arc<Mutex<HashSet<String>>>,
}
```

`open()` locks, inserts the document-id, and returns
`CrdtError::AlreadyOpen(id)` on a duplicate. The document holds an
`Arc` clone of the same `HashSet` and removes its id in `Drop`
(best-effort; a poisoned mutex during unwind is safe to ignore —
the process is already going away).

## Change events

The four existing providers landed four different shapes for
`take_pending_changes`. Pick the one that matches your backend:

- **Single callback subscription (Loro).** `subscribe_root` on the
  document at `open` time fires a batch callback whenever anything
  changes; the callback walks the batch, translates each diff into
  `ChangeEvent`s, and pushes them into an
  `Arc<Mutex<Vec<ChangeEvent>>>`. `take_pending_changes` drains the
  buffer. Keep the `Subscription` handle alive on the document
  struct (dropping it unsubscribes) — the underscore-prefixed field
  name `_root_sub` signals "held for RAII, never read".
- **Per-container observers (yrs).** yrs exposes typed events per
  container. Install an observer lazily the first time `open_map` /
  `open_array` / `open_text` / `open_counter` / `open_set` walks to
  a given path; key observers by `(Path, ObservedAs)` so nested
  containers register independently. Trade-off: fine-grained
  precision, but a remote peer touching a container this side has
  *never opened* will not surface — document this caveat.
- **Pull-based diff (Automerge).** No callback surface exists;
  every container-adapter mutation and every `apply_delta` runs one
  `AutoCommit::diff_incremental` and drains the resulting patches
  into a shared buffer. This is why the Automerge container
  adapters carry a reference to the pending buffer — they harvest
  after each op so `AutoCommit`'s naturally-batched transactions
  become per-mutation commits.
- **Local-emit + pre/post-diff (rust-crdt, state-based).** A
  dual-path shape because state-based CRDTs have no per-op
  observation callback. Local mutations push a `ChangeEvent`
  directly from the container adapter (`increment` / `add` / …) —
  the adapter knows exactly which op was requested. Remote
  `apply_delta` snapshots each named primitive's read view before
  merge, merges, then diffs the two readings and emits the
  reconstructed events. Path B is coarser than the callback
  backends (batches collapse to a single scalar delta); document
  this so consumers wanting per-peer attribution route to a richer
  provider.

Every shape drains through the same `Arc<Mutex<Vec<ChangeEvent>>>`
pattern into `take_pending_changes`. `ChangeKind` variants and
their WIT wire form live in
`crates/wasmos-crdt-provider/src/lib.rs`; adding a new variant is
a wire-breaking change to the WIT and needs a matching
`change-kind` arm in `wit/wasmos-crdt.wit`.

## Registration

Two places wire a provider into the world outside its own crate:

1. `crates/wasmos-crdt-registry/tests/three_provider_resolution.rs`
   — register your provider with a `RankHint`, add or update the
   tests that assert its coverage and rank-tie behaviour against
   the existing three providers. `RankHint::Prefer` for a strictly
   richer alternative to Loro; `Neutral` for a peer; `Fallback`
   for a narrower provider that should only win on unique coverage
   or explicit pin.
2. `crates/wasmos-crdt-registry/examples/shared_config.rs` —
   register the provider in `build_registry()` and, if it changes
   the rank-tie outcome of an existing resolver decision, update
   the narration string that names `other qualifying providers`.

Nothing else needs editing — the resolver walks `implements()`
uniformly, and `wasmos-graph`'s pick-explanation surface reads
`PickReason` / `PickFailure` verbatim.

## Testing conventions

- **Two-peer sync integration test** at `tests/two_peer_sync.rs`
  is the baseline. Stand up two independent provider instances,
  open the same document-id on each, exercise a snapshot roundtrip
  and a concurrent-edit convergence for every sub-cap the provider
  covers. Assert framing (`FramedDelta::decode(&snapshot)` and
  check `provider_id`), assert `ProviderMismatch` on a
  synthetically-mis-framed input, assert `MissingGrant` on any
  sub-cap you deliberately don't cover.
- **Change-events integration test** at `tests/change_events.rs`
  once `take_pending_changes` returns real events. Cover local
  mutation → event on the emitter, `apply_delta` → event on the
  receiver, and `second_drain_returns_empty` so the buffer really
  drains.
- **Unit tests inside `src/lib.rs`** cover identity + pinning
  boundaries (`wrong_provider_id_rejected`, `already_open_rejected`,
  `reopen_after_drop_ok`, `peer_id_round_trip`,
  `implements_covers_documented_sub_caps`). The Loro provider is
  the reference for this shape.

## Design-doc update

Two edits in `docs/design/wasmos-crdt-design.md`:

- **§11 Rollout** — add a Pn bullet naming the crate, listing
  covered sub-caps, and folding in any scope reductions worth
  calling out (state-based wire, non-native counter, peer-id
  encoding, root-container semantics different from Loro/yrs, and
  so on).
- **§14 Change log** — append a dated `— Pn landed` entry
  matching the tone of the existing bullets. Name the crate, list
  the sub-caps covered, describe the wire shape, name the
  integration tests that lock the behaviour, note any follow-ups
  the landing defers.

Once the landing note is in place, update `README.md`'s status
paragraph and layout tree to name the new provider, and if the
registration in `shared_config.rs` changed any narration line
update the README's "Try it" note to match.
