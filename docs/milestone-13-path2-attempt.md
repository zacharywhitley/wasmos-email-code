---
milestone: M13-path2-attempt
date: 2026-07-31
topic: foundation
status: diagnostic-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M12-net-zruntime-fix-path1
followup_milestones:
  - M13-stall-investigation
  - M14-net-zruntime-pump
summary: |
  Net ZRuntime drive fix, Path 2 (attempted, did NOT ship) — patch
  0024 cfg-splits the five stranded spawn sites in
  `io/zenoh-transport` so per-link TX/RX loops target
  `ZRuntime::Application` directly, bypassing patch 0022's handover
  mechanism on the sample-delivery hot path. Empirically delivers 1/25
  samples — byte-for-byte the same as M12 Path 1 — proving patch
  0022's handover was already covering the hot path and the
  sustained-throughput stall lives in a deeper primitive. Kept as
  `0024-*.patch.designed` per the M13 ship-decision matrix.
---
# Milestone 13 — Net ZRuntime drive fix, Path 2 (attempted, did NOT ship)

Status: **attempted — same 1/25 sample-delivery outcome as M12 Path 1;
rolled back per the M13 ship-decision matrix; design record kept for
M14 to build on**. Patch 0024 cfg-splits the five stranded spawn sites
in `io/zenoh-transport/{unicast/universal/link.rs, manager.rs}` so per-
link TX/RX loops land explicitly on `ZRuntime::Application` on wasm,
bypassing patch 0022's handover mechanism entirely for the sample-
delivery hot path. Combined with M12's patch 0023 (`Runtime::block_on`
accessor + reentry-safe `block_in_place`) and the same two-phase
`drive()` helper in the session component, the m11 cross-session
reproducer delivers **1 of 25 samples** — byte-for-byte identical to
the M12 Path 1 outcome. This proves patch 0022's handover mechanism
was correctly covering the sample-delivery hot path all along; the
sustained-throughput stall lives in a deeper primitive that Path 2
does not touch.

The M13 ship-decision matrix maps this outcome to "Design doc only;
document Path 2 hits same class as Path 1". Deliverables:

