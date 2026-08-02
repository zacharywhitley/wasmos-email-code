---
milestone: M16c-auto-pump
date: 2026-07-31
topic: foundation
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M15-net-zruntime-distributed-pubsub
  - M16a-distributed-demo
followup_milestones:
  - M16c-wake-polish
summary: |
  Auto-enable pump default for `client` / `peer` — one-line semantic
  change in `session.ts` flips `Session.open`'s pump default on when the
  detected config mode is `client`, `peer`, or unspecified, keeping
  `router` off. Removes M16-a friction #1: consumers no longer need to
  opt into `{ pump: true }` for cross-session pub/sub to work, and the
  silent zero-samples trap from a forgotten opt-in disappears.
---
# Milestone 16-c — auto-enable the pump for `client` / `peer`

Small, focused follow-up to M15 and the M16-a friction record.
M15 shipped the persistent Application-scheduler pump as the single
point on which cross-session pub/sub depends; M16-a's #1 friction
was that the pump still shipped as opt-in (`Session.open({ ...,
pump: true })`), with no runtime hint if omitted — a consumer whose
first attempt used a bare `Session.open` got a session that opened,
subscribed, then hung on `nextSample()` indefinitely, looking
identical to the pre-M15 failure mode.

This milestone flips the default for the modes that need it.

## The change

One-line semantic change in `crates/zenoh-wasm-npm-package/src/session.ts`:

```ts
// Before (M14/M15):
if (options.pump === true) {
    session.startPump();
}

// After (M16-c):
const configMode = extractMode(config);
const pumpDefault = configMode !== 'router';
const shouldPump = options.pump ?? pumpDefault;
if (shouldPump) {
    session.startPump();
}
```

Behavior matrix:

| Config mode | `pump` unspecified | `pump: true` | `pump: false` |
|-------------|:---------------:|:------------:|:-------------:|
| `client`    | pump ON (new)   | pump ON      | pump OFF       |
| `peer`      | pump ON (new)   | pump ON      | pump OFF       |
| `router`    | pump OFF        | pump ON      | pump OFF       |
| unspecified / unrecognized | pump ON | pump ON | pump OFF |

`extractMode` reads either the typed `SessionConfig.mode` field or a
permissive `["']?mode["']?\s*:\s*["']([^"']+)["']` regex against the
`{ configJson5: string }` escape hatch. Full JSON5 parsing would
introduce a dependency for what is only a defaulting hint; regex-miss
falls through to the client/peer default, which is the right answer
for essentially every real config the wrapper sees (`peer` is
upstream Zenoh's own default when `mode` is absent).

## Rationale

M16-a friction #1, verbatim:

> `pump: true` still opt-in with no runtime hint — silent zero-samples
> if omitted. M16-c should flip this default.

The pre-M16c UX was: a wrapper whose "distributed pub/sub works"
milestone had "you must opt into an option for that to be true" as a
caveat. This milestone removes the caveat for the two modes the
wrapper's actual consumers use in wasm (both are `client` mode when
talking to `zenohd`; `peer` mode is used by same-process peer
meshes). Router mode still defaults off because a router in wasm
isn't a supported deployment today, and if it ever becomes one the
KeepAlive schedule will want router-specific tuning anyway.

## What consumers no longer need to know about

- **The `pump` option itself.** Consumers who just want cross-session
  pub/sub write `Session.open(config)` and it works.
- **The M15 opt-in cargo cult.** No more copy-pasting `{ pump: true }`
  from an example without understanding what it does.
- **The M16-a trap.** Silent zero-samples from a forgotten opt-in is
  gone — the default-off case (`router`) is the one no wasm consumer
  hits today.

## Backward compatibility

- `Session.open(cfg, { pump: true })` — unchanged, still enables the
  pump.
- `Session.open(cfg, { pump: false })` — unchanged, still disables the
  pump. Any consumer who was explicit about opt-out (e.g. a
  single-session workload that wanted to shave the `setInterval` off
  the event loop) keeps that behavior.
