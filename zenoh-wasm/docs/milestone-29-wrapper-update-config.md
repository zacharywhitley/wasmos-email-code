---
milestone: M29-wrapper-update-config
date: 2026-08-01
topic: observability
status: shipped
patches:
scripts:
  - scripts/m29-update-config-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m29-update-config-probe.mjs
prerequisite_milestones:
  - M28-live-config-hook
followup_milestones:
  - M30-wit-observability
summary: |
  Expose `Session.updateConfig()` on the wasm/js wrapper — adds the
  `update-config` WIT method on the session resource so wasm consumers
  have an in-process entry point that funnels through the same
  `Notifier::insert_json5` chain M28 widened.
---
# Milestone 29-wrapper-update-config — expose `Session.updateConfig()` on the wasm/js wrapper

Status: **shipped**. Adds the `update-config` WIT method on the
`session` resource, wires the corresponding Rust impl in the wasm
session component, regenerates the transpiled runtime, and lifts the
method onto the TypeScript wrapper as `Session.updateConfig({
observability: { dropsBySubscriberCap: N }})`.

Closes the M28-live-config-hook M29 followup: patch 0043/0044
landed the admin-space -> Notifier -> `TablesLock::update_config`
hook, but that path required a live adminspace socket (typical for a
running zenohd, absent for a wasm/browser deployment). This milestone
gives wasm consumers an in-process entry point that funnels through
the same `Notifier::insert_json5` chain patch 0043 widened.

---

## Design decisions

### D1: WIT method shape — one string, not (key, value)

**Chose**: `update-config: func(config-json5: string) -> result<_, session-error>`.

Rejected alternatives:

- **`insert-config-json5: func(key: string, value: string)`.** Mirrors
  the upstream `IConfig::insert_json5(key, value)` shape 1:1. Cheaper
  Rust impl (no walk), and pushes the leaf-flattening onto the caller.
  But makes the wrapper's TS surface ugly: consumers who want to
  update multiple leaves have to make N calls, and the "shape mirrors
  `Session.open`'s `configJson5` argument" invariant (which
  `serializeConfig` was built around) breaks. Kept the whole-payload
  shape so the JS caller writes
  `{ observability: { dropsBySubscriberCap: 512 } }` — the same shape
  they'd pass to `Session.open`.

- **`update-config-observability: func(cap: option<u32>)`.** Types the
  one field we currently expose live. Zero flexibility — every future
  observability leaf would need a new WIT method. Rejected: the
  observability namespace is going to grow (M30+ follow-ups already
  hint at more knobs).

The chosen shape moves the leaf-flattening into the guest (the
`flatten_leaves` helper in `lib.rs` walks the JSON5 payload and emits
`<path>/<subpath>/<leaf>` pairs; each pair gets fed to
`session.config().insert_json5(path, value_json)`). Errors from a
single leaf abort the walk and surface as `session-error::other(...)`
— leaves inserted before the failure are NOT rolled back (upstream's
`insert_json5` has no transactional wrapper; the same caveat applies
to a caller who batches multiple `insert_json5` calls against the
notifier directly).

### D2: wrapper API — typed shape with escape hatch, not pass-through JSON

**Chose**: a strongly-typed `SessionConfigUpdate` interface that
mirrors the M25 `SessionConfig.observability` fields, plus an
`[key: string]: unknown` index signature for forward-compat pass-through.

Rejected alternatives:

- **`updateConfig(configJson5: string)`.** Requires the caller to
  hand-write JSON5, know the snake_case wire convention, and know
  which prefixes are allow-listed. Not friendlier than reaching for
  `raw.updateConfig(json)` directly.

- **`updateConfig(update: { [k: string]: unknown })`.** Loses the
  compile-time hint that `dropsBySubscriberCap` is the currently-
  supported knob. A consumer typing `observability: { dropsBySubscriber:
  512 }` gets no error until runtime.

The typed shape mirrors what `serializeConfig` does for `Session.open`:
consumers write `dropsBySubscriberCap` (camelCase, matches TS
conventions) and the wrapper re-keys to `drops_by_subscriber_cap` at
the wire. A new `serializeConfigUpdate` helper is exported alongside
`serializeConfig` (which stays untouched for `Session.open`) so
consumers can also inspect what the wrapper would send.

Empty updates (`updateConfig({})`, `updateConfig({ observability: {}})`)
short-circuit before the WIT hop — the guest would accept them but the
short-circuit saves the mutex acquire + wasm crossing. This makes it
safe to compute a delta update in a diff loop even when nothing
changed.

### D3: pre-M29 raw runtime — warn-once no-op