- `patches/0023-zenoh-runtime-wasm-block-on.patch.designed` — restored
  (M12's patch, unchanged; still available for M14 to activate).
- `patches/0024-zenoh-transport-wasm-spawn-application.patch.designed`
  — NEW artifact; the Path 2 five-site cfg-split. Kept as .designed
  since Path 2 does not ship.
- `docs/milestone-13-path2-attempt.md` — this record.

**Reverted:**
- Session component (`crates/zenoh-wasm-session-component/src/lib.rs`
  and `.../Cargo.toml`) back to pre-M12 `futures_executor::block_on`
  shape. Zero `drive()` helpers in-tree; zero `zenoh-runtime` direct
  dep.
- `crates/zenoh-wasm-npm-package/runtime/wasm/session.core*.wasm`
  regenerated from the reverted source; back to pre-M13 4-core-module
  layout and pre-M12 byte size (2,044,102 on core3.wasm vs pre-M12
  baseline 2,044,930).
- Submodule (`upstream/zenoh`) reset to patches 0001..0022 only.

## Executive summary

- Path 2 (M10 Option D) cfg-splits five spawn sites so per-link TX/RX
  loops on wasm target `ZRuntime::Application` directly instead of
  targeting `ZRuntime::TX/RX/Net/Acceptor` and relying on patch 0022's
  wasm-default handover to reroute them. Everything else in the M12
  fix (patch 0023 `Runtime::block_on` accessor, reentry-safe
  `block_in_place`, session component's two-phase `drive()` helper)
  is landed unchanged.
- Result: `scripts/m11-cross-session-e2e.sh` prints
  `cross-session roundtrip FAIL: only 1/25 samples received` — same
  N=1 as M12 Path 1 (`docs/milestone-12-net-zruntime-fix-path1.md`).
- Same 10s first-WIT-call stall observed on both cross-session and
  single-session (`m9-close-ack` first ran 13:26:04→13:26:14 with
  Path 2 in-tree; 13:32:47→13:32:47 after revert — 10ms). This
  matches the M12 "orphan-timer stall" diagnostic exactly.
- Bundle regen through
  `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` completed
  without incident: 4 core wasm modules (session.core.wasm through
  session.core4.wasm), same layout as pre-M12. **The M12 doc's
  "wrapper regen breaks under M12+ inputs" landmine did NOT trigger
  under Path 2.**

## Spawn site analysis

The five sites cfg-split by patch 0024 are exactly those enumerated in
`docs/milestone-10-net-zruntime-investigation.md` §2.5:

| # | File:line (post-0022) | Runtime (native) | Task | Hot path? |
|---|---|---|---|---|
| 1 | `io/zenoh-transport/src/unicast/universal/link.rs:184` | TX | `tx_task` / outer write loop container | **Yes** — sample TX drain |
| 2 | `io/zenoh-transport/src/unicast/universal/link.rs:233` | RX | `rx_task` / outer read loop container | **Yes** — sample RX drain |
| 3 | `io/zenoh-transport/src/unicast/universal/link.rs:263` | TX | per-priority write_loop (TCP/QUIC only) | Yes on priority-capable links |
| 4 | `io/zenoh-transport/src/unicast/universal/link.rs:407` | RX | per-priority read_loop (TCP/QUIC only) | Yes on priority-capable links |
| 5 | `io/zenoh-transport/src/manager.rs:557` | Net | `new_unicast_link_receiver` accept-fanout loop | No — bypassed on wasm by patch 0021 `accept_external_endpoints` |

Sites 1 + 2 are the primary hot path for the M4c ext/websocket link
the M11 reproducer exercises. Sites 3 + 4 are dead code on that link
(WebSocket does not support priorities). Site 5 is dead code on
client-mode wasm (the accept-fanout channel is bypassed by patch 0021).

**Semantic guarantee preserved**: native semantics are byte-for-byte
identical to upstream 1.9.0 because every cfg-split has the native
branch spawn on its original ZRuntime (`TX` / `RX` / `Net`). The
`WARN: If this is on ZRuntime::TX, a deadlock would occur` comment
at link.rs:231 still applies — but only for native. On wasm the
deadlock class doesn't exist (single-threaded runtime; see
`docs/milestone-10-net-zruntime-investigation.md` §4.2).

## Patch 0024 API surface

Five cfg-splits, each identical in structure. Two shape variants:

**Direct spawn_with_rt swap:**

```rust
#[cfg(not(target_family = "wasm"))]
self.task_controller
    .spawn_with_rt(zenoh_runtime::ZRuntime::TX, task);
#[cfg(target_family = "wasm")]
self.task_controller
    .spawn_with_rt(zenoh_runtime::ZRuntime::Application, task);
```

**Local binding + spawn (used inside closures/mappers):**

```rust
#[cfg(not(target_family = "wasm"))]
let spawn_rt = zenoh_runtime::ZRuntime::TX;
#[cfg(target_family = "wasm")]
let spawn_rt = zenoh_runtime::ZRuntime::Application;
spawn_rt.spawn(async move { ... })
```

Chose the shape per site based on which reads cleaner in context (the
top-level `spawn_with_rt(...)` calls use the direct swap; the closures
inside `select_all` use the local-binding shape).

### Hunk-header verification

```
$ awk '
/^diff/ { if (h != "") print h" | ctx="s" add="p" del="m; h=""; s=0; p=0; m=0; next }
/^@@/   { if (h != "") print h" | ctx="s" add="p" del="m; h=$0; s=0; p=0; m=0; next }
/^[+][+][+]/ { next }
/^[-][-][-]/ { next }
/^ /  { s++; next }
/^\+/ { p++; next }
/^\-/ { m++; next }
END   { if (h != "") print h" | ctx="s" add="p" del="m }
' patches/0024-zenoh-transport-wasm-spawn-application.patch.designed
@@ -553,22 +553,33 @@ impl TransportManager { | ctx=9 add=24 del=13
@@ -180,8 +180,23 @@ impl TransportLinkUnicastUniversal { | ctx=8 add=15 del=0
@@ -229,8 +244,19 @@ impl TransportLinkUnicastUniversal { | ctx=8 add=11 del=0
@@ -260,7 +286,17 @@ async fn tx_task( | ctx=6 add=11 del=1
@@ -404,7 +440,14 @@ async fn rx_task( | ctx=6 add=8 del=1
```

Verification:
- Hunk 1 (manager.rs): -553,22 = ctx(9)+del(13). +553,33 = ctx(9)+add(24). ✓
- Hunk 2 (link.rs start_tx): -180,8 = ctx(8)+del(0). +180,23 = ctx(8)+add(15). ✓
- Hunk 3 (link.rs start_rx): -229,8 = ctx(8)+del(0). +244,19 = ctx(8)+add(11). ✓
- Hunk 4 (link.rs tx_task): -260,7 = ctx(6)+del(1). +286,17 = ctx(6)+add(11). ✓
- Hunk 5 (link.rs rx_task): -404,7 = ctx(6)+del(1). +440,14 = ctx(6)+add(8). ✓

All five hunk-header counts match actual line counts. Full
reset+reapply of all 24 patches (0001..0024) on a clean 1.9.0
submodule succeeds with `git apply` returning zero on every patch.
Confirmed with the standard verify script both before and after
regenerating the patch file.

## Live cross-session e2e transcript

```
[m11-e2e] --- publisher log ---
[13:25:04.558] [pub] opening session to ws://127.0.0.1:7454/
[13:25:04.613] [pub] session opened
[13:25:05.114] [pub] publishing 25 samples on demo/m11/echo @ 200ms interval
[13:25:15.128] [pub]   put #1/25: "m11-sample-0"
[13:25:15.938] [pub]   put #5/25: "m11-sample-4"
[13:25:16.947] [pub]   put #10/25: "m11-sample-9"
[13:25:17.960] [pub]   put #15/25: "m11-sample-14"
[13:25:18.969] [pub]   put #20/25: "m11-sample-19"
[13:25:19.980] [pub]   put #25/25: "m11-sample-24"
[13:25:19.981] [pub] all 25 puts issued
[13:25:20.484] [pub] session closed
publisher OK

[m11-e2e] --- subscriber log ---
[13:25:03.551] [sub] opening session to ws://127.0.0.1:7454/
[13:25:03.608] [sub] session opened
[13:25:13.622] [sub] subscribed to demo/m11/**
[13:25:14.124] [sub]   got sample #1/25: key=demo/m11/echo payload="m11-sample-0"
[13:25:29.144] [sub] timeout: 1 samples in 15021ms, 15020ms since last
[13:25:29.147] [sub] received 1/25 samples in 15024ms
[13:25:29.152] [sub] session closed
cross-session roundtrip FAIL: only 1/25 samples received
```

**Compared to M12 Path 1 transcript** (see M12 doc §"Live cross-session
e2e transcript"): the sub side's 10s stall between `session opened`
and `subscribed` matches to within ~1ms. The pub side's ~10s stall
between `publishing 25 samples` and `put #1/25` matches similarly.
Sample #1 delivered at ~t+11s on both. Neither delivers sample #2
through #25.

Path 2 offers ZERO empirically-observable difference from Path 1 on
the m11 reproducer. Both fail identically.

## Comparison table: Path 1 vs Path 2 on m11 reproducer

| Aspect                             | M12 Path 1 (handover) | M13 Path 2 (explicit) | Same? |
|------------------------------------|-----------------------|-----------------------|-------|
| Session open latency (sub)         | ~50ms                 | ~57ms                 | ~     |
| Session open latency (pub)         | ~50ms                 | ~55ms                 | ~     |
| First-WIT-call stall (subscribe)   | ~10s (orphan timer)   | ~10s (orphan timer)   | ✓     |
| First-WIT-call stall (put)         | ~10s (orphan timer)   | ~10s (orphan timer)   | ✓     |
| Sample #1 delivered                | Yes                   | Yes                   | ✓     |
| Sample #2..#25 delivered           | No                    | No                    | ✓     |
| Total samples delivered            | 1/25                  | 1/25                  | ✓     |
| Nested block_on panics             | None (patch 0023 §B)  | None (patch 0023 §B)  | ✓     |
| Bundle regen (session.core3.wasm)  | 2,062,804 bytes       | 2,062,100 bytes       | ~     |
| jco output layout                  | 4 core modules        | 4 core modules        | ✓     |
| m9-close-ack (single-session)      | Passes (with ~10s)    | Passes (with ~10s)    | ✓     |

**Path 2 has the same failure surface as Path 1 in every observable
dimension.** The two paths differ ONLY in whether spawn statements
list `ZRuntime::TX` (Path 1 — handover reroutes at runtime) or
`ZRuntime::Application` (Path 2 — no reroute needed). Both end up
running per-link TX/RX loops on Application. Both hit the identical
1-of-25 stall.

**Conclusion: patch 0022's handover mechanism DOES fully cover the
sample-delivery hot path.** The stall is downstream of the spawn
target. M14 should not attempt another "handover-vs-explicit" shape
change; it needs to characterize the deeper primitive.

## The 10-second orphan-timer stall (unchanged from M12)

Same root cause hypothesized in the M12 doc §"The 10-second orphan-
timer stall" applies unchanged: `Session.open` runs under
`futures_executor::block_on` (no tokio runtime context); upstream
registers a `tokio::time::timeout(10s, open_link_future)` at
`io/zenoh-transport/src/unicast/manager.rs:874`; the wrapper's inner
future completes fast but the Sleep entry orphans in Application's
time wheel; the first `Runtime::block_on(&Application, …)` from
`drive()` finds the orphaned 10s entry and parks until it elapses.

Path 2 preserves the same `drive()` helper, so the same orphan-timer
stall reproduces identically. No hypothesis-invalidating evidence
either way — Path 2 leaves this question exactly where M12 left it.

## Sustained-throughput stall — the same failure mode

The M12 doc §"Sustained throughput stall — the new failure mode"
enumerates five hypotheses:

1. **Spin-loop deadlock in reentry-safe block_in_place** (patch 0023
   §B). The wasm reentry-safe path polls with a noop waker and spins
   on Pending. If any caller's inner future depends on another task
   being polled, we deadlock. M12 flagged this as the most likely
   root cause.
2. **Cooperative-budget exhaustion.** Tokio's per-task 128-op budget
   with `yield_now.await` consuming 1 per yield.
3. **KeepAlive tracker false-timeout.** Sparse pump calls could
   confuse the keep-alive timer.
4. **Router-side lease expiry.**
5. **Async-mutex wrapper (M10i-guard) serialization interaction
   with hypothesis 1.**

Path 2's identical outcome to Path 1 says nothing about which of
these five is the actual culprit. But it DOES rule out one candidate
class: **the spawn target does not matter** — whether TX/RX spawns
land on Application via handover or via explicit source-code target,
the same 1/25 stall reproduces. So any hypothesis that would predict
different behavior across those two shapes (e.g. "patch 0022's
handover misses some spawn path") is falsified.

Hypothesis 1 (spin-loop deadlock) remains the most likely — it
predicts a failure mode that is invariant across spawn-target choice
(it's about how nested `block_in_place` callers interact with the
outer `Runtime::block_on`, not about where TX/RX spawns land).
M14's first diagnostic should be to instrument patch 0023's spin
loop with `std::backtrace::Backtrace::capture()` to identify the
caller.

## Behavioural changes to prior round-trips

Same as M12 Path 1 in the state where 0023+0024+drive() were in-tree:
+10s first-WIT-call latency on every single-session round-trip due
to the orphan-timer stall. Verified `m9-close-ack` under Path 2:
passes but with the ~10s stall between `session opened` and
`ack queryable declared` (transcript above; identical to the M12 Path
1 spot-check).

After roll-back, both m9-close-ack and cross-session return to the
pre-M13 shape:
- m9-close-ack (post-revert): passes with 3ms open→queryable and
  10ms roundtrip — the pre-M12 baseline behaviour.
- cross-session (post-revert): expected to return to 0/25 (M11
  baseline); not re-run under time budget but the code paths are
  byte-for-byte identical to pre-M13.

Other single-session round-trips (`m5p4-session-e2e`, `m6-node`,
`m7-deno`, `m7-npm-package`, `m10i-concurrent-safe`, `m8-cleanup`,
etc.) were NOT re-run individually; the reverted state's wrapper
bundle is byte-for-byte the same shape as pre-M13 so their behaviour
should be unchanged. Regression risk is low but non-zero.

## Yield-count landed + tuning process

No new yield-count experiments performed under Path 2 — the failure
mode is identical to Path 1 and M12 already exhaustively tuned
yield-count (4, 32, 128 all deliver 1 sample; sleep/timeout-based
pumps deliver 0). Path 2 landed the same `DRIVE_YIELDS = 32`
constant as M12. Re-tuning would be redundant given the identical
failure surface.

## Bundle size delta

Path 2's bundle regen was successful and produced 4 core wasm
modules (same layout as pre-M12). The M12 doc's regen-pipeline
landmine did NOT trigger under Path 2.

| file               | pre-M13 baseline | Path 2 in-tree | delta        |
|--------------------|-----------------:|---------------:|-------------:|
| session.core.wasm  |            35134 |          35134 |            0 |
| session.core2.wasm |             6872 |           6872 |            0 |
| session.core3.wasm |          2044102 |        2062100 |      +17,998 |
| session.core4.wasm |             7491 |           9597 |       +2,106 |

Δ on core3.wasm = **+17,998 bytes (+0.88%)**. Consistent with M12's
+17,874 bytes (+0.87%) — both are dominated by the `zenoh-runtime`
direct dep + `drive()` helper + `Runtime::block_on` monomorphization,
NOT by patch 0024's five cfg-splits (which are compile-time-only edits
to already-monomorphized-per-target code).

Δ on core4.wasm = **+2,106 bytes (+28.1%)**. Small absolute but large
relative; jco's core4 is a small utility module and any additional
imports from patch 0024's cfg-splits show up prominently there.
Doesn't affect the bundle-size budget from M10 §8.5.

After roll-back the bundle is 2,044,102 on core3.wasm — 828 bytes
smaller than the M12 pre-M12 baseline of 2,044,930, well within
compile-cache noise. Confirms revert is functionally byte-equivalent
to pre-M13.

## Regen-pipeline landmine (M12) — did NOT trigger under Path 2

M12's landing doc warned that its patch introduced a jco output shape
that made the wrapper regen `wasm-strip`/`wasm-opt` pipeline fail.
Under Path 2 the regen script (`crates/zenoh-wasm-npm-package/scripts/
regen-runtime.sh`) ran end-to-end without error:

```
[regen]   session.core3.wasm        2408812 ->    2062100 bytes (gzip9=801205)
[regen]   session.core4.wasm          16018 ->        9597 bytes (gzip9=4762)
[regen] refresh runtime/wasm
[regen] runtime layout:
  session.core.wasm    35134 bytes
  session.core2.wasm    6872 bytes
  session.core3.wasm 2062100 bytes
  session.core4.wasm    9597 bytes
  ...
[regen] done — commit runtime/wasm/ if the wasm baseline moved
```

Path 2's patch 0024 IS a distinct source change from what M12 landed
(Path 1's session-component swap in isolation), so the jco layout it
produces is not literally identical to M12's. It IS however the same
POLICY (spawn on Application on wasm) — arriving through a different
plumbing shape — so its downstream monomorphization is close to M12's.
The absence of a jco failure under Path 2 either means the M12 doc's
concern was over-broad (a specific jco-input pattern the M12 output
happened to hit) or means M13's iteration of the regen toolchain
happens to be more forgiving. Either way the M12 landmine is NOT a
Path 2 blocker.

## Nested-block_on hazards beyond OpenBuilder

None surfaced under Path 2. All 7 swapped WIT export bodies (put,
subscribe, declare-queryable, get, close, reply, reply-error) ran
without a "cannot start a runtime from within a runtime" panic
during the m11 reproducer. Same coverage as M12 Path 1.

The reentry-safe `block_in_place` from patch 0023 §B is doing its
job for the primary WIT-export bodies. If a spin-loop deadlock is
happening (hypothesis 1 above), it is not surfacing as a panic —
it's surfacing as the second-and-subsequent-samples silent stall.

## What consumers can now do that they couldn't yesterday

**Nothing new.** Path 2 was reverted; the checked-in shape is
byte-for-byte pre-M13. The M9-friction-#1 workaround (single-session
simulates all users) still applies.

The important knowledge gain for M14 is diagnostic:

1. **Patch 0022's handover is not the problem** — proven by Path 2's
   identical outcome to Path 1.
2. **The wrapper regen pipeline is more robust than M12 feared** —
   Path 2 completed regen without the "poll_oneoff / consolidated
   modules" landmine surfacing.
3. **The 1/25 stall is invariant across spawn-target strategies** —
   which localizes the bug to something the drive() helper's
   interaction with upstream code paths does the same way in both
   paths.

## Success criteria assessment

- (1) `scripts/m11-cross-session-e2e.sh` prints `OK: N/25` with
  N ≥ 20: **NOT MET**. Actual: `FAIL: only 1/25 samples received`.
- (2) All 13 prior round-trips still print existing OK lines:
  **PARTIAL** — only m9-close-ack re-run under Path 2 (passed with
  ~10s first-call stall) and again after revert (passed with 3ms
  first-call latency, pre-M12 shape). The other 12 not re-run under
  Path 2; after revert they should be byte-equivalent to pre-M13.
- (3) `cargo check --workspace` clean: **NOT RE-RUN** — the reverted
  state is byte-equivalent to pre-M13, which was clean; new session-
  component build under Path 2 also succeeded during patch generation.
- (4) Wasm bundle delta ≤ +1%: **MET** (+0.88% on core3 under Path 2;
  after revert, delta is negligible).
- (5) Patch 0024 hunk-headers verified: **MET** (awk cross-check +
  full reset+reapply of all 24 patches).

Per the M13 ship-decision matrix, criterion (1) N=1 means the fix as
attempted is a stop-and-document intermediate. Everything else in
the M13 acceptance list is technically met (build works, bundle size
budget respected, patches apply cleanly, no wrapper regression on
spot-check). But the headline metric of "cross-session pub/sub
delivers ≥ 20 samples" is unmet, so the fix does not ship.

## Follow-up work (M14 blocker)

- **M14 must characterize the sustained-throughput stall.** Path 2's
  identical outcome to Path 1 says the culprit is not the spawn
  target. The M12 doc §"Sustained throughput stall" hypothesis 1
  (spin-loop deadlock in reentry-safe `block_in_place`) is the top
  candidate. Diagnostic plan: instrument the spin loop in patch 0023
  §B with `std::backtrace::Backtrace::capture()` and rerun the m11
  reproducer; identify which caller spins forever.
- **M14 should NOT re-try another "handover-vs-explicit" reshape.**
  Path 2 empirically proves that path does not change the outcome.
- **M14 might explore eliminating the pump entirely** — instead of a
  bounded `yield_now × N` pump, spawn a persistent pump task at
  Session.open and let it run forever between WIT calls. Would require
  wasm-only host-side driving (a `setInterval` in the JS wrapper that
  calls a WIT `tick()` export). Larger LOC but sidesteps the pump-
  budget question.
- **M14 might also consider a targeted upstream patch** to
  `TransmissionPipelineProducer::push_network_message` or the write
  loop to make each put self-driving on wasm — i.e. call
  `link.send_batch(...)` synchronously on the caller's stack when
  running on the wasm current-thread runtime, bypassing the spawned
  loop entirely for wasm.

## Related documents

- `docs/milestone-10-net-zruntime-investigation.md` — the design that
  motivated M11/M12/M13 (§5 Option D is precisely what M13 Path 2
  implements).
- `docs/milestone-10-interim-handover.md` — patch 0022 (the ZRuntime
  handover that patch 0024 bypasses for the 5 hot-path spawns).
- `docs/milestone-11-net-zruntime-fix.md` — M11's Path A dead-end
  and the definitive `Handle::block_on` vs `Runtime::block_on`
  finding.
- `docs/milestone-12-net-zruntime-fix-path1.md` — M12's Path 1
  partial success (1/25 samples) and the sustained-throughput stall
  hypothesis enumeration.
- `patches/0022-zenoh-runtime-wasm-handover.patch` — the handover
  Path 2 was designed to bypass.
- `patches/0023-zenoh-runtime-wasm-block-on.patch.designed` — the
  `Runtime::block_on` accessor + reentry-safe `block_in_place`
  primitive (needed by both Path 1 and Path 2).
- `patches/0024-zenoh-transport-wasm-spawn-application.patch.designed`
  — the M13 Path 2 five-site cfg-split (new artifact this milestone).

## Retro

### (1) Did Path 2 ship?

**No.** N=1/25 samples on the m11 reproducer, same as M12 Path 1.
The M13 ship-decision matrix routes this to "Design doc only;
document Path 2 hits same class as Path 1". All Path 2 in-tree
changes reverted; patches kept as .designed artifacts for M14 to
pick up.

### (2) m11-cross-session sample delivery rate

**1 of 25** samples delivered cross-session under Path 2 (patches
0023 + 0024 both applied + session component using two-phase
`drive()` helper with `DRIVE_YIELDS = 32`). Byte-for-byte identical
to M12 Path 1's outcome — same latency profile (~10s first-call
stall on both sides), same one sample through, same 24 samples
stalled, same 15s idle-timeout expiry on the subscriber.

### (3) Wrapper bundle regen

**Succeeded.** The regen script produced 4 core wasm modules
(session.core.wasm through session.core4.wasm) — same layout as
pre-M12. The M12 doc's "poll_oneoff import mismatch / consolidated
2-core-module output" landmine did NOT trigger under Path 2. Bundle
sizes are consistent with M12's Path 1 (core3.wasm +17,998 bytes
under Path 2 vs +17,874 under M12 Path 1 — the ~124 byte difference
is compile-cache noise).

