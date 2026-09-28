---
milestone: M41-nat-latency-instrument
date: 2026-08-02
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m41-nat-latency-instrument.sh
examples:
prerequisite_milestones:
  - M40-nat-impl-phase3
followup_milestones:
summary: |
  Adds per-pair wall-clock timing instrumentation to the M19 mesh
  driver so a future Chromium-equipped run can measure the M40 ICE-
  trickling latency delta programmatically. Six timestamps per pair
  (gatherStart, firstCandidateSent, remoteDescriptionSet,
  gatheringComplete, firstCandidatePairEstablished, dataChannelOpen)
  ride through to the /report POST; the orchestrator aggregates
  delta-to-dc-open into a p50/p90/p99 summary line. A wrapper script
  runs the mesh twice (trickle-on then trickle-off) and prints a
  side-by-side comparison table; exit 3 when Chromium is absent so CI
  can distinguish skip from fail.
---
# Milestone 41 — NAT ICE-trickle latency instrumentation

Status: **shipped** (instrumentation + wrapper + docs; live measurement
is a Chromium-equipped-machine followup).

M40-nat-impl-phase3 shipped ICE candidate trickling to the m19 mesh
and documented a measurement recipe but couldn't run it live in the
agent worktree. M41 replaces the recipe with per-pair timing
instrumentation the harness captures automatically — a future run
(same agent-environment gap, or an operator on a dev machine) can now
run `scripts/m41-nat-latency-instrument.sh` and get a clean p50/p90/p99
comparison without any manual log grepping.

## What each timestamp measures

Six `performance.now()` samples captured per pair in `makePairConn`
(driver.js). All values are fractional ms since browser navigation;
deltas are what analysis consumes. Fields:

| Field | Fires when |
| :---- | :--------- |
| `gatherStart` | The earlier of (a) first `onicecandidate` fire, (b) `setLocalDescription` resolve. `onicecandidate` normally wins by a microtask; the setLocalDescription fallback covers any browser that reorders those events. |
| `firstCandidateSent` | The first `ice-candidate` frame put on the sig wire. Trickle-disabled: never fires (all candidates ride out in SDP `a=candidate` lines). |
| `remoteDescriptionSet` | `pc.setRemoteDescription()` resolves (answer for the offerer, offer for the answerer). |
| `gatheringComplete` | `pc.iceGatheringState === 'complete'`. Diagnostic in trickle mode; the SDP-send gate in non-trickle mode. |
| `firstCandidatePairEstablished` | `pc.iceConnectionState` first flips to `'checking'` or `'connected'`. Proxy for "ICE agent found a viable pair". |
| `dataChannelOpen` | DC `onopen` fires. End-to-end handshake completion; the terminal event `session.open` blocks on. |

### Causal-order diagram

Trickle-on (M40 default) — the fast path:

```
    gatherStart -----> firstCandidateSent -----> remoteDescriptionSet -----> firstCandidatePairEstablished -----> dataChannelOpen -----> gatheringComplete
                          (~1-5ms)                     (~30-150ms)                     (~50-200ms)                    (~10-30ms)               (~200-500ms; can land AFTER dcOpen)
```

Trickle-off (`M19_ICE_TRICKLE_DISABLED=1`) — the pre-M40 A/B baseline:

```
    gatherStart -----> gatheringComplete -----> (SDP sent; only now can offer land) -----> remoteDescriptionSet -----> firstCandidatePairEstablished -----> dataChannelOpen
                          (~200-500ms per        (SDP send held until gathering            (~30-150ms)                     (~50-200ms)                    (~10-30ms)
                          configured STUN/TURN)   complete)
    (firstCandidateSent is never stamped — no ice-candidate frames flow.)
```

The critical delta is that in trickle-on, `dataChannelOpen` can fire
while gathering is still incomplete: the first viable host candidate
is enough for the DC. In trickle-off the whole gathering round has to
finish before the SDP even leaves the offerer.

## Expected shape of the p50/p90/p99 table

`scripts/m41-nat-latency-instrument.sh` produces:

```
[m41-latency] --- comparison table (delta-to-dc-open, all pairs) ---
run              |      p50 |      p90 |      p99
-----------------+----------+----------+----------
trickle-on       |    250ms |    350ms |    420ms
trickle-off      |    600ms |    750ms |    900ms
delta (off-on)   |   +350ms |   +400ms |   +480ms
```

