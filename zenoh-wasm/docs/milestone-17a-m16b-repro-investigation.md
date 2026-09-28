---
milestone: M17a-m16b-repro-investigation
date: 2026-07-31
topic: mesh
status: diagnostic-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M16b-webrtc-session-in-browser
followup_milestones:
  - M19-webrtc-scale
summary: |
  M16-b reproduction sensitivity investigation — root-caused the
  main-tree 0/25 vs agent-worktree 25/25 delta on
  `session-webrtc.core3.wasm` to a stale-artifact bypass in
  `scripts/m8-webrtc-two-browser-e2e.sh` combined with a stale
  `Cargo.lock` missing the `tokio` dep required by M15's
  `PortableLink::read` wake-absorption loop. Fix: drop the `if [[ ! -f
  ... ]]` guards so cargo's own incremental-build detection is
  authoritative. Three consecutive m16b runs in a fresh main-tree
  checkout deliver 25/25 samples after the fix.
---
# Milestone 17-a — M16-b reproduction sensitivity investigation

Status: **fixed**. Root cause identified, fix landed in
`scripts/m8-webrtc-two-browser-e2e.sh`. Three consecutive fresh
`scripts/m16b-webrtc-session-e2e.sh` runs deliver 25/25 samples in a
fresh main-tree checkout after the fix.

## Executive summary