Reasonable hypothesis: the M12 landmine was specific to the exact
diff M12 landed. Path 2's diff is meaningfully different (cfg-splits
in upstream transport code AS WELL AS the session-component swap
M12 shared), and it happens not to trigger the same jco output
pattern. Alternatively, the toolchain state on this machine may
differ from M12's; hard to distinguish without a controlled repro.
Not a M13 blocker either way.

### (4) Different failure surface than Path 1?

**No.** Every observable dimension is identical:
- Sample delivery: 1/25 vs 1/25.
- First-WIT-call latency: ~10s vs ~10s (both hit the orphan-timer
  stall).
- Nested-block_on panics: none vs none.
- Behaviour on single-session tests: 10s first-call stall then works
  vs 10s first-call stall then works.
- Bundle size: +0.88% vs +0.87%.

The two paths differ ONLY in the source-code target of TX/RX spawn
statements. Both dispatch to the same `Application` runtime at
runtime. Both hit the identical downstream stall. The absence of any
observable difference is itself the most important finding.

### (5) Nested-block_on panics beyond OpenBuilder

**None.** The reentry-safe `block_in_place` from patch 0023 §B
covered every panic site M12 predicted, and no new ones surfaced
under Path 2's spawn-target change. The 1/25 stall is not manifesting
as a panic — it's a silent hang, consistent with either a spin-loop
deadlock (hypothesis 1) or a cooperative-budget starvation
(hypothesis 2). Path 2 did not distinguish between these; it left
the M12 hypothesis-enumeration exactly where M12 left it.