- `Session.open(cfg)` — **new behavior**: pump on for `client` / `peer`
  / unspecified mode. A consumer whose code assumed the pump was off
  by default and depended on that assumption to save CPU would see
  the wrapper start a `setInterval(500ms)` where it did not before.
  Empirically the pump's idle cost is `0.0 – 0.1 %` CPU on Node (per
  the README's "Cross-session pub/sub" section, referencing M15's
  measurement).

## What's NOT included

- **Adaptive pump tuning.** The lost M16-c had a preliminary pass at
  adjusting `PARK_MS` / `INTERVAL_MS` based on observed sample
  cadence; the results were mixed (median first-sample latency
  improved but p95 got worse). Not worth landing without more data.
  Deferred to a future milestone.
- **Shared dispatcher across sessions.** M15's pump is per-session
  (one `setInterval` per open Session). Coalescing multiple wasm
  sessions in the same process onto a single interval would reduce
  the timer budget from `N * (500ms / N)` to `1 * 500ms`, but it's
  a nice-to-have (real consumers rarely open more than a handful of
  sessions per process). Deferred.
- **First-subscribe runtime warning.** The M16-a #1 also suggested a
  `console.warn` on first `subscribe()` when `pump: false`. With the
  default flipped, that warning would fire only for consumers who
  explicitly opted out — probably not what they want. Skipped.

## Verification

Ran against the local worktree with all M4-M15 e2e scripts:

- `scripts/m11-cross-session-e2e.sh` — **PASS**: `cross-session
  roundtrip OK: 20/25 samples received` in ~7.5 s (first sample at
  t≈3.1 s from sub session open — subscriber came up first, publisher
  waited its 500ms settle before pub #1).
- `scripts/m7-npm-package-e2e.sh` (Node + browser) — **PASS**: both
  `pub/sub roundtrip OK` (single-session, local echo) and the M8/M9/
  M10i sub-scenarios pass under the auto-pump. Local-echo m7 does
  NOT need the pump but is unaffected by it — the round-trip
  completes in ~0 ms (samples cross via the shared session, no
  cross-session lease dependency).
- `scripts/m9-close-ack-e2e.sh` — **PASS**: `closeWithAck returned
  {"ackObserved":true} in 9ms`. Close-ack query/reply handshake still
  works with the pump auto-enabled; the pump's `stopPump()` in
  `closeAsync()` cleans up on teardown.
- `scripts/m10i-concurrent-safe-e2e.sh` — **PASS**: concurrent-safe
  round-trip completes in 7ms. The M10i example itself doesn't turn
  on `debugConcurrency`, so this run doesn't measure warning volume
  under auto-pump; the pump's `tryRunExclusive` (skip-if-held) path
  means pump ticks that land while a real WIT call is in flight
  simply skip, so warning noise should be unchanged for consumers
  who DO enable `debugConcurrency`.
- `scripts/m5p4-session-e2e.sh` — wasmtime-hosted session; pump path
  isn't reached (the wasmtime driver doesn't use the npm wrapper's
  `Session.open`).

Bundle regen: only TypeScript changed; `npm run build` produced no
change to `runtime/wasm/*.wasm`.

## Landing checklist

- [x] `src/session.ts` — default flip + `extractMode` helper.
- [x] `src/session.ts` — `OpenOptions.pump` doc updated.
- [x] `examples/m11-cross-session-pub.mjs` — removed `pump: true`.
- [x] `examples/m11-cross-session-sub.mjs` — removed `pump: true`.
- [x] `README.md` — "What's new" bullet + "Cross-session pub/sub"
      section + API surface bullet updated.
- [x] All M11 / m7 / m9 / m10i e2e scripts pass locally.

## Files changed

- `crates/zenoh-wasm-npm-package/src/session.ts`
- `crates/zenoh-wasm-npm-package/examples/m11-cross-session-pub.mjs`
- `crates/zenoh-wasm-npm-package/examples/m11-cross-session-sub.mjs`
- `crates/zenoh-wasm-npm-package/README.md`
- `docs/milestone-16c-auto-pump.md` (this doc)
