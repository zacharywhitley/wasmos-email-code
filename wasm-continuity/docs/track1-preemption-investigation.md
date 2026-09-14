# Track #1 preemption — investigation

## Status: MVP landed

The Track #1(b) yield-injection mechanism recommended below is now
implemented at
[`crates/wasm-continuity-instrument`](../crates/wasm-continuity-instrument).
It is a build-time tool — library + CLI — that walks a Wasm core
module (or, transparently, every core module nested inside a Wasm
component) and inserts a `call $yield` at the entry of every defined
function and, when opted in, before every loop back-edge branch —
where `$yield` is a newly imported host function
`(func (import "wasm-continuity:substrate" "yield"))`. The transformed
module remains standard Wasm; the driver crate stays runtime-agnostic.

Two acid tests in
[`crates/wasm-continuity-instrument/tests/`](../crates/wasm-continuity-instrument/tests/)
prove both preemption paths:

- `wasmtime_yield_fires.rs` — the entry-yield path. An infinite
  `loop $again (call $helper) (br $again)` inside a Wasmtime store
  (epoch interrupts explicitly disabled) is interrupted after 100
  iterations by a host-side yield closure that counts invocations and
  traps on overflow. Without the injected yield call, Wasmtime has no
  reason to preempt that loop and the test would hang.
- `wasmtime_backedge_yield_fires.rs` — the loop-back-edge path (the
  case entry-yields alone cannot handle). A tight arithmetic-only
  `loop $l (add) (br $l)` — no function call inside — is interrupted
  after 100 iterations only because `inject_at_loop_backedge = true`
  put a yield before the branch at the bottom of every iteration.

Deferred to follow-up agents:

1. ~~**Driver integration.** Add a `SubstrateYieldHandler` trait to
   `wasm-continuity-driver` and wire it through whatever engine
   adapter the substrate uses.~~ **DONE.** `SubstrateYieldHandler` +
   `YieldDecision` live in
   [`crates/wasm-continuity-driver/src/yield_handler.rs`](../crates/wasm-continuity-driver/src/yield_handler.rs)
   with two reference implementations (`NoOpYieldHandler`,
   `PeriodicYieldHandler`). The Wasmtime adapter that binds the
   `wasm-continuity:substrate::yield` import on a `wasmtime::Linker`
   lives in
   [`crates/wasm-continuity-preemption-wasmtime`](../crates/wasm-continuity-preemption-wasmtime).
   The shipped trait is narrower than originally recommended
   (Continue / RequestFreeze, not Continue / Freeze / Trap(String)) —
   the adapter turns `RequestFreeze` into a trap and the follow-up
   below drives the freeze pipeline on catch. An end-to-end
   integration test at
   [`crates/wasm-continuity-preemption-wasmtime/tests/yield_handler_e2e.rs`](../crates/wasm-continuity-preemption-wasmtime/tests/yield_handler_e2e.rs)
   proves an instrumented tight-loop guest is preempted within ~50ms
   after ~200k iterations of forward progress.
   * ~~**New sub-follow-up:** *drive `begin_freeze` from a caught yield
     trap.* The current adapter surfaces a `wasmtime::Error` carrying
     `YIELD_TRAP_REASON`; a substrate-side driver must (a) catch it
     (typed via a downcastable `YieldPreemptionTrap { workload_id }`
     rather than string-match on the message), (b) invoke the
     standard `Substrate::begin_freeze` + `commit_fence` or
     `abort_freeze` protocol on the guest's fence, and (c) re-invoke
     the same guest export on the same instance after the freeze
     completes. Instrumentation guarantees the operand stack is empty
     at the trap so re-entering the same export is a valid
     continuation, but the driver has to know which export to call.
     A `Store<T>::data`-carrying `YieldPreemptionContext` (per-store
     workload id + active fence) is the natural extension point.~~
     **DONE.** Three pieces landed:
     * `YieldPreemptionTrap { workload_id: String }` in
       [`wasm-continuity-driver`](../crates/wasm-continuity-driver/src/yield_handler.rs)
       — a proper `std::error::Error` type. Downstream consumers
       detect preemption via
       `err.downcast_ref::<YieldPreemptionTrap>()`; the existing
       `YIELD_TRAP_REASON` constant remains the trap's `Display`
       body so older string-match code keeps working.
     * `YieldPreemptionContext` trait in
       [`wasm-continuity-driver`](../crates/wasm-continuity-driver/src/yield_handler.rs)
       + closure-supplier variant `link_yield_handler_with_context`
       in
       [`wasm-continuity-preemption-wasmtime`](../crates/wasm-continuity-preemption-wasmtime/src/lib.rs).
       The closure reads per-store state on each preemption request
       and returns the workload id the trap should carry. The closure
       shape (rather than a trait bound on `Store<T>`'s `T`) keeps
       the adapter runtime-generic and pushes fence-type polymorphism
       to the embedder.
     * `PreemptibleRunner` in
       [`wasm-continuity-preemption-wasmtime`](../crates/wasm-continuity-preemption-wasmtime/src/lib.rs)
       — the resume-after-freeze driver. `run(ResumePolicy::ThawInPlace)`
       catches the trap, drives `begin_freeze` + `abort_freeze`
       against a real `FenceGuard`, and re-invokes the same export on
       the same instance. `run(ResumePolicy::ReturnEnvelope)` commits
       the fence to `Fenced` (source releases authority) and returns
       the envelope so the caller can rebuild elsewhere via
       `Substrate::restore`. Correctness argument for `ThawInPlace`:
       instrumentation puts the yield at function-entry (or
       loop-back-edge with the opt-in mode), so the guest's operand
       stack is empty at the trap boundary; the trap unwinds
       Wasmtime's stack cleanly and re-invoking the export on the
       same store is equivalent to letting the guest run past the
       yield — linear memory + globals are exactly what they were at
       the trap, and the export starts a fresh invocation whose
       behaviour depends only on that shared state. E2E test at
       [`crates/wasm-continuity-preemption-wasmtime/tests/preemptible_runner_e2e.rs`](../crates/wasm-continuity-preemption-wasmtime/tests/preemptible_runner_e2e.rs)
       exercises both policies against a tight-loop counter, plus a
       bounded-guest `NoOpYieldHandler` path (guest runs to
       completion) and a raw-`func.call` downcast round-trip.
2. ~~**Loop back-edge yields.** MVP is function-entry only, which is
   enough for any loop that involves a function call (as the acid
   test verifies). Tight straight-line loops that never call another
   function are unaffected and remain the follow-up scope.~~ **DONE.**
   Opt-in via `InstrumentConfig::inject_at_loop_backedge` (default off,
   so the MVP behavior is preserved) and CLI `--inject-loop-backedges`.
   Injects a yield before every `br`, `br_if`, `br_table`,
   `br_on_null`, `br_on_non_null`, `br_on_cast`, and `br_on_cast_fail`
   whose target frame resolves to a `loop` block. `br_table` with
   mixed loop/non-loop targets over-yields (one yield before the whole
   `br_table` if any arm targets a loop); expanding `br_table` into a
   per-arm dispatch chain was rejected as too invasive for the
   marginal gain.
3. ~~**Component-model unwrapping.** MVP rejects component inputs with
   `InstrumentError::ComponentInputUnsupported`. The follow-up would
   unwrap a component's nested core modules, instrument each in
   place, and re-emit the component.~~ **DONE.** Components are handled
   transparently: every nested core `Module` section is instrumented
   in place, non-module sections (component types, imports, exports,
   canonicals, aliases, instances, custom sections, and nested
   components — recursively) are preserved verbatim via
   `wasm_encoder::RawSection` with the original section body bytes.
   Each nested core module gets its own yield import (a
   component-level shared import is a future refinement). The
   `InstrumentError::ComponentInputUnsupported` variant is removed.
4. **Overhead benchmarking.** ~~The 5-15% estimate in §3.3 below is
   from adjacent tools; measurement on our example components is
   pending.~~ **Landed** — see §3.7 for measured numbers. The bench
   harness at `crates/wasm-continuity-instrument/benches/yield_overhead.rs`
   sweeps four scenarios and two yield-closure shapes; the per-yield
   trampoline cost measures 3-4 ns at function-entry sites and
   0.5-2 ns at back-edge sites on Apple M2 Max / Wasmtime 47.
   Measurement on the actual example components remains open (worth
   doing once the driver-integration follow-up lands). (A criterion harness at
   `crates/wasm-continuity-instrument/benches/yield_overhead.rs`
   exists; wiring it up to the design doc is the parallel-agent
   benchmarking scope.)
5. ~~**Idempotency-with-reuse.** MVP treats an already-instrumented
   input as an error (`InstrumentError::AlreadyInstrumented`) rather
   than silently no-op'ing.~~ **DONE.** Re-instrumenting an
   already-instrumented input with the same config is a silent no-op
   that returns the input bytes unchanged (byte-identical). Adding
   back-edge instrumentation to a module that already has entry-yields
   is supported — only the missing back-edges get added, no double
   entry-yields. A "partial" state where only some function bodies
   have a leading yield-call surfaces as
   `InstrumentError::PartiallyInstrumented { instrumented_funcs,
   total_funcs }` (corrupt input, caller must know).
   `InstrumentError::AlreadyInstrumented` is retained for the "wrong
   config" case (e.g. the input has entry-yields but
   `inject_at_function_entry = false`) and can be downgraded to a
   silent no-op via `InstrumentConfig::allow_reinstrument` or CLI
   `--allow-reinstrument`.