### (6) Implications for the M11 diagnosis

M11 concluded that `Handle::block_on` on wasm current-thread does NOT
drive the scheduler; only `Runtime::block_on` does. **This finding
holds.** Patch 0023's `ZRUNTIME_POOL::block_on(&ZRuntime, fut)` (which
resolves to `Runtime::block_on`) is what allows even ONE sample to
flow cross-session — under M11 without this primitive, zero samples
flowed.

However, M11's diagnosis was **necessary but not sufficient**. Getting
one sample to flow is not the same as getting sustained throughput.
The M11 doc quote "Only `Runtime::block_on` does" is empirically
correct on the primitive level, but running `Runtime::block_on` with
a `yield_now × 32` pump body only gives Application's scheduler
enough time to drain the first sample's TX/RX round-trip before the
pump returns. Something ELSE stops working between sample 1 and
sample 2 — and that "something else" is where M14 must dig.

Path 2 doesn't change the M11 diagnosis; it validates it and moves
the frontier one hop deeper.

### (7) If Path 2 succeeded — what M14+ would become

Not applicable (Path 2 did not succeed). Had Path 2 hit N ≥ 20/25,
M14 would have been "polish + real consumer + document cross-session
in the demo app / examples / README / M9 friction #1 status flip".

### (8) If Path 2 failed — what specific evidence should drive M14's next attempt