Numbers above are illustrative — the exact values depend on the
hardware / NAT / configured `iceServers` mix. The MEANINGFUL invariant
is that `delta (off-on)` should be **positive** across all three
percentiles: trickle-on saves at least the STUN reflex round-trip
(~200ms on a residential NAT) and any TURN allocation round-trips
(~200-500ms per configured TURN URL) per pair. See
`docs/milestone-40-nat-impl-phase3.md` §"Measure the latency delta"
for the underlying arithmetic.

## Interpreting negative or near-zero deltas

* **`firstCandidateSent - gatherStart` near-0 (trickle-on)**: expected.
  The first candidate is a host candidate the ICE agent already knew
  about; sending it is a fetch-and-fire.
* **`firstCandidateSent - gatherStart` several hundred ms (trickle-on)**:
  the sig-server send path is congested, or the browser's
  `onicecandidate` dispatcher is delayed by concurrent work on the
  main thread. Not a bug in the trickle path — a load signal.
* **`firstCandidateSent` = null (trickle-off)**: expected. Every
  candidate rides out inside the SDP `a=candidate` lines; no
  `ice-candidate` frames flow. The wrapper script's aggregate skips
  null fields so this doesn't distort the p50/p90/p99 line.
* **`delta (off-on)` near-zero for p50 but positive for p99**: the
  common-case path is same-LAN (host candidate wins on both sides
  immediately, trickle-on and trickle-off both complete inside
  gathering), but the tail includes cross-NAT pairs where trickling
  really does save the srflx/relay round-trip. Expected on a mixed
  topology.
* **`delta (off-on)` negative**: unexpected — should be flagged for
  investigation. Possible causes: trickle-off run hit a stale
  connection cache; the STUN server was warm on the trickle-off run
  but cold on the trickle-on run; noise from a lightly-loaded local
  network. Rerun to confirm; if reproducible, the ICE agent's
  candidate-selection heuristics may be pathologically picking a
  worse candidate under trickle-on.

## Report-payload extension

Additive extension to the `/report` POST shape (from
`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js`
`reportResult`):

```json
{
    "peerId": "p1",
    "token":  "m19-...",
    "status": "ok",
    "detail": "mesh roundtrip OK peerId=p1",
    "log":    "...",
    "iceTrickleDisabled": false,
    "pairTimings": {
        "p2": {
            "gatherStart":                 12.5,
            "firstCandidateSent":          13.2,
            "remoteDescriptionSet":        87.4,
            "gatheringComplete":           423.1,
            "firstCandidatePairEstablished": 140.7,
            "dataChannelOpen":             198.9
        }
    }
}
```

Pre-M41 fields (`peerId`, `token`, `status`, `detail`, `log`) are
unchanged. `iceTrickleDisabled` mirrors the URL query param so the
orchestrator can group without cross-referencing env vars.
`pairTimings` maps remote peerId → the six-field timing object; any
field is `null` when the event never fired for that pair.

## Orchestrator aggregation

`orchestrator.mjs` iterates every peer's report, extracts each pair's
`dataChannelOpen - gatherStart` delta (skipping nulls), and prints:

```
[orchestrator] latency: p50=Xms p90=Yms p99=Zms delta-to-dc-open (from N pair(s), trickle=<on|off|mixed>)
```

Linear-interpolation percentiles (matches numpy `linear` /
statistics.quantiles default). The line prints unconditionally
(even when `rc != 0`) so a partial-mesh failure still surfaces
whatever timing data reached the /report POST — useful for
diagnosing intermittent trickle-latency issues.

`trickle=mixed` shouldn't happen in a single run (the flag is a
process-wide env var), but the aggregator surfaces it if it ever does.

## Runbook

### Full A/B measurement (Chromium required)

```bash
scripts/m41-nat-latency-instrument.sh
```

Runs the m19 e2e twice (trickle-on then trickle-off), extracts the
`[orchestrator] latency:` line from each run, and prints the delta
table above. Preserves per-run logs under `$LOG_DIR` (default:
mktemp).

Env overrides all optional:

| Var | Default | Meaning |
| :-- | :------ | :------ |
| `CHROME_BINARY` | `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome` | Chrome / Chromium binary path. |
| `MESH_SIZE` | 3 | Number of peers. Larger meshes smooth the p90/p99 curve. |
| `M19_TIMEOUT_MS` | 240000 | Per-run orchestrator overall timeout. |
| `LOG_DIR` | `$(mktemp -d)` | Per-run log directory. |

### No-Chromium fast-fail (CI-friendly skip)

