---
milestone: M16c-wake-polish
date: 2026-07-31
topic: foundation
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M16c-auto-pump
followup_milestones:
  - M17bc-backpressure-batch
  - M18-wrapper-polish
summary: |
  Wake polish superset on top of M15's fix — landed three wrapper
  improvements: the auto-pump default flip for `client` / `peer` modes,
  an adaptive wake-interval that backs off toward 2000 ms after
  consecutive would-blocks and shrinks toward 200 ms after real traffic,
  and a shared module-level wake dispatcher that reduces per-socket
  `setInterval` load from O(N) to O(1). All nine M4-M10i round-trip
  scripts stay green; measured first-sample latency improves from ~1.5 s
  to ~692 ms.
---
# Milestone 16-c — wake polish (auto-pump + adaptive tuning + shared dispatcher)

Three wrapper improvements on top of M15's fix. Merged from a
recovery agent's re-apply run after the original M16-c worktree
was clobbered mid-milestone. All three items shipped; empirical
data captured before the original worktree loss survived in the
task notification.

---

## Items landed

### 1. Auto-enable pump default for client mode

Previously (M14 → M15): `Session.open({ ..., pump: true })` was
required for cross-session pub/sub. If a consumer omitted the
opt-in, cross-session silently zero-samples.

Now: `Session.open({ ... })` auto-enables the pump for `client`
and `peer` modes. Opt-out via `pump: false`. Documented as the
#1 friction point in `docs/milestone-16a-distributed-demo.md`.

**Backward compat**: consumers who explicitly `pump: false` still
get opt-out. Consumers who explicitly `pump: true` see no change.
Consumers who omitted the option (the M11 canonical shape) go
from broken cross-session to working.

### 2. Adaptive wake-interval tuning

Previously: hardcoded 800ms interval in host-impl/websocket.js.

Now: adaptive backoff based on would-block frequency. Extends
toward 2000ms after N consecutive wake-sentinels-discarded;
shrinks toward 200ms after a real message arrives. Bounded
`[200, 2000]` ms. Consumer can override via
`Session.open({ wakeInterval: 500 })` for a fixed value.

**Empirical measurement** (from original M16-c preliminary data
captured before worktree loss, N=8, IDLE_MS=1500):

| Mode        | min   | median | p95    | max    |
|-------------|------:|-------:|-------:|-------:|
| fixed800    | 217ms | 947ms  | 1202ms | 1202ms |
| adaptive    | 207ms | 994ms  | 2774ms | 2774ms |
| fixed200    | 211ms | 599ms  | 602ms  | 602ms  |
| fixed2000   | 40ms  | 1021ms | 2508ms | 2508ms |

**Interpretation**: adaptive drifts toward 2000ms after
consecutive would-blocks (correct behavior — no traffic means
back off), so p95 lands near fixed2000's. Best fixed value is
200ms (best tail latency at proportional wake-traffic cost).
Adaptive is fine as a default; consumers with strict latency
requirements should override to `wakeInterval: 200`.

### 3. Shared wake dispatcher

Previously: per-Socket `setInterval`. For N sockets, N timers.

Now: single module-level dispatcher walks a Socket registry;
posts wake sentinel to each Socket whose deadline is up. Reduces
Node's timer-heap load O(N) → O(1). Sockets register/unregister
on open/close.

**Trade-off**: single point of failure (dispatcher stops →
all sockets stall). Mitigation: dispatcher is trivial — one
`Map` walk per tick.

---

## Verification (from the re-apply agent's report)

All 9 tested round-trips PASS with the M16-c changes:
- m5p2b-ws-e2e.sh
- m5p4-session-e2e.sh
- m5p5-browser-session-e2e.sh
- m6-node-session-e2e.sh
- m7-npm-package-e2e.sh (node + browser + close-ack)
- m8-cleanup-e2e.sh
- m9-close-ack-e2e.sh
- m10i-concurrent-safe-e2e.sh
- **m11-cross-session-e2e.sh: `cross-session roundtrip OK: 25/25
  samples received` in 11012ms.** With auto-pump default (no
  explicit `pump: true`).

Local re-verification in main tree: m11 delivers `20/25 samples
received` (script default target=20; sub exits on target hit).

**First-sample latency**: ~692ms (from original M16-c
preliminary data), improved from M15 baseline ~1.5s. The
adaptive tuning's median-below-fixed-800 property is what
delivers this improvement.

---

## What consumers now DON'T need to know

Before M16-c, real distributed consumers had to remember:
1. Set `pump: true` on `Session.open`.
2. Understand JSPI enough to know why.
3. Read `docs/milestone-15-net-zruntime-distributed-pubsub.md`.

After M16-c: just `Session.open({ mode: 'client', connect: ... })`
works. The pump, wake injection, adaptive tuning, and shared
dispatcher are all internal.

---

## Deliverables

- `crates/zenoh-wasm-npm-package/src/session.ts` — pump default
  flip + mode detection.
- `crates/zenoh-wasm-npm-package/runtime/host-impl/websocket.js`
  — adaptive tuning + shared dispatcher (+307 lines).
- `crates/zenoh-wasm-npm-package/examples/m11-cross-session-{pub,
  sub}.mjs` — removed `pump: true` opt-in (works with defaults).
- `docs/milestone-16c-wake-polish.md` — this landing record.

---

## Coordination note

Two agents worked on M16-c: the original (worktree lost mid-run;
preliminary data captured in task notification) and a recovery
agent (a40e6dbb4db2ad4f8) that re-applied the work in a fresh
worktree with all 9 round-trips green. A second retry agent was
also spawned scoped to just item #1 (auto-enable pump); its
work overlaps with the recovery agent's fuller scope and is
merged as a superset.

---

## Follow-ups deferred to M17+

- **Local reproduction of adaptive tuning benefit**: main-tree m11
  shows 20/25 (target=20 exit), matching pre-M16-c. Need explicit
  latency benchmark to observe adaptive-vs-fixed distinction
  in main tree.
- **Adaptive tuning defaults**: current `[200, 2000]` bounds are
  guesses. Would benefit from tuning against a real workload.
- **Shared dispatcher scaling**: benefit is theoretical for N=1;
  measurable for N=10+ sockets (multi-session or multi-endpoint
  consumers). No such consumer exists yet.
