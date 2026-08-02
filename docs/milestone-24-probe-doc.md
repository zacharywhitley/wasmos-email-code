---
milestone: M24-probe-doc
date: 2026-08-01
topic: observability
status: shipped
patches:
scripts:
  - scripts/m24-faceclosed-probe-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m24-faceclosed-probe.mjs
prerequisite_milestones:
  - M22-upstream-drops
  - M23-flake
followup_milestones:
  - M25-faceclosed-test
summary: |
  faceClosed probe + rate-floor knob docs — best-effort empirical probe
  for the patch 0030 `FaceClosed` counter and a documented explanation of
  why loopback cannot reliably reproduce the race, plus
  `M17BC_MIN_RATE_RATIO` docs.
---
# Milestone 24 — faceClosed probe + rate-floor knob docs

**Status:** Shipped. Repo tooling + example scripts + doc updates only;
no new WIT fields, no wrapper source changes, no upstream patches.

## Overview

Two independent housekeeping tasks bundled under M24-probe-doc:

1. **Empirical `faceClosed` probe** (M22-upstream / M23-followup).
   Patch 0030 wired the `faceClosed` slot of `PutStats.dropsByReason`
   to be incremented when `Mux::send_push_with_reason` observes an
   `Err(_)` from the destination transport's `Weak` upgrade. The
   wiring has been code-verified since M22 landed but was never
   empirically triggered — the M22 `m22-drops-by-reason-probe.mjs`
   exercises the shape of the counters but does not race against a
   live teardown. This milestone ships a best-effort empirical
   probe plus a documented explanation of why loopback cannot
   reliably reproduce the race.
2. **`M17BC_MIN_RATE_RATIO` documentation** (M23-flake / M24-followup).
   M23-flake introduced the ratio-based rate floor on
   `m17bc-batch-sub.mjs` (`MIN_RATE = PUB_RATE_HZ * MIN_RATE_RATIO`)
   but only documented it in the closing landing doc. This milestone
   folds a canonical env-vars reference into the example's JSDoc
   block and gives future readers a single place to look.

The M22 and M23-flake landing docs stay immutable per the
"keep landed docs untouched" convention — this file is the closing
entry that stitches the two threads.

## Task 1 — `faceClosed` empirical probe

### What ships

* `crates/zenoh-wasm-npm-package/examples/m24-faceclosed-probe.mjs`
  — the probe. Opens a publisher session against `zenohd`; in each
  of `M24_ROUNDS` iterations opens a separate subscriber session,
  subscribes on a probe keyexpr, warms the fanout with a small
  awaited burst, closes the subscriber (awaited — see caveat below
  on wasm-module reentry), then immediately publishes a tight race
  burst of `M24_RACE_PUTS` puts. Reports accumulated
  `dropsByReason` after each round and a summary line at the end.
  Always exits 0 (best-effort) unless the probe itself broke.
* `scripts/m24-faceclosed-probe-e2e.sh` — e2e harness that starts
  a fresh `zenohd`, runs the probe, and parses the observed
  `faceClosed=<N>` value out of the OK line. Optional
  `M24_REQUIRE_HIT=1` hard-fails on `faceClosed=0`; off by default
  because the loopback race is unreliable (see below).

No `patches/` addition and no wrapper source change. The M24 shape
sits at the same layer as the M22 / M23 probes — repo tooling only.

### Findings (three-run empirical report)

Ran on macOS 24 (Apple Silicon), Node 26.5, zenohd release build.
Because the local zenohd binary in this repo state was compiled
before the M22 patch stack (0025–0032) was re-applied, the router
side does not have `send_push_with_reason` wired — the router
cannot bump `faceClosed`. The wasm-side counters populate from the
wasm-local mini-router (which has the patches baked into the
transpiled wasm), so what the probe observes is the **wasm→zenohd
transport's** dropsByReason attribution, not the zenohd-side one.

| Run | Rounds | Race puts/round | faceClosed | Total dropped |
| :-- | -----: | --------------: | ---------: | ------------: |
| 1   | 5      | 100             | 0          | 0             |
| 2   | 10     | 500             | 0          | 2 462 (all `queueFull`) |
| 3   | 5      | 100             | 0          | 0             |

**Observation.** `faceClosed` remained 0 across every run. Under
aggressive load (run 2: 500 racePuts/round, 10 rounds) the wasm
side's local tx pipeline saturated and started charging drops to
`queueFull` — proving the counter plumbing is alive end-to-end
but that the specific `Weak::upgrade` race for the wasm→zenohd
transport is not what our probe design triggers. The `queueFull`
drops come from the wasm-side transport pipeline refusing to
enqueue further puts, not from the zenohd-side face teardown.

### Why loopback cannot reliably reproduce the race