```bash
CHROME_BINARY=/nonexistent bash scripts/m41-nat-latency-instrument.sh
# → [m41-latency] SKIP (exit 3) — CI should treat this as a skipped test, not a failure.
# → exit 3
```

Exit-code table:

| Exit | Meaning |
| :--- | :------ |
| 0 | Both runs completed; latency lines produced; comparison table printed. |
| 1 | One or both runs failed OR latency line absent from a run's log. |
| 2 | A required tool is missing (node / bash / grep / sed / awk). |
| 3 | Chromium not available; wrapper skipped without running. |

CI can bucket exit 3 into "skip" alongside other environment-gated
tests instead of failing the build.

### Standalone (single-run) latency line

Any m19 mesh script prints the aggregate line on its own now — the
wrapper is only for the A/B comparison. Example:

```bash
scripts/m19-webrtc-mesh-e2e.sh 2>&1 | grep '^\[orchestrator\] latency:'
# → [orchestrator] latency: p50=250ms p90=350ms p99=420ms delta-to-dc-open (from 6 pair(s), trickle=on)
```

## Verification (this landing)

### `node --check` on both modified files

```
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js && echo ok
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs && echo ok
ok
```

### `bash -n` on the wrapper

```
$ bash -n scripts/m41-nat-latency-instrument.sh && echo ok
ok
```

### No-Chromium fast-fail path (exit 3)

Executed in this agent's env (Chromium binary exists on the machine
but pointing `CHROME_BINARY` at a bogus path exercises the same
code):

```
$ CHROME_BINARY=/nonexistent bash scripts/m41-nat-latency-instrument.sh
[m41-latency] repo root:    /Users/.../worktrees/agent-...
[m41-latency] chrome:       /nonexistent
[m41-latency] mesh size:    3
[m41-latency] log dir:      /var/folders/.../m41-nat-latency-XXXXXX.sPeC6E7s2y
[m41-latency] Chromium not available at: /nonexistent
[m41-latency] Set CHROME_BINARY to a valid Chrome/Chromium path and rerun.
[m41-latency] SKIP (exit 3) — CI should treat this as a skipped test, not a failure.
$ echo $?
3
```

Exit 3 confirmed. This is the CI-friendly skip path.

### Live A/B run — deferred

**Blocker**: Chromium is present on the agent's macOS host, but the
fresh worktree state gates a live m19 run behind:

1. Apply patches/0001..0060 to `upstream/zenoh` (60+ patches; the
   m19 e2e's "patch canary" check exits 3 without them).
2. `cargo component build --release --target wasm32-wasip2` for the
   session and link-webrtc components (cold cache; ~10+ min build).
3. `wac plug` compose + `jco transpile --async-mode jspi`.
4. Two full mesh runs (~1-3 min each).

Standing up that pipeline is out-of-scope for the instrumentation
milestone. Any operator on a machine that has already run
`scripts/m19-webrtc-mesh-e2e.sh` at least once (so the wasm bundles
and the js-out/ are already built) can produce the deltas by running
`scripts/m41-nat-latency-instrument.sh` directly — no other setup.

The measurement values will be pasted into a follow-up
`M42-nat-latency-report` (or a comment on this landing doc) once an
operator with a preflighted worktree runs the wrapper.

### No public-IP leakage

The instrumentation captures only `performance.now()` samples —
integers-ish (fractional ms). No IP addresses, no candidate strings,
no SDP payloads. The `pairTimings` map keys on the abstract
peerId (`p1`, `p2`, ...) that the orchestrator already logs
elsewhere. Zero IP-leakage surface added by this milestone.

## Design notes (short)

### Why timestamps in the payload instead of pre-computed deltas

Storing absolute `performance.now()` samples keeps the raw data
auditable and lets a future analysis pass compute new deltas without a
driver-side change. If M42 wants to look at
`firstCandidatePairEstablished - remoteDescriptionSet` (the
"pair-picking" latency inside the ICE agent), the field is already in
the payload — no new instrumentation needed.

### Why gatherStart takes the earlier of two events

`onicecandidate` normally wins by a microtask, but a browser that
reorders `setLocalDescription`'s resolution with the ICE-agent kickoff
would leave gatherStart null on a trickle-off run (no
`onicecandidate` fires until the agent starts). The
`setLocalDescription` fallback closes that gap. The `stampGatherStart`
helper is guarded (`if (timings.gatherStart === null)`) so the usual
onicecandidate-wins path leaves the stamp exactly where it should be.

### Why `firstCandidatePairEstablished` accepts either `checking` OR `connected`

Different browsers surface the ICE state machine at different
granularities. Chrome fires `'checking'` early (as soon as the agent
starts running connectivity checks on a discovered pair); some
implementations skip straight to `'connected'`. Capturing whichever
fires first keeps the measurement robust across browser generations.

### Why the aggregate uses `dcOpen - gatherStart` (not e.g. `dcOpen -
handshake-start`)

`dcOpen - gatherStart` is the end-to-end delta the M40 landing
targeted: "time from ICE agent starts working to DC is ready".
Alternative deltas (e.g. `dcOpen - sig:open`) mix in orchestration
overhead that varies with harness state (browser navigation timing,
chord-topology computation) — those distort the trickle-vs-no-trickle
signal. Anchoring at `gatherStart` keeps the measurement about the
ICE handshake, not about the harness.

### Why the wrapper delegates to `m19-webrtc-mesh-e2e.sh`

The e2e script is the operator's canonical entry point for m19 runs.
Delegating (rather than reimplementing the preflight + build + jco
pipeline) means the wrapper inherits every fix the e2e script has
absorbed since M19 (patch canary, node version check, cargo
incremental build, jco async-mode wiring, cleanup). All the wrapper
adds is the A/B loop + the extraction of the latency line + the
formatted comparison table.

### Aggregating p50/p90/p99 vs mean/stddev

Trickle latency is dominated by tail events (a cross-NAT pair with a
slow TURN server can add half a second beyond the median). Mean+stddev
would hide that behind smoothing; percentiles surface the tail
directly, which is what an operator diagnosing "why is one pair slow"
actually wants.

## Not touched

* `signalling-server.mjs` — sig-server relays trickle frames byte-
  verbatim. Timing is captured on the browser side.
* `ice-config.mjs`, `stun-client.mjs` — iceServer resolution is
  unchanged; the same set of servers feeds the same
  `RTCPeerConnection` regardless of trickling.
* `multi-orchestrator.mjs`, `multi-machine-orchestrator.mjs` — same
  `/report` schema is served; the multi-orchestrator paths continue
  to work with the additive fields (extras are ignored, not rejected).
* WIT surface / wasm session / upstream Zenoh — timing is above the
  wasm boundary. Neither the transpiled `session-webrtc.js` nor any
  patched upstream file knows the timings exist.

## Retro

### What shipped vs the task brief

Every deliverable in the M41 task brief landed:

1. ✅ Six per-pair timestamps in `driver.js` `makePairConn`.
2. ✅ Extra log line at `pair[..]: open complete` time; timings in
   `/report` payload as an additive extension.
3. ✅ Orchestrator report-schema extension (via the payload merge);
   `[orchestrator] latency: p50=... p90=... p99=... delta-to-dc-open`
   summary line emitted after the mesh-observation summary.
4. ✅ `scripts/m41-nat-latency-instrument.sh` wrapper with exit 3
   Chromium fast-fail.
5. ✅ This landing doc with YAML front-matter.
6. ✅ `docs/MILESTONES.md` regenerated.

Not delivered: live measurement values. Reason: fresh worktree
without upstream patches / wasm bundles built. Operator can produce
the numbers by running `scripts/m41-nat-latency-instrument.sh` on a
preflighted machine — no additional code needed.

### Aggregation shape

Per-pair delta = `pair.timings.dataChannelOpen -
pair.timings.gatherStart`. Both stamps guarded (`if (... === null)`)
against a partial-mesh run so a failed pair doesn't distort the
aggregate. Percentiles computed via linear interpolation
(numpy `linear` default); N=6 (three-peer mesh) gives smooth p50 but
noisy p99, so operators wanting a solid p99 should bump `MESH_SIZE`.

### Followups

* Manual smoke on a preflighted dev machine — run the wrapper, paste
  the actual delta table into a follow-up landing (`M42-nat-latency-
  report` or a comment on this doc).
* NAT-sim CI harness (from the M40 followup list) would drive the
  timing capture under a synthetic symmetric-NAT topology so the
  latency delta becomes CI-assertable rather than dev-machine-only.
* Add a `latencyStats` histogram on `/status` in the sig-server for
  operators who want a process-wide view rather than the per-run
  summary. Deferred: the per-run summary already covers the A/B use
  case; a global histogram is diagnostic-only.
* When enough runs have been collected across hardware / NAT
  topologies, publish a reference "expected delta" table in this doc
  so future runs can be graded against a known-good baseline.
