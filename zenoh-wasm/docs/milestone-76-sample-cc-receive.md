---
milestone: M76-sample-cc-receive
date: 2026-08-02
topic: core-api
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M68-scope-cleanup
followup_milestones:
summary: |
  Separate `received-congestion-control` enum (2-value: block/drop)
  from the transmit-side `congestion-control` variant. Sample uses
  the receive-side enum; put/putWithOptions/declare-publisher-with-
  options/get-with-options/declare-querier keep the 3-valued
  transmit variant. Fixes the M66 overreach the M68 audit flagged.
---
# Milestone 76 — Sample congestion-control receive-side narrowing

## Motivation

The M68-scope-cleanup end-of-day audit flagged an overreach in M66:
`record sample`'s `congestion-control` field used the transmit-side
`variant congestion-control { block, drop, block-first(u32) }`.
That surface promised the subscriber could observe a
`block-first` variant on inbound samples. Structurally impossible:

* `BlockFirst` is Drop-on-timeout at the wire — the transport
  waits up to a per-session `wait_before_drop` deadline, then
  either delivers the sample (indistinguishable from a plain
  `Drop`-delivered sample) or discards it (in which case no
  sample arrives at all).
* By the time a sample reaches a subscriber, its
  congestion-control policy has already been reduced to
  "arrived" — the receiver has no observable to distinguish a
  BlockFirst-delivered sample from a Drop-delivered one.

The M66 landing doc acknowledged this in the doc-comment
("BlockFirst is Drop on read side") but still shipped the
3-valued variant on `sample`, leaving the WIT free to surface
`BlockFirst(0)` even though no correct receiver would ever
observe it.

## Shape

Add a new WIT enum next to the existing transmit-side variant:

```wit
enum received-congestion-control {
    block,
    drop,
}
```

Change `record sample`'s field type:

```
-        congestion-control: congestion-control,
+        congestion-control: received-congestion-control,
```

Transmit-side callers unchanged — `session.put-with-options`,
`session.declare-publisher-with-options`, `session.declare-querier`,
and `session.get-with-options` all keep the 3-valued
`congestion-control` variant (BlockFirst is a legitimate
publisher choice; only the receive side can't observe it).

## Conversion

`sample_convert::sample_to_wit` collapses upstream's 3-value enum
onto the 2-value one:

```rust
congestion_control: match sample.congestion_control() {
    ZenohCongestionControl::Block => WitReceivedCongestionControl::Block,
    ZenohCongestionControl::Drop => WitReceivedCongestionControl::Drop,
    ZenohCongestionControl::BlockFirst => WitReceivedCongestionControl::Drop,
},
```

BlockFirst -> Drop with a comment noting the collapse. This is the
honest mapping: on the read side, the two are wire-shape identical.

## TS

`RawReceivedCongestionControl = 'block' | 'drop'` added to `raw.ts`
next to the existing `RawCongestionControl` variant.
`RawSample.congestionControl` retyped from `RawCongestionControl` to
`RawReceivedCongestionControl`.
`Sample.congestionControl?` in `sample.ts` retyped to
`RawReceivedCongestionControl`; doc-comment updated to explain the
2-value shape and why (BlockFirst collapses to `'drop'` on the
read side). The transmit-side wrapper API (`Session.put`,
`Session.declarePublisher`, `Session.get`, etc.) still exposes the
3-valued `CongestionControl` shape from `session.ts` — no change.

## ABI break

The `sample.congestion-control` WIT field type changes shape. This
is a wire-level break — the encoded discriminant space narrows
from a variant to an enum, and the payload disappears.

Impact:

* **Wasm baseline**: single npm artifact ships composed wasm +
  wrapper together, so consumers upgrade both simultaneously. No
  split-deploy hazard.
* **TS callers**: anyone doing `if (sample.congestionControl?.tag
  === 'block-first')` on the read side loses that branch. That
  branch was structurally impossible to hit (a subscriber cannot
  observe BlockFirst), so any correct code was already dead —
  the migration is a no-op in practice.
* **Type-narrowing**: on the read side, the field now has type
  `'block' | 'drop'` (a string) instead of a tagged union. Simple
  string equality (`if (sample.congestionControl === 'drop')`)
  works; consumers destructuring `.tag`/`.val` need to migrate.

## Verification

* `cargo component check --target wasm32-wasip2 --release` on
  `zenoh-wasm-session-component`: clean.
* `npm run build` on `crates/zenoh-wasm-npm-package`: clean.
* `scripts/regen-runtime.sh`: clean.
  Generated `interfaces/zenoh-runtime-session.d.ts` shows
  `Sample.congestionControl: ReceivedCongestionControl` where
  `ReceivedCongestionControl = 'block' | 'drop'`.
* `session.core3.wasm` baseline moved (expected — sample record
  shape changed).

## Follow-ups

None planned. The transmit-side variant is preserved as-is;
future upstream additions (e.g. a new BlockFirst-with-explicit-
deadline shape) can grow the transmit-side variant without
touching the receive-side enum, because the receive-side collapse
rule holds under any "publisher-side wait" strategy: if the
sample arrives, the receiver still can't tell which policy the
publisher used.
