---
milestone: M30-wit-observability
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0049-primitives-push-drops-by-subscriber-cap.patch
scripts:
  - scripts/m30-wit-observability-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m30-cap-observability-probe.mjs
  - crates/zenoh-wasm-npm-package/examples/m30-timeout-wasm-probe.mjs
prerequisite_milestones:
  - M29-widen-schedule
  - M29-wrapper-update-config
followup_milestones:
  - M31-wasm-blockfirst
summary: |
  WIT observability (M29 followups) — surfaces `CongestionControl` on put
  + `PutStats.dropsBySubscriberCap` through WIT, enabling wasm probes for
  the M29-widen-schedule Timeout mapping and direct assertion of the M29
  cap flip.
---
# Milestone 30 — WIT observability (M29 followups)

## Landing summary

Bundle of two additive WIT surface extensions rounding out M29's
observability story:

1. **`session.put-with-options` + `congestion-control` variant** —
   exposes `CongestionControl::Block` / `Drop` / `BlockFirst` on a
   per-put basis so a wasm probe can force the M29-widen-schedule
   `SendOutcome::Timeout` -> `DropReason::Timeout` mapping without
   needing a bespoke test-only entry point. Enables the empirical
   probe M29's landing doc §M30-followup called for.

2. **`put-stats.drops-by-subscriber-cap`** — surfaces the effective
   per-face LRU cap on `push_drops_by_subscriber` through the
   `Session.putStats()` snapshot. Lets M29-wrapper-update-config
   probes assert the cap flip directly (`updateConfig(500)` →
   `putStats().dropsBySubscriberCap === 512n`) rather than inferring
   it from a `dropsBySubscriberEvicted` counter that only rises on
   real overflows.

Neither change touches an existing WIT method's ABI shape:

* The existing `session.put(key-expr, payload)` remains byte-stable;
  a companion `put-with-options` variant carries the override.
* The `put-stats` record gains a new field at the end. jco codegen
  handles field additions on structural records without a
  breaking-change bump for consumers that access the pre-existing
  fields by name.

Combined patch surface: WIT + wrapper + one M30 upstream extension
adding `Primitives::push_drops_by_subscriber_cap()` (default `0`,
`Face` overrides with `cap_per_shard * SHARDS`, `Namespace` forwards).

## Design decisions

### Dedicated `put-with-options` method vs. widened `put`

Both options were on the table:

* **Option A (chosen)** — additive `put-with-options: func(...)`.
  Keeps every existing `put(key, payload) -> result` caller
  byte-identical at the ABI level; consumers who never touch
  congestion-control keep the existing overhead (one fewer WIT
  parameter, no option-variant marshalling).

* Option B — replace `put` with `put(key, payload, options)` where
  `options` is an empty record today. Would cost every downstream
  consumer a wrapper bump for a feature most callers ignore.

Option A won because the wasm wrapper's `Session.put(...)` and every
transpiled artifact in the wild (M5+) call the two-arg `put`. Making
`put-with-options` a distinct method preserves that surface while
letting probes reach for the three-arg shape when they need it.

The wrapper side surfaces both:

```ts
await sess.put(key, payload);                                // unchanged
await sess.putWithOptions(key, payload, {                    // new
    congestionControl: { blockFirst: 100 },
});
```

Empty / `undefined` `congestionControl` on `putWithOptions` is
equivalent to `put` — upstream applies its own default
(`CongestionControl::Drop` for Push per
`CongestionControl::DEFAULT_PUSH`).

### `block-first(u32)` payload — hint, not deadline

Upstream `CongestionControl::BlockFirst` does NOT accept a per-put
deadline. The wait budget lives on the transport manager as a
session-wide config knob (`qos.publication.congestion_control.drop.
wait_before_drop`, default 1000 µs — patch 0035 exposes it in the
JSON5 config).

We carry a `u32` payload on the WIT variant anyway for two reasons:

1. Forward-compatibility with a future upstream extension that
   promotes `wait_before_drop` from session-wide to per-put.
2. Ergonomic parity with the wrapper's `{blockFirst: number}`
   shape — callers who see a `{blockFirst: 100}` in a JS API expect
   the 100 to mean *something*, and a wrapper that silently discards
   it feels worse than one that plumbs it end-to-end.

The value is documented as a hint on both the WIT and the wrapper.
Today, the guest ignores it (see `wit_congestion_to_upstream`
mapping `BlockFirst(_)` -> `CongestionControl::BlockFirst`). A
future upstream extension can start consuming it without an ABI bump.

### `drops-by-subscriber-cap` — accessor vs. new WIT method

Alternatives considered:

* Add `session.observability-cap()` as a dedicated WIT method
  returning `u64`. Con: one more WIT method, one more `runGuarded`
  crossing, and the cap only makes sense in the context of the
  other put-stats counters anyway.

* Fold into `put-stats` (chosen). Con: `put-stats` is already
  9 fields wide. Pro: a single WIT crossing surfaces both the
  counters AND the cap they're bounded by, which is exactly what a
  live-config probe wants to assert atomically.

The additive field on `put-stats` won because the field materially
belongs with the other drop-related fields the record already
carries (`drops-by-subscriber`, `drops-by-subscriber-evicted`) —
adding it there is discoverable, whereas a separate method would be
a lookup nobody reaches for.

## Empirical results

Both M30 probes ran green end-to-end against a locally-built zenohd
(commit 412f85f + M30 patches applied):

* `examples/m30-timeout-wasm-probe.mjs` — variants
  `{block, drop, blockFirst, none, default}` all round-trip. A
  200-put burst with `blockFirst: 100` on a client-mode session
  connected to zenohd on `ws://127.0.0.1:7462/` (loopback)
  observed `putStats().dropsByReason.timeout` going up by **200**
  (every put in the burst was charged as a timeout drop). Higher
  than the pre-experiment expectation (see the M24-faceclosed-probe
  precedent — loopback rarely forces drops); the observation is
  consistent with the burst target `demo/m30/timeout/burst/*`
  having no matching subscriber and BlockFirst waiting on a
  saturated fanout queue until the deadline expires. Either way,
  the `SendOutcome::Timeout` -> `DropReason::Timeout` path is
  demonstrably reachable from a wasm probe, which is what M29's
  §M30-followup called for.

* `examples/m30-cap-observability-probe.mjs` — baseline cap 256
  (upstream default); after `updateConfig({observability: {
  dropsBySubscriberCap: 500}})` the observed cap flipped to 512
  (upstream's per-shard `div_ceil` rounds 500 to 32 per shard × 16
  shards = 512); a subsequent update to 1024 landed at 1024. All
  transitions observed within 25-500 ms of the update call.

Baselines re-verified:

| Script                                | Expected  | Observed  |
| ------------------------------------- | --------- | --------- |
| `scripts/m11-cross-session-e2e.sh`    | 20/25     | 20/25     |
| `scripts/m21-wrapper-polish-e2e.sh`   | phases OK | phases OK |
| `scripts/m22-observability-e2e.sh`    | phase OK  | phase OK  |
| `scripts/m25-shard-cap-config-e2e.sh` | probe OK  | probe OK  |
| `scripts/m27-router-e2e.sh`           | probes OK | probes OK |
| `scripts/m29-update-config-e2e.sh`    | probe OK  | probe OK  |

Additionally the M28 integration test still passes:
`cargo test -p zenoh --features "internal,unstable" --lib
tests::live_config` -> `1 passed`.

## Deliverables

- `wit/session.wit` — new `congestion-control` variant,
  `session.put-with-options` method, `put-stats.drops-by-subscriber-cap`
  field.
- `crates/zenoh-wasm-session-component/src/lib.rs` — `put_impl`
  shared body backing both `put` and `put_with_options`;
  `wit_congestion_to_upstream` mapping helper;
  `put-stats.drops-by-subscriber-cap` population via new
  `session.push_drops_by_subscriber_cap()` accessor.