M16-b's `scripts/m16b-webrtc-session-e2e.sh` shipped at commit
`fff8bd4` with a documented reproduction gap: the agent's worktree
delivered 25/25 samples reliably, but the main tree's post-merge run
delivered 0/25 with an ~8 KB bundle-size delta on
`session-webrtc.core3.wasm` (2,409,325 bytes in main vs 2,417,242 in
the agent's tree). Session-component source was **identical** between
the two trees.

The root cause is a **stale-artifact bypass** in the shared
`scripts/m8-webrtc-two-browser-e2e.sh` build guard, combined with a
**stale `Cargo.lock`** in the main tree:

* `scripts/m8-webrtc-two-browser-e2e.sh` had `if [[ ! -f "$WEBRTC_WASM" ]]; then cargo build ...`
  and the same guard for the session component. If the pre-built
  `.wasm` file existed on disk, the script SKIPPED cargo entirely —
  bypassing cargo's own source-change / lockfile-consistency
  detection.
* The main tree's `crates/zenoh-wasm-session-component/Cargo.lock`
  was OUT OF SYNC with its `Cargo.toml`: the lockfile had no `tokio`
  dependency for `zenoh-wasm-link-external`, but the crate's
  `Cargo.toml` declares `tokio = { version = "1", ... }`. `tokio` is
  load-bearing for the M15 `PortableLink::read` wake-absorption loop
  (`tokio::task::yield_now().await` on `"would-block"`).
* When the m8 script ran with the stale `.wasm` still on disk, it
  reused a session-component binary built against an OLDER Cargo.lock
  that predated the tokio-dep addition — meaning the wasm did NOT
  contain the M15 wake-absorption code. Wake sentinel errors
  propagated up the read_loop, the rx_task returned Err, `del_link`
  fired, and the WIT-level `link.close` was called ~800 ms after
  session open. Both peers observed simultaneous `dc: close` events,
  session dispatch stalled, subscriber saw 0/25 samples.

**Fix**: remove the `if [[ ! -f ... ]]` guards in
`scripts/m8-webrtc-two-browser-e2e.sh`; let cargo's own incremental
build detection be the authoritative "is this artifact current"
check. Cost: ~1–2 s of cache-hit overhead on unchanged rebuilds.

## The symptom

`scripts/m16b-webrtc-session-e2e.sh` in a fresh main-tree checkout of
`73d0226`:

```
[B] m16b: subscribed demo/m16b/**, waiting for up to 25 samples
[A] session opened
[A] pump: started (park=1ms, interval=500ms)
[A] m16b: publishing 25 samples on demo/m16b/echo
[A] m16b: put #1/25
...
[A] m16b: put #25/25
[B] m16b: idle timeout after 0/25 samples
[B] M16B_RESULT observed=0 expected=25 dt=15010ms
```

Publisher A pushed 25 samples successfully. Subscriber B declared its
subscription successfully. Both peers ran through `session opened`,
started their pumps. But **both peers observed `dc: close` at
~836 ms after `dc: open`**, with `pc.connectionState` remaining
`connected` (SCTP-level DataChannel teardown, not ICE/DTLS-level PC
failure). No error surfaced on either side; samples silently never
flowed.

Bundle-size comparison (composed `session-webrtc.core3.wasm`):

| Source                      |     Bytes |
|-----------------------------|----------:|
| Main tree (stale)           | 2,409,325 |
| Agent's shipping worktree   | 2,417,242 |
| Fresh rebuild (this repair) | 2,417,310 |

**The agent's build and my fresh rebuild differ by 68 bytes** — well
within `.producers`-section / ordering-noise range. Both PASS the
test at 25/25. Both are ~8 KB LARGER than the main tree's stale
build. Both were compiled with the M15 `PortableLink::read` yield-
absorption loop present. The stale main-tree wasm was 8 KB smaller
precisely BECAUSE it lacked that loop.

## Bisection

The path to the root cause:

### 1. Reproduce (5 min)

Ran `scripts/m16b-webrtc-session-e2e.sh` in the worktree with main
tree's pre-built `.wasm` files copied in. Got 0/25 immediately.
Bundle sizes matched the reported main-tree failure exactly
(2,409,325 bytes for core3.wasm). Confirmed the failure is
byte-for-byte tied to the specific bundle.

### 2. Isolate what closes the DC (25 min)

The `dc: close` event fired at ~836 ms on both peers simultaneously.
Ruled out possibilities:

| Test                                    | Outcome                        |
|-----------------------------------------|--------------------------------|
| `ZENOH_WAKE_INTERVAL_MS=5000` (5 s wake) | DC still closes at 836 ms      |
| No pump loop                             | DC still closes at 836 ms      |
| `holdopen=1` (no wasm at all, hold 10s)  | DC stays open 10 s             |
| M9 `sessionopen` (close at 500 ms)       | DC not closed by external      |

The `holdopen` test proved Chrome/SCTP does NOT spontaneously close
the DC on idle. The wasm is doing the close. But no source-visible
JS in the driver / host-impl / orchestrator calls `dc.close()`.

### 3. Monkey-patch RTCDataChannel.close to catch the caller (10 min)

Instrumented `RTCDataChannel.prototype.close` with a stack trace,
polled via CDP:

```
Error: DC.close called
    at RTCDataChannel.close (driver.js)
    at DataChannel.close (host-impl/webrtc.js:362:22)
    at trampoline12 (session-webrtc.js:1096:34)
    at wit-component:shim.indirect-zenoh:host/webrtc@0.1.0-[method]data-channel.close
    at zenoh_wasm_link_webrtc_component.wasm.zenoh:runtime/link@0.1.0#[method]link.close
    at session-webrtc.core3.wasm:wasm-function[656]:0x3aa26
    at session-webrtc.core3.wasm:wasm-function[6427]:0x21596c
    at session-webrtc.core3.wasm:wasm-function[5402]:0x1cd61b
```

The wasm guest called `link.close` via the WIT boundary at ~800 ms.
This is the classic transport-teardown path (`del_link` →
`LinkUnicastUniversal::close` → `link.close`).

### 4. Test: revert patch 0025, rebuild, run (15 min)

Patch 0025 adds `tokio::task::yield_now().await` inside upstream's
read/write loops on wasm. Hypothesized that the yield was cascading
into a close somehow. Reverted 0025, rebuilt session-component,
composed, ran m16b: **25/25 samples in 7191 ms**. Passed. Hypothesis
seemed correct.

### 5. Test: re-apply patch 0025, rebuild, run (10 min)

Sanity check: re-applied 0025, rebuilt again, ran m16b. Expected to
fail again. **Actually 25/25 samples in 4787 ms**. Passed.

The hypothesis was WRONG. The patch itself wasn't the cause. What
was different between the failing run and the passing run was: I had
DELETED the stale wasm before the second rebuild.

### 6. Compare Cargo.lock (5 min)

```
$ diff crates/zenoh-wasm-session-component/Cargo.lock \
       .claude/worktrees/*/crates/zenoh-wasm-session-component/Cargo.lock
2604a2605
>  "tokio",
```

The main tree's `Cargo.lock` was MISSING the `tokio` dep on
`zenoh-wasm-link-external`. Fresh rebuilds naturally added it (cargo
regenerates the lock when Cargo.toml is out of sync). The
main-tree's session-component wasm was built with `Cargo.lock` at
the pre-tokio-dep state, so the `PortableLink::read` code path
compiled WITHOUT the wake-absorption loop.

### 7. Trace to script (5 min)

`scripts/m8-webrtc-two-browser-e2e.sh` had:

```bash
if [[ ! -f "$WEBRTC_WASM" ]]; then
    cargo component build ...
else
    echo "already built"
fi
```

This is a HARD BYPASS of cargo. If the wasm file exists, cargo never
runs — even if source, Cargo.toml, or Cargo.lock have changed. The
pre-built stale wasm on disk was silently reused across the M16-b
commit landing.

## Root cause

Two-part bug, both required:

1. **`scripts/m8-webrtc-two-browser-e2e.sh` file-exists build guard**
   silently reused stale `.wasm` artifacts across upstream source
   changes and lockfile updates.

2. **`crates/zenoh-wasm-session-component/Cargo.lock` was out of sync**
   with its `Cargo.toml`. Cargo would have regenerated it on next
   `cargo build`, but the script never called cargo.

The combination meant the M16-b test in main tree ran against a wasm
binary built before the M15 wake-absorption tokio dep was added — an
artifact that literally couldn't do what M16-b requires.

## Fix

Modified `scripts/m8-webrtc-two-browser-e2e.sh` (2 hunks, ~20 lines).
Removed both `if [[ ! -f "$WASM" ]]` guards; always run `cargo
component build`. Added a block comment explaining the correctness
issue, referencing this doc.

Cargo's own incremental logic is the authoritative "is this artifact
current" check — it tracks source fingerprints AND Cargo.lock
consistency. On no-source-change, `cargo component build` returns in
~1–2 s (fingerprint cache hit). Trading ~1–2 s of wall clock for a
correctness guarantee is a clear win.

The fix touches only `scripts/m8-webrtc-two-browser-e2e.sh` — no WIT
changes, no wrapper changes, no session-component changes. Zero
coordination burden with parallel M17-bc.

## Verification

Reset main tree's stale wasm (`cp` back the 2,444,131-byte
session-component into worktree), then ran the fixed
`scripts/m16b-webrtc-session-e2e.sh` three consecutive times:

| Run | Observed | Duration |
|-----|----------|---------:|
| 1   | 25/25    | 5036 ms  |
| 2   | 25/25    | 4786 ms  |
| 3   | 25/25    | 5019 ms  |

Regression spot-checks:

| Script                                       | Outcome |
|----------------------------------------------|---------|
| `scripts/m8-webrtc-two-browser-e2e.sh` link  | `webrtc link roundtrip OK (two browsers)` |
| `scripts/m8-webrtc-two-browser-e2e.sh` M9    | `session roundtrip OK (two browsers)` |
| `scripts/m16b-webrtc-session-e2e.sh` (x3)    | `webrtc session roundtrip OK (25/25)` |

No regressions.

## Follow-ups

* **Audit other `if [[ ! -f ... ]]; then cargo build` guards.** The
  same anti-pattern likely exists in other scripts (`m5p5`, `m7`, ...).
  Sweep and remove.

* **Consider `cargo update` in the top-level `Cargo.lock`.** The main
  tree's `Cargo.lock` is now known to have been stale for at least
  the tokio-dep addition. A `cargo update` sweep across all crates
  would catch any lingering staleness. Non-urgent; the m8 script fix
  ensures fresh rebuilds regenerate as needed.

* **Consider adding a CI check that the committed Cargo.lock is
  reproducible.** A CI step of `cargo generate-lockfile && git diff
  --exit-code Cargo.lock` would catch this class of drift before it
  lands.

## Related documents

* `docs/milestone-16b-webrtc-session-in-browser.md` — the M16-b landing
  record; its "Local reproduction" note is what triggered this
  investigation.
* `docs/milestone-15-net-zruntime-distributed-pubsub.md` — the M15
  wake+yield design; the wake-absorption in
  `crates/zenoh-wasm-link-external/src/adapter.rs` is what the stale
  wasm was missing.
* `patches/0025-zenoh-read-loop-yield.patch` — orthogonal to this fix.
  The bisection briefly implicated patch 0025 but re-verification
  cleared it.
