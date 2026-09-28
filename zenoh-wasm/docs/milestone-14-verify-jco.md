---
milestone: M14-verify-jco
date: 2026-07-31
topic: foundation
status: diagnostic-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M13-stall-investigation
followup_milestones:
  - M14-net-zruntime-pump
summary: |
  Targeted reproducer for the jco/JSPI hypothesis (H7) — five host-stack
  variants (wasmtime, jco run, Node + default transpile, three JSPI
  configurations including the exact M11 shape) all land the marker at
  ~530 ms and the outer at ~3030 ms. Bare tokio's park/wake cycle
  works identically under jco + Node and under wasmtime, refuting H7
  and pushing attention onto H8 (JSPI-suspending WebSocket recv ×
  tokio driver) as the remaining load-bearing hypothesis.
---
# Milestone 14-verify-jco — targeted reproducer for the jco/JSPI hypothesis (H7)

Status: **verification complete; H7 REFUTED**. Bare tokio's park/wake
cycle works correctly under jco + Node + JSPI just as it does under
wasmtime. The M11 stall is NOT explained by "jco/Node's wasip2 host
computes wrong park deadlines". Attention returns to H8 (JSPI-suspending
WebSocket recv × tokio driver interaction) and H9 (Session.open orphan
under `futures_executor::block_on`).

## The claim being tested

M14-verify (`docs/milestone-14-verify-unpark.md`) refuted M13's H6 on
bare tokio + wasmtime, and its closing §3 flagged **H7**: jco/Node's
wasip2 runtime differs from wasmtime's — jco implements `wasi:clocks/monotonic-clock`
via `performance.now()` and `wasi:io/poll/poll` via JS `setTimeout` and
event-loop turns; if jco's poll loop coalesces subscriptions such that
a 500 ms sleep added AFTER the current poll started can't interrupt
it, that would explain M13's symptom.

Restated: **is bare tokio's current-thread scheduler broken under jco +
Node in a way that it isn't under wasmtime?**

## The reproducer shape

Byte-identical variant1 binary from M14-verify — `Runtime::block_on(async
{ tokio::spawn(sleep_500ms); sleep(3000ms).await })` — run through five
different host stacks:

| # | Host stack | jco flags |
|---|---|---|
| A | `wasmtime crates/…/variant1.wasm` (baseline) | — |
| B | `jco run …/variant1.wasm` (jco's built-in CLI runner) | jco's default asyncify mode |
| C | Node driver + jco transpile default | `jco transpile --name variant1` |
| D | Node driver + jco transpile jspi (no async-imports listed) | `--async-mode jspi` |
| E | Node driver + jco transpile jspi + JSPI on wasi:io/poll | `--async-mode jspi --async-wasi-imports --async-exports 'wasi:cli/run@0.2.0#run'` |
| F | Node driver + M11-style explicit `--async-imports` list | `--async-mode jspi --async-imports 'wasi:io/poll@0.2.9#poll' 'wasi:io/poll@0.2.9#[method]pollable.block' --async-exports 'wasi:cli/run@0.2.0#run'` |

Config D is the "half-way" configuration that catches whether jco's
JSPI-mode-with-no-async-imports differs from default. Config E is the
strongest test: it JSPI-wraps `wasi:io/poll#poll`, `pollable.block`, and
streams — the exact WASI imports tokio uses to park on wasip2 no-threads
— AND wraps the `wasi:cli/run@0.2.0#run` export in `WebAssembly.promising`,
so the entire wasm→host→wasm chain goes through the JSPI stack that M11
uses. Config F is the shape M11 actually uses (explicit named imports).

Environment: **Node v26.5.0** (native JSPI, no flag needed), **jco
1.15.3**, **wasmtime 47** (homebrew), **tokio 1.51.0** (pinned in the
crate's Cargo.toml), **rustc 1.97.1 stable**, **@bytecodealliance/preview2-shim
0.19.0** (Node WASI polyfill).

## Empirical results

All measurements are wall-clock via `Instant::now()` inside variant1;
the printed timings are the guest's own view.

| Config | `outer START` | `marker POLLED` | **`marker FIRED`** | `outer DONE` | `block_on returned` |
|---|---:|---:|---:|---:|---:|
| A — wasmtime baseline | 653 µs | 687 µs | **503.8 ms** | 3002.5 ms | 3002.6 ms |
| B — jco run (asyncify) | 29.8 ms | 30.9 ms | **533.1 ms** | 3032.4 ms | 3033.9 ms |
| C — Node + default transpile | 28.4 ms | 29.4 ms | **532.8 ms** | 3031.4 ms | 3032.4 ms |
| D — Node + `--async-mode jspi` (no async-imports listed → no-op) | 31.6 ms | 32.5 ms | **534.9 ms** | 3033.6 ms | 3035.1 ms |
| E — Node + `--async-mode jspi --async-wasi-imports` | 27.3 ms | 28.2 ms | **530.8 ms** | 3029.9 ms | 3033.0 ms |
| F — Node + M11-style explicit `--async-imports` for `wasi:io/poll#poll` + `pollable.block` + JSPI-promising `run` export | 28.7 ms | 29.8 ms | **532.2 ms** | 3030.9 ms | 3031.2 ms |

Every jco+Node configuration lands the marker at **~530–535 ms**, i.e.
the marker's own `sleep(500ms)` deadline plus jco's ~30 ms startup
overhead. Every configuration lands the outer at **~3030 ms**, again
outer's own `sleep(3000ms)` plus jco's startup. The extra 30 ms vs
wasmtime is entirely startup and instantiation; the timer wheel /
park math itself is correct.

Under Config E the JSPI transformation is verifiably active — the
transpile output contains three `new WebAssembly.Suspending(async
function…)` wrappers for `pollable.block`, `poll` (multi-pollable
poll), and `output-stream.blocking-flush`, plus a
`WebAssembly.promising(exports1['wasi:cli/run@0.2.0#run'])` wrapping
the export. `WebAssembly.Suspending` is confirmed present at driver
scope on Node 26.5.0.

## Verdict: **H7 REFUTED**

The load-bearing claim — jco's `wasi:io/poll` coalesces subscriptions
and misses new sleep entries added during a poll — is false. Bare
tokio's park/wake cycle works identically under wasmtime and under
jco + Node (asyncify and JSPI, with and without JSPI on `poll` /
`pollable.block`). The concrete mechanism M14-verify laid out for
wasmtime (poll outer → 3 s entry; poll marker → 500 ms entry; park to
min = 500 ms; marker fires; park to 2500 ms; outer fires) works
end-to-end under jco too. jco's preview2-shim polls the pollable's
underlying `setTimeout`-driven `Promise.race` correctly.

## Which hypothesis IS load-bearing for M11, then?

With H6 refuted (M14-verify) and H7 refuted (this doc), the tokio-side
mechanism is intact under both hosts. What differentiates M11 from the
reproducers is: (a) a real JSPI-suspending WebSocket recv on a real
long-lived socket — variant1 has no async imports of its own; the
JSPI-wrapped `wasi:io/poll#poll` here suspends only on tokio's own
timer subscription, never on an external Promise; (b) `futures_executor::block_on`
wrapping `tokio::time::timeout(10s, …)`, leaving Sleep drop with no
tokio runtime context (§H9).

**Updated ranking**:
- **H8** — JSPI-suspended WebSocket recv × tokio driver, in the same
  wasm instance, breaks the timer wheel's wall-clock accounting.
  Testable by adding a `WebAssembly.Suspending` fake-host import to the
  reproducer and running the variant1 shape while that import is
  suspended. ~50 LOC.
- **H9** — Session.open orphan Sleep from `futures_executor::block_on(tokio::time::timeout(10s, …))`
  leaves a phantom wheel entry. Testable by adapting the reproducer to
  drive a futures_executor-wrapped `timeout` on a runtime-less path.

## Implications for M14 implementation plan

Nothing in this result changes the plan. The pump was justified by the
empirical M11 e2e result (1/25 → target ≥ 20/25 with pump); H6 and H7
were mechanism hypotheses, and both are now refuted. The pump still
solves H8/H9 the same way it would have solved H6/H7 — short repeated
parks give the tokio driver a fresh min-deadline each cycle, so any
single confused park is bounded to ≤200 ms.

1. **Keep the pump architecture.** Ranking now (H8, H9), not (H6, H7).
2. **Add an H8 reproducer** in M14 investigation phase. ~50 LOC of Rust
   + a handwritten JS host with a `WebAssembly.Suspending` import.
3. **Eliminate the Session.open orphan** (M13 §"Secondary approach",
   15 LOC). Wins under both H8 and H9.
4. **Do not file a jco or Node issue based on H7.** Bare tokio's
   sleep/poll is byte-for-byte correct under jco + Node + JSPI, up to
   and including the exact `--async-imports` shape M11 uses.

## Node / jco version quirks discovered

- **Node 26.5.0 has stable JSPI without any flag.** `WebAssembly.Suspending`
  is a global constructor at import time.
- **`jco run` uses asyncify, not JSPI.** No `--async-mode` flag; the
  built-in runner wraps all imports with the asyncify runtime.
- **`--async-mode jspi` WITHOUT `--async-imports` (or `--async-wasi-imports`)
  is a no-op.** Transpile output byte-identical to default. Subtle
  footgun: JSPI only kicks in for named-async imports/exports. M11's
  script correctly names the WebSocket recv and session methods.
- **`--async-wasi-imports` auto-marks all WASI imports as JSPI-suspending.**
  Convenient for the reproducer.
- **jco+Node has ~30 ms startup cost** vs wasmtime. Non-issue for M11.

## File manifest

- `docs/milestone-14-verify-jco.md` — this file.
- `crates/m14-verify-reproducer/scripts/run-jco.sh` — reproducer runner
  covering configs A, C, E (wasmtime + Node-default + Node-JSPI).
- `crates/m14-verify-reproducer/src/bin/variant1.rs` — unchanged from
  M14-verify.

## Related documents

- `docs/milestone-14-verify-unpark.md` — H6 refutation on bare
  tokio + wasmtime; motivates the H7 test here.
- `docs/milestone-13-stall-investigation.md` — H6 source; §H4 the
  actual confirmed root cause; §H8/H9 the next-tier hypotheses.
- `docs/milestone-11-net-zruntime-fix.md` — M11 stop-and-document.
- `scripts/m6-node-session-e2e.sh` — reference for the jco transpile +
  Node run flow this reproducer follows.
- `crates/zenoh-wasm-m6-node-session-demo/driver/main.mjs` — the M11
  driver whose transpile flags Config F above mimics.