## Post-MVP arcs (all landed)

The five follow-ups above closed the yield-injection *mechanism*.
Everything downstream of "we can preempt a running guest" has since
landed as its own arc — the citations below anchor each to the
crate, module, or test that proves it.

- **Trap-to-freeze pipeline (Task #70).** The `YieldPreemptionTrap`
  → `Substrate::begin_freeze` → commit/abort loop is
  [`PreemptibleRunner`](../crates/wasm-continuity-preemption-wasmtime/src/lib.rs)
  with `ResumePolicy::{ThawInPlace, ReturnEnvelope}`. End-to-end at
  [`tests/preemptible_runner_e2e.rs`](../crates/wasm-continuity-preemption-wasmtime/tests/preemptible_runner_e2e.rs).
- **Workload-as-component (Task #77).** Real
  `cargo component`-built guests (rather than hand-authored WAT) are
  now the reference shape — see
  [`wasm-continuity-example-form-recovery`](../crates/wasm-continuity-example-form-recovery)
  and
  [`wasm-continuity-example-girder-counter`](../crates/wasm-continuity-example-girder-counter).
- **Component-model runner (Task #84).** The core-module runner has
  a component-model counterpart —
  [`PreemptibleComponentRunner`](../crates/wasm-continuity-preemption-wasmtime/src/lib.rs)
  bound via `link_yield_handler_component`, drives
  `wasmtime::component::Func`. E2E at
  [`tests/preemptible_component_runner_e2e.rs`](../crates/wasm-continuity-preemption-wasmtime/tests/preemptible_component_runner_e2e.rs).
- **Girder actor preemption (Task #85).** External-signal freeze for
  a live actor lives in
  [`wasm_continuity_girder::PreemptibleActorSupervisor`](../crates/wasm-continuity-girder/src/preempt.rs)
  with `request_freeze` / `request_freeze_deferred`. Proof at
  [`tests/actor_preempted_by_external_request.rs`](../crates/wasm-continuity-girder/tests/actor_preempted_by_external_request.rs).
- **Component-level yield promotion (Task #87).** The instrument
  crate now promotes the injected core-module yield to the outer
  component surface: emits a component-level instance import at
  `wasm-continuity:preemption/substrate`, aliases + canon-lowers the
  yield, and rewires nested `core:instance` `with` clauses. See
  `YIELD_COMPONENT_IMPORT_INSTANCE` in
  [`wasm-continuity-instrument`](../crates/wasm-continuity-instrument/src/lib.rs)
  and the matching binder in
  [`wasm-continuity-preemption-wasmtime`](../crates/wasm-continuity-preemption-wasmtime/src/lib.rs).
  This is what unblocks `PreemptibleComponentRunner` on real
  `cargo component` output.
- **`spawn_from_envelope` + `GraphEnvelope` (Task #93).**
  Whole-graph coordinated preemption lands as
  [`PreemptibleGraphCoordinator::request_graph_freeze`](../crates/wasm-continuity-graph-girder/src/preempt.rs)
  packaging per-member captures into a single
  [`GraphEnvelope`](../crates/wasm-continuity-graph-girder/src/preempt.rs);
  the reverse direction (spawn a live actor from a preemption
  envelope) is
  [`PreemptibleActorSupervisor::spawn_from_envelope`](../crates/wasm-continuity-girder/src/preempt.rs).
  Tests:
  [`coordinated_preemption.rs`](../crates/wasm-continuity-graph-girder/tests/coordinated_preemption.rs),
  [`graph_envelope_relocates_across_runtimes.rs`](../crates/wasm-continuity-graph-girder/tests/graph_envelope_relocates_across_runtimes.rs),
  [`preempt_supervisor_spawn_from_envelope.rs`](../crates/wasm-continuity-girder/tests/preempt_supervisor_spawn_from_envelope.rs).
- **Wall 11 fix — cabi_realloc skip set (Task #96).** Instrumenting
  a component that already exports canonical-ABI helpers
  (`cabi_realloc`, `cabi_post_*`) used to inject a yield at the top
  of those helpers, breaking the linear-memory allocator invariant
  the component runtime relies on. The pass now computes an
  `abi_skip_set` and refuses to inject at any function whose
  original index is in that set — see `compute_abi_skip_set` in
  [`wasm-continuity-instrument`](../crates/wasm-continuity-instrument/src/lib.rs).
- **Decomposer v2 (Task #97).** The Cloudflare Workers deploy path
  cannot call `WebAssembly.Module(bytes)` at request time, so
  componentized workloads must be split ahead of time into their
  core-module sidecars plus a manifest. The `wasmcm-decompose` tool
  produces
  [`wasm/form-recovery-decomposed/`](../examples/deploy-cloudflare-workers/wasm/form-recovery-decomposed)
  (`component-stripped.wasmbin` + `core-modules/*.wasmmod` +
  `manifest.json`) consumed by the Workers runtime-guest loader.
- **canon-opts cleanup (Task #100).** The promoted-yield canonical
  lowering now emits an empty `CanonicalOption` set explicitly
  (`cfs.lower(0, core::iter::empty::<CanonicalOption>())`) — matches
  what recent `wasm-encoder` versions expect and keeps the
  promotion round-trip byte-stable for idempotent re-instrumentation.

The rest of this document remains the design source of truth.

## 1. Executive summary

**Recommendation: Track #1(b) — Wasm-level safe-point injection —
with a scoped, on-demand fallback to Track #1(a) built on top of
Wasmtime's existing memory/global reflection APIs.** A pure Track
#1(a) implementation is *not feasible* today: Wasmtime 47 has no
stable API for capturing or restoring the operand stack, native call
stack, spilled register values, or component-model resource tables,
and Wasmtime maintainers (`cfallin`, `bjorn3`, `fitzgen`) have
publicly stated the work to add general in-process snapshotting is
"weeks" of Cranelift changes with pessimizing codegen effects —
cross-process/cross-host snapshotting is much further out. What
*does* exist today (Wizer-style memory+globals capture with the
stack empty, epoch interruption for yielding, `WasmCoreDump` for
read-only inspection) is enough to support Track #1(b) very well
and gives Track #1(a) a same-runtime, stack-empty degenerate case
for free. Only Track #1(b) also preserves the driver crate's
advertised runtime-agnostic invariant (its `Cargo.toml` line 3
promises "no Wasmtime/WAMR/browser dependency") and the design
brief's §30 principle.

## 2. Path (a) — engine-level snapshot

### 2.1 What exists in Wasmtime 47.0.2 today

Confirmed by reading `~/.cargo/registry/src/…/wasmtime-47.0.2/src/`:

- **Epoch interruption** (`wasmtime::Config::epoch_interruption`,
  `wasmtime::Engine::increment_epoch`,
  `wasmtime::Store::set_epoch_deadline`,
  `Store::epoch_deadline_trap`, `Store::epoch_deadline_callback`,
  `Store::epoch_deadline_async_yield_and_update`,
  `wasmtime::UpdateDeadline::{Interrupt, Continue, Yield, YieldCustom}`)
  — see `src/config.rs:677-766` and `src/runtime/store.rs:1053-1148`.
  This gives us the *pause* mechanism. Cranelift emits an epoch check
  at every function entry and every loop back-edge, so the yield
  granularity is guaranteed and cheap (single load + compare +
  conditional branch).
- **Memory reflection** — `Memory::data`/`data_mut`/`data_size`/`size`
  (`src/runtime/memory.rs:408-531`) hand out `&[u8]` / `&mut [u8]`
  over the whole linear memory. `Store::all_memories` (used
  internally by `WasmCoreDump::new` at
  `src/runtime/coredump.rs:41-62`) enumerates them.
- **Global reflection** — `Global::get`/`set`
  (`src/runtime/externals/global.rs:145,230`). `Store::for_each_global`
  internally.
- **WasmCoreDump** (`src/runtime/coredump.rs`) — read-only capture
  of memories + globals + instances + `WasmBacktrace`, with an
  explicit caveat at line 19: *"some state, such as Wasm locals or
  values on the operand stack, may be optimized away by the compiler
  or otherwise not recovered in the coredump"*. Its `serialize`
  writes the standard tool-conventions core-dump format — meant for
  post-mortem debugging, not resume.
- **No `Store::serialize`, `Store::to_bytes`, `Store::restore`,
  `Store::checkpoint`, `Store::resume`.** Nothing whose name or
  signature restores execution. `Module::serialize` /
  `Component::serialize` return compiled artifacts, not runtime state.
- **Wizer** (`bytecodealliance/wizer`) — external tool that runs an
  init function then re-emits a new module with globals and memory
  data baked in as data segments. Only works when the call stack is
  empty and imports were not called. Rejects reference types /
  tables containing refs.

### 2.2 What is *not* there

The parts required for true "freeze at any epoch tick, resume identically":

| Piece                                                | Status                                                                                                                                                       |
|------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Linear memory bytes                                  | Present (`Memory::data`)                                                                                                                                     |
| Globals                                              | Present (`Global::get/set`)                                                                                                                                  |
| Table entries (funcref/externref)                    | No stable snapshot API. Ref-typed tables can't survive round-trip through Wizer.                                                                             |
| Component-model resource tables                      | No public API. `wasmtime::component::ResourceTable` lives inside `Store<T>::data`; embedder-defined.                                                          |
| Operand stack                                        | **Not recoverable.** Cranelift spills/folds. Would require the "spill-all-at-safepoint" codegen mode `fitzgen` and `cfallin` discussed but that has not been implemented (github.com/bytecodealliance/wasmtime#3017). |
| Native call stack + register file                    | Not exposed. Requires the "data-relocatable codegen" work `cfallin` outlined (pin heap base, no intermediate pointers, portable frame walk) — estimated "weeks" of Cranelift work and gated on pessimizing changes. |
| Async fiber stacks                                   | `wasmtime::StackCreator`/`StackMemory` allow *supplying* stacks but not snapshotting their contents; the contents are host machine code frames.                |
| Host resources reachable via imports (files, sockets, timers) | Fundamentally out of scope for the engine (this is the CRIU-of-a-container problem).                                                                 |

### 2.3 Format compatibility

Any snapshot that includes native frames or spill slots is bound to:
same Wasmtime version, same Cranelift version, same host arch, same
CPU-feature detection outcome, same enabled Wasm proposals, and same
host-side `T` layout. This is strictly less portable than CRIU, which
at least assumes one Linux ABI. `cfallin` confirmed in issue #3017
that even in-process snapshotting is only viable "restricted to the
lifetime of one `Store`" — i.e. you cannot even restart the process.

### 2.4 Effort estimate

- **Wizer-equivalent same-runtime, stack-empty snapshot using only
  public Wasmtime 47 APIs:** small — hours to a couple of days for
  a crate that walks `store.all_memories()`, all exported globals,
  and any embedder-owned `ResourceTable` inside `Store::data_mut`.
  This delivers exactly what `RobDavenport` reports working for
  GGPO-style rollback in issue #3017.
- **General mid-execution snapshot (operand stack + call frames):**
  upstream Cranelift work. `cfallin`'s and `bjorn3`'s outlines
  (data-relocatable codegen, spill-all-at-safepoint, portable frame
  walker) are "weeks" of expert work in Cranelift plus perpetual
  maintenance across Wasmtime releases. Not tractable for this
  project.
- **Restore reconstruction:** without engine support, restore has to
  instantiate a fresh module and re-populate memory + globals +
  tables. Component resources need embedder cooperation. Ecosystem
  risk: every Wasmtime major bump requires re-validation.

## 3. Path (b) — Wasm instrumentation

### 3.1 Prior art (all real, all shipping)

- **Binaryen's Asyncify pass** — instruments a Wasm module so any
  function that may unwind is wrapped in a state-machine that saves
  locals into linear memory on unwind and restores them on rewind.
  Documented cost: ~50% code-size worst case, ~25% with a call-list,
  near-zero when only imports can unwind. Delivers *arbitrary*
  pause/resume with the state kept in linear memory (which
  Wizer-style capture then trivially serializes). This is the
  closest real-world analog to Track #1(b) — used by Emscripten,
  pyodide, etc.
- **`paritytech/wasm-instrument`** (Substrate contracts) — production
  instrumentation for gas metering and stack-height limits. Injects
  calls to an imported `gas` host function at every basic-block
  boundary. Directly analogous to injecting `substrate:yield` at
  every block boundary. Uses `parity-wasm` / `wasm-encoder`.
- **DFINITY canister instrumentation** — Wasmtime-based, injects
  instruction-counting at basic-block granularity for the Internet
  Computer.
- **`walrus-meter`** — walrus-based per-block gas instrumentation.
- **Wasmtime record/replay** (PR #11284, merged into recent Wasmtime)
  — engine-agnostic trace format for guest↔host boundary events,
  ~4-5% overhead on `zstd`. Not the same as freeze-snapshot but is
  the closest official upstream work on state capture. `cfallin` in
  issue #3017 (last thread) says the record/replay foundation is
  what a future in-process snapshot would build on.

### 3.2 Do we need a new tool?

The transformation is very small: parse with `wasmparser`, and for
every function's code section, emit at the entry (and optionally at
each `call`/`call_indirect` or every loop back-edge) a
`call $__yield` where `$__yield` is a new imported function
`(func (import "substrate" "yield"))`. Re-emit with `wasm-encoder`
or `walrus`. This is a few hundred lines of Rust and is directly
analogous to `wasm-instrument`'s gas-metering pass — same tool, same
libraries, same test infrastructure.

Alternative: run Binaryen's Asyncify (via the `binaryen` CLI or
`wasm-opt`) as the transformation and have the substrate drive
Asyncify's imported `asyncify_start_unwind` / `_stop_unwind` /
`_start_rewind` / `_stop_rewind` functions. This is fewer lines of
our own code but adds a Binaryen dep to guest build pipelines.

### 3.3 Runtime cost

An injected `call $__yield` compiles to a native call + branch on a
"should yield?" flag inside the substrate. If the substrate uses
epoch interrupts to *trigger* the flag flip (path b + epoch: no
polling), the fast path is one predictable non-taken branch per
function entry. Empirical data from wasm-instrument's gas metering
(which does more work per site) puts the cost at 5-15% for
call-heavy code, and Asyncify's benchmarks put it at similar
magnitudes. This matches the design brief's "5-20%" estimate.

Measured overhead numbers on this repository's actual
`wasm-continuity-instrument` MVP appear in §3.7 below.

### 3.4 Control-flow guarantees

Because it's a static rewrite pass, *every* function entry in the
transformed module gets a yield. Any code path that can loop
indefinitely must go through a function entry or a loop back-edge;
instrumenting both covers all non-terminating paths. Un-instrumented
modules (e.g. system-supplied host stubs) can't loop by themselves
without calling back into instrumented code.

### 3.5 Yield ↔ substrate control

The injected yield is an imported host function; the substrate
provides its implementation. Because the substrate owns that
trampoline, it decides at every yield whether to (a) do nothing
(fast path), (b) call the guest's `lifecycle::freeze` export via
the existing driver flow, or (c) trap to be handled by the caller.

### 3.6 Effort estimate

- Yield-injection pass on top of `wasm-encoder` + `wasmparser` —
  **1-2 weeks**, one agent, includes tests and a
  `wasm-continuity-instrument` crate. Or **days** if we adopt
  Asyncify off-the-shelf.
- Substrate wiring — reuse Track #2's `CheckpointScheduler`, add an
  `on_yield` handler backed by epoch-flip. **Days.**
- Guest-build integration — a `build.rs` step or a `cargo` xtask
  that runs the pass on the `.wasm` output. **Days.**

### 3.7 Measured overhead (function-entry + back-edge yields)

Benchmarked with the harness at
[`crates/wasm-continuity-instrument/benches/yield_overhead.rs`](../crates/wasm-continuity-instrument/benches/yield_overhead.rs)
on an Apple M2 Max (macOS 24.5, Wasmtime 47.0.2, Cranelift default
optimizing pipeline, epoch interruption explicitly *off*). Each
scenario builds two Wasm modules from one WAT source: the baseline
via `wasm-encoder`'s `RoundtripReencoder` (same encoder path
`instrument()` uses internally for the no-op case), the treatment
via `instrument()`. Numbers are **min-of-60-trials** — the trial
least contaminated by thermal throttling on the P-cluster and
background OS interference, which was the run-to-run variance
sample-mean numbers were tracking.

| Scenario                          | Yield closure           | Baseline (ns/iter) | Instrumented (ns/iter) | Overhead   | Per-yield cost |
|-----------------------------------|-------------------------|--------------------|------------------------|------------|----------------|
| `call_dense` (1M helper calls)    | `always_continue`       | 0.89               | 4.52                   | +406%      | +3.6 ns/call   |
| `call_dense` (1M helper calls)    | `atomic_counter_check`  | 0.89               | 4.00                   | +348%      | +3.1 ns/call   |
| `call_sparse` (1000× helper)      | `always_continue`       | 1.57               | 1.57                   | +0.5%      | below noise    |
| `call_sparse` (1000× helper)      | `atomic_counter_check`  | 1.57               | 1.56                   | -0.7%      | below noise    |
| `arithmetic_only` (no calls)      | `always_continue`       | 1.48               | 1.63                   | +9.9%      | n/a¹           |
| `arithmetic_only` (no calls)      | `atomic_counter_check`  | 1.48               | 1.64                   | +10.6%     | n/a¹           |
| `arithmetic_only_with_backedges`² | `always_continue`       | 1.49               | 1.98                   | +33.0%     | +0.5 ns/call   |
| `arithmetic_only_with_backedges`² | `atomic_counter_check`  | 1.49               | 3.33                   | +124.2%    | +1.9 ns/call   |

¹ In `arithmetic_only`, the yield fires exactly *once* per
  `run()` invocation (at `run`'s entry), so the observed 10%
  overhead is not per-call yield cost — it is Cranelift compiling
  the enclosing loop slightly less optimally once `$run` has an
  interior call site. It is genuine instrumentation overhead but it
  is a compiler artefact, not the trampoline cost §3.3 estimates.

² `arithmetic_only_with_backedges` uses
  `InstrumentConfig { inject_at_loop_backedge: true, .. }` — the
  follow-up-#2 mode that also injects a `call $yield` immediately
  before every loop back-edge branch. This is the mode a
  straight-line loop needs to be preemptable.

**Interpretation.** The **per-yield-call cost** on this hardware is
**3-4 ns** when the yield is at a function-entry (`call_dense`) and
**0.5-2 ns** when it is at a back-edge inside the same function
(`arithmetic_only_with_backedges`) — the back-edge site skips the
Wasm-to-Wasm helper-call frame, only the Wasm-to-host trampoline
remains. §3.3's 5-15% estimate was for realistic call-heavy
workloads with meaningful per-function work between yields; our
`call_sparse` scenario (one yield per 1000 iters of arithmetic,
which mirrors typical component-model guest code) lands well below
that — the yield calls are ~10 µs per invocation on top of a 16 ms
loop, drowning in the JIT-code-layout noise between the two
modules. `call_dense`'s +406% is the pessimal case: a Wasm function
that does essentially nothing per call, so the yield trampoline is
the entire cost. The `atomic_counter_check` closure adds ~1.4 ns
per call in the back-edge case, matching the cost of a single
`AtomicUsize::load(Relaxed)` on Apple M-series (which the P-core
issues as a plain load with a data-fence marker).

**JIT-optimization gotchas.** Two had to be defeated to get clean
numbers.
- Cranelift constant-folds any loop whose bound and inputs are
  compile-time constants. The bench passes both the loop count and
  an accumulator seed as `param`s to `run` and wraps them in
  `std::hint::black_box` on the way in — the seed changes every
  call — so the loop cannot be lifted out.
- Cranelift compiles the baseline and treatment modules
  differently even when the yield fires only once per invocation:
  adding a `call yield` at `$run`'s entry makes `$run` non-leaf and
  swings the register allocator over the whole loop body. This
  manifests as the 10% overhead in `arithmetic_only`. That overhead
  is real (a substrate would pay it) but it is not the trampoline
  cost §3.3 discusses.

**What's not measured yet.**
- Real component-model workloads (`example-counter`,
  `example-mixed-workload`, `example-durable-continuation`). Small
  crafted benchmarks give clean signal on the per-call cost;
  the aggregate overhead on a real workload is
  `per-call-cost × call-density`, which the four scenarios above
  bracket.
- The driver-integration path
  (`SubstrateYieldHandler::on_yield` → `RequestFreeze` → trap →
  unwind). That path fires only when a freeze is actually
  requested; the numbers above are the always-continue fast path,
  which is what the freeze-flag check hits on ~every yield.
- Cross-engine (WAMR, browser V8) — Wasmtime only. Numbers on
  other engines will differ; the pattern (call density × per-call
  cost) is the same.

## 4. Comparison

| Dimension                              | Track #1(a) — engine snapshot                    | Track #1(b) — instrumentation                                       |
|----------------------------------------|--------------------------------------------------|---------------------------------------------------------------------|
| Requires Wasmtime API additions        | Yes (operand stack, tables, resource tables)     | No                                                                  |
| Requires Cranelift changes             | Yes for mid-execution                            | No                                                                  |
| Guest binary modified                  | No                                               | Yes (build-time)                                                    |
| Portable across engines                | No                                               | Yes                                                                 |
| Portable across Wasmtime versions      | No                                               | Yes (transformed module is standard Wasm)                            |
| Portable across host arch              | No                                               | Yes                                                                 |
| Preserves driver's "no Wasmtime dep"   | No — the snapshot crate would need to link Wasmtime | Yes — instrumentation is a build-time tool                          |
| Preserves §30 "portable meaning"       | No                                               | Yes                                                                 |
| Runtime overhead                       | ~0 (just epoch check)                            | 5-15% typical                                                       |
| Same-runtime durability effort today   | Days (Wizer-style, stack-empty only)             | Days (reuse Track #2 + instrumentation)                              |
| Full mid-execution preemption effort   | Months (Cranelift work)                          | Weeks (in-tree instrumentation pass)                                 |
| Ecosystem risk                         | High (Wasmtime API churn)                        | Low (Wasm-level, standard)                                          |
| Real production users                  | Wizer (init only), koute's PR #3691              | Substrate contracts, DFINITY, Emscripten/Asyncify                    |

## 5. Recommendation

**Adopt Track #1(b) as the primary preemption mechanism, layered on
top of Wasmtime's epoch interrupts for the trigger and reusing Track
#2's freeze/thaw plumbing for the actual serialization.**

Rationale:

1. Track #1(a) as-specified (byte-level Store snapshot including
   operand stack) *is not implementable* against Wasmtime today.
   Wasmtime maintainers have said so on the record. Waiting for it
   would block the roadmap on upstream Cranelift work with no
   committed timeline.
2. The pieces of Track #1(a) that *are* implementable — Wizer-style
   capture at the empty-stack, same-runtime case — are already what
   Track #2 does at semantic safe points. The engine surface offers
   nothing new here.
3. Track #1(b) is the only sub-path that both (a) doesn't require
   unshipped Wasmtime features and (b) preserves the runtime-agnostic
   invariant advertised by `wasm-continuity-driver/Cargo.toml`.
4. Existing tools (`wasm-instrument`, Binaryen Asyncify,
   `walrus-meter`) prove the technique is production-grade.

### First agent-shaped task

**"Ship `wasm-continuity-instrument` — a build-time crate that
injects `substrate:yield` imports at every function entry and every
loop back-edge of a Wasm component, plus a `SubstrateYieldHandler`
trait the driver implements to decide (per-yield) whether to trigger
a `lifecycle::freeze`."**

Scope, roughly:
- New crate `wasm-continuity-instrument`, depends only on
  `wasmparser`, `wasm-encoder`, `wit-parser`.
- CLI (`wasm-continuity-instrument input.wasm -o output.wasm`) plus
  library API `instrument(bytes) -> Result<Vec<u8>>`.
- Adds an import
  `(func (import "wasm-continuity:substrate/yield" "yield"))` (or
  component-model equivalent) and calls it at every function entry.
- Test harness: instrument the `wasm-continuity-example-counter`
  component, wire an epoch-driven yield handler in the driver, prove
  that a `kill -SIGUSR1`-analog external trigger causes freeze
  inside a tight infinite loop that never calls `at-safe-point`
  voluntarily.
- Documents the overhead on the counter benchmark and on a
  call-heavy synthetic.

Follow-on task (optional): opportunistic "empty-stack fast path" —
when the substrate can observe (via epoch callback introspection)
that the guest is between top-level export calls, skip the
Wasm-level freeze and use direct memory+globals capture. This gives
us the modest Track #1(a) win without any Cranelift work.

## 6. Risks and open questions

1. **Component-model resource tables.** Neither path solves the
   "resource handle references a host-side `Store::data` object"
   problem cleanly. Track #1(b) still requires the guest to declare
   its resources as freezeable through the existing lifecycle
   interface. Open: do we need a `resource-serialize` WIT verb?
2. **WASI p2/p3 state.** Open sockets, streams, futures. The
   Wasmtime record/replay PR (#11284) is the upstream direction
   here; our instrumentation is orthogonal but complements it.
   Worth watching `SebastienGllmt`'s replay work.
3. **Instrumenting already-adapted components.** Guest binaries
   produced by `wit-component` embed adapter modules. The
   instrumentation pass must handle each core module inside a
   component; needs a small experiment.
4. **Overhead measurement.** The 5-15% estimate is inherited from
   adjacent tools; we should measure on our actual example
   components before committing.
5. **Asyncify vs bespoke pass.** We should pick one before starting
   the agent task. My read: prefer bespoke — Asyncify is heavyweight
   (it also rewrites control flow to unwind/rewind through linear
   memory), and we don't need unwinding, only a yield hook. Bespoke
   is smaller code and smaller runtime overhead.
6. **Cranelift snapshot in the future.** If `cfallin`'s in-process
   snapshot design lands (as a foundation for reversible debugging),
   Track #1(a) becomes cheap. Keep the door open by having the
   driver's `SubstrateYieldHandler` be the sole preemption seam.

## Sources

- [wasmtime #3017 — Save WASM state and resume](https://github.com/bytecodealliance/wasmtime/issues/3017)
- [wasmtime #4002 — Migrating workloads](https://github.com/bytecodealliance/wasmtime/issues/4002)
- [wasmtime #11284 — Record and Replay Support for Component Model](https://github.com/bytecodealliance/wasmtime/pull/11284)
- [Bytecode Alliance Wizer](https://github.com/bytecodealliance/wizer)
- [paritytech/wasm-instrument](https://github.com/paritytech/wasm-instrument)
- [Binaryen Asyncify blog post](https://kripken.github.io/blog/wasm/2019/07/16/asyncify.html)
- [Gas metering for Wasm programs (Gryaznov)](https://agryaznov.com/posts/wasm-gas-metering/)
- [Safe Module Termination with Wasmtime Epoch-Based Interruption](https://www.systemshardening.com/articles/wasm/wasmtime-epoch-interruption-security/)