Same pattern as `resetPutStats` / `resetPutStatsAtEpoch` (M20/M23):
when the raw transpiled artifact doesn't expose `updateConfig` (i.e. a
consumer has an older `runtime/wasm/session.js` bundled), the wrapper
emits ONE console warning and returns `Promise<void>` without touching
the raw layer. Consumers who upgrade the wrapper but forget to
re-transpile their runtime don't get a runtime exception; they just
get a no-op with an actionable warning ("Re-run regen-runtime.sh to
enable"). The flag is a per-Session boolean so a polling caller sees
one warning per session, not one per call.

### D4: runtime routing — under the per-Session mutex

`Session.updateConfig` routes through `runGuarded`, same as
`session.put` / `session.subscribe` / etc. Rationale:

- The Rust impl walks leaves synchronously and issues N
  `insert_json5` calls; each is a lock-guarded write on the notifier's
  `ExpandedConfig` + a `flume::Sender::send` on the notifier's
  subscribers. Fast (single-digit us per leaf) but not free.
- If a consumer runs `updateConfig` concurrently with a `put`
  storm, we want the leaf-walk to serialize behind consumer traffic
  (rather than block the JSPI event loop with a batch of atomic
  writes). The mutex enforces that.
- `resetPutStats` / `resetPutStatsAtEpoch` deliberately DON'T route
  through the mutex — they're a single atomic clear on the source
  face and short enough that adding mutex overhead was a net loss.
  `updateConfig`'s walk-N-leaves-then-notify shape is at least an
  order of magnitude longer, so the mutex overhead is comparatively
  cheap.

---

## Implementation

### Files modified

- **`wit/session.wit`** — new `update-config: func(config-json5: string)
  -> result<_, session-error>` method on the `session` resource. Doc-
  comment covers the payload shape, the currently-supported prefixes
  (`observability/**`), the error contract (`config-parse`,
  `already-closed`, `other`), and the deferred-transaction caveat.

- **`crates/zenoh-wasm-session-component/src/lib.rs`** — impl in
  `GuestSession for SessionResource`. Grabs the `GenericConfig`
  handle under the `inner` mutex, releases the mutex, walks
  `flatten_leaves(payload)` to emit `(path, leaf-json)` pairs, and
  calls `cfg.insert_json5(&path, &value_json)` for each. Module-level
  `flatten_leaves` helper recursively descends JSON objects and
  emits every non-object as a leaf.

- **`crates/zenoh-wasm-session-component/src/bindings.rs`** — regenerated
  by `cargo component build --release`. Adds the vtable entry and CABI
  wrappers for `update-config`; same shape as the existing
  `reset-put-stats-at-epoch` entries.

- **`crates/zenoh-wasm-npm-package/runtime/wasm/{session.core.wasm,
  session.core2.wasm, session.core3.wasm, session.core4.wasm,
  session.js, session.d.ts, interfaces/zenoh-runtime-session.d.ts,
  .baseline-hash}`** — regenerated by `regen-runtime.sh`. Adds the
  `updateConfig` method to the transpiled `Session` prototype and
  wires the CABI trampoline.

- **`crates/zenoh-wasm-npm-package/src/config.ts`** — new
  `SessionConfigUpdate` interface + `serializeConfigUpdate` helper.
  The helper mirrors `serializeConfig`'s camelCase → snake_case re-key
  logic but only for fields `Session.updateConfig` accepts; unknown
  top-level keys pass through verbatim (forward-compat escape hatch).

- **`crates/zenoh-wasm-npm-package/src/raw.ts`** — optional
  `updateConfig?(configJson5: string): void` method on the `RawSession`
  interface, doc-commented to describe the sync-at-the-raw-layer
  routing and the pre-M29 fallback.

- **`crates/zenoh-wasm-npm-package/src/session.ts`** — new
  `Session.updateConfig(update: SessionConfigUpdate): Promise<void>`
  method. Feature-detects the raw method; warn-once no-op on a
  pre-M29 raw; short-circuits on empty payload; otherwise routes
  through `runGuarded` with a `session.updateConfig` label.

- **`crates/zenoh-wasm-npm-package/src/index.ts`** — re-exports
  `SessionConfigUpdate` and `serializeConfigUpdate`.

### Files added

- **`crates/zenoh-wasm-npm-package/examples/m29-update-config-probe.mjs`**
  — end-to-end probe. Opens a router-mode wasm session against
  zenohd, runs two successive live-cap updates, verifies the
  negative-control path (non-allow-listed prefix bails as
  `ZenohSessionError.tag === 'other'`), publishes a benign workload,
  and confirms the eviction counter stays at zero.

- **`scripts/m29-update-config-e2e.sh`** — e2e runner. Wraps zenohd
  startup + probe launch, mirrors the shape of
  `scripts/m25-shard-cap-config-e2e.sh`. Patch canary asserts patch
  0044 (`observability/` allow-list widening) is applied to the
  upstream tree; skippable via `M29_SKIP_PATCH_CANARY=1` for the CI
  worktree that runs against a pre-built zenohd binary.

- **`docs/milestone-29-wrapper-update-config.md`** — this file.

---

## Verification

### Rust-side (unchanged; owned by M28)

`cargo test -p zenoh --features "internal,unstable" --lib tests::live_config`
still exercises the full router-side path (`Notifier::insert_json5` →
observability subscriber → `TablesLock::update_config` →
`TablesData::push_drops_by_subscriber_cap`). M29 adds a wrapper
method but does not change any Rust code in `upstream/zenoh` — the
M28 patch chain is what makes the observability update land on live
faces, and its own integration test covers that.

### End-to-end probe (new)

`scripts/m29-update-config-e2e.sh`:

- Boots a fresh zenohd listening on `ws/127.0.0.1:7461`.
- Runs `examples/m29-update-config-probe.mjs`:
  - `serializeConfigUpdate({observability:{dropsBySubscriberCap:512}})`
    emits `{"observability":{"drops_by_subscriber_cap":512}}` — the
    exact wire shape upstream's `insert_json5` allow-list accepts.
  - `serializeConfigUpdate({})` and
    `serializeConfigUpdate({observability:{}})` both round-trip to
    `'{}'` — the wrapper's short-circuit sentinel.
  - Opens a router-mode wasm session against the router.
  - Two successive `sess.updateConfig({observability:{...}})` calls
    with different caps both succeed (exercises re-entry into the
    notifier's subscriber loop).
  - `sess.updateConfig({})` short-circuits without touching the raw
    layer.
  - `sess.updateConfig({connect:{endpoints:['ext/nope']}})` throws
    `ZenohSessionError('other', ...)` — upstream's allow-list still
    bails on non-`observability/**`, non-`plugins/**` prefixes.
  - A 4-put + 4-sample-drain workload after the updates delivers
    every sample (proves the session is still healthy).
  - `putStats().dropsBySubscriberEvicted === 0n` (the widened cap
    has ample room for a single subscriber).

Runs green locally against a freshly-built zenohd (patches 0001..0044
applied, `cargo build --release --package zenohd`).

### Baselines (regression check)

Each of the following passes unchanged after the M29 diff:

- `scripts/regen-canary.sh` — OK (baseline hash bumped to
  `9869f406d5736a0b82d8b6f9f1e7c272d49dcb4551874bc5ccf12cd10842692b`
  in the same commit as the WIT change; the canary would flag drift
  otherwise).
- `scripts/m11-cross-session-e2e.sh` — `cross-session roundtrip OK:
  20/25 samples received`.
- `scripts/m21-wrapper-polish-e2e.sh` — `wrapper-polish e2e OK` (2
  phases pass).
- `scripts/m22-observability-e2e.sh` — `m22-observability e2e OK`.
- `scripts/m25-shard-cap-config-e2e.sh` — `m25-shard-cap-config e2e
  OK: cap=512 evicted=0` (verifies the initial cap wire-through still
  works — orthogonal to the runtime update path).
- `scripts/m27-router-e2e.sh` — `m27-router e2e OK` (both
  `m26-wasm-router-probe.mjs` and `m27-router-close-probe.mjs` pass).

---

## Files

- `wit/session.wit` — new `update-config` method.
- `crates/zenoh-wasm-session-component/src/lib.rs` — impl + module-level
  `flatten_leaves` helper.
- `crates/zenoh-wasm-session-component/src/bindings.rs` — regenerated.
- `crates/zenoh-wasm-npm-package/runtime/wasm/*` — regenerated
  (including `.baseline-hash`).
- `crates/zenoh-wasm-npm-package/src/config.ts` — new
  `SessionConfigUpdate` + `serializeConfigUpdate`.
- `crates/zenoh-wasm-npm-package/src/raw.ts` — new optional
  `updateConfig` on `RawSession`.
- `crates/zenoh-wasm-npm-package/src/session.ts` — new
  `Session.updateConfig` + warn-once flag.
- `crates/zenoh-wasm-npm-package/src/index.ts` — re-exports.
- `crates/zenoh-wasm-npm-package/examples/m29-update-config-probe.mjs`
  — new probe.
- `scripts/m29-update-config-e2e.sh` — new e2e runner.
- `docs/milestone-29-wrapper-update-config.md` — this file.

---

## M30 followup

**Add a `Session.observabilityCap()` getter (or fold the current
value into `putStats()`).** The M29 probe verifies the update PATH
end-to-end but cannot directly observe the effective cap from JS —
`putStats().dropsBySubscriberEvicted` only rises on actual evictions,
and a benign probe workload will never trigger one. The M28 Rust
integration test reads `TablesData::push_drops_by_subscriber_cap`
directly, but that accessor is crate-private to `upstream/zenoh`. A
future patch could:

- expose the currently-effective per-face cap on
  `Face::push_drops_per_subscriber` (upstream side, one atomic read);
- surface it through a new `PutStats.dropsBySubscriberCap: bigint`
  field on the WIT `put-stats` record;
- let the M29 probe assert the cap-after-update matches what was
  passed to `updateConfig`.

That change is additive to the M29 WIT (new field on an existing
record, backward-compatible) and would tighten the M29 probe from
"the update didn't throw and the session still works" to "the cap
actually moved to the value we asked for." Deferred here so M29 stays
a pure client-side lift as scoped — everything M29 adds is
additive to the existing `session` resource surface.
