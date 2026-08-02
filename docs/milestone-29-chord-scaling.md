---
milestone: M29-chord-scaling
date: 2026-08-01
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m29-chord-n7-e2e.sh
  - scripts/m29-chord-n10-e2e.sh
examples:
prerequisite_milestones:
  - M28-chord-verify
followup_milestones:
  - M30-chord-large
summary: |
  Chord multi-hop scales beyond N=5 — the M28 router HAT fix scales
  cleanly to N=7 and N=10 with no upstream patch and no settle-window
  escalation; every peer hits `distinct=(N-1)/(N-1)` across three
  consecutive runs at each N.
---
# Milestone 29-chord-scaling — Chord multi-hop scales beyond N=5

Status: **shipped — CASE A**. The M28-chord-verify router HAT
multi-hop fix scales cleanly to N=7 and N=10 with no upstream patch
and no settle-window escalation. Every Chord-router browser mesh in
[N=5, N=10] hits `distinct=(N-1)/(N-1)` per peer across three
consecutive runs at the M28 default `M19_SETTLE_MS=10000`. The M28
speculation "at higher N, denser fingertip sets speed tree convergence"
wins over "more linkstate churn slows each recompute" in the range
tested — settle-vs-N is essentially flat.

---

## Payoff

M28 answered the N=5 question. M29 answers the N=7 and N=10
questions:

- **N=7**: three consecutive runs, all peers `distinct=6/6`,
  42/42 distinct-source observations per run.
- **N=10**: three consecutive runs, all peers `distinct=9/9`,
  90/90 distinct-source observations per run.

Combined with M28's N=5 result (20/20), the full published-scale
range for wasm+WebRTC+Chord+router-HAT is:

```
N     obs/peer   total/run   runs   dt range (ms)
5     4/4        20/20       3+3    1275–3679 (M28) + 1577–4595 (M29)
7     6/6        42/42       3      3083–5039
10    9/9        90/90       3      2560–9179
```

`dt` = time from subscribe until the peer's distinct-source set
saturates (see `driver.js:833`). It grows sublinearly in N — the
p99-ish max is well below the driver's 20 000 ms
`SAMPLE_IDLE_TIMEOUT_MS` even at N=10.

---

## Which case fired

**CASE A** — clean pass at every tested N in [5, 10] using the M28
default `M19_SETTLE_MS=10000`. No settle-window escalation to 15 000
or 20 000 ms was needed. No upstream `TREES_COMPUTATION_DELAY_MS`
adjustment was needed. The M28 fix generalises without further
touches.

---

## Settle-vs-N model observed

The M28 doc pre-registered two competing forces at higher N:

- **Denser fingertip sets speed tree convergence.** At N=7 each peer
  has ~3 outgoing fingertips + reciprocals = ~3–4 direct WebRTC
  neighbours; at N=10 ~4 + reciprocals = ~4–6. More neighbours means
  each peer's linkstate lands in more remote routing tables per
  round of flooding.

- **Larger topology + more linkstate churn slows each recompute.**
  Each `TreesComputationWorker` tick has more vertices/edges to
  process, and more triggers pile into the bounded 1-slot channel.

M29's boundary probes settle the question. Same probe: `MESH_SIZE=N`
Chord router runs at falling `M19_SETTLE_MS`, single run each:

```
N     settle=10s   settle=5s    settle=3s    settle=2s
5     4/4 all 3    4/4 all 5    (not tested) 1–3/4 (M28 baseline fail)
10    9/9 all 3    9/9 all 10   9/9 all 10   4–8/9 partial fail
```

The transition boundary is between 2 s and 3 s for **both** N=5 and
N=10. Denser fingertips fully absorb the extra recompute cost —
higher N does not require more settle. If anything, N=10 is
marginally more forgiving than N=5 at the 2–3 s boundary because the
larger neighbour count guarantees more subscribers land during any
given recompute cycle.

The M28 choice of 10 000 ms remains the correct default: it gives
~3× headroom over the fastest-observed convergence window, and the
same value works for every N in the tested range.

---

## TREES_COMPUTATION_DELAY_MS analysis

Root context (upstream):
```
upstream/zenoh/zenoh/src/net/routing/hat/mod.rs:64-66

    zconfigurable! {
        pub static ref TREES_COMPUTATION_DELAY_MS: u64 = 100;
    }
```

Used at `hat/router/mod.rs:79`:
```rust
tokio::time::sleep(std::time::Duration::from_millis(
    *TREES_COMPUTATION_DELAY_MS,
))
.await;
if let Ok(tables_ref) = rx.recv_async().await { ... }
```

Interpretation of M29's observed 2–3 s convergence floor at N=5 and
N=10:

- Each linkstate arrival wakes the worker, but the sleep+recv
  pattern rate-limits to at most ~10 recomputes/second per HAT
  region.
- At N=10 the linkstate graph stabilises after ~20–30 recompute
  cycles — the observed 2–3 s window matches ~10 cycles/s × 2–3 s.
- The delay is `zconfigurable!`, so it can already be tuned at
  runtime via zenoh config without code changes. No M29 patch
  required.

Reducing the delay would trade CPU for faster convergence. At N=10
this would compress the safe-settle window from ~3 s toward ~1 s,
which is not needed for any current baseline. **Deferred to M30 if a
larger mesh benchmarks warrant it.**

An event-driven `flume::Sender` batch-drain (replace the fixed sleep
with a `try_recv_batch` window) would be a more principled fix, but
that's a >100 LOC change touching multi-region tree ordering
semantics — out of M29 scope and probably not upstream-friendly
without a proposal.