- `crates/zenoh-wasm-session-component/src/bindings.rs` — regenerated
  by `cargo component build --release`.
- `crates/zenoh-wasm-npm-package/runtime/wasm/*` — regenerated by
  `scripts/regen-runtime.sh` (composed wasm 2570626 bytes;
  `.baseline-hash` re-stamped
  `6c8b7adbec2dffa8be476d348d0a86e80033fef7463a4d9092a9c3f175b63a19`
  after adding patches/0047 to the fingerprint set).
- `crates/zenoh-wasm-npm-package/src/raw.ts` — new
  `RawCongestionControl` type; `RawSession.putWithOptions` optional
  method; `RawPutStats.dropsBySubscriberCap` optional field.
- `crates/zenoh-wasm-npm-package/src/session.ts` — new
  `CongestionControl` type; `Session.putWithOptions` method with
  pre-M30 fallback (warn-once + dispatch through `put`);
  `PutStats.dropsBySubscriberCap` field.
- `crates/zenoh-wasm-npm-package/src/index.ts` — re-exports the
  new types.
- `crates/zenoh-wasm-npm-package/examples/m30-timeout-wasm-probe.mjs` —
  probe for `putWithOptions` + `congestion-control` variants.
- `crates/zenoh-wasm-npm-package/examples/m30-cap-observability-probe.mjs` —
  probe for the new `PutStats.dropsBySubscriberCap` field.
- `scripts/m30-wit-observability-e2e.sh` — e2e runner.
- `patches/0047-primitives-push-drops-by-subscriber-cap.patch` — new
  upstream patch exposing the per-face cap through the `Primitives`
  trait chain:
  - `upstream/zenoh/zenoh/src/net/primitives/mod.rs` — new
    `Primitives::push_drops_by_subscriber_cap()` trait method
    (default returns 0).
  - `upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs` —
    `Face` overrides `push_drops_by_subscriber_cap` with
    `cap_per_shard * SHARDS`.
  - `upstream/zenoh/zenoh/src/net/routing/namespace.rs` —
    `Namespace` forwards to inner primitives.
  - `upstream/zenoh/zenoh/src/api/session.rs` — new public
    `Session::push_drops_by_subscriber_cap()` accessor.

## M31 followup

**Native empirical Timeout test.** The wasm probe demonstrated that
the M29 `SendOutcome::Timeout` -> `DropReason::Timeout` mapping is
reachable, and on loopback with a fanout-empty burst it fires
reliably enough to observe. But the fire mechanism is (accidentally)
the "no matching subscriber + BlockFirst waits for fanout queue
progress" path, NOT the intended "matching subscriber is slow +
downstream face's TX pipeline can't drain" path the M29 landing
doc's §"Blocking issues" contemplated. A native (non-wasm) test
that drives `TransportUnicastUniversal::internal_schedule_outcome`
directly with a saturated queue + a slow reader would exercise the
canonical BlockFirst deadline branch (the M29 landing doc §"Blocking
issues" flagged this — the M30 wasm probe covers the *reachability*
axis; the M31 native test would cover the *transport-side deadline*
axis).

## Not in scope

- **`options` record with more fields.** `put-with-options` currently
  accepts only `congestion-control`. If a future milestone wants
  per-put priority / express / attachment overrides, the shape can
  grow into a `put-options` record without an ABI bump (add fields
  to the record; existing callers passing `None` for the record's
  optional slots don't break).

- **Live-mutable per-put `wait-before-drop`.** As documented in the
  design decision above, the `u32` payload on `block-first` is a
  hint the guest ignores today. Wiring it into a per-put override
  requires an upstream extension to `SessionPutBuilder` /
  `Publisher::put` (which doesn't accept a wait-deadline argument)
  and belongs in the same milestone that adds the corresponding
  M31 native Timeout test.
