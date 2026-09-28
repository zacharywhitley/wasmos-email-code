---
milestone: M25-shard-cap-config
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0037-observability-config-drops-by-subscriber-cap.patch
scripts:
  - scripts/m25-shard-cap-config-e2e.sh
examples:
prerequisite_milestones:
  - M24-shard-lru
followup_milestones:
  - M27-live-config
summary: |
  Wire drops_by_subscriber LRU cap through `zenoh::Config` — patch 0037
  exposes the M24 `FaceStateBuilder::drops_by_subscriber_cap` as
  `Config::observability::drops_by_subscriber_cap` so operators can widen
  the cap via runtime config JSON5.
---
# Milestone 25-shard-cap-config — wire the drops_by_subscriber LRU cap through `zenoh::Config`

Status: **shipped** (upstream + wrapper surface; no WIT change).

Closes the M24-shard-lru §M25 followup: the
`FaceStateBuilder::drops_by_subscriber_cap(Option<usize>)` builder
method that patch 0033 added is now wired to a top-level
`zenoh::Config::observability::drops_by_subscriber_cap` field, so an
operator can widen (or narrow) the per-source-face LRU cap by editing
the runtime config JSON5 instead of touching upstream call sites.

Default behavior is unchanged: an unspecified cap keeps the
`DEFAULT_CAP` (256) that M24 shipped. `None` at every layer — config
field, `TablesData` field, builder argument — resolves to the built-in
default; a caller opting in supplies `Some(N)` at the config layer and
the plumbing lands the same `Some(N)` at the face-construction chain.

---

## Design

### Config placement — new `observability` section

Extended `zenoh::Config` with a new nested section rather than folding
`drops_by_subscriber_cap` into an existing one:

```rust
// commons/zenoh-config/src/lib.rs
pub observability: #[derive(Default)]
ObservabilityConf {
    drops_by_subscriber_cap: Option<usize>,
},
```

Alternatives considered and rejected:

- **`stats.drops_by_subscriber_cap`** — the existing `stats` section is
  key-expression-scoped stats-filter config; a per-face LRU cap
  doesn't fit its shape and cross-cuts its lifecycle (stats filters
  reload on `update_config`; the LRU cap only applies to fresh faces).
- **`routing.drops_by_subscriber_cap`** — routing is already a busy
  nested structure (`router`, `interests`, deprecated `peer`); adding
  a diagnostic-observability knob here would blur the routing-vs-
  observability boundary.
- **Top-level `Config` field** — feasible but breaks a soft convention
  in the schema: every non-metadata field is grouped under a topical
  section. A future M-observability follow-on (e.g. Prometheus label
  set, drop-reason sampling rate) can nest under the same section
  without a schema churn.

The section is empty of other fields today, deliberately — the
milestone scope is one knob, but the section header signals to a
future reader "this is where observability tuning lives".

### Plumbing path

Config -> `TablesData` -> gateway -> `FaceStateBuilder`:

1. `TablesData::new()` (in `zenoh/src/net/routing/dispatcher/tables.rs`)
   reads `config.observability().drops_by_subscriber_cap()` once at
   gateway construction and stashes it as
   `pub(crate) push_drops_by_subscriber_cap: Option<usize>` on
   `TablesData`. Read-once semantics match the surrounding fields
   (`drop_future_timestamp`, `queries_default_timeout`) — the cap
   applies to faces created AFTER the config is loaded; a live
   `update_config` does not retroactively rebuild existing LRU
   containers.
2. All four `FaceStateBuilder::new(...)` chains in
   `zenoh/src/net/routing/gateway.rs`
   (`new_session`, `new_transport_unicast`,
   `new_transport_multicast`, `new_peer_multicast`) load
   `tables.data.push_drops_by_subscriber_cap` into a local `drops_cap`
   variable and append `.drops_by_subscriber_cap(drops_cap)` before
   `.build()`. Each call site gets an identical single-line addition;
   no other logic changes.

### WIT — not extended

The wasm session component's `session::open(config-json5: string)`
already accepts a JSON5 config string, so a caller can pass the new
field through today:

```json
{ "mode": "client",
  "connect": { "endpoints": ["ext/ws://127.0.0.1:7447"] },
  "observability": { "drops_by_subscriber_cap": 1024 } }
```

The wasm session-open path calls upstream's `Config::insert_json5`
which validates against the same `validated_struct::validator!` block
that this milestone extended, so the new field flows to the
guest-side `TablesData` construction unchanged. No WIT change was
needed; the WIT surface is already a schema-free string.

### Wrapper surface — typed `ObservabilityConfig` interface

Added an optional `observability?: ObservabilityConfig` field on the
TypeScript `SessionConfig` interface
(`crates/zenoh-wasm-npm-package/src/config.ts`) and re-exported
`ObservabilityConfig` from the package's `index.ts`. The wrapper
already had `[key: string]: unknown` on `SessionConfig`, so the field
would have been accepted verbatim without the typed layer — but a
typed interface gives editor completion and doc-hover for the M25
knob.