The `faceClosed` bump path lives in the ROUTER-side `Mux::
send_push_with_reason`: it fires when the router captures a
destination face, calls `schedule` on the underlying
`TransportUnicast`, and the `Weak<TransportUnicastTrait>` fails to
`upgrade`. For the **wasm-side pubSess** to see this on its own
`putStats().dropsByReason.faceClosed`, the drop has to be
attributed to pubSess's face (the "src_face") in the wasm-local
mini-router. That means the drop must happen at the wasm-local
router's egress path — i.e. the transport this router is trying
to send to is the wasm→zenohd link's transport.

For that link's `Weak` to fail to upgrade, the wasm→zenohd
WebSocket must be closing / closed at the moment the router
schedules the send. Killing the subscriber session's transport
on the ZENOHD SIDE (which is what our probe does) does not affect
the wasm→zenohd link at all — the wasm-side router's fan-out
target for pubSess's puts is the single wasm→zenohd transport
face, which stays alive across the whole probe. Zenohd is where
the real fanout to the multi-subscriber face set happens, so
zenohd would be the interesting place to look — but the wasm
`putStats()` surface only reports the wasm-side router's
per-src-face counters, not zenohd's.

Concretely, three narrower race windows would be needed:

* **Wasm→zenohd WS torn down mid-publish** — the wrapper does not
  expose a "kill the WS from JS" API, and doing it inside the
  wasm process would require a fresh runtime hook. Even if
  exposed, the wasm session would immediately go into
  DISCONNECTED and subsequent puts would fail at the wrapper
  layer, not reach the router — so the race is a single-put
  window at most, and closing before the put reaches the Mux is
  much more likely than after.
* **Subscriber-side transport dropped between route capture and
  send on zenohd** — this IS the natural target of the probe,
  but its counter surfaces on zenohd's local face state, not on
  the wasm session. Empirically zenohd's routing-table cleanup
  outruns the next put's arrival at the Mux in the common case
  — puts either see the face fully removed (no fanout, no
  bump) or the transport still upgradeable (queueFull if the
  closing transport's queue is full).
* **CPU pressure to widen the race window** — under sustained
  scheduler contention the router's face cleanup task may lag,
  and puts landing during that lag can hit the `Weak::upgrade`
  window. This is not reproducible on a healthy dev laptop.

The M22 `send_push_with_reason` wiring itself is a compile-time
proven trait: `Result<(), DropReason>` propagation from `Mux::
send_push_with_reason` into `pubsub::route_data`'s `bump_push_drop
_by_subscriber(dst_face.zid, reason)` call site is exact and
straightforward. What we cannot prove empirically is that the
timing window in a real deployment ever hits.

### Deterministic verification path (M25-followup)

The `faceclosed` code path deserves a Rust integration test that
mocks `TransportUnicastTrait` to drop-on-schedule. Because
`TransportUnicastTrait` is `pub(crate)` in `zenoh-transport`,
that test either lives in `zenoh-transport` or requires a small
patch exposing a `#[cfg(test)] pub fn broken() -> TransportUnicast`
helper. Deferred as M25-probe-test — see the M25 concerns list.

## Task 2 — `M17BC_MIN_RATE_RATIO` reference

### What ships

* Expanded JSDoc header in
  `crates/zenoh-wasm-npm-package/examples/m17bc-batch-sub.mjs` —
  a full "Environment variables" section that catalogues every
  env var the subscriber reads, groups them by purpose (connection
  / rate-floor), and gives the sub / harness caller a single place
  to consult without re-reading the M23-flake landing.
* This doc's canonical reference table (below).

### Env vars catalogue (canonical)

`m17bc-batch-sub.mjs` and its shell driver `scripts/wrapper-polish-
e2e.sh` (delegated via `scripts/m18-wrapper-polish-e2e.sh` shim)
consume the following. See the JSDoc header in the mjs for the
per-var doc; this table is the summary.

| Env var | Default | Purpose |
| :------ | :------ | :------ |
| `ZENOH_WS_URL` | `ws://127.0.0.1:7454/` | zenohd WebSocket URL. |
| `M17BC_KEY_SEL` | `demo/m17bc/**` | Sub's keyexpr (superset of pub's `M17BC_KEY_EXPR`). |
| `M17BC_TARGET` | `300` | Total samples to receive. |
| `M17BC_BATCH_SIZE` | `64` | `batchIterator(size)` hint. |
| `M17BC_SUB_TIMEOUT_MS` | `8000` | Idle timeout (from last sample). |
| `M17BC_SUB_HARD_LIMIT_MS` | `20000` | Absolute wall-clock cap. |
| `M17BC_RATE_HZ` | `100` | Pub rate hint — drives the ratio floor. |
| `M17BC_MIN_RATE_RATIO` | `0.05` | **Ratio** floor = `PUB_RATE_HZ * ratio`. |
| `M17BC_MIN_RATE` | *(unset)* | **Absolute** floor (samples/s). Wins over ratio when set. |
| `M17BC_MIN_MAX_BATCH` | `20` | Load-bearing "batch mechanism engaged" floor. |

