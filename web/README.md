# @girder/web — girder in the browser (S13 #2)

The browser backend from **spike S13** (`docs/S13-girder-in-the-browser.md`):
girder actor *components* run in the browser over
**[`@tegmentum/wasi-polyfill`](../../wasi-polyfill)** (D6), with girder's
runtime-plane in TS on top. This is the **#2 browser-as-engine** path — the
native Wasmtime+Tokio runtime cannot run in the browser (D1), so the browser's
own engine + the polyfill substrate replace it.

## Status — Tier C + Tier W + Tier A (complete), twenty-two gates green

All gates load `girder:actor` components in headless Chromium via the polyfill's
`RuntimeBindgen` (jco transpiling **in the browser**). Tier C (D4): cooperative,
single shared context. Tier W (D4a): per-actor Web Workers with `terminate()` as
the kill primitive, for the unbounded.

- **`c13_actor_turn_in_browser`** (`tests/echo.spec.ts`, increment 1) — the
  §11-clean `echo` turn-actor (imports only the type-only `girder:actor/types`)
  round-trips `send → handle → reply`. M0's first round-trip, re-homed to the
  browser.
- **`c13_host_import_plugin`** (`tests/host.spec.ts`, increment 2) — the `greet`
  turn-actor *calls* `girder:actor/host` (`self-ref` / `log` / fire-and-forget
  `send`), with the host implemented as a TS plugin (`src/host.ts`) passed to
  RuntimeBindgen as `additionalImports`. Proves the custom-import wiring
  round-trips: the reply is derived from the host-assigned name, and `log` +
  `send` reach the host.
- **`c13_scheduler_relay`** (`tests/scheduler.spec.ts`, increment 3) — the
  `BrowserRuntime` (`src/runtime.ts`) runs two actors in a shared context: `fwd`
  (forward-actor) relays its message to `sink` (echo) via `host.send`; the
  cooperative scheduler routes the send into `sink`'s mailbox and runs its turn.
  Proves the registry + mailbox + turn-boundary scheduler (§5.4) — the Tier-C
  core that makes `send` actually deliver.
- **`c13_supervision_restart`** (`tests/supervision.spec.ts`, increment 4) — a
  `faulty` actor traps (`b"trap"` → `WebAssembly.RuntimeError`); the runtime
  restarts it as a fresh incarnation up to a limit (2), the restarted incarnation
  serves a healthy message (recovery), then it goes **Down** once the limit is
  exceeded and stops serving (§8.3/§8.5). The supervision half of the
  runtime-plane.
- **`c13_control_actor_governs_supervision`** (`tests/control.spec.ts`,
  increment 5) — the **S12 wasm control-actor** (`src/control.ts`,
  `girder:control` world + a `girder:host/ctl` plugin) is the supervision
  *policy*: on a trap the runtime calls its `on-child-exit` for
  restart-vs-escalate. With its `limit=2` and the runtime's native limit at 100,
  the **wasm** decision governs (3 restarts, then escalate → Down). The browser
  analogue of S12 `c12_wasm_supervisor_restart_decision` — girder's control
  plane runs in the browser too.
- **`c13_call_request_reply`** (`tests/call.spec.ts`, increment 6) — request/reply
  via **JSPI** (D7). A JSPI-transpiled `caller` does a suspending
  `host.call('echo','ping')`; the guest fiber parks while the
  cooperatively-concurrent scheduler runs `echo`'s turn, whose reply resolves the
  call and resumes the caller → `OK:ping`. The §10.3 host-async path, in the
  browser. (The scheduler is now concurrent — a suspended turn yields to others;
  `spawn(name, url, { async: true })` selects the JSPI transpile.)
- **`c13_actor_error_not_a_failure`** (`tests/actor-error.spec.ts`, increment 7)
  — a graceful guest `actor-error` (a returned `Err` — jco `ComponentError`, not a
  trap `RuntimeError`) is a handled reply, **not** a failure: no restart, the same
  incarnation keeps serving (§8.4). `fallible-actor` returns `Err` on `"fail"`.
- **`c13_loop_recv_reply`** (`tests/loop.spec.ts`, increment 8) — the **loop-actor**
  world (§5.4): `looper` (loop-echo) runs for life via JSPI, parked on a suspending
  `host.recv`; a turn-actor `caller` does `host.call('looper')`, the runtime wakes
  `recv` with the correlated request, `looper` `host.reply()`s, the caller resumes
  → `OK:ping`. `recv` is the loop-actor counterpart to `call`.
- **`c13_control_one_for_all`** (`tests/one-for-all.spec.ts`, increment 9) — the
  control plane *drives* mechanism: the control-actor holds the group `{a,b,c}`;
  crashing only `a` makes it `ctl.restart` the healthy siblings `b`,`c`, which the
  runtime carries out (recorded as actions during `on-child-exit`, applied after).
  One crash → all three restart. The browser analogue of S12
  `c12_one_for_all_restarts_siblings`: supervision topology in the wasm policy.
- **`c13_tier_w_turn`** / **`c13_tier_w_terminate`** (`tests/tier-w.spec.ts`,
  increment 10, **Tier W** / D4a) — a worker-isolated actor (`src/tier-w.ts`,
  `src/worker.ts`): the polyfill runs *inside* a Web Worker, a healthy turn
  round-trips, and a `spin-actor` that loops forever is killed by
  `worker.terminate()` when its deadline fires (`DeadlineExceeded`, §8.4) — the
  runaway kill Tier C cannot do. The D4 escape for the unbounded; not the default
  (BEAM is density, not a process per actor).
