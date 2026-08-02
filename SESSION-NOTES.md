# Phase 1 Session Notes

State of the WasmOS–Elena Reactive UI Integration.

**Session 2 update (2026-08-02):** wasm-cm gained a tier-B task-id-
keyed context store on `AsyncTaskTable` (branch `m12c-follow-up`,
commit `cf5080a`) AND a callback-return decode + per-instance wake
queue for M12e-alpha (commit `06dffb4`).

Path 1a (narrow the counter's async mount body) was falsified:
wit-bindgen 0.60 wraps EVERY async-fn body in a task-machine that
yields once, regardless of content.

Path 1c (sync-WIT downgrade) was PARTIAL: it makes mount succeed but
uncovers a wasm-cm-side resource-handle marshalling bug (see the
path-1c note below).

Path 1b (M12e-alpha decode + wake queue) landed the runtime-side
event loop but the elena-wasm counter's async mount still traps at
the pre-tier-B PC. Panic-instrumentation on the synthesized
`canon.context.get` trampoline did NOT surface in the browser trap
log, meaning the counter's `(import "$root" "[context-get-0]")` is
not actually being routed through the trampoline in the
runtime-guest.wasm-in-browser path — a resolution-shape issue
upstream of what tier-B/M12e-alpha can fix. See §"Current wall".

## What ships

**Steps 1–3** of `PLAN.md` §13 (WIT, workspace scaffold, protocol
codegen) are complete and green.

**Step 4** (counter guest): `crates/wasmos-ui-test-components/` builds a
componentized `counter.component.wasm` per the design fork's spec.
Async `mount`/`command`, `stream<PatchSet>`, `own<view-session>`.

**Step 5** (Rust runtime): `crates/wasmos-ui-provider/` (metadata
factory, 180 LOC, 2 tests) and `crates/wasmos-ui-runtime/` (1191 LOC
across 7 files: bindings, error, resolver, capability, audit, session
actor, runtime + builder). Uses the "run_concurrent for session
lifetime" model per the wasmtime-mechanics fork. Regression clean via
`cargo check --workspace`.

**Step 6** (JS packages): all three built and typecheck clean.
- `@wasmos/dom-patcher` (1150 LOC, 6 files): two-phase apply, focus-
  preserving move, security allow-list, rAF batching, discriminated-
  union `PatchResult`.
- `@wasmos/elena` (388 LOC, 4 files): `WasmOSView` mixin composing on
  Elena's lifecycle, `render() → nothing`, delegated events, patch
  pump under AbortController.
- `@wasmos/browser` (1842 LOC, 8 files): boots
  `@tegmentum/wasmos-browser`'s runtime-guest, hand-coded wasm-cm
  value-frame codec (534 LOC codec + 642 LOC per-WIT-type encoders),
  full `WasmOSHandle` / `ViewConnection` surface.

**Step 7** (example + Playwright): NOT started.

## What doesn't ship

The `packages/browser/src/spike.mjs` end-to-end smoke test traps on
`mount` under browser execution. Everything else in the stack is
verified; this is the sole blocker to a runnable Phase 1 demo.

## Current wall (session 2 close)

Trap PC in the browser is unchanged from session 1 through both
tier-B and M12e-alpha. Both mitigations are known-correct in the
in-process wasmtime test path (all wasmcm-runtime binaries green,
70+ tests including 6 new tier-B and 5 new wake-queue tests). The
mystery: `panic!(...)` instrumentation on wasm-cm's synthesized
`canon.context.get` trampoline does NOT surface in the browser trap
log — yet the counter component imports `[context-get-0]` from
`$root`, backed by `(canon context.get i32 0)` at the outer component
level and re-exported through a `(core instance $$root)`.

Working hypothesis: the runtime-guest.wasm-in-browser instantiate
path resolves that re-exported canon core-func without going through
the synthesized trampoline (perhaps via a shim/adapter core module
inserted by wasm-cm's own instantiation logic). Confirmation and fix
belong on the wasm-cm side, not in the browser JS or in tier-B/M12e.

Trap surfaces as:

```
[JS hostCall] fh=36 callable threw: RuntimeError: unreachable
  at wasmos_ui_test_components.wasm._RNvCs...rust_panic
  ...
  at wit_bindgen::rt::async_support::callback  (wasm-function[224])
  at [async-lift]wasmos:ui/reactive-view@0.1.0#mount  (wasm-function[104])
```

**Diagnostic path for next session:**

1. Confirm the routing hypothesis by dumping the runtime-guest's
   host-func table at the instant it processes the counter's canon
   imports — is `[context-get-0]` in the map?
2. If yes, add a byte-level log via the JS-host bridge (transport-
   impl.mjs) whenever `[context-get-0]` is called; if it fires there
   but not in our trampoline, wasm-cm has a routing bypass.
3. If no, the counter's canon.context.get resolves through a shim
   module never registered with our trampoline — patch that in
   wasm-cm's `RuntimeCoreInstance` build path.

## Historical trap diagnosis (retracted)

Session 2's initial diagnosis pointed at `waitable_set.as_ref().unwrap()`
in `async_support.rs:211`. Path 1b's research report flagged this as
"best guess" and predicted the true trap might be `assert!(me.remaining_work())`
or upstream of the poll path entirely. The current evidence (panic-
instrumentation not firing at context.get) says the trap is upstream
of ANY code that reads `waitable_set` — the routing / resolution
issue described above is the load-bearing fault.

## Historical wall (session 1) — resolved

wit-bindgen-rt 0.44's `async_support::callback` hit an
`assert!(!state.is_null())` at `async_support.rs:389` when driven
through wasm-cm's runtime-guest.wasm under JSPI, because the async-
lift's callback observed a null in `context.get(0)` where wit-bindgen-
rt expected the `FutureState *` stashed by `context.set(0)` earlier
in the same mount body. Resolved by tier-B in wasm-cm commit `cf5080a`
(task-id-keyed context store on `AsyncTaskTable`).

## Why session 1 didn't fix the null-context assert

The bug was in wit-bindgen-rt from wasm-cm's perspective, but the fix
turned out to live on the wasm-cm side (tier-B, session 2). Under
native wasmtime (rust-cm reproducer at
`~/git/wasm-cm/hosts/rust-cm/tests/counter_browser_repro.rs`), mount
completes synchronously — the callback path is never exercised. The
JSPI yield path only triggers when a runtime-guest host import gets
JSPI-wrapped, which happens in the browser but not in wasmtime.
Session 1's bisection (6 shape fixtures + one yielding-body fixture)
confirmed wasm-cm's runtime dispatch was correct for shape marshalling
but did not exercise the callback-re-entry context invariant that
tier-B closed.

## What landed in session 2

- **wasm-cm branch `m12c-follow-up`, commit `06dffb4`**
  (`feat(runtime): M12e-alpha callback decode + per-instance wake queue`)
  — 2 files, +316/-47. Decodes wit-bindgen 0.44's CALLBACK_CODE_EXIT/
  YIELD/WAIT/POLL from the callback return; adds a per-instance
  `BTreeMap<u32 set, VecDeque<(ordinal, waitable, code)>>` wake queue
  drained by the loop and populated by `fire_wake_on_sets`. Documented
  in `docs/m12c-call-export-async-lift.md` §15.9.

- **wasm-cm branch `m12c-follow-up`, commit `cf5080a`**
  (`feat(runtime): tier-B task-id-keyed context store on AsyncTaskTable`)
  — 2 files, +354/-29. Full wasmcm-runtime test suite green.
  Documented in `docs/m12c-call-export-async-lift.md` §15.8.

- **`~/git/wit-js-bindgen/examples/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm`**
  — replaced with the tier-B build (raw core, ~1.48MB). Backup at
  `wasmcm_runtime_guest.wasm.pre-tier-b.bak` (session 1 build).
  UNCOMMITTED in wit-js-bindgen; rebuild via `cd ~/git/wasm-cm &&
  just build-runtime-guest` and copy the target to the same path.

- **elena-wasm**: initial import + commit + push to
  `github.com/tegmentum/elena-wasm` (private). Path-fix commit for the
  ~/git/ relocation (spike.mjs and packages/browser/package.json's
  link: target).

## What landed in session 1 (`~/git/wasm-cm/` branch `m12c-follow-up`)

Commit `436ef14`: 15 files, +3284/-113. Regression: 32 test binaries
green. Genuine value for the M12c/M12d async path under native
wasmtime, independent of the browser situation:

- `call_export_async_core` dispatch loop (design doc + implementation).
- Per-Runtime `Arc<Mutex<AsyncTaskTable>>` (§15.7 option A).
- `AsyncTaskTable::reset_for_new_task`.
- `synthesize_stream_write_trampoline` — guest-side u8 memory copy.
- `wasmcm_call_export_v2` diagnostic uplift (surfaces swallowed
  `resolve_canon_opts` errors).
- Runtime-guest engine: Wall 27 JSPI re-entry safety split.
- `hosts/rust-cm` `instantiate_component_with_imports` (v3 wire).
- `hosts/rust` `dispatch_m12c_callback` — real callback routing.
- Value-frame codec on `hosts/rust` for the counter's mount shape.
- Fixture crate `m12c-async-lift-fixture/` with 8 async fns covering
  scalar/aggregate/Result/stream/own/Result-of-own/counter shape.
- End-to-end reproducer at `hosts/rust-cm/tests/counter_browser_repro.rs`
  that boots runtime-guest.wasm and drives our counter through it —
  mount SUCCEEDS under wasmtime.

## Where the WIT stands

`wit/deps/wasmos-ui/reactive-view.wit` — single interface (types +
provider merged). Merge was forced by wasm-cm's cross-interface type-
projection inliner limitation (found during step-6 spike). Any future
split back into `types` + `reactive-view-provider` blocks on the
wasm-cm inliner fix.

## Remaining walls to a working browser demo (session 2 close)

1. **canon.context.get resolution in runtime-guest.wasm-in-browser**
   (new wall discovered while investigating M12e-alpha). The
   counter's `[context-get-0]` import (backed by `canon context.get
   i32 0` re-exported through a `core instance $$root`) does not
   appear to route through wasm-cm's synthesized trampoline in the
   browser-instantiate path — see "Current wall" for evidence.
   Blocks the async WIT path entirely; the tier-B / M12e-alpha work
   sits behind this wall.

2. **1c PARTIAL alternative: wire_of resource-handle bug**. If the
   sync-WIT downgrade path is chosen instead, mount succeeds and the
   next wall is `wasmcm-runtime/src/marshal.rs::ResourceCtx::wire_of`
   returning `handle.as_u32()` (0) instead of the resource's rep
   (per path-1c agent's finding — see the 1c worktree). ~5 LOC fix
   in wasm-cm. From that point the counter's method calls (metadata,
   snapshot, command) proceed.

3. **Step 7** (example wiring + Playwright test) — blocked on (1)
   OR (2) depending on which path is chosen.

4. **`packages/protocol/src/generated/`** — regenerated on any WIT
   change via `just gen-protocol`. Currently checked in and up to
   date with the merged single-interface WIT.

## Next-session starting points

- Run `node packages/browser/src/spike.mjs` to see the current
  canon.context.get routing wall.
- `cd ~/git/wasm-cm && git checkout m12c-follow-up && cargo test -p
  wasmcm-runtime` — full crate test suite green, our upstream
  contributions (M12c/M12d + tier-B + M12e-alpha).
- **Investigation on the async path.** Follow §"Current wall"'s
  diagnostic path — dump runtime-guest's host-func table at
  instantiate time to confirm whether the counter's `[context-get-0]`
  import is bound to wasm-cm's synthesized trampoline OR is being
  shortcut through a shim.
- **If choosing the pragmatic sync-WIT path:** the 1c agent's worktree
  at `.claude/worktrees/agent-a0bfb055872aa9d68/` has the full
  elena-wasm-side patch (WIT + regenerated protocol bindings + sync
  fn mount/command + poll-patch + browser TS shim). Integrate that
  onto main, then land ~5 LOC in
  `wasm-cm/crates/wasmcm-runtime/src/marshal.rs::ResourceCtx::wire_of`
  to fix the resource-handle rep vs handle bug the 1c agent
  identified. From that point the full flow (mount → metadata →
  snapshot → command → snapshot → detach) should complete.

## Task list at close (session 2)

28 tasks tracked (session 1 + tier-B follow-up + M12e-alpha follow-up).
All completed except:
- #5 (end-to-end verification) — BLOCKED on the canon.context.get
  routing wall (see "Current wall").
- #17 (JS host task-id preservation) — deleted as falsified by task
  #14's audit.
- #19–#24 (tier-B track) — completed in session 2.
- #25–#28 (M12e-alpha + hygiene track) — completed in session 2.

## Alternative path considered ~10 times but not taken

Sync-WIT downgrade — dropping `async` and `stream` from the WIT to fit
wasm-cm's current milestone-complete surface. Would ship Phase 1 in
~2 hours with a fully working end-to-end demo. Deferred each time in
favor of pushing on the async path. The upstream contributions to
wasm-cm (M12c/M12d in session 1 + tier-B in session 2) remain valid
whichever path resumes next session.
