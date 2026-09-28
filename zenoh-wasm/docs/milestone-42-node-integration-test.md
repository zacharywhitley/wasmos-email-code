---
milestone: M42-node-integration-test
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
scripts:
  - scripts/m42-drop-notice-gate-stats-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m42-drop-notice-gate-stats-probe.mjs
prerequisite_milestones:
  - M38-gate-audit-wit
  - M39-gate-outcome-widen
  - M40-cadence-stats-surface
followup_milestones:
summary: |
  Node.js integration probe closing the "WIT surface untested from a
  real JS client" gap for `Session.dropNoticeGateStats()`. Runs a
  wasm client session against a live zenohd, verifies the wrapper's
  shape / projection / correlation contract end-to-end, and asserts
  the closed-session empty-list branch. Complements the router-side
  Rust integration tests (which read via the raw Rust accessor).
---
# Milestone 42 — Node.js integration test for `Session.dropNoticeGateStats()`

## Origin

M38-gate-audit-wit landed
`Session.dropNoticeGateStats(): Promise<DropNoticeGateStat[]>` on the
JS wrapper. M39-gate-outcome-widen added a fourth `outcome` arm
(`'off-per-face-override-zero'`). M40-cadence-stats-surface widened
the record with a `cadenceMs: bigint` field, breaking WIT ABI and
regenerating the wasm baseline.

M39-gate-audit-integration ships **router-side** integration tests
that read via `Session::drop_notice_gate_stats()` — the raw Rust
accessor. Nothing exercised the FULL wasm → WIT → jco → JS wrapper
chain from a real Node.js client. This milestone closes that gap.

## What the probe verifies

Runs against a live zenohd (default `ws://127.0.0.1:7454/`, the e2e
script uses `:7456` to avoid port clashes with m33's `:7455`):

1. `dropNoticeGateStats()` returns a `DropNoticeGateStat[]` — not an
   error, not `undefined`.
2. Every entry has the well-formed shape:
   - `faceId: bigint`
   - `outcome: 'on-capable' | 'off-non-capable' | 'off-cadence-zero' | 'off-per-face-override-zero' | 'unknown'`
   - `outcomeCode: number` (integer)
   - `cadenceMs: bigint`
3. Wrapper projection self-consistency:
   `outcome === outcomeCodeToTag(outcomeCode)` for every entry.
4. M37 + M40 correlation contract:
   - `on-capable ⇒ cadenceMs > 0n`
   - every `off-*` variant ⇒ `cadenceMs === 0n`
5. Stable ordering: entries sorted ascending by `faceId` (M38
   accessor guarantee).
6. Empirical baseline: at least one entry has
   `outcome === 'off-cadence-zero'` (the local face's ambient
   default in a stock-zenohd client-mode setup).
7. Declaring a subscription does not perturb the shape or the
   correlation contract; consecutive quiescent snapshots produce
   identical entries (faceId + outcome + outcomeCode + cadenceMs).
8. After `session.close()`, `dropNoticeGateStats()` returns `[]`
   (the closed-session branch in the upstream Rust accessor).

## What the probe does NOT verify

Deliberately out of scope; each is covered elsewhere:

- **`on-capable` arm end-to-end.** Would require a peer that
  advertises the M36 `SupportsDropNotice` capability bit (stock
  zenohd doesn't). Covered by the Rust region tests with a mock
  capable peer.
- **`off-per-face-override-zero` arm.** Requires populating the
  M38 override map via `updateConfig`. Covered by
  M39-gate-outcome-widen's Rust tests.
- **Live retune cadence changes.** Covered by M37 / M40 Rust tests
  via `TablesLock::update_config`.
- **Wire delivery of DropNotice frames.** Covered by the M33/M34
  probes.
- **Multi-session snapshots in one process.** The wasm session
  component uses a single-threaded tokio runtime driven via
  `Runtime::block_on`; opening two concurrent `Session` instances
  in the same Node.js process tripped a
  "cannot start a runtime from within a runtime" panic on the
  second session's teardown during initial probe development.
  Cross-session coverage lives in the subprocess-based
  m11-cross-session / m35-remote-drop-stress probes; the M42 goal
  here is one-session wasm → WIT → JS exercise, which is the
  narrow gap M38/M39/M40 left open.

## Observed baseline (local dev — stock zenohd 1.9.0 build)

```
[stage 1 fresh session] [
  { faceId=0 outcome='off-cadence-zero' code=2 cadenceMs=0 },
  { faceId=1 outcome='off-non-capable' code=1 cadenceMs=0 }
]
```

- Face 0 is the local mini-router's own self face; ambient default
  `off-cadence-zero` because no wire-flush task spawns without a
  remote peer.
- Face 1 is the router-connection transport face; `off-non-capable`
  because stock upstream zenohd does not yet advertise the M36
  `SupportsDropNotice` capability bit.
- Both `cadenceMs=0n` matches the M40 correlation contract for
  every off-variant.

After `session.close()`:

```
[stage 4 after close] []
```

## Files added

- `crates/zenoh-wasm-npm-package/examples/m42-drop-notice-gate-stats-probe.mjs`
  — Node.js probe. Imports `Session` from `../dist/index.js`
  (matches the m33 / m35 example shape), reads the accessor across
  four stages, and asserts the invariants above. ~230 lines.
- `scripts/m42-drop-notice-gate-stats-e2e.sh` — reproducer script
  mirroring `m33-dropnotice-e2e.sh`: preflight → build → start
  zenohd on `ws/127.0.0.1:7456` → run probe → cleanup. Exit codes
  `0` (ok), `1` (probe fail), `2` (preflight), `4` (zenohd not
  ready). Set `M42_ZENOHD_BIN` to point at an already-built zenohd
  (avoids the ~5 minute release build on cold cache).
- `docs/milestone-42-node-integration-test.md` — this landing doc.
- `docs/MILESTONES.md` — regenerated to include this milestone.

## Verification

- `M42_ZENOHD_BIN=upstream/zenoh/target/release/zenohd bash scripts/m42-drop-notice-gate-stats-e2e.sh`
  runs to completion locally in ~2 seconds after the npm build. All
  four probe stages pass; success line
  `m42-drop-notice-gate-stats-probe OK: faces=2 entries=0:off-cadence-zero(0ms),1:off-non-capable(0ms)`.
- Probe respects `ZENOH_WS_URL` env override so it can be pointed
  at any live router (a future M42-followup could point it at a
  capable-peer setup to hit the `on-capable` arm without the mock).

## Coordination note

- No wasm regen touched (existing baseline carries the M40 record
  shape).
- No source in `src/` touched — probe consumes the shipped wrapper
  as-is.
- Parallel M42-face-cadence-history / M42-observability-namespace
  may reshape the accessor entry point; if `dropNoticeGateStats`
  moves to `session.observability.dropNoticeGateStats`, this probe
  needs a one-line rewire. The merge coordinator resolves.