- **`c13_proactive_tick`** (`tests/tick.spec.ts`, increment 11, §2f) — the
  proactive (non-reactive) path: the control-actor requests a cadence via
  `ctl.set-timer` at init; the runtime drives its `tick` on that interval and the
  policy `ctl.restart`s an actor each tick. A never-failing actor restarted purely
  by the timer — the control plane acting on a schedule, not on failure.
- **`c13_control_instantiates_from_template`** (`tests/instantiate.spec.ts`,
  increment 12, §2g) — the control plane *creates* an actor: a template is
  registered (`registerTemplate`); the control-actor `ctl.instantiate`s a `standby`
  from it when `trigger` fails; the standby comes into being and serves a message.
  `girder:host/ctl` is now fully driven from the browser (restart / is-up /
  set-timer / deliver / instantiate).
- **`c13_loop_actor_restart`** (`tests/loop-restart.spec.ts`, increment 13,
  §8.3/§8.5) — a loop-actor trap is now supervised like a turn trap (shared
  `superviseTrap`): restart (re-run) up to the limit, then Down. loop-echo panics
  on `"trap"`; with limit 1 it restarts once then escalates.
- **`c13_worker_routed`** / **`c13_worker_deadline_restart`**
  (`tests/worker-registry.spec.ts`, increment 14) — Tier-W actors reached
  **through the runtime**: a turn `caller` does `host.call` against a worker echo
  (the runtime routes the correlated request into the worker's mailbox and the
  scheduler dispatches a worker turn), and a worker spinner that exceeds its
  deadline is `terminate()`d + restarted by the runtime (DeadlineExceeded, §8.4).
  `send`/`call`/supervision now reach worker-isolated actors via the registry.
- **`c13_worker_outbound_call`** (`tests/worker-outbound.spec.ts`) — a Tier-W
  actor is a **full participant**, not an isolated leaf: a caller-actor in a worker
  does a suspending `host.call`, the worker host plugin bridges it back to the main
  runtime (worker→main over postMessage), the main scheduler runs the callee, and
  the reply is posted into the worker to resume it → `OK:ping`.
- **`c13_tier_a_fairness`** / **`c13_tier_a_kill`** (`tests/tier-a.spec.ts`, Tier A,
  D4) — the **shared-context preemption** mechanism: an actor yields at a reserved
  `@yield` hook (a `host.call` the runtime intercepts) between chunks; the runtime
  *interleaves* long turns (mid-turn fairness) and *kills* a yielding runaway past
  its deadline by rejecting the yield (DeadlineExceeded **without** a Web Worker).
  These are exactly the two things D4 said a single shared context couldn't do.
- **`c13_tier_a_auto_instrument`** (`tests/tier-a-auto.spec.ts`, Tier A — automatic) —
  the BEAM-faithful upgrade, **no source cooperation**: a vanilla tight infinite
  loop (`fixtures/autoloop/autoloop.wat`) is instrumented at build time by
  `wasm-opt --log-execution` (a call inserted at every loop header), and the
  runtime supplies that call as a JSPI Suspending import (`src/auto-instrument.ts`)
  — so the runtime, not the actor, inserts the reduction boundaries. The loop is
  yielded and killed mid-flight. Software epochs, exactly what BEAM does.
- **`c13_tier_a_auto_component`** (`tests/tier-a-component.spec.ts`, Tier A — the
  residual) — automatic instrumentation of a real girder:actor **component**. The
  `spin` component (CPU-bound infinite loop, no cooperation) is transpiled by jco,
  its emitted core module instrumented by `wasm-opt --log-execution` at build time,
  and killed mid-loop by the runtime's injected `log_execution` (`src/auto-component.ts`)
  past the deadline. It goes through the **same `RuntimeBindgen` path as every other
  actor** (no committed glue): the polyfill's `instrumentCore` hook swaps in the
  build-time-instrumented core, and `instantiateCore` provides the injected
  `log_execution`. No worker, no JSPI, no cooperation.
- **`c13_tier_a_component_fair`** (`tests/tier-a-component-fair.spec.ts`, Tier A —
  complete) — component mid-turn **fairness + kill via JSPI**. The `spin-fair`
  component is **selectively instrumented** (`scripts/instrument-fair.mjs` keeps the
  yield only in `handle` and neutralizes it in the non-promising ABI plumbing by
  swapping `call $log_execution` → `drop`, an identical stack effect), so its loop
  suspends to the event loop each iteration (mid-turn fairness, multiple suspending
  yields) and is killed at a yield past the deadline. Also via `RuntimeBindgen` +
  the `instrumentCore`/`instantiateCore` hooks. Tier A is complete for components:
  both sync kill and JSPI fairness+kill.

All three D4 tiers (C cooperative, W worker-isolated, A shared-context-preemptive
incl. automatic instrumentation of core modules **and** components) are built and
gated. The §18 no-starvation invariant holds at every tier in the browser. The
Tier-A component paths now use the polyfill's `RuntimeBindgen` like every other
actor (the `instrumentCore`/`instantiateCore` hooks landed upstream) — no
hand-rolled jco glue.

## Run

```bash
cd web
npm install
npx playwright install chromium   # first time only
npm run test:e2e                  # the c13 gate
npm run dev                       # or open http://localhost:4319 to see it live
```

The served component `public/echo-actor.wasm` is committed so the gate runs
without the Rust toolchain. To regenerate it after changing the fixture:

```bash
npm run build:fixture             # needs cargo-component + wasm32-unknown-unknown
```

> Browser e2e is a separate leg from the Rust `scripts/ci-local.sh` (it needs
> node + Playwright browsers); it is intentionally not wired into that script.
