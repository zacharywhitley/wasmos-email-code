# wasmos-crdt-interop

Value-level bridge for the `wasmos:crdt/interop-ops@0.1.0` sub-cap.
Closes the slot §7 of the design reserved for cross-provider
migration.

## What it does

Reads every named root container from a source `CrdtDocument` and
reconstructs an equivalent container tree on a target `CrdtDocument`,
one call, one `BridgeReport`. Works over the trait surface only —
any (source, target) pair the trait covers is legal, including
same-provider round-trips.

Supported container kinds: Map, Array, Text, Counter, Set.

## What it does not do

- **No wire-format translation.** Loro bytes still don't decode into
  yrs. The framing mismatch is still the honest error; the ceiling
  design §7 named is not moved.
- **No causal history.** The target starts fresh — no per-op
  provenance, no vector clocks, no per-peer attribution. A `PNCounter`
  with contributions from N peers becomes one local `increment(total)`.
- **No live bidirectional sync.** One-time snapshot migration only.
- **No tree / movable-list bridging.** Both kinds are Loro-only on
  both sides today, so a value-level bridge has nothing to translate.
  Passing a `Tree` or `MovableList` root surfaces a legible
  `BridgeSkip` — the report keeps flowing.

## Shape

```rust
use wasmos_crdt_interop::{BridgeRoot, CrdtInterop, ValueBridge};
use wasmos_crdt_types::ContainerKind;

let report = ValueBridge::new().bridge(
    &mut *source_doc,
    &mut *target_doc,
    &[
        BridgeRoot::new(vec!["users".into()], ContainerKind::Map),
        BridgeRoot::new(vec!["title".into()], ContainerKind::Text),
    ],
)?;
assert!(report.is_clean());
```

The `roots` list is caller-supplied because the 0.1 `CrdtDocument`
trait has no `list_roots` method — see the crate rustdoc for why
lifting that would need a fresh trait method every backend must
implement.

See design §7.1 (interop-ops) for the full non-goals set and rollout
context.
