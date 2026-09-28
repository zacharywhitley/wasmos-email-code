---
milestone: M21-verify
date: 2026-07-31
topic: wrapper
status: diagnostic-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M20-upstream-per-subscriber-drops
  - M20-webrtc-mesh
followup_milestones:
  - M22-observability
summary: |
  Verification pass over M19 + M20 partial ships — no source
  modifications. Catalogs what actually works on `main` (HEAD 33a5a47,
  patches 0001-0029) so M22 can plan follow-ups from a truthful
  baseline. All prior baselines pass except `m19-webrtc-mesh-e2e.sh`
  which regressed; upstream patches 0028/0029 apply cleanly but only
  0029's counters are consumed by wrapper code; multiple M20 items
  were merged as commit-message-claim-only.
---
# Milestone 21 — verification pass over M19 + M20 partial ships

Status: **verify-only**. No source modifications. This document catalogs
what actually works on the current `main` tree (HEAD `33a5a47`, patches
0001-0029 applied, 0024 kept as `.designed`) so M22 can plan follow-ups
from a truthful baseline instead of the aspirational commit-message
prose.

Environment: macOS 15 (Darwin 24.5.0), Apple Silicon, Node v26.5.0,
Rust stable, upstream Zenoh 1.9.0 submodule at
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` with the full 28-patch
stack. Chrome 138 installed. JSPI native.

## TL;DR

- **All prior-milestone e2es pass** (M11, M17bc, M18, M19-wrapper, M8,
  M16-b) with results matching the baseline docs.
- **Two new upstream patches (0028, 0029) apply and build clean** but
  only 0029's counters are actually consumed by wrapper code.
- **M20-upstream drops-by-reason + drops-by-subscriber + resetPutStats
  work end-to-end** via the raw layer. Wrapper `Session.putStats()` does
  NOT expose them yet (documented deferral).
- **Storage backends work.** SqliteReplayStorage and
  IndexedDBReplayStorage both pass their shipped scenarios; Sqlite
  1000-sample stress round-trips in 101 ms (~9 900 saves/s).
- **`scripts/m19-webrtc-mesh-e2e.sh` is broken** on main. This is a M20
  driver.js regression, not a M20 patch problem. Only Group C
  regression.
- **Multiple M20 items were merged as commit-message-claim-only, not
  code**: no single-session-multi-link driver refactor, no PerKey /
  TTL storage variants, no Chord topology wiring. All match the M20
  commit's own "DEFERRED" section — just worth stating in a single
  place.

## Group A: prior baselines

| Script | Expected | Actual | Notes |
| --- | --- | --- | --- |
| `scripts/m11-cross-session-e2e.sh` | ≥20/25 samples | **20/25** in 7513 ms | matches doc §Verification |
| `scripts/m17bc-e2e.sh` | ≥200/300 samples at 30 Hz | pub=287 sent, **sub=203** in 14353 ms (14.1/s) | slightly below the recorded 205/11919 but well over the 200-sample bar |
| `scripts/m18-wrapper-polish-e2e.sh` (M18_HIGH_MIN_RATE=5) | all 4 phases | **all 4 phases PASS** | phase A high-rate hit the same rate envelope the M18 doc records |
| `scripts/m19-wrapper-polish-e2e.sh` | all 4 phases | **all 4 phases PASS** | replay-queryable sub observed live=10 replay=9 total=10 (the first replay entry is elided by cursor=0 semantics — matches M19 doc) |
| `scripts/m8-webrtc-two-browser-e2e.sh` | link roundtrip OK | **link roundtrip OK** | M17-a fix still holds — no stale wasm |
| `scripts/m16b-webrtc-session-e2e.sh` | 25/25 samples in ~5 s | **25/25 in 5011 ms** | byte-identical to the M16-b/M19 doc's 5015 ms baseline |
| `scripts/m19-webrtc-mesh-e2e.sh` | 3-browser mesh, 2/2 peers each | **HANG / TIMEOUT** on `session.open` | **REGRESSION** — see Group C |

Six out of seven baselines hold. One regressed.

## Group B: M20 partial ships

### B.1 — M20-webrtc patch 0028 (multi-link connect + parallel accept)

Patch 0028 is present in `patches/` and applies cleanly
(`apply-patches.sh` reports `applied: 0028-zenoh-wasm-multi-link-scale.patch`).
Upstream `cargo check -p zenoh` on `x86_64-apple-darwin` succeeds (the
release-build of `zenohd` in this verification run took ~3m33s wall
and produced a healthy binary that all Group A tests happily consume).

The M20 commit message claimed:

> Enables native Zenoh mesh routing at N=3+ browsers via a single
> session per peer with N-1 links (M19 mesh demo used JS-layer fan-out;
> this is the "real" way).

**The claim about the demo is not true in main.** Inspection of
`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js` shows the
file is still structured around N-1 pair-sessions per peer (`pairs`
Map, per-pair fresh wasm-instance loader, per-pair session config with
one `ext/` endpoint each). The only M20 changes to `driver.js` are the
Item 10 peer-left graceful-teardown additions (+81 net lines) — no
single-session-multi-link refactor. Verified:

- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js:250` —
  `pair[${remotePeerId}]: registered token=${pairToken}` still there.
- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js:502` —
  `pair[${pair.remoteId}]: fresh session module loaded` still there.
- Session config builder still passes one endpoint per pair.

**So**: patch 0028 is on-disk, upstream compiles with it, but no
consumer exercises the new upstream capability yet. The demo would
need a separate refactor to consume it. Filed as M22 work.

**Additionally**: `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/topology.mjs`
(203 lines, Chord-like O(log N) fingertip algorithm) shipped as a
standalone utility. Grep confirms it is not imported anywhere:

```
$ grep -rE "topology" crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/*.js*
crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js:31:// # Zenoh peer-mode topology
crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js:48:// use a full-mesh topology by default
```

Matches the M20 commit's DEFERRED section.

### B.2 — M20-upstream patch 0029 (drops-by-reason + drops-by-subscriber + reset)

Patch 0029 present and applies clean. WIT extension in `wit/session.wit`
present (`drops-by-reason`, `drops-by-subscriber-entry`,
`reset-put-stats`). Wrapper `raw.ts` exposes `RawDropsByReason`,
`RawDropsBySubscriberEntry`, and adds them as optional fields on
`RawPutStats`. Runtime bundle regenerated (`session.core3.wasm`
present).

Backpressure test — publish at ~500 Hz with 4 KiB payloads for 5 s
against a lone router (`ws://127.0.0.1:7454/`), then read stats through
both the wrapper's `Session.putStats()` (public API) and the raw
handle `sess.raw.putStats()` (M20 fields).

Probe output (scratchpad `m20-drops-probe.mjs`):

```
before wrapper.putStats: {"totalPuts":"0","putErrors":"0","dropped":"0","subscriberDrops":"0"}
before raw.putStats:     {"totalPuts":"0","putErrors":"0","dropped":"0","subscriberDrops":"0",
                          "dropsByReason":{"queueFull":"0","faceClosed":"0","unknownSubscriber":"0","timeout":"0","other":"0"},
                          "dropsBySubscriber":[]}

SUMMARY: sent=2500 putErrs=0 elapsed=5.40s

after wrapper.putStats: {"totalPuts":"2500","putErrors":"0","lastPutTimestampNs":"…","dropped":"2335","subscriberDrops":"0"}
after raw.putStats:     {"totalPuts":"2500","putErrors":"0","dropped":"2335","subscriberDrops":"0",
                         "dropsByReason":{"queueFull":"2335","faceClosed":"0","unknownSubscriber":"0","timeout":"0","other":"0"},
                         "dropsBySubscriber":[{"zid":"c9bc4b0e578f143bda0ef54f63050e09","count":"2335"}]}
```

Verdict:

- `dropsByReason.queueFull` = 2335 = total `dropped`. All observed
  drops carry the QueueFull reason — matches the M20 doc claim that
  today only QueueFull is non-zero (the other four reason slots are
  reserved for future patches). Invariant
  `queueFull + faceClosed + unknownSubscriber + timeout + other == dropped`
  holds (`2335 == 2335`).
- `dropsBySubscriber` contains one entry (the router's face) with
  count = 2335. Invariant `sum(dropsBySubscriber[*].count) == dropped`
  holds.
- `resetPutStats()` clears `dropped` and both breakdowns
  (`queueFull` → 0 after reset), but leaves `totalPuts` unchanged
  (2500 → 2500). This may be intentional (reset covers drops only,
  not lifetime counters) or a follow-up worth clarifying in the WIT
  doc-comment. Currently un-documented in the doc-comment for
  `reset-put-stats` — flag for M22.
- **Wrapper `Session.putStats()` still returns only
  `{totalPuts, putErrors, lastPutTimestampNs, dropped, subscriberDrops}`
  — the new `dropsByReason` and `dropsBySubscriber` are reachable
  ONLY through the raw handle.** This is the explicit deferral called
  out in the M20 commit's "wrapper's `PutStats` interface in session.ts
  NOT updated" line.

Ergonomic gap for M22: promote raw's new fields into
`Session.putStats()` (or a `Session.putStatsDetailed()` sibling if
consumer code expects the current shape).

### B.3 — M20-wrapper storage backends

Both shipped standalone in commit `9c86189`.

#### SqliteReplayStorage

- Shipped `sqlite-storage-example.mjs`: **OK backend=node scenarios=3**
  (round-trip + `maxSamples` cap, reopen persistence, TTL eviction).
  Uses Node 22.5+ built-in `node:sqlite`.

- Custom 1000-sample stress (scratchpad `m20-sqlite-1000.mjs`):

  ```
  saved N=1000 in 101ms (9901/s); size=1000 latest=1000
  loadSince(0) → 1000 entries in 2ms; firstSeq=1 lastSeq=1000
  loadSince(500) → 500 entries (expect 500)
  sqlite-1000 OK
  ```

  Round-trip integrity clean; per-sample average ~100 μs on
  `:file:` DB with default WAL / durability settings.

Note: peer-optional `better-sqlite3` was NOT installed — the built-in
was preferred. `SqliteReplayStorage` correctly resolved the backend
without any consumer configuration.

#### IndexedDBReplayStorage

- Shipped `indexeddb-storage-example.mjs`: **OK scenarios=3** via
  fake-indexeddb (basic round-trip, `maxSamples` cap, TTL eviction).
  Console output:

  ```
  indexedDB present; using fake-indexeddb shim
  ...
  indexeddb-storage-example OK: scenarios=3
  ```

- Real-browser variant (`indexeddb-example.html`) not executed — it
  needs a page-serve loop. The shim path is a byte-identical exercise
  of `IndexedDBReplayStorage`'s own code so the browser story is
  strongly implied. A headless-Chrome roundtrip would be a nice M22
  add.

#### Not shipped in main (matches M20 commit's deferred list)

- `PerKeyInMemoryReplayStorage`: no export from
  `crates/zenoh-wasm-npm-package/dist/index.js`. Confirmed:

  ```
  $ node -e "import('.../dist/index.js').then(m => console.log(Object.keys(m).filter(k => /replay|storage/i.test(k))))"
  exports: [ 'BoundedReplayQueryable', 'InMemoryReplayStorage' ]
  ```

  `examples/replay-storage-variants-example.mjs` therefore throws
  `SyntaxError: … does not provide an export named 'PerKeyInMemoryReplayStorage'`
  on `node run`.

- `InMemoryReplayStorage.ttlMs`: not on the current
  `InMemoryReplayStorageOptions`. Confirmed via grep — `ttlMs` appears
  only in `replay-storage-sqlite.ts` (where it did land).

- `putWithAckBackoff.totalTimeoutMs`, `onConcurrencyCollision`,
  `Subscription.currentBackoffMs`: not on `session.ts` /
  `subscription.ts`. `scripts/m20-wrapper-polish-e2e.sh` preflight
  hard-fails when its expected examples (`put-with-ack-total-timeout-example.mjs`,
  `observability-hooks-example.mjs`) are missing — those examples are
  not on-disk. This is exactly the M20 commit's "DEFERRED" list.

- `Session.putStats()` exposure of `dropsByReason` / `dropsBySubscriber`:
  see B.2.

## Group C: regressions and surprises

### C.1 — `scripts/m19-webrtc-mesh-e2e.sh` hangs on session.open

**Category: M20 partial-ship regression** (introduced by commit
`33a5a47`).

Symptom: with `MESH_SIZE=3` (default), the orchestrator times out
after 240 s (with `M19_TIMEOUT_MS=300000`, after 300 s). Per-peer log:
some pairs reach `session opened + subscribed demo/m19/**`, others
stall after the `session.open config: {…}` line. Which pairs succeed
varies run-to-run — non-deterministic. First run:

```
[p1] pair[p3]: session opened + subscribed
[p2] pair[p1]: session.open config: … (never "session opened")
[p2] pair[p3]: session.open config: … (never "session opened")
[p3] pair[p1]: session opened + subscribed
```

Second run of the same script produced different survivors, but the
same overall failure mode: some pairs stall permanently. Third-peer
never observes `M19_RESULT` and the orchestrator fires the overall
timeout.

Root cause (from inspection, not fixed): commit `33a5a47` added Item
10 "graceful peer-left" to driver.js. When the signalling server sees
a WS close on any peer (which happens transiently during the WebRTC
Init/Open FSM as pairs settle), it broadcasts `peer-left` to all
other peers in the mesh. The M20 driver.js `peer-left` handler now
IMMEDIATELY tears down the pair (`pair.close()` → PC close + DC
close), and calls back to `runMeshSession` to close the associated
Zenoh session. If this fires during Init/Open the session.open never
completes because its underlying DC is gone.

Signalling-server changes are all env-gated (JWT / TLS / Redis all
opt-out by default) and demonstrably don't affect m8 / m16b (both
still pass). driver.js Item 10 is the only structural change that
touches the startup path.

Filed for M22. Suggested fix directions:

- Only fire the peer-left cleanup when the pair is already in
  `open` state; ignore `peer-left` for pairs still in Init/Open.
- Debounce or grace-period the signalling-server's peer-left
  broadcast so transient WS drops during ICE gathering do not
  spuriously trigger cleanup.
- Both.

### C.2 — commit-message claims that don't match the tree

Not regressions, but factual discrepancies to record so M22 can plan
from truth:

- **`33a5a47`** claim: "Modified driver.js + signalling-server.mjs
  — refactored to use single-session-multi-link (M19's N-1 pairwise
  approach supplanted)". Reality: driver.js still uses N-1
  pair-sessions; the +81-line delta is Item 10 peer-left handling.
  Patch 0028 upstream capability is present but the demo doesn't
  consume it.
- **`33a5a47`** claim: "topology.mjs — new utility module with
  Chord-like O(log N) peer selection algorithm". Reality: module
  exists (203 lines) but not imported anywhere; commit's DEFERRED
  section acknowledges this ("not wired into driver.js").
- **`33a5a47`** and **`9c86189`** claim wrapper `PutStats` extension
  and `PerKeyInMemoryReplayStorage` + ttlMs shipped in preceding M20
  agents. Reality: neither made it into main (both commits' DEFERRED
  sections correctly list these). Recording so nobody trusts the
  aspirational parts of the commit prose.

### C.3 — resetPutStats semantics not spelled out in WIT

Filed as small M22 item: WIT `session.wit`'s `reset-put-stats`
doc-comment does not specify which fields are covered. Empirically,
reset clears `dropped`, `dropsByReason.*`, `dropsBySubscriber` but
leaves `totalPuts` alone. Either behaviour is defensible but the
contract needs to be written down.

## Coordination with parallel M21 agents

**M21-wrapper-polish** was flagged by the task-brief as
potentially-parallel. That agent modifies source (session.ts,
subscription.ts, async-mutex.ts, replay-queryable.ts). If it lands
during / after this verification, the following baselines should be
re-run to confirm the changes stay green:

- `scripts/m11-cross-session-e2e.sh` — session.ts changes touch the
  raw-session wire path; re-verify 20/25 threshold.
- `scripts/m17bc-e2e.sh` — subscription iteration changes touch
  batch drain; re-verify ≥200 samples.
- `scripts/m18-wrapper-polish-e2e.sh` (M18_HIGH_MIN_RATE=5) — all four
  phases.
- `scripts/m19-wrapper-polish-e2e.sh` — all four phases.
- `scripts/m20-wrapper-polish-e2e.sh` — once M21-wrapper-polish adds
  the missing examples (put-with-ack-total-timeout,
  observability-hooks) preflight would pass. Then all five phases
  should run.

**M21-docs** writes docs only; no source-touching hazard.

**M21-verify** (this task) neither commits nor pushes; safe to run
concurrently with either.

## M22 punch list (surfaced by verification)

Ordered from cheapest / clearest to structurally larger:

1. **Fix `m19-webrtc-mesh-e2e.sh` regression.** Guard the driver.js
   Item 10 peer-left handler so it does not tear down pairs during
   Init/Open. Preserve M20's intent (graceful teardown after real
   drops) while not spuriously firing during startup. Ship a
   regression test that starts + stops peers under load.

2. **Expose M20 upstream counters in wrapper `Session.putStats()`.**
   Either extend the `PutStats` interface with `dropsByReason?:
   PutDropsByReason` + `dropsBySubscriber?: PutDropsBySubscriberEntry[]`
   (defaulted to `undefined` for backward compat) or add a
   `Session.putStatsDetailed()` sibling. Preferred: extend the primary
   interface — the raw shape already lives behind `raw.ts` so
   consumers currently poking that path are advanced.

3. **Clarify `reset-put-stats` semantics.** Write the covered-fields
   list into the WIT doc-comment. Cover both the current behaviour
   (drops only) or promote to "everything except totalPuts" — either
   is fine, just be explicit.

4. **Land the deferred M20-wrapper items 3-6.** PerKeyInMemoryReplayStorage,
   InMemoryReplayStorage `ttlMs`, putWithAckBackoff `totalTimeoutMs`,
   `onConcurrencyCollision` hook, `Subscription.currentBackoffMs`
   accessor. All were shipped in the M20-wrapper agent's original
   branch but got parked by the merge-conflict blocker. The two
   examples the M20 e2e script expects
   (`put-with-ack-total-timeout-example.mjs`,
   `observability-hooks-example.mjs`) also need to land — once they
   do, `scripts/m20-wrapper-polish-e2e.sh` should run cleanly all
   five phases.

5. **Refactor mesh demo to consume patch 0028.** Replace N-1 pair
   sessions with one Session per peer and N-1 `connect.endpoints` +
   own answerers in `listen.endpoints`. Verify at N=3, N=5, N=8. This
   drops per-peer memory from O(N) to O(1) wasm instances.

6. **Wire the Chord topology utility.** Once (5) lands with N=5+
   working, replace the full-mesh peer selection with the
   `topology.mjs` fingertip algorithm. Test N=8 and N=10 to see
   whether Zenoh's routing-table multi-hop delivery keeps latency
   competitive with full mesh.

7. **Real-browser IndexedDBReplayStorage smoke.** Add a headless-Chrome
   invocation of `examples/indexeddb-example.html` to
   `scripts/m20-wrapper-polish-e2e.sh` phase E (alongside the
   fake-indexeddb path) so browser-native IDB gets exercise on every
   run.

8. **Cross-machine WebRTC smoke.** M19-webrtc-scale's landing doc
   §Cross-machine caveats calls for a two-runner CI job with STUN +
   TURN. Would definitively validate the ICE_SERVERS_JSON plumbing
   under real NAT.

## Retro (~500 words)

### (1) baseline health

Six of seven Group A tests pass unchanged. The three wrapper-polish
scripts (m18, m19) both close their happy-path envelopes with no
flakes across single runs; m17bc lands at 203 samples where the M19
regression log recorded 205 — within noise, above the ≥200 threshold.
m11 and m16b are byte-boring: same numbers as their landing docs. m8
webrtc's cleanup path (which the M17-a commit fixed by rebuilding
wasm on every run) held. Verification did NOT re-run auxiliary
regression scripts (m10i, m8-cleanup, m9-close-ack); those are
covered implicitly by m11 / m17bc / m18 which exercise the same
plumbing.

### (2) M20 partial ships

The two upstream patches (0028, 0029) are code-honest: they apply
clean, upstream compiles with them, and 0029's counters actually
surface through the raw layer with correct semantics under a real
router. Patch 0028 is code-honest at the Zenoh layer but has no
consumer in this tree — the mesh demo it was supposed to unlock is
still on the M19 fan-out design. The M20 commit's claim that
driver.js was "refactored to single-session-multi-link" is
demonstrably not so; the diff shows only Item 10 peer-left handling.
Documenting this is the whole point of a verify pass — the commit
prose is aspirational, the tree tells the truth.

### (3) storage backend smoke tests

Both backends round-trip cleanly. SqliteReplayStorage was the more
useful check because the interface promises persistence: the
scenario-2 reopen path successfully sees `latestSeq=7` after close,
and the 1000-sample stress ran at ~9 900 saves/s on macOS with
default durability. IndexedDBReplayStorage got exercised via
fake-indexeddb; the code path is the same one a browser would run
so the shim result carries most of the weight for "does this work".
A headless-Chrome variant would close the last gap.

### (4) regressions and surprises

The m19-webrtc-mesh regression is the biggest ask on M22's plate.
The Item 10 peer-left handler is doing exactly what its docstring
says, but the signalling server fires peer-left too eagerly during
startup ICE churn. A better invariant ("only tear down a pair that
has ever opened") would probably fix it. Surprise #2: the M20 e2e
script's preflight hard-fails on missing examples that were never
merged — the preflight was written against the M20 agent's original
scope, not the shipped subset. Small doc-quality bug: preflight
should be soft-loaded per phase toggle so operators can run just
the sqlite and indexeddb phases without editing the script. Surprise
#3: `resetPutStats` leaves `totalPuts` in place; whether that's
right or wrong, the WIT contract should say.

### (5) M22 punch list

Enumerated in the previous section. Ranked by consumer value, the
top three are (a) fix the mesh regression, (b) surface the M20
counters in the ergonomic API, (c) land the deferred M20-wrapper
items. Together those close the gap between the M20 commit prose
and what the tree actually delivers. Items (5)-(6) — mesh refactor +
Chord — are the substantive product step that the M20 upstream
patches were laid down for; they should be done together and
verified at N ∈ {3, 5, 8}.