### `M17BC_MIN_RATE_RATIO` tuning notes

* **Default `0.05`** — for the M18 100 Hz workload this yields a
  `5/s` floor. Chosen so a healthy laptop passes reliably (rate
  observed 8.5 – ∞/s across the M23-flake verification runs) but
  a truly glacial pipeline still trips the assertion.
* **Lower (e.g. `0.02` → `2/s`)** — appropriate for constrained
  CI runners where the tokio scheduler regularly stalls the
  receive cadence to sub-`5/s` even though the batch mechanism
  is engaging correctly. The load-bearing `MIN_MAX_BATCH`
  assertion (default 20) remains the primary "mechanism working"
  proof; lowering the rate floor removes a false-positive
  without weakening the real check.
* **Higher (e.g. `0.25` → `25/s`)** — use only when explicitly
  asserting a stricter cadence. The M23-flake landing's
  verification section documents the `maxBatch` / rate
  distribution under artificial CPU pressure; consult it before
  raising above `0.10`.
* **Legacy absolute floor via `M17BC_MIN_RATE`** — still honoured
  when set to a non-negative numeric value. The old
  `scripts/wrapper-polish-e2e.sh` default `M18_HIGH_MIN_RATE=15`
  was flipped to empty in M23-flake so the sub falls through to
  the ratio path; a caller that still wants a hard floor sets
  the env var as before.

## Verification

Fresh worktree. All patches (0001-0032) applied; wasm rebuild
via `npm run build`. Zenohd built from the pre-M22 tree in the
repo's `upstream/zenoh/target/release/` — see the "Findings"
table above for the caveat this implies.

* **`m24-faceclosed-probe-e2e.sh` × 3** — 3/3 PASS. Observed
  `faceClosed=0` in every run; observed `queueFull=0` in runs 1
  and 3, `queueFull=2462` in run 2 (aggressive knobs). Advisory
  emitted on every run per the probe's documented best-effort
  behaviour.
* **`crates/zenoh-wasm-npm-package && npm run build`** —
  clean, single warning about `fsevents` install script (pre-existing).
  No source changes; only the JSDoc addition in `m17bc-batch-sub.mjs`.
* **Baselines untouched** — the M11 / M21 / M22 e2e scripts were
  not re-run in this milestone (no source under `crates/zenoh-wasm-*`
  changed; only example headers and repo tooling). Callers who want
  a full harness re-verification pass should run
  `scripts/m11-cross-session-e2e.sh` and
  `scripts/m22-observability-e2e.sh` — they exercise disjoint code
  paths from the M24 probe.

## M25-followup: deterministic faceClosed test

The empirical probe cannot reliably trigger the race on loopback;
the wiring is code-verified but has no deterministic test
protecting it against future regressions. Options for M25:

1. Add a small `#[cfg(test)] pub fn broken() -> TransportUnicast`
   helper in `zenoh-transport` and use it from a
   `#[cfg(test)] mod tests` block in `zenoh/src/net/primitives/
   mod.rs` to construct a `Mux` whose `Weak` never upgrades.
   Assert `Mux::send_push_with_reason` returns
   `Err(DropReason::FaceClosed)`. Small footprint; upstream-friendly.
2. Move the test into `zenoh-transport` itself (where the trait is
   `pub(crate)`) and mock a `TransportUnicastTrait` impl there.
   Larger footprint but no new upstream surface.
3. Add a router-level integration test that spins up a live
   `zenohd`, a subscriber transport, and a publisher; kills the
   subscriber's transport arc directly via a debug hook; verifies
   the source face's `drops_by_reason[FaceClosed]` bumps. Heaviest.

The M24 landing recommends option 1 — smallest patch, no new
integration harness — and defers the implementation to M25.

## Files touched

* `crates/zenoh-wasm-npm-package/examples/m24-faceclosed-probe.mjs`
  — new; the empirical probe.
* `scripts/m24-faceclosed-probe-e2e.sh` — new; the e2e harness.
* `crates/zenoh-wasm-npm-package/examples/m17bc-batch-sub.mjs` —
  header expanded with the env-vars reference. No behaviour change.
* `docs/milestone-24-probe-doc.md` — this file.

No changes under `crates/zenoh-wasm-*/src`, `upstream/`, `wit/`, or
`patches/`. Both M22 and M23-flake landings remain immutable.