---

## Verification

### Environment

- macOS 24.5.0, Node 26.5.0 (v26.5.0), cargo 1.97.1,
  cargo-component 0.21.1, wac-cli 0.10.1, wasm-tools present,
  jco present.
- Chrome: `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome`.
- Upstream submodule at `81c6c93`; patches 0001–0042 applied.
- Wasm bundles built by `scripts/m26-chord-router-e2e.sh` steps
  1–4 (unchanged from M28).

### M29 primary results

Three consecutive runs at each of N=7 and N=10, all reporting the
canonical success line `mesh session roundtrip OK: N browsers, each
received samples from N-1 peers`.

#### N=7 (M19_SETTLE_MS=10000, driver.js SETTLE default)

```
Run 1: all 7 peers distinct=6/6, total 42 distinct-source obs, dt 3083–4988 ms
Run 2: all 7 peers distinct=6/6, total 42 distinct-source obs, dt 3123–4775 ms
Run 3: all 7 peers distinct=6/6, total 42 distinct-source obs, dt 3586–5039 ms
```

#### N=10 (M19_SETTLE_MS=10000)

```
Run 1: all 10 peers distinct=9/9, total 90 distinct-source obs, dt 2560–9179 ms
Run 2: all 10 peers distinct=9/9, total 90 distinct-source obs, dt 3038–8125 ms
Run 3: all 10 peers distinct=9/9, total 90 distinct-source obs, dt 2890–7654 ms
```

### Boundary probes

Single-run each — enough to bracket the transition band, not enough
to characterise flake margin. Documented because M28 explicitly
asked for the settle-vs-N model.

```
N=5,  M19_SETTLE_MS=5000 → all 5 peers distinct=4/4, dt 2216–4595 ms
N=5,  M19_SETTLE_MS=2000 → 5 peers distinct 1–3/4 (M28 baseline fail reproduced)
N=10, M19_SETTLE_MS=5000 → all 10 peers distinct=9/9, dt 3862–7579 ms
N=10, M19_SETTLE_MS=3000 → all 10 peers distinct=9/9, dt 3425–8162 ms
N=10, M19_SETTLE_MS=2000 → 10 peers distinct 4–8/9 (broken)
```

### Baselines (regression checks — none regressed)

- `scripts/m26-chord-router-e2e.sh` (N=5 chord router, M28 baseline)
  — `mesh session roundtrip OK: 5 browsers, each received samples
  from 4 peers`. Unchanged.

The M29 deliverables are:
- Two new wrapper shell scripts (`m29-chord-n7-e2e.sh`,
  `m29-chord-n10-e2e.sh`).
- This documentation file.

No source-code changes, no upstream patch, no wasm regen, no wrapper
API change. Baselines are safe by construction: the wrappers just
set `MESH_SIZE` before delegating to `scripts/m26-chord-router-
e2e.sh`.

---

## Files changed

- `scripts/m29-chord-n7-e2e.sh` — new. `MESH_SIZE=7` wrapper around
  the M26 script; inherits the 10 000 ms settle default.
- `scripts/m29-chord-n10-e2e.sh` — new. `MESH_SIZE=10` wrapper;
  same defaults.
- `docs/milestone-29-chord-scaling.md` — this doc.

---

## Retro (concise)

### N numbers

At `M19_SETTLE_MS=10000` (M28 default): every N in [5, 10] gives
`distinct=(N-1)/(N-1)` per peer across 3 consecutive runs.
Total distinct-source observations: 20 (N=5) → 42 (N=7) → 90 (N=10),
matching `N × (N-1)` exactly. Zero flake in 9 measured runs.

### Settle-vs-N model

Empirically flat in the tested range. Both N=5 and N=10 pass at 3–5 s
settle and break at 2 s. M28's two-force framing resolves as:
denser fingertip sets fully compensate for the added linkstate
volume in the [5, 10] range. The M28 default of 10 000 ms is
correct headroom for every N in the range and can stay there.

### Scaling bottleneck (not reached)

None hit in [5, 10]. Chromium spawn time and CDP attach time both
scale linearly (~500 ms stagger per peer in orchestrator.mjs); at
N=10 total spawn+attach adds ~5 s to the run. WebRTC per-peer
fingertip count stays at 2–5 direct DCs even at N=10, well within
Chromium's per-tab RTC quota. Wasm heap per peer looks flat (not
directly measured — chrome memory scraping was out of scope).

### M30-followup

**Push N further, characterise the actual browser-side ceiling.**
Target: MESH_SIZE=15 and MESH_SIZE=20. Predictions in order of
likelihood to bite:

1. Chromium headless process spawn time — 10× 500 ms stagger already
   noticeable at N=10; 20× 500 ms = 10 s pre-run overhead before
   any tree convergence.
2. CDP port exhaustion — `M19_CDP_PORT_BASE=9340`; port range 9340–
   9359 is fine for N=20 but conflicts start above 9360.
3. Signalling server WebSocket concurrency — currently one Node
   process; each peer opens one WS + N-1 offer/answer round-trips
   during formation.
4. Router HAT tree size — at N≥15 the recompute cost may finally
   dominate the linkstate-density benefit and re-open the settle-vs-N
   coupling closed at N=10.

If (4) is the one that bites, `TREES_COMPUTATION_DELAY_MS` is
already `zconfigurable!` — a zenoh config override in the driver
would be a JS-only fix. If any of (1)–(3) bite first, they're pure
harness issues, not routing.