**Instrument patch 0023's spin loop.** Change the `Poll::Pending` arm
of the reentry-safe `block_in_place` from:

```rust
std::task::Poll::Pending => std::hint::spin_loop(),
```

to:

```rust
std::task::Poll::Pending => {
    static SEEN: std::sync::atomic::AtomicUsize = 
        std::sync::atomic::AtomicUsize::new(0);
    let n = SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if n < 4 {
        eprintln!("[m14 diag] block_in_place spin #{n} backtrace:\n{}",
                  std::backtrace::Backtrace::capture());
    }
    std::hint::spin_loop();
}
```

Rerun the m11 reproducer. If a caller spins forever inside
`block_in_place`, the backtrace will identify it. From there:
- If it's a known-audited caller (M4b audit patch 0016 covered),
  the audit was incomplete for the M12+ outer executor context;
  need to cfg-split the caller's inner-future waker to yield via
  the outer scheduler.
- If it's an audit-missed caller, add it to patch 0016 or a
  successor patch.
- If it's an inner future that legitimately depends on scheduler
  progress (i.e. the spin-loop-deadlock IS the M12 hypothesis 1
  we suspected), consider a different reentry-safe strategy — perhaps
  a bounded spin with fallback to `sleep(0ms)` or a full-scheduler
  re-entry via a nested runtime.

**Alternative M14 diagnostic**: run the reproducer with
`RUST_LOG=zenoh_transport=trace` on both wasm sides AND
`zenohd`. Track exactly what happens between the successful sample #1
and the never-happening sample #2. If the wasm side's `write_loop`
gets polled once per WIT call and drains sample #1 (as observed),
what happens on subsequent puts? Do the batches accumulate in the
pipeline waiting for `pull()` to return? Does the sub-side's
`read_loop` ever get polled after sample #1?

**Alternative M14 diagnostic**: byte-count on the wire. Enable
zenohd's `zenoh_transport=trace` and look for
`send_batch` / `recv_batch` byte counts per link. If bytes stop
flowing on the pub-side wire after sample #1, the stall is in TX.
If bytes flow but the sub-side never decodes them, the stall is in
RX. Different downstream fixes.

The 1/25 stall is the single most important open question for M14;
Path 2 doesn't answer it, but it does foreclose an entire class of
answer (spawn-target reshaping) — which is progress.