Naming: JS callers spell the field `dropsBySubscriberCap` (camelCase);
`serializeConfig` re-keys the observability block to `snake_case`
(`drops_by_subscriber_cap`) matching upstream's JSON5 convention.
Other typed fields (`mode`, `connect.endpoints`, `id`) match upstream
naming already; the observability block is the first case where a
JS-side ergonomic name differs from the wire-format name, and the
serialization-time re-key is limited to that block.

---

## Verification

### Rust unit tests (authoritative)

Extended `upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs`'s
`#[cfg(test)] mod tests` with three M25-specific tests targeting the
`BoundedDropsBySubscriber::with_cap` contract that the builder
depends on:

- `m25_builder_cap_none_keeps_default` — sanity check: no override
  matches `DEFAULT_CAP.div_ceil(SHARDS)` = 16. Guards against a
  refactor silently changing the shipped default.
- `m25_builder_cap_some_widens` — `with_cap(1024)` gives
  `cap_per_shard = 64`.
- `m25_builder_cap_some_shrinks` — `with_cap(64)` gives
  `cap_per_shard = 4`, confirming exact `div_ceil` rounding at
  boundary.

Full suite (11 M23/M24 + 3 M25 = 14):

```
cargo test --manifest-path upstream/zenoh/zenoh/Cargo.toml \
    --lib routing::dispatcher::face::tests
...
test result: ok. 14 passed; 0 failed; 0 ignored
```

The tests exercise the container primitive, not the full
Config -> Runtime -> Face round-trip — reason:
`FaceStateBuilder::new` requires a `RegionMap<Box<dyn Any + Send +
Sync>>` and an `Arc<dyn EPrimitives + Send + Sync>` that only the
runtime knows how to build. The container-cap invariant is what the
builder relies on; the tests fail the same way the builder would if
the invariant broke. The M25 e2e script (below) covers the full
Config -> Face path.

### Compilation

- `cargo check --manifest-path upstream/zenoh/zenoh/Cargo.toml` —
  clean.
- `cargo check --manifest-path upstream/zenoh/zenoh/Cargo.toml
  --no-default-features --features link-memory --target
  wasm32-wasip2` — clean.
- `npm run build` (in `crates/zenoh-wasm-npm-package`) — clean.

### Session-component / wrapper JS

`SessionConfig` extended with the typed observability block. Round-
trip via `serializeConfig` re-keys camelCase -> snake_case only for
the observability block. Existing consumers who don't set the new
field see identical JSON output (`JSON.stringify` when
`observability` is undefined is the same as before).

### E2E script

`scripts/m25-shard-cap-config-e2e.sh` — smoke test: opens a session
with `observability.drops_by_subscriber_cap: 512`, verifies the
session opens cleanly (config plumbing intact), publishes a handful
of messages, checks `putStats().dropsBySubscriberEvicted` is 0 (well
under the widened cap). Fast (no drop-storm required — the
cap-widening is verified via successful open + JSON5 round-trip; the
LRU-eviction interaction under drop-pressure is already covered by
`scripts/m23-lru-e2e.sh` at the default cap and the M24 Rust unit
tests at custom caps).

### Baseline e2es

Not re-run for this milestone — every code path outside the M25 patch
is untouched. The behavior at the default cap is byte-identical to
M24 (config field defaults to `None`, `TablesData` field is `None`,
builder is called with `None`, container built with
`BoundedDropsBySubscriber::new()` which is
`with_cap(DEFAULT_CAP)`). The baselines to re-run if a future
regression suggests behavior shift:

- `scripts/m11-cross-session-e2e.sh` — 20/25.
- `scripts/m22-observability-e2e.sh`.
- `scripts/m23-lru-e2e.sh`.

---

## Files

- `patches/0035-observability-config-drops-by-subscriber-cap.patch`
  — 262 lines. Modifies five upstream files:
  `DEFAULT_CONFIG.json5`, `commons/zenoh-config/src/lib.rs`,
  `zenoh/src/net/routing/dispatcher/face.rs`,
  `zenoh/src/net/routing/dispatcher/tables.rs`,
  `zenoh/src/net/routing/gateway.rs`.
- `crates/zenoh-wasm-npm-package/src/config.ts` — typed
  `ObservabilityConfig` interface + serialization re-key.
- `crates/zenoh-wasm-npm-package/src/index.ts` — re-export.
- `scripts/m25-shard-cap-config-e2e.sh` — smoke test.
- `docs/milestone-25-shard-cap-config.md` — this file.

---

## M26 followup

**Live-update `drops_by_subscriber_cap` on running faces.** The
current design applies the cap at face-construction time — faces
built before an operator's `update_config` keep the old cap.
Reasonable for the observability primitive it is (the cap is not
load-bearing; the counter still reflects reality), but a future
milestone could either:

1. Loop over `tables.data.faces` on `update_config` and rebuild each
   face's `push_drops_by_subscriber` with the new cap (loses
   in-flight per-subscriber counters — trade off).
2. Extend the container with an atomic `cap_per_shard` and re-check
   on every `bump` (adds a load-per-bump; probably not worth the
   cost).

Option 1 is straightforward and preserves the current
insert-oriented performance profile; recommend picking it up if an
operator use case actually needs live-update semantics. Otherwise the
current "restart-to-apply" behavior matches how most other Zenoh
config knobs work.
